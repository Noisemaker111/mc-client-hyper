use horizon_mmt_net::{ModLoader, ModdedHandshake, connection::ConnectionHook};
use horizon_protocol::adapter::{ServerVersion, session::ModdedPayloadHook};
use std::path::Path;
fn main() {
    let version = ServerVersion::V1_21_1;
    let mut h = ModdedHandshake::new(ModLoader::NeoForge121, version);
    h.install_neoforge_configuration().unwrap();
    let hook = ConnectionHook::new(h, Path::new(""));
    let mut args = std::env::args_os().skip(1);
    let file = args.next().unwrap();
    if file == "--stdio" {
        use std::io::{BufRead, Write};
        for line in std::io::stdin().lock().lines() {
            let (id, bytes): (String, Vec<u8>) = serde_json::from_str(&line.unwrap()).unwrap();
            let reply = hook.on_config_custom_payload(version, &id, &bytes);
            println!("{}", serde_json::to_string(&reply).unwrap());
            std::io::stdout().flush().unwrap();
        }
        return;
    }
    let Some(capture) = args.next() else {
        let (_, offer) = hook
            .on_config_custom_payload(version, "neoforge:register", &[0])
            .unwrap();
        std::fs::write(file, offer).unwrap();
        return;
    };
    let offer = std::fs::read(file).unwrap();
    let run: serde_json::Value = serde_json::from_slice(&std::fs::read(capture).unwrap()).unwrap();
    assert_eq!(run["outcome"], "spawn");
    let mut replies = Vec::new();
    for p in run["packets"].as_array().unwrap() {
        let id = p["channel"].as_str().unwrap();
        let hex = p["hex"].as_str().unwrap();
        let body: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        if let Some((channel, data)) = hook.on_config_custom_payload(version, id, &body) {
            match channel.as_str() {
                "neoforge:register" => assert_eq!(data, offer),
                "minecraft:register" => assert_eq!(data.iter().filter(|&&b| b == 0).count(), 16),
                "neoforge:known_registry_data_maps_reply" => assert_eq!(data, [0]),
                _ => assert!(data.is_empty()),
            }
            replies.push(channel);
        }
    }
    assert_eq!(
        replies,
        [
            "neoforge:register",
            "minecraft:register",
            "neoforge:frozen_registry_sync_completed",
            "neoforge:known_registry_data_maps_reply",
            "neoforge:extensible_enum_ack",
            "neoforge:feature_flags_ack"
        ]
    );
    assert!(hook.registry_overrides().is_some());
    println!("Horizon connection replayed {replies:?}");
}
