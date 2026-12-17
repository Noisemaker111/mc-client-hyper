//! Read-only CurseForge / Prism / Modrinth / vanilla `javaw.exe` argument
//! interception and translation into Horizon launch arguments.
//!
//! Never writes inside `game_dir` and never prints or persists `--accessToken`.

use std::fs;
use std::path::{Path, PathBuf};

use horizon_mmt_host::{
    ModpackSessionConfig, SessionSummary, prepare_modpack_session, resolve_managed_cache_dir,
};
use serde::Serialize;

/// Parsed launcher invocation with auth tokens redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InterceptedLaunch {
    pub game_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub horizon_home: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub raw_version: Option<String>,
    pub inferred_mc_version: String,
    pub inferred_loader: String,
    pub launcher_source: String,
    pub username: Option<String>,
    pub has_auth_token: bool,
    pub ignored_jvm_flags: usize,
    pub was_javaw_invocation: bool,
    pub inspect_launch: bool,
    pub json_output: bool,
    pub translated_horizon_args: Vec<String>,
}

/// Output emitted by `--inspect-launch [--json]` without opening a window.
#[derive(Debug, Clone, Serialize)]
pub struct LaunchInspectReport {
    pub launch: InterceptedLaunch,
    pub session: Option<SessionSummary>,
    pub session_error: Option<String>,
}

/// Returns true when `args` contain JVM / vanilla launcher flags that Horizon's
/// own `LaunchArguments::parse` does not accept directly.
pub fn looks_like_javaw_invocation(args: &[String]) -> bool {
    args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--assetsDir"
                | "--assetIndex"
                | "--version"
                | "--username"
                | "--accessToken"
                | "--uuid"
                | "--userType"
                | "--versionType"
                | "--launchTarget"
                | "-cp"
                | "-classpath"
        ) || a.starts_with("-X")
            || a.starts_with("-D")
            || a.starts_with("--add-")
            || a.starts_with("--fml.")
    })
}

/// Intercept launcher `javaw.exe` or direct Horizon arguments strictly read-only
/// and produce translated Horizon launch arguments.
pub fn intercept_launch_args(args: &[String], fallback_cwd: &Path) -> InterceptedLaunch {
    let mut game_dir: Option<PathBuf> = None;
    let mut explicit_home: Option<PathBuf> = None;
    let mut assets_dir: Option<PathBuf> = None;
    let mut raw_version: Option<String> = None;
    let mut asset_index: Option<String> = None;
    let mut username: Option<String> = None;
    let mut has_auth_token = false;
    let mut ignored_jvm_flags = 0usize;
    let mut inspect_launch = false;
    let mut json_output = false;
    let mut forwarded_args: Vec<String> = Vec::new();

    let was_javaw_invocation = looks_like_javaw_invocation(args);

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--inspect-launch" => {
                inspect_launch = true;
                i += 1;
            }
            "--json" => {
                json_output = true;
                i += 1;
            }
            "--gameDir" | "--game-dir" if i + 1 < args.len() => {
                game_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--home" if i + 1 < args.len() => {
                explicit_home = Some(PathBuf::from(&args[i + 1]));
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
            "--username" | "--name" if i + 1 < args.len() => {
                username = Some(args[i + 1].clone());
                i += 2;
            }
            "--accessToken" if i + 1 < args.len() => {
                has_auth_token = !args[i + 1].is_empty();
                i += 2;
            }
            "--uuid" | "--userType" | "--versionType" | "--launchTarget"
            | "--fml.neoForgeVersion" | "--fml.forgeVersion" | "--fml.mcVersion"
            | "--fml.fmlVersion" | "--fml.mcpVersion" | "--clientId" | "--xuid"
                if i + 1 < args.len() =>
            {
                if arg == "--fml.mcVersion" {
                    asset_index = Some(args[i + 1].clone());
                }
                i += 2;
            }
            "-cp" | "-classpath" | "-p" | "--module-path" | "--add-opens" | "--add-exports"
            | "--add-modules" | "--add-reads"
                if i + 1 < args.len() =>
            {
                ignored_jvm_flags += 1;
                i += 2;
            }
            flag if flag.starts_with("-X")
                || flag.starts_with("-D")
                || flag.starts_with("-XX:")
                || flag.starts_with("-javaagent:")
                || flag.starts_with("--add-")
                || flag.starts_with("--enable-")
                || flag == "-server"
                || flag == "-client" =>
            {
                ignored_jvm_flags += 1;
                i += 1;
            }
            // Horizon-compatible boolean switches.
            "--fullscreen"
            | "--offscreen"
            | "--headless"
            | "--creative"
            | "--no-pause"
            | "--profile"
            | "--pregen"
            | "--control"
            | "--test-terrain"
            | "--developer-single-player"
            | "--game-tests"
            | "--warm-cache"
            | "--help"
            | "-h"
            | "--launch-api"
            | "--gpu-diag" => {
                forwarded_args.push(args[i].clone());
                i += 1;
            }
            // Horizon-compatible key/value flags.
            "--width"
            | "--height"
            | "--resources"
            | "--render-distance"
            | "--world"
            | "--seed"
            | "--frames"
            | "--world-frames"
            | "--smoke-report"
            | "--server"
            | "--quickPlaySingleplayer"
            | "--quickPlayMultiplayer"
            | "--player-dir"
            | "--dev-mod"
            | "--control-socket"
                if i + 1 < args.len() =>
            {
                forwarded_args.push(args[i].clone());
                forwarded_args.push(args[i + 1].clone());
                i += 2;
            }
            // Drop bare Java main-class tokens (e.g. `net.minecraft.client.main.Main`,
            // `cpw.mods.bootstraplauncher.BootstrapLauncher`) when invoked as `javaw.exe`.
            token if was_javaw_invocation && looks_like_java_main_class(token) => {
                ignored_jvm_flags += 1;
                i += 1;
            }
            _ => {
                if !was_javaw_invocation {
                    forwarded_args.push(args[i].clone());
                } else {
                    ignored_jvm_flags += 1;
                }
                i += 1;
            }
        }
    }

    let resolved_game_dir = game_dir.unwrap_or_else(|| fallback_cwd.to_path_buf());
    let cache_dir = resolve_managed_cache_dir(&resolved_game_dir, None);
    let horizon_home = explicit_home.unwrap_or_else(|| cache_dir.join("horizon-home"));

    let (launcher_source, meta_mc, meta_loader) = detect_launcher_metadata(&resolved_game_dir);
    let inferred_loader =
        meta_loader.unwrap_or_else(|| infer_loader(args, raw_version.as_deref()));
    let inferred_mc_version = meta_mc
        .or_else(|| extract_mc_version(raw_version.as_deref()))
        .or(asset_index)
        .unwrap_or_else(|| "1.21.1".to_string());

    let mut translated_horizon_args = Vec::new();
    translated_horizon_args.push("--game-dir".to_string());
    translated_horizon_args.push(resolved_game_dir.display().to_string());
    translated_horizon_args.push("--home".to_string());
    translated_horizon_args.push(horizon_home.display().to_string());
    if let Some(ref name) = username {
        translated_horizon_args.push("--name".to_string());
        translated_horizon_args.push(name.clone());
    }
    translated_horizon_args.extend(forwarded_args);

    InterceptedLaunch {
        game_dir: resolved_game_dir,
        cache_dir,
        horizon_home,
        assets_dir,
        raw_version,
        inferred_mc_version,
        inferred_loader,
        launcher_source,
        username,
        has_auth_token,
        ignored_jvm_flags,
        was_javaw_invocation,
        inspect_launch,
        json_output,
        translated_horizon_args,
    }
}

/// Build the `ModpackSessionConfig` corresponding to an intercepted launch.
pub fn session_config_for(launch: &InterceptedLaunch) -> ModpackSessionConfig {
    ModpackSessionConfig {
        game_dir: launch.game_dir.clone(),
        cache_dir: launch.cache_dir.clone(),
        mc_version: launch.inferred_mc_version.clone(),
        loader: launch.inferred_loader.clone(),
        mmt_root: None,
        compile_aot_objects: false,
    }
}

/// Inspect the launch and prepare a read-only session summary without opening a window.
pub fn build_inspect_report(launch: InterceptedLaunch) -> LaunchInspectReport {
    let cfg = session_config_for(&launch);
    match prepare_modpack_session(&cfg) {
        Ok(session) => LaunchInspectReport {
            launch,
            session: Some(session.summary),
            session_error: None,
        },
        Err(err) => LaunchInspectReport {
            launch,
            session: None,
            session_error: Some(err),
        },
    }
}

fn looks_like_java_main_class(token: &str) -> bool {
    !token.starts_with('-')
        && token.contains('.')
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '$'))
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
    if let Some(parent) = game_dir.parent() {
        let prism_path = parent.join("mmc-pack.json");
        if let Ok(raw) = fs::read_to_string(&prism_path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            let mut mc = None;
            let mut loader = None;
            if let Some(components) = val.get("components").and_then(|v| v.as_array()) {
                for comp in components {
                    let uid = comp.get("uid").and_then(|v| v.as_str()).unwrap_or("");
                    let ver = comp.get("version").and_then(|v| v.as_str());
                    if uid == "net.minecraft" {
                        mc = ver.map(str::to_string);
                    } else if uid.contains("neoforge") {
                        loader = Some("neoforge".to_string());
                    } else if uid.contains("fabric") {
                        loader = Some("fabric".to_string());
                    } else if uid.contains("quilt") {
                        loader = Some("quilt".to_string());
                    } else if uid.contains("forge") {
                        loader = Some("forge".to_string());
                    }
                }
            }
            return ("prism".to_string(), mc, loader);
        }
    }

    ("vanilla".to_string(), None, None)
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
    for token in raw.split(|c: char| !c.is_ascii_digit() && c != '.') {
        let dots = token.bytes().filter(|&b| b == b'.').count();
        if dots >= 1 && (token.starts_with("1.") || token.starts_with("26.")) {
            return Some(token.to_string());
        }
    }
    None
}
