//! Read-only interception of standard launcher (`javaw.exe`) invocations.
//!
//! CurseForge, Prism, Modrinth, and the official launcher all hand Horizon a
//! Java argv (`-Xmx…`, `-cp …`, `--gameDir …`, `--accessToken …`). This module
//! parses that argv into a structured pack description, resolves the managed
//! MC Client Hyper cache root strictly outside the player's `game_dir`, and
//! derives the Horizon-style launch args. It never writes inside `game_dir`
//! and never retains the access token (only whether one was present).

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedInstance {
    pub game_dir: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub raw_version: Option<String>,
    pub inferred_mc_version: String,
    pub inferred_loader: String,
    pub launcher_source: String,
    pub username: Option<String>,
    pub has_auth_token: bool,
    pub ignored_jvm_flags: usize,
}

/// What `--inspect-launch` reports: the resolved pack, the managed cache root
/// (outside `game_dir`), and the translated Horizon launch arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchInspection {
    pub instance: DetectedInstance,
    pub cache_root: PathBuf,
    pub horizon_args: Vec<String>,
}

/// Returns true when `args` look like a CurseForge/Prism/Modrinth Java
/// invocation (`-Xmx…`, `-cp`, `--gameDir`, …) rather than a dev subcommand.
pub fn looks_like_launcher_invocation(args: &[String]) -> bool {
    args.iter().any(|a| {
        a == "--gameDir"
            || a == "--assetsDir"
            || a == "-cp"
            || a == "-classpath"
            || a.starts_with("-Xmx")
            || a.starts_with("-D")
    })
}

/// Parse standard JVM + Minecraft launcher arguments into a structured
/// drop-in instance plan, redacting `--accessToken` so auth secrets are
/// never printed or persisted.
pub fn parse_launcher_args(args: &[String], fallback_cwd: &Path) -> DetectedInstance {
    let mut game_dir: Option<PathBuf> = None;
    let mut assets_dir: Option<PathBuf> = None;
    let mut raw_version: Option<String> = None;
    let mut asset_index: Option<String> = None;
    let mut username: Option<String> = None;
    let mut has_auth_token = false;
    let mut ignored_jvm_flags = 0usize;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--gameDir" | "--game-dir" if i + 1 < args.len() => {
                game_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--assetsDir" | "--assets-dir" if i + 1 < args.len() => {
                assets_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--version" if i + 1 < args.len() => {
                raw_version = Some(args[i + 1].clone());
                i += 2;
            }
            "--assetIndex" if i + 1 < args.len() => {
                asset_index = Some(args[i + 1].clone());
                i += 2;
            }
            "--username" if i + 1 < args.len() => {
                username = Some(args[i + 1].clone());
                i += 2;
            }
            "--accessToken" if i + 1 < args.len() => {
                has_auth_token = !args[i + 1].is_empty();
                i += 2;
            }
            "--uuid"
            | "--userType"
            | "--versionType"
            | "--fml.neoForgeVersion"
            | "--fml.forgeVersion"
            | "--fml.mcVersion"
            | "--launchTarget"
            | "-cp"
            | "-classpath"
                if i + 1 < args.len() =>
            {
                if args[i] == "--fml.mcVersion" {
                    asset_index = Some(args[i + 1].clone());
                }
                if args[i] == "-cp" || args[i] == "-classpath" {
                    ignored_jvm_flags += 1;
                }
                i += 2;
            }
            flag if flag.starts_with("-X")
                || flag.starts_with("-D")
                || flag.starts_with("--add-") =>
            {
                ignored_jvm_flags += 1;
                i += 1;
            }
            _ => i += 1,
        }
    }

    let resolved_dir = game_dir.unwrap_or_else(|| fallback_cwd.to_path_buf());
    let (launcher_source, cf_mc, cf_loader) = detect_launcher_metadata(&resolved_dir);

    let inferred_loader = cf_loader.unwrap_or_else(|| infer_loader(args, raw_version.as_deref()));
    let inferred_mc_version = cf_mc
        .or_else(|| extract_mc_version(raw_version.as_deref()))
        .or(asset_index)
        .unwrap_or_else(|| "1.21.1".to_string());

    DetectedInstance {
        game_dir: resolved_dir,
        assets_dir,
        raw_version,
        inferred_mc_version,
        inferred_loader,
        launcher_source,
        username,
        has_auth_token,
        ignored_jvm_flags,
    }
}

/// Resolve a launcher argv into the full inspection report. Purely
/// read-only: it reads launcher metadata files in `game_dir` and computes
/// cache/arg strings, but writes nothing anywhere.
pub fn inspect_launch(args: &[String], fallback_cwd: &Path) -> LaunchInspection {
    let instance = parse_launcher_args(args, fallback_cwd);
    let cache_root = resolve_hyper_cache_root(
        &instance.game_dir,
        env::var_os("HORIZON_HYPER_CACHE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .as_deref(),
        os_cache_root().as_deref(),
    );
    let horizon_args = translated_horizon_args(&instance);
    LaunchInspection {
        instance,
        cache_root,
        horizon_args,
    }
}

/// The Horizon-style arguments for a detected instance. Deliberately
/// minimal and secret-free: no access token, no JVM flags, no classpath.
pub fn translated_horizon_args(instance: &DetectedInstance) -> Vec<String> {
    let mut out = vec![
        "--game-dir".to_string(),
        instance.game_dir.display().to_string(),
    ];
    if let Some(username) = &instance.username {
        out.push("--username".to_string());
        out.push(username.clone());
    }
    out
}

fn detect_launcher_metadata(game_dir: &Path) -> (String, Option<String>, Option<String>) {
    // CurseForge App writes `minecraftinstance.json` directly in the instance folder.
    let cf_path = game_dir.join("minecraftinstance.json");
    if let Ok(raw) = fs::read_to_string(&cf_path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        let mc = val
            .pointer("/baseModLoader/minecraftVersion")
            .or_else(|| val.get("gameVersion"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let loader_name = val
            .pointer("/baseModLoader/name")
            .and_then(|v| v.as_str())
            .map(normalize_loader);
        return ("curseforge".to_string(), mc, loader_name);
    }

    // Modrinth App writes `profile.json` in the profile folder.
    let mr_path = game_dir.join("profile.json");
    if let Ok(raw) = fs::read_to_string(&mr_path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        let mc = val
            .get("game_version")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let loader = val
            .get("loader")
            .and_then(|v| v.as_str())
            .map(normalize_loader);
        return ("modrinth".to_string(), mc, loader);
    }

    // Prism / MultiMC keeps `mmc-pack.json` in the parent of `.minecraft` or `minecraft`.
    if let Some(parent) = game_dir.parent()
        && parent.join("mmc-pack.json").is_file()
    {
        return ("prism".to_string(), None, None);
    }

    ("direct-folder".to_string(), None, None)
}

fn normalize_loader(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("neoforge") {
        "neoforge".to_string()
    } else if lower.contains("fabric") {
        "fabric".to_string()
    } else if lower.contains("quilt") {
        "quilt".to_string()
    } else if lower.contains("forge") {
        "forge".to_string()
    } else {
        "vanilla".to_string()
    }
}

fn infer_loader(args: &[String], raw_version: Option<&str>) -> String {
    let joined = format!("{} {}", raw_version.unwrap_or(""), args.join(" "));
    normalize_loader(&joined)
}

fn extract_mc_version(raw_version: Option<&str>) -> Option<String> {
    let raw = raw_version?;
    extract_version_token(raw)
}

/// First `1.x`/`26.x` version-looking token in `text`, if any.
pub(crate) fn extract_version_token(text: &str) -> Option<String> {
    for token in text.split(|c: char| !c.is_ascii_digit() && c != '.') {
        let dots = token.bytes().filter(|&b| b == b'.').count();
        if dots >= 1 && (token.starts_with("1.") || token.starts_with("26.")) {
            return Some(token.to_string());
        }
    }
    None
}

/// Stable FNV-1a 64-bit hash of `path` (lexically absolutized), hex-encoded.
/// Deliberately not `DefaultHasher`, whose keys are not stable across runs.
pub fn stable_path_hash(path: &Path) -> String {
    let mut buf = absolute_lexical(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        buf.make_ascii_lowercase();
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in buf.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // Mix in the length so trailing-slash variants of different paths diverge.
    hash ^= buf.len() as u64;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    format!("{hash:016x}")
}

/// Lexically absolutize + normalize `.`/`..` without touching the filesystem.
fn absolute_lexical(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_str_key(p: &Path) -> String {
    let s = absolute_lexical(p).to_string_lossy().into_owned();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

pub(crate) fn is_inside_or_equal(child: &Path, parent: &Path) -> bool {
    let (c, p) = (path_str_key(child), path_str_key(parent));
    let p = p.trim_end_matches(['/', '\\']);
    c == p || c.starts_with(&format!("{p}/")) || c.starts_with(&format!("{p}\\"))
}

/// Pure cache-root resolution (testable without env mutation): `explicit`
/// (`$HORIZON_HYPER_CACHE`) wins, then the OS local cache root, then the OS
/// temp dir. A base inside `game_dir` is rejected and the next candidate is
/// tried, so the result is strictly outside `game_dir` and keyed by a stable
/// hash of it.
pub fn resolve_hyper_cache_root(
    game_dir: &Path,
    explicit: Option<&Path>,
    os_cache_root: Option<&Path>,
) -> PathBuf {
    let key = stable_path_hash(game_dir);
    for base in [explicit, os_cache_root] {
        if let Some(base) = base.filter(|b| !b.as_os_str().is_empty()) {
            let candidate = base.join("mc-client-hyper").join("cache").join(&key);
            if !is_inside_or_equal(&candidate, game_dir) {
                return candidate;
            }
        }
    }
    let fallback = env::temp_dir()
        .join("mc-client-hyper")
        .join("cache")
        .join(&key);
    debug_assert!(!is_inside_or_equal(&fallback, game_dir));
    fallback
}

fn os_cache_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        if let Some(x) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(x));
        }
        env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join(".cache"))
    }
}

/// Cache root for a drop-in run: `$HORIZON_HYPER_CACHE`, else the OS local
/// cache (`LOCALAPPDATA` on Windows, `XDG_CACHE_HOME`/`~/.cache` otherwise),
/// keyed by a stable hash of `game_dir`. Never inside `game_dir`.
pub fn hyper_cache_root(game_dir: &Path) -> PathBuf {
    let explicit = env::var_os("HORIZON_HYPER_CACHE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    resolve_hyper_cache_root(game_dir, explicit.as_deref(), os_cache_root().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_curseforge_neoforge_javaw_invocation_and_inspects_without_token() {
        let base = env::temp_dir().join(format!("horizon-mmt-host-shim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("minecraftinstance.json"),
            r#"{"gameVersion":"1.21.1","baseModLoader":{"name":"neoforge-21.1.172","minecraftVersion":"1.21.1"}}"#,
        )
        .unwrap();

        let argv: Vec<String> = vec![
            "-Xmx10240m",
            "-XX:+UseG1GC",
            "-cp",
            "bootstraplauncher.jar",
            "cpw.mods.bootstraplauncher.BootstrapLauncher",
            "--launchTarget",
            "forgeclient",
            "--gameDir",
            base.to_str().unwrap(),
            "--version",
            "neoforge-21.1.172",
            "--username",
            "Jon",
            "--accessToken",
            "secret-session-token",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        assert!(looks_like_launcher_invocation(&argv));
        let inspection = inspect_launch(&argv, Path::new("."));
        let inst = &inspection.instance;
        assert_eq!(inst.launcher_source, "curseforge");
        assert_eq!(inst.inferred_mc_version, "1.21.1");
        assert_eq!(inst.inferred_loader, "neoforge");
        assert_eq!(inst.username.as_deref(), Some("Jon"));
        assert!(inst.has_auth_token);
        assert_eq!(inst.ignored_jvm_flags, 3);
        assert!(!is_inside_or_equal(&inspection.cache_root, &inst.game_dir));

        // Neither the JSON report nor the translated args may leak the token.
        let json = serde_json::to_string(&inspection).unwrap();
        assert!(!json.contains("secret-session-token"), "{json}");
        let joined = inspection.horizon_args.join(" ");
        assert!(!joined.contains("secret-session-token"));
        assert!(joined.contains("--game-dir"));
        assert!(joined.contains("--username"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn hyper_cache_root_rejects_bases_inside_game_dir() {
        let base = env::temp_dir().join(format!("horizon-mmt-host-cache-{}", std::process::id()));
        let game_dir = base.join("instance");
        let outside = base.join("outside-cache");
        let rejected = resolve_hyper_cache_root(
            &game_dir,
            Some(game_dir.join("sneaky-cache").as_path()),
            Some(outside.as_path()),
        );
        assert!(!is_inside_or_equal(&rejected, &game_dir));
        assert!(
            rejected.starts_with(&outside),
            "falls back to OS cache root"
        );
        assert!(rejected.ends_with(stable_path_hash(&game_dir).as_str()));
    }
}
