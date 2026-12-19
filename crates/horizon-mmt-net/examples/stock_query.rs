use horizon_mmt_net::{ModLoader, ModdedHandshake};
use horizon_protocol::{
    adapter::ServerVersion,
    payload_negotiation::{Flow, Phase},
};
use serde_json::Value;

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn main() {
    let input = std::fs::read(std::env::args_os().nth(1).unwrap()).unwrap();
    let run: Value = serde_json::from_slice(&input).unwrap();
    let layer = horizon_mmt::load_client_layer(None).unwrap();
    let contract = std::fs::read(layer.root.knowledge_dir().join("neoforge-network-1.21.1.json")).unwrap();
    assert_eq!(horizon_mmt::sha256::sha256_hex(&contract),run["digest"]);
    let mut h = ModdedHandshake::new(ModLoader::NeoForge121, ServerVersion::V1_21_1);
    for (key, phase) in [("1", Phase::Play), ("4", Phase::Configuration)] {
        for entry in run["channels"][key].as_array().unwrap() {
            let flow = match entry["flow"].as_u64() {
                None => Flow::Bidirectional,
                Some(1) => Flow::ToClient,
                Some(0) => Flow::ToServer,
                _ => panic!("invalid flow"),
            };
            h.register_channel(
                entry["id"].as_str().unwrap(),
                phase,
                flow,
                entry["version"].as_str().unwrap(),
                entry["optional"].as_bool().unwrap(),
            )
            .unwrap();
        }
    }
    let mut live = ModdedHandshake::new(ModLoader::NeoForge121, ServerVersion::V1_21_1);
    live.install_neoforge_configuration().unwrap();
    assert_eq!(live.channels().count(), 9);
    for channel in live.channels() {
        assert!(h.channels().any(|c| c == channel) || run["outcome"] != "spawn");
    }
    if run["outcome"] == "spawn" {
        use horizon_mmt_net::tasks::reply;
        let mut checked = 0;
        for packet in run["packets"].as_array().unwrap() {
            let id = packet["channel"].as_str().unwrap();
            let body = bytes(packet["hex"].as_str().unwrap());
            let expected = match id {
                "neoforge:network" => "minecraft:register",
                "neoforge:known_registry_data_maps" => "neoforge:known_registry_data_maps_reply",
                "neoforge:extensible_enum_data" => "neoforge:extensible_enum_ack",
                "neoforge:feature_flags" => "neoforge:feature_flags_ack",
                _ => continue,
            };
            let (out, data) = reply(&h,id,&body).unwrap();
            assert_eq!(out,expected);
            if id == "neoforge:network" {
                assert!(reply(&live,id,&body).is_none());
            } else {
                assert_eq!(reply(&live,id,&body),Some((out,data)));
            }
            assert!(reply(&h,id,&body[..body.len()-1]).is_none());
            let mut corrupt = body;
            *corrupt.last_mut().unwrap() = 1;
            assert!(reply(&h,id,&corrupt).is_none());
            checked+=1;
        }
        assert_eq!(checked,4);
    }
    h.begin_login().unwrap();
    h.begin_configuration().unwrap();
    let trigger = run["packets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["channel"] == "neoforge:register")
        .unwrap();
    let reply = h
        .configuration_reply(
            "neoforge:register",
            &bytes(trigger["hex"].as_str().unwrap()),
        )
        .unwrap();
    let expected = bytes(run["query"].as_str().unwrap());
    assert_eq!(reply.len(), expected.len());
    assert_eq!(reply, expected);
    if run["outcome"] == "spawn" {
        use horizon_mmt_net::frozen::{COMPLETE, FrozenSync, SNAPSHOT, START, Snapshot};
        let mut sync = FrozenSync::default();
        let mut completed = false;
        for packet in run["packets"].as_array().unwrap() {
            let channel = packet["channel"].as_str().unwrap();
            if !matches!(channel, START | SNAPSHOT | COMPLETE) {
                continue;
            }
            let body = bytes(packet["hex"].as_str().unwrap());
            if channel == SNAPSHOT {
                assert!(sync.receive(COMPLETE, &[]).is_err());
                assert!(sync.receive(channel, &body[..body.len() - 1]).is_err());
                assert!(sync.active().is_empty());
                let (key, value) = Snapshot::decode(&body).unwrap();
                assert_eq!(Snapshot::decode(&value.encode(&key)).unwrap(), (key, value));
            }
            completed = sync.receive(channel, &body).unwrap();
            if channel == SNAPSHOT {
                assert!(sync.receive(channel, &body).is_err());
            }
        }
        assert!(completed);
        let active = sync.active();
        if let Some(stock) = run.get("oracle") {
            assert_eq!(stock.as_object().unwrap().len(),active.len());
            for (key,snapshot) in active {
                let rows = stock[key]["ids"].as_array().unwrap();
                assert_eq!(rows.len(), snapshot.ids.len());
                for (row,(id,name)) in rows.iter().zip(&snapshot.ids) {
                    assert_eq!(row["id"],*id);
                    assert_eq!(row["name"],*name);
                }
                assert_eq!(stock[key]["aliases"],serde_json::json!(snapshot.aliases));
            }
        }
        packet_probe(&run, &active["minecraft:item"]);
        assert_eq!(active["minecraft:block"].ids[&13], "minecraft:oak_planks");
        assert_eq!(active["minecraft:item"].ids[&36], "minecraft:oak_planks");
        println!(
            "{} registries, {} network ids, {} aliases",
            active.len(),
            active.values().map(|s| s.ids.len()).sum::<usize>(),
            active.values().map(|s| s.aliases.len()).sum::<usize>()
        );
    }
    println!(
        "{} query bytes match stock session {}",
        reply.len(),
        run["outcome"]
    );
}

// Route the actual stock snapshots through the connection hook, then require
// stock -> pinned inventory -> stock creative write for every non-vanilla item.
fn packet_probe(run: &Value, items: &horizon_mmt_net::frozen::Snapshot) {
    use horizon_mmt_net::connection::ConnectionHook;
    use horizon_protocol::{
        State,
        adapter::{Session, session::register_modded_payload_hook},
        buf::{Codec, Reader, Writer},
        ids,
        packets::{Empty, configuration, handshake, login, play},
    };
    let version = ServerVersion::V1_21_1;
    let entries: Vec<_> = items
        .ids
        .iter()
        .filter(|(_, k)| !k.starts_with("minecraft:"))
        .collect();
    if entries.is_empty() {
        return;
    }
    let root = std::env::temp_dir().join(format!("mchyper-wire-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let report = root.join("registries.json");
    let registry = entries
        .iter()
        .enumerate()
        .map(|(i, (_, key))| ((*key).clone(), serde_json::json!({"protocol_id":5000-i})))
        .collect::<serde_json::Map<_, _>>();
    std::fs::write(
        &report,
        serde_json::json!({"minecraft:item":{"entries":registry}}).to_string(),
    )
    .unwrap();
    let hook = ConnectionHook::new(ModdedHandshake::new(ModLoader::NeoForge121, version), &root);
    register_modded_payload_hook(std::sync::Arc::new(hook));
    let s = Session::new(version);
    let send = |state, id, payload| {
        s.clientbound(version.clientbound_id_down(state, id).unwrap(), payload)
            .unwrap()
    };
    s.serverbound(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: version.protocol(),
            host: "localhost".into(),
            port: 25565,
            intent: handshake::LOGIN,
        })
        .encode(),
    )
    .unwrap();
    let mut success = Writer::new();
    login::GameProfile::write(
        &login::GameProfile {
            uuid: 1,
            name: "Probe".into(),
            properties: Vec::new(),
        },
        &mut success,
    );
    success.bool(false);
    send(
        State::Login,
        ids::login::clientbound::LOGIN_FINISHED,
        success.data,
    );
    s.serverbound(&login::Serverbound::LoginAcknowledged(Empty).encode())
        .unwrap();
    for packet in run["packets"].as_array().unwrap() {
        let channel = packet["channel"].as_str().unwrap();
        if !channel.starts_with("neoforge:frozen_registry") {
            continue;
        }
        let mut w = Writer::new();
        w.string(channel);
        w.bytes(&bytes(packet["hex"].as_str().unwrap()));
        send(
            State::Configuration,
            ids::configuration::clientbound::CUSTOM_PAYLOAD,
            w.data,
        );
    }
    let replies = s.take_outgoing();
    assert_eq!(replies.len(), 1);
    let mut ack = Reader::new(&replies[0]);
    ack.varint().unwrap();
    assert_eq!(
        ack.string(32767).unwrap(),
        horizon_mmt_net::frozen::COMPLETE
    );
    assert_eq!(ack.remaining(), 0);
    send(
        State::Configuration,
        ids::configuration::clientbound::FINISH_CONFIGURATION,
        Vec::new(),
    );
    s.serverbound(&configuration::Serverbound::FinishConfiguration(Empty).encode())
        .unwrap();
    for (i, (server, key)) in entries.iter().enumerate() {
        let mut w = Writer::new();
        w.u8(0);
        w.varint(300);
        w.i16(36);
        w.varint(3);
        w.varint(**server);
        w.varint(0);
        w.varint(0);
        let (id, body) = send(
            State::Play,
            ids::play::clientbound::CONTAINER_SET_SLOT,
            w.data,
        )
        .unwrap();
        let play::Clientbound::ContainerSetSlot(update) =
            play::Clientbound::decode(id, &body).unwrap()
        else {
            panic!("wrong packet")
        };
        let stack = update.item.as_ref().unwrap();
        assert_eq!((stack.item, stack.count), (5000 - i as i32, 3), "{key}");
        let out = s
            .serverbound(
                &play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                    slot: 36,
                    item: update.item,
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(
            r.varint().unwrap(),
            version
                .serverbound_id(State::Play, ids::play::serverbound::SET_CREATIVE_MODE_SLOT)
                .unwrap()
        );
        assert_eq!(
            (r.i16().unwrap(), r.varint().unwrap(), r.varint().unwrap()),
            (36, 3, **server)
        );
        assert_eq!(r.rest(), &[0, 0]);
    }
    std::fs::remove_file(report).unwrap();
    std::fs::remove_dir(root).unwrap();
    println!(
        "{} remapped slot and creative writes matched",
        entries.len()
    );
}
