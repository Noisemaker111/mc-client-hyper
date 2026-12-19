//! Integrated drop-in `mcclient-hyper-game` binary: Horizon's game with
//! MC Client Hyper's built-in MMT mod registered.
//!
//! Launchers hand this executable a `javaw.exe`-style argv. That argv is
//! intercepted read-only: the pack is resolved, the managed cache root is
//! placed strictly outside `game_dir` (`$HORIZON_HYPER_CACHE` or the OS
//! local app cache), and the MMT session is prepared into that cache
//! without ever writing inside the player's pack.
//!
//! `--inspect-launch [--json]` prints the resolved pack plus the
//! translated Horizon launch args and exits without opening a window.
//! Default execution registers the built-in MMT mod and runs the game.
//! Set `HORIZON_HYPER_COMPILE_AOT=1` to also run the cached Cranelift AOT
//! compilation pass before the window opens.

#![forbid(unsafe_code)]

mod launcher;

use std::path::PathBuf;

/// The game identity marker for launcher imports, retained by `main`.
static GAME_IDENTITY: [u8; horizon_game::GAME_IDENTITY.len()] = horizon_game::GAME_IDENTITY;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let inspection = horizon_mmt_host::launch::inspect_launch(&args, &cwd);

    if args.iter().any(|a| a == "--inspect-launch") {
        print_inspection(&inspection, args.iter().any(|a| a == "--json"));
        return;
    }

    if horizon_mmt_host::launch::looks_like_launcher_invocation(&args) {
        match launcher::run(&inspection, &args) {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                eprintln!("mcclient-hyper: launcher handoff failed: {error}");
                std::process::exit(2);
            }
        }
    }

    // Never open a modded world after a failed pack preparation.
    let inst = &inspection.instance;
    horizon_game::set_derived_cache(cwd.join(&inspection.cache_root).join("engine"));
    match horizon_mmt_host::prepare_and_install_session(
        &inst.game_dir,
        &inspection.cache_root,
        &inst.inferred_mc_version,
        &inst.inferred_loader,
    ) {
        Ok(summary) => {
            eprintln!(
                "mcclient-hyper: [{}] {} {} | bake {} | jars {} | cache {}",
                inst.launcher_source,
                inst.inferred_loader,
                inst.inferred_mc_version,
                if summary.bake_cache_hit {
                    "warm hit"
                } else {
                    "cold bake"
                },
                summary.content_jars,
                inspection.cache_root.display(),
            );
            eprintln!(
                "mcclient-hyper: resolved {} payload types, {} play declarations, {} registered channels",
                summary.payload_types_resolved, summary.play_declarations, summary.wire_channels_registered
            );
            if std::env::var("HORIZON_HYPER_COMPILE_AOT").as_deref() == Ok("1") {
                match horizon_mmt_host::compile_installed_aot(256) {
                    Ok(outcome) => eprintln!(
                        "mcclient-hyper: AOT compiled {} jar(s), {} failure(s)",
                        outcome.receipts.len(),
                        outcome.failures.len(),
                    ),
                    Err(e) => eprintln!("mcclient-hyper: AOT compile skipped: {e}"),
                }
            }
        }
        Err(e) => {
            if inst.game_dir.join("mods").is_dir() {
                eprintln!("mcclient-hyper: pack preparation failed before launch: {e}");
                std::process::exit(2);
            }
            eprintln!("mcclient-hyper: MMT session preparation skipped: {e}");
        }
    }

    horizon_game::run_main(|| {
        std::hint::black_box(&GAME_IDENTITY);
        horizon_mmt_host::install_engine_seams();
        horizon_game::register_builtin_mod(horizon_mmt_host::builtin());
        horizon_game::main();
    });
}

fn print_inspection(inspection: &horizon_mmt_host::launch::LaunchInspection, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(inspection).expect("serialize launch inspection")
        );
        return;
    }
    let inst = &inspection.instance;
    println!("mcclient-hyper launch inspection (no window opened)");
    println!("  launcher:     {}", inst.launcher_source);
    println!("  game_dir:     {}", inst.game_dir.display());
    if let Some(assets) = &inst.assets_dir {
        println!("  assets_dir:   {}", assets.display());
    }
    println!(
        "  mc_version:   {} (raw: {})",
        inst.inferred_mc_version,
        inst.raw_version.as_deref().unwrap_or("-")
    );
    println!("  loader:       {}", inst.inferred_loader);
    println!(
        "  username:     {}",
        inst.username.as_deref().unwrap_or("-")
    );
    println!(
        "  access_token: {}",
        if inst.has_auth_token {
            "present (redacted)"
        } else {
            "absent"
        }
    );
    println!("  ignored_jvm_flags: {}", inst.ignored_jvm_flags);
    println!("  hyper_cache:  {}", inspection.cache_root.display());
    println!("  horizon_args: {}", inspection.horizon_args.join(" "));
}
