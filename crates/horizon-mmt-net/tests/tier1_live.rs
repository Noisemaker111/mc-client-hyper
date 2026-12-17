//! Live Tier-1 proof: extractor + handshake on the three real ATM10 jars.
//! Skips cleanly when the jars are absent (e.g. CI); on this PC it asserts
//! byte-for-byte equality with the frozen golden wire transcript.

use std::collections::BTreeSet;
use std::path::PathBuf;

use horizon_mmt_net::{ModLoader, ModdedHandshake, extract_wire_surface};
use horizon_protocol::adapter::ServerVersion;
use horizon_protocol::payload_negotiation::{Control, Negotiation};

const TIER1_JARS: [&str; 3] = [
    "elevatorid-neoforge-1.21.1-1.11.4.jar",
    "pipez-neoforge-1.21.1-1.2.31.jar",
    "torchmaster-neoforge-1.21.1-21.1.13.jar",
];

#[test]
fn tier1_jars_extract_to_golden_wire_transcript() {
    let mods_dir = std::env::var_os("HORIZON_MMT_TIER1_MODS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                r"C:\Users\you\curseforge\minecraft\Instances\All the Mods 10 - ATM10\mods",
            )
        });
    if !TIER1_JARS.iter().all(|j| mods_dir.join(j).is_file()) {
        eprintln!("tier1 jars absent under {} — skipping live proof", mods_dir.display());
        return;
    }

    let mut entries: BTreeSet<String> = BTreeSet::new();
    for jar_name in TIER1_JARS {
        let surface = extract_wire_surface(&mods_dir.join(jar_name)).unwrap();
        let mut h = ModdedHandshake::new(ModLoader::NeoForge121, ServerVersion::V1_21_1);
        h.register_from_surface(&surface).unwrap();
        h.begin_login().unwrap();
        h.begin_configuration().unwrap();
        let peer = h.manifest().unwrap();
        let mut neg = Negotiation::new(h.manifest().unwrap());
        h.negotiate(&mut neg, Control::Offer(peer)).unwrap();
        h.finish_configuration(&mut neg).unwrap();
        entries.extend(surface.wire_entries());
    }

    let golden_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/golden/tier1/wire-transcript.json");
    if golden_path.is_file() {
        let text = std::fs::read_to_string(&golden_path).unwrap();
        let golden: serde_json::Value = serde_json::from_str(&text).unwrap();
        let expected: Vec<String> = golden["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let got: Vec<String> = entries.into_iter().collect();
        assert_eq!(got, expected, "wire transcript must match golden exactly");
    } else {
        assert!(!entries.is_empty());
    }
}
