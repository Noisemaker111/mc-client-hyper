//! Tier-1 live helper: run the wire extractor on the
//! three real ATM10 Tier-1 jars and write `.tmp/w1-2-out/wire.json`
//! (`{"entries":[...]}`), ready for
//! `bun tools/hyper/oracle-diff.ts --wire --out .tmp/w1-2-out`.
//!
//! Usage: `cargo run -p horizon-mmt-net --example tier1_wire -- [--mods-dir <dir>] [--out <dir>]`
//! Defaults: the ATM10 instance mods dir on this PC, out `.tmp/w1-2-out`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use horizon_mmt_net::extract_wire_surface;

const TIER1_JARS: [&str; 3] = [
    "elevatorid-neoforge-1.21.1-1.11.4.jar",
    "pipez-neoforge-1.21.1-1.2.31.jar",
    "torchmaster-neoforge-1.21.1-21.1.13.jar",
];

fn arg(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let mods_dir = arg(&args, "--mods-dir").unwrap_or_else(|| {
        std::env::var("HORIZON_MMT_TIER1_MODS").unwrap_or_else(|_| {
            PathBuf::from(
                std::env::var_os("USERPROFILE")
                    .or_else(|| std::env::var_os("HOME"))
                    .unwrap_or_default(),
            )
            .join("curseforge/minecraft/Instances/All the Mods 10 - ATM10/mods")
            .to_string_lossy()
            .into_owned()
        })
    });
    let out_dir = PathBuf::from(arg(&args, "--out").unwrap_or_else(|| ".tmp/w1-2-out".to_string()));
    let mods_dir = Path::new(&mods_dir);

    let mut entries: BTreeSet<String> = BTreeSet::new();
    for jar_name in TIER1_JARS {
        let jar = mods_dir.join(jar_name);
        let surface = extract_wire_surface(&jar)
            .map_err(|e| format!("extract {}: {e}", jar.display()))?;
        eprintln!(
            "{} -> namespace={} loader={:?} classes={} refs={} owners={}",
            jar_name,
            surface.namespace,
            surface.loader,
            surface.classes_scanned,
            surface.references.len(),
            surface.payload_type_owners.len()
        );

        // Class references cannot prove that a handler was registered.
        assert!(surface.classes_scanned > 0);
        entries.extend(surface.wire_entries());
    }

    std::fs::create_dir_all(&out_dir)?;
    let json = serde_json::json!({ "entries": entries.iter().collect::<Vec<_>>() });
    let text = serde_json::to_string_pretty(&json)?;
    std::fs::write(out_dir.join("wire.json"), &text)?;
    println!("wrote {} entries to {}", entries.len(), out_dir.join("wire.json").display());
    Ok(())
}
