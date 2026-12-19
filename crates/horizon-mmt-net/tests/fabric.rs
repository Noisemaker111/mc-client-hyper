#[path = "../examples/support/slots.rs"]
mod slots;
use horizon_mmt_net::{
    CHANNEL_FABRIC_REGISTRY_SYNC as DIRECT, ModLoader, ModdedHandshake, connection::ConnectionHook,
    fabric::COMPLETE,
};
use horizon_protocol::adapter::{
    ServerVersion, Session,
    session::{ModdedPayloadHook, register_modded_payload_hook},
};
use std::{fs, sync::Arc};

#[test]
fn fragmented_transfer_rejects_partial_replacement_and_recovers() {
    const VERSION: ServerVersion = ServerVersion::V1_21_1;
    let root = std::env::temp_dir().join(format!("fabric-sync-test-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let report = root.join("registries.json");
    fs::write(
        &report,
        r#"{"minecraft:item":{"entries":{"a:x":{"protocol_id":4101},"a:y":{"protocol_id":4100}}}}"#,
    )
    .unwrap();
    // Two runs at 7000 and 7004. Split inside the first delta varint.
    let valid = b"\x01\0\x01\x04item\x01\x01a\x02\xd8\x36\x01\x01x\x04\x01\x01y";
    let mut duplicate_id = *valid;
    duplicate_id[17] = 0;
    let mut duplicate_key = *valid;
    *duplicate_key.last_mut().unwrap() = b'x';
    let mut unsupported = *valid;
    unsupported[4..8].copy_from_slice(b"test");
    let connect = || {
        let hook = Arc::new(ConnectionHook::new(
            ModdedHandshake::new(ModLoader::Fabric, VERSION),
            &root,
        ));
        register_modded_payload_hook(hook.clone());
        let s = Session::with_resources(VERSION, &root);
        slots::login(&s);
        (s, hook)
    };
    for bad in [
        &valid[..valid.len() - 1],
        &duplicate_id,
        &duplicate_key,
        &unsupported,
    ] {
        let (s, hook) = connect();
        let receive = |bytes: &[u8]| hook.on_config_custom_payload(VERSION, DIRECT, bytes);
        assert!(receive(valid).is_none());
        assert_eq!(receive(&[]), Some((COMPLETE.to_string(), vec![])));
        assert!(hook.registry_overrides().is_some());
        assert!(receive(bad).is_none());
        assert!(hook.registry_overrides().is_none());
        let finish = || {
            s.clientbound(
                VERSION
                    .clientbound_id_down(
                        horizon_protocol::State::Configuration,
                        horizon_protocol::ids::configuration::clientbound::FINISH_CONFIGURATION,
                    )
                    .unwrap(),
                vec![],
            )
        };
        assert!(finish().unwrap_err().to_string().contains("Incomplete"));
        assert_eq!(s.reading(), horizon_protocol::State::Configuration);
        assert!(receive(&[]).is_none());
        assert!(hook.registry_overrides().is_none());
        assert!(
            finish()
                .unwrap_err()
                .to_string()
                .contains("Invalid or unsupported")
        );
    }
    let (s, hook) = connect();
    let receive = |bytes: &[u8]| hook.on_config_custom_payload(VERSION, DIRECT, bytes);
    for part in valid.chunks(13) {
        assert!(receive(part).is_none());
        assert!(hook.registry_overrides().is_none());
    }
    assert_eq!(receive(&[]), Some((COMPLETE.to_string(), vec![])));
    slots::play(&s);
    slots::roundtrip(&s, 7000, 4101, "a:x", |update| update.item);
    slots::roundtrip(&s, 7004, 4100, "a:y", |update| update.item);
    fs::remove_file(report).unwrap();
    fs::remove_dir(root).unwrap();
}
