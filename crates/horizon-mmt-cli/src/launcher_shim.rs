//! Drop-in launcher shim: makes `mcclient-hyper` accept standard CurseForge, Prism,
//! Modrinth, and Official Launcher `javaw.exe` invocations directly so users keep clicking
//! Play in their existing launcher without switching to another client.

use std::fs;
use std::path::{Path, PathBuf};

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

/// Returns true when `args` look like a CurseForge/Prism/Modrinth Java invocation
/// (`-Xmx...`, `-cp`, `--gameDir`, etc.) rather than a developer subcommand.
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

/// Parse standard JVM + Minecraft launcher arguments into a structured drop-in instance
/// plan, redacting `--accessToken` so auth secrets are never printed or persisted.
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
            "--gameDir" if i + 1 < args.len() => {
                game_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--assetsDir" if i + 1 < args.len() => {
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
            "--uuid" | "--userType" | "--versionType" | "--fml.neoForgeVersion"
            | "--fml.forgeVersion" | "--fml.mcVersion" | "--launchTarget" | "-cp"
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
            flag if flag.starts_with("-X") || flag.starts_with("-D") || flag.starts_with("--add-") =>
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
            .map(|s| normalize_loader(s));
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
    let joined = format!(
        "{} {}",
        raw_version.unwrap_or(""),
        args.join(" ")
    );
    normalize_loader(&joined)
}

fn extract_mc_version(raw_version: Option<&str>) -> Option<String> {
    let raw = raw_version?;
    for token in raw.split(|c: char| !c.is_ascii_digit() && c != '.') {
        let dots = token.bytes().filter(|&b| b == b'.').count();
        if dots >= 1 && (token.starts_with("1.") || token.starts_with("26.")) {
            return Some(token.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_curseforge_neoforge_javaw_invocation_and_metadata() {
        let base = std::env::temp_dir().join(format!("horizon-shim-test-{}", std::process::id()));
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
        let inst = parse_launcher_args(&argv, Path::new("."));
        assert_eq!(inst.launcher_source, "curseforge");
        assert_eq!(inst.inferred_mc_version, "1.21.1");
        assert_eq!(inst.inferred_loader, "neoforge");
        assert_eq!(inst.username.as_deref(), Some("Jon"));
        assert!(inst.has_auth_token);
        assert_eq!(inst.ignored_jvm_flags, 3);

        // Ensure serialized diagnostics never leak the auth token string.
        let json = serde_json::to_string(&inst).unwrap();
        assert!(!json.contains("secret-session-token"));

        let _ = fs::remove_dir_all(&base);
    }
}
