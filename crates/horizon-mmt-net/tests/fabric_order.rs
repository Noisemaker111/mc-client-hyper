//! A configuration peer waits for the channel offer before accepting pong,
//! then waits for completion without sending any further messages.
use horizon_mmt_net::{ModLoader, ModdedHandshake, connection::ConnectionHook};
use horizon_protocol::{
    adapter::{ServerVersion, session::register_modded_payload_hook},
    connection::{Connection, Pipe},
    ids,
    packets::{Empty, configuration, handshake, login},
};
use std::{path::Path, sync::Arc};

#[test]
fn split_reader_orders_registration_before_pong() {
    let version = ServerVersion::V1_21_1;
    register_modded_payload_hook(Arc::new(ConnectionHook::new(
        ModdedHandshake::new(ModLoader::Fabric, version),
        Path::new(""),
    )));
    let (a, b) = Pipe::pair();
    let mut client = Connection::local(a);
    let mut server = Connection::local(b);
    client.adapt(version);
    client
        .send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: version.protocol(),
                host: "localhost".into(),
                port: 25565,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
    assert_eq!(server.recv().unwrap().0, 0);
    let mut success = vec![2];
    success.extend_from_slice(&1u128.to_be_bytes());
    success.extend_from_slice(b"\x05Probe\0\0");
    server.send(&success).unwrap();
    assert_eq!(
        client.recv().unwrap().0,
        ids::login::clientbound::LOGIN_FINISHED
    );
    client
        .send(&login::Serverbound::LoginAcknowledged(Empty).encode())
        .unwrap();
    assert_eq!(server.recv().unwrap().0, 3);
    let (mut reader, mut writer) = client.split();
    let register = b"\x01\x12minecraft:registerfabric:registry/sync/complete";
    let ping = b"\x05\x00\xfa\xb7\x1c";
    server.send(register).unwrap();
    server.send(ping).unwrap();
    let receive = |reader: &mut horizon_protocol::connection::ConnReader,
                   writer: &mut horizon_protocol::connection::ConnWriter| {
        reader.recv_with_replies(|body| writer.send_contents(&writer.contents(&body)?))
    };
    let (id, data) = receive(&mut reader, &mut writer).unwrap();
    assert_eq!(id, ids::configuration::clientbound::PING);
    assert_eq!(data, ping[1..]);
    writer
        .send(&configuration::Serverbound::Pong(configuration::Ping { id: 16430876 }).encode())
        .unwrap();
    assert_eq!(
        server.recv().unwrap(),
        (
            2,
            b"\x12minecraft:registerfabric:registry/sync/direct".to_vec()
        )
    );
    assert_eq!(server.recv().unwrap(), (5, ping[1..].to_vec()));
    // A data frame, terminator and another ping. No subsequent outbound
    // application packet can flush a forgotten acknowledgement.
    let direct = b"\x01\x1bfabric:registry/sync/direct";
    server
        .send(
            &[
                direct.as_slice(),
                b"\x01\0\x01\x04item\x01\0\x01\0\x01\x03air",
            ]
            .concat(),
        )
        .unwrap();
    server.send(direct).unwrap();
    server.send(ping).unwrap();
    let mut ack = Vec::new();
    // Non-final fragments may also reach the generic payload handler.
    loop {
        let (id, _) = reader
            .recv_with_replies(|body| {
                ack.push(body);
                Ok(())
            })
            .unwrap();
        if id == ids::configuration::clientbound::PING {
            break;
        }
        assert_eq!(id, ids::configuration::clientbound::CUSTOM_PAYLOAD);
    }
    assert_eq!(ack, [b"\x02\x1dfabric:registry/sync/complete".to_vec()]);
}
