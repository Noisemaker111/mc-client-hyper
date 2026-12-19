use horizon_protocol::{
    State,
    adapter::{ServerVersion, Session},
    buf::{Codec, Reader, Writer},
    ids,
    item::Stack,
    packets::{Empty, configuration, handshake, login, play},
};
const VERSION: ServerVersion = ServerVersion::V1_21_1;

pub fn login(s: &Session) {
    let version = VERSION;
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
}
pub fn play(s: &Session) {
    let version = VERSION;
    let send = |state, id, payload| {
        s.clientbound(version.clientbound_id_down(state, id).unwrap(), payload)
            .unwrap()
    };
    send(
        State::Configuration,
        ids::configuration::clientbound::FINISH_CONFIGURATION,
        Vec::new(),
    );
    s.serverbound(&configuration::Serverbound::FinishConfiguration(Empty).encode())
        .unwrap();
}
pub fn roundtrip(
    s: &Session,
    server: i32,
    local: i32,
    key: &str,
    apply: impl FnOnce(play::ContainerSetSlot) -> Option<Stack>,
) {
    let version = VERSION;
    let send = |state, id, payload| {
        s.clientbound(version.clientbound_id_down(state, id).unwrap(), payload)
            .unwrap()
    };
    let mut w = Writer::new();
    w.u8(0);
    w.varint(300);
    w.i16(36);
    w.varint(3);
    w.varint(server);
    w.varint(0);
    w.varint(0);
    let (id, body) = send(
        State::Play,
        ids::play::clientbound::CONTAINER_SET_SLOT,
        w.data,
    )
    .unwrap();
    let play::Clientbound::ContainerSetSlot(update) = play::Clientbound::decode(id, &body).unwrap()
    else {
        panic!("wrong packet")
    };
    assert_eq!((update.container, update.slot), (0, 36));
    let stack = update.item.as_ref().unwrap();
    assert_eq!((stack.item, stack.count), (local, 3), "{key}");
    let item = apply(update);
    let returned = item.as_ref().expect("inventory did not return the stack");
    assert_eq!((returned.item, returned.count), (local, 3), "{key}");
    let out = s
        .serverbound(
            &play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot { slot: 36, item })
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
        (36, 3, server)
    );
    assert_eq!(r.rest(), &[0, 0]);
}
