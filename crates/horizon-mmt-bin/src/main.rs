//! Integrated drop-in `mcclient-hyper-game` binary launching Horizon with MC
//! Client Hyper's built-in `horizon-mmt-host` modpack runtime.

#![forbid(unsafe_code)]

mod launch;

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use horizon_mmt_host::{install_session, prepare_modpack_session};
use launch::{build_inspect_report, intercept_launch_args, session_config_for};

/// Guard env var preventing re-exec loops after translating `javaw.exe` flags.
const TRANSLATED_GUARD_ENV: &str = "HORIZON_HYPER_TRANSLATED";

/// Game identity marker for launcher imports, retained by `main`.
static GAME_IDENTITY: [u8; horizon_game::GAME_IDENTITY.len()] = horizon_game::GAME_IDENTITY;

fn main() -> ExitCode {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let intercepted = intercept_launch_args(&raw_args, &cwd);

    // `--inspect-launch [--json]` emits the resolved pack + translated Horizon
    // launch arguments without opening a window or touching `game_dir`.
    if intercepted.inspect_launch {
        let report = build_inspect_report(intercepted);
        if report.launch.json_output {
            match serde_json::to_string_pretty(&report) {
                Ok(json) => println!("{json}"),
                Err(e) => {
                    eprintln!("mcclient-hyper-game: serialize inspect report: {e}");
                    return ExitCode::from(1);
                }
            }
        } else {
            println!(
                "mcclient-hyper-game [{} | {} {}] game_dir={} cache_dir={}",
                report.launch.launcher_source,
                report.launch.inferred_loader,
                report.launch.inferred_mc_version,
                report.launch.game_dir.display(),
                report.launch.cache_dir.display(),
            );
            println!(
                "translated_horizon_args: {}",
                report.launch.translated_horizon_args.join(" ")
            );
            if let Some(ref s) = report.session {
                println!(
                    "session: mods={} blocks={} items={} recipes={} aot_jars={} cache_hit={}",
                    s.content_mod_count,
                    s.total_blocks,
                    s.total_items,
                    s.total_recipes,
                    s.aot_total_jars,
                    s.asset_cache_hit,
                );
            } else if let Some(ref err) = report.session_error {
                eprintln!("session_warning: {err}");
            }
        }
        return ExitCode::SUCCESS;
    }

    // When invoked as a drop-in `javaw.exe` replacement by CurseForge, Prism,
    // Modrinth, or the vanilla launcher, re-exec ourselves with clean Horizon
    // launch arguments so `horizon_game::main()` never rejects JVM flags.
    if intercepted.was_javaw_invocation && env::var_os(TRANSLATED_GUARD_ENV).is_none() {
        match env::current_exe() {
            Ok(exe) => {
                let status = Command::new(exe)
                    .env(TRANSLATED_GUARD_ENV, "1")
                    .args(&intercepted.translated_horizon_args)
                    .status();
                return match status {
                    Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
                    Err(e) => {
                        eprintln!("mcclient-hyper-game: failed to launch Horizon runtime: {e}");
                        ExitCode::from(1)
                    }
                };
            }
            Err(e) => {
                eprintln!("mcclient-hyper-game: failed to locate current_exe: {e}");
                return ExitCode::from(1);
            }
        }
    }

    let session_cfg = session_config_for(&intercepted);
    horizon_game::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        if let Ok(session) = prepare_modpack_session(&session_cfg) {
            let _ = install_session(session);
        }
        horizon_game::register_builtin_mod(horizon_mmt_host::builtin());
        horizon_game::main();
    });

    ExitCode::SUCCESS
}
