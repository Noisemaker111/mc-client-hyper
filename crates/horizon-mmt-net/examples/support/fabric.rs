//! Reads only the packaged provider output and the Java encoder transcript.
#[path = "slots.rs"]
mod slots;
use horizon_mmt_net::{
    CHANNEL_FABRIC_REGISTRY_SYNC as DIRECT, ModLoader, ModdedHandshake, connection::ConnectionHook,
    decode_channel_register, fabric::COMPLETE,
};
use horizon_protocol::{
    State,
    adapter::{ServerVersion, Session, session::register_modded_payload_hook},
    buf::{Reader, Writer},
    ids,
    item::Stack,
    packets::play,
    registry::Builtin,
};
use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

const VERSION: ServerVersion = ServerVersion::V1_21_1;

fn send(s: &Session, channel: &str, data: &[u8]) -> horizon_protocol::Result<Vec<Vec<u8>>> {
    let mut w = Writer::new();
    w.string(channel);
    w.bytes(data);
    s.clientbound(
        VERSION
            .clientbound_id_down(
                State::Configuration,
                ids::configuration::clientbound::CUSTOM_PAYLOAD,
            )
            .unwrap(),
        w.data,
    )?;
    Ok(s.take_outgoing())
}

fn reply<'a>(frames: &'a [Vec<u8>], channel: &str) -> &'a [u8] {
    assert_eq!(frames.len(), 1);
    let mut r = Reader::new(&frames[0]);
    assert_eq!(
        r.varint().unwrap(),
        VERSION
            .serverbound_id(
                State::Configuration,
                ids::configuration::serverbound::CUSTOM_PAYLOAD
            )
            .unwrap()
    );
    assert_eq!(r.string(32767).unwrap(), channel);
    r.rest()
}

pub fn verify(dir: &Path, observe: impl Fn(&Stack, &Builtin, &str)) {
    let providers: BTreeMap<String, Vec<String>> =
        serde_json::from_slice(&fs::read(dir.join("providers.json")).unwrap()).unwrap();

    let root = std::env::temp_dir().join(format!("horizon-fabric-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let report = root.join("registries.json");
    for provider in ["full", "reduced"] {
        // Use the actual provider names but deliberately number them in a
        // different order from the server in this disposable client report.
        let entries = providers[provider]
            .iter()
            .enumerate()
            .map(|(i, key)| (key.clone(), serde_json::json!({"protocol_id":4000+i})))
            .collect::<serde_json::Map<_, _>>();
        fs::write(
            &report,
            serde_json::json!({"minecraft:item":{"entries":entries}}).to_string(),
        )
        .unwrap();
        verify_provider(dir, &root, provider, |_, update, builtin, key| {
            observe(update.item.as_ref().unwrap(), builtin, key);
            update.item
        });
    }
    fs::remove_file(report).unwrap();
    fs::remove_dir(root).unwrap();
}

pub fn verify_provider(
    dir: &Path,
    root: &Path,
    provider: &str,
    mut apply: impl FnMut(i32, play::ContainerSetSlot, &Builtin, &str) -> Option<Stack>,
) {
    let wire = fs::read_to_string(dir.join("sync.tsv")).unwrap();
    let builtin = Builtin::load(&root.join("registries.json")).unwrap();
    let local = builtin.get("minecraft:item").unwrap();
    for base in [7000, 9200] {
        let hook = Arc::new(ConnectionHook::new(
            ModdedHandshake::new(ModLoader::Fabric, VERSION),
            root,
        ));
        register_modded_payload_hook(hook.clone());
        let s = Session::with_resources(VERSION, root);
        slots::login(&s);
        let registered = send(&s, "minecraft:register", COMPLETE.as_bytes()).unwrap();
        assert_eq!(
            decode_channel_register(reply(&registered, "minecraft:register")).unwrap(),
            [DIRECT]
        );
        assert!(
            send(&s, "minecraft:register", COMPLETE.as_bytes())
                .unwrap()
                .is_empty()
        );
        let mut ended = false;
        let mut bytes = 0;
        for line in wire.lines() {
            let mut fields = line.split('\t');
            if fields.next().unwrap().parse::<i32>().unwrap() != base {
                continue;
            }
            assert!(!ended);
            let channel = fields.next().unwrap();
            assert_eq!(channel, DIRECT);
            let hex = fields.next().unwrap();
            let data: Vec<_> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            bytes += data.len();
            let replies = send(&s, channel, &data);
            ended = data.is_empty();
            if ended && provider == "full" {
                assert!(reply(&replies.unwrap(), COMPLETE).is_empty());
            } else {
                if ended {
                    assert!(replies.unwrap_err().to_string().contains("probe:switch"));
                    assert!(s.take_outgoing().is_empty());
                } else {
                    assert!(replies.unwrap().is_empty());
                }
                use horizon_protocol::adapter::session::ModdedPayloadHook;
                assert!(hook.registry_overrides().is_none());
            }
        }
        assert!(ended && bytes > 0);
        if provider == "reduced" {
            assert!(local.id("probe:switch").is_none());
            println!("server {base}: missing provider rejected before play");
            continue;
        }
        slots::play(&s);
        for (server, key) in [(base, "probe:switch"), (base + 1, "probe:other")] {
            slots::roundtrip(&s, server, local.id(key).unwrap(), key, |update| {
                assert_eq!(local.name(update.item.as_ref().unwrap().item), Some(key));
                apply(base, update, &builtin, key)
            });
        }
        println!("server {base}: both items matched slot 36 count 3 and reverse creative writes");
    }
}
