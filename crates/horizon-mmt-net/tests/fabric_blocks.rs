#[path = "../examples/support/slots.rs"]
mod slots;
use horizon_mmt_net::{
    CHANNEL_FABRIC_REGISTRY_SYNC as DIRECT, ModLoader, ModdedHandshake, connection::ConnectionHook,
    fabric::COMPLETE,
};
use horizon_protocol::{
    State,
    adapter::{
        ServerVersion, Session,
        session::{ModdedPayloadHook, register_modded_payload_hook},
    },
    buf::Writer,
    ids::play::clientbound as cb,
    packets::play::Clientbound,
};
use std::{fs, sync::Arc};

#[test]
fn single_state_blocks_follow_server_order_in_updates_and_reloaded_chunks() {
    const VERSION: ServerVersion = ServerVersion::V1_21_1;
    let root = std::env::temp_dir().join(format!("fabric-blocks-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let report = root.join("registries.json");
    fs::write(
        &report,
        r#"{"minecraft:item":{"entries":{"a:x":{"protocol_id":4100}}},
        "minecraft:block":{"entries":{"a:x":{"protocol_id":1287},"a:y":{"protocol_id":1286}}}}"#,
    )
    .unwrap();
    let facts = root.join("facts.json");
    let mut states = r#"["minecraft:air",true,false,"",{}],"#.repeat(35723);
    states.push_str(r#"["a:y",false,false,"",{}],["a:x",false,false,"",{}]"#);
    let write = |states: &str| {
        fs::write(
            &facts,
            format!(r#"{{"defaults":{{"a:x":35724,"a:y":35723}},"states":[{states}]}}"#),
        )
        .unwrap()
    };
    write(&states);
    let connect = |names: [&str; 2]| {
        let hook = Arc::new(ConnectionHook::new(
            ModdedHandshake::new(ModLoader::Fabric, VERSION),
            &root,
        ));
        register_modded_payload_hook(hook.clone());
        let session = Session::with_resources(VERSION, &root);
        slots::login(&session);
        let mut data = Writer::new();
        data.bytes(b"\x01\0\x02\x04item\x01\x01a\x01");
        data.varint(7000);
        data.bytes(b"\x01\x01x\x05block\x01\x01a\x01");
        data.varint(1060);
        data.varint(2);
        for name in names {
            data.string(name);
        }
        assert!(
            hook.on_config_custom_payload(VERSION, DIRECT, &data.data)
                .is_none()
        );
        let reply = hook.on_config_custom_payload(VERSION, DIRECT, &[]);
        (session, hook, reply)
    };
    for (names, first, second) in [(["x", "y"], 35724, 35723), (["y", "x"], 35723, 35724)] {
        let (session, _, reply) = connect(names);
        assert_eq!(reply, Some((COMPLETE.into(), vec![])));
        slots::play(&session);
        slots::roundtrip(&session, 7000, 4100, "a:x", |update| update.item);
        let send = |id, w: Writer| {
            let wire = VERSION.clientbound_id_down(State::Play, id).unwrap();
            let (id, bytes) = session.clientbound(wire, w.data).unwrap().unwrap();
            Clientbound::decode(id, &bytes).unwrap()
        };
        let mut update = Writer::new();
        update.i64(91);
        update.varint(26684);
        let Clientbound::BlockUpdate(change) = send(cb::BLOCK_UPDATE, update) else {
            panic!("block update")
        };
        assert_eq!((change.pos, change.state), ([0, 91, 0], first));

        let mut sections = Writer::new();
        for state in [26684, 26685, 1] {
            sections.i16(4096);
            sections.u8(0);
            sections.varint(state);
            sections.bytes(&[0, 0, 7, 0]);
        }
        let mut chunk = Writer::new();
        chunk.i32(2);
        chunk.i32(-3);
        chunk.bytes(&[10, 0]); // empty network NBT compound
        chunk.byte_array(&sections.data);
        chunk.bytes(&[0; 7]);
        let Clientbound::LevelChunkWithLight(reload) = send(cb::LEVEL_CHUNK_WITH_LIGHT, chunk)
        else {
            panic!("chunk")
        };
        assert_eq!((reload.x, reload.z), (2, -3));
        let decoded = reload.chunk.sections(3, 16, 6).unwrap();
        assert_eq!(
            decoded.iter().map(|s| s.states.get(42)).collect::<Vec<_>>(),
            [first, second, 1]
        );
    }
    // The valid item must not leak through either failed block generation.
    for names in [["x", "missing"], ["x", "y"]] {
        if names[1] == "y" {
            states.push_str(r#",["a:y",false,false,"",{}]"#);
            write(&states);
        }
        let (_, hook, reply) = connect(names);
        assert!(reply.is_none());
        assert!(hook.registry_overrides().is_none());
        assert!(hook.validate_configuration(true).is_err());
    }
    fs::remove_file(facts).unwrap();
    fs::remove_file(report).unwrap();
    fs::remove_dir(root).unwrap();
}
