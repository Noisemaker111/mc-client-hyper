//! Feed stock 767 slot updates through the real connection adapter and decode them as Horizon.
use horizon_protocol::{
    PROTOCOL_VERSION, State,
    adapter::{ServerVersion, Session},
    packets::{handshake, play},
};

fn bytes(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let version = ServerVersion::V1_21_1;
    let session = Session::new(version);
    let hello = handshake::Serverbound::Intention(handshake::Intention {
        protocol: PROTOCOL_VERSION,
        host: "localhost".into(),
        port: 25565,
        intent: handshake::LOGIN,
    })
    .encode();
    session.serverbound(&hello)?;
    // Offline login success (UUID, name, properties, strict error handling), finish configuration.
    let mut profile = vec![0u8; 16];
    profile.extend_from_slice(&[1, b'X', 0, 0]);
    session.clientbound(2, profile)?;
    session.clientbound(3, vec![])?;
    assert_eq!(session.reading(), State::Play);
    let ids = version.ids().unwrap().item;
    let path = std::env::args_os().nth(1).ok_or("expected stock vectors")?;
    let mut cases = 0;
    let mut menus = 0;
    for row in std::fs::read_to_string(path)?.lines() {
        let fields = row.split_ascii_whitespace().collect::<Vec<_>>();
        if let ["content", window, index, item, source, moved] = fields.as_slice() {
            let index: usize = index.parse()?;
            let item: i32 = item.parse()?;
            for (state, encoded) in [(127, source), (128, moved)] {
                let (id, body) = session
                    .clientbound(0x13, bytes(encoded))?
                    .ok_or("content dropped")?;
                let play::Clientbound::ContainerSetContent(p) =
                    play::Clientbound::decode(id, &body)?
                else {
                    return Err("wrong full inventory packet".into());
                };
                assert_eq!(
                    (p.container, p.state, p.items.len()),
                    (window.parse()?, state, 46)
                );
                assert!(
                    p.items
                        .iter()
                        .enumerate()
                        .all(|(i, s)| i == index || s.is_none())
                );
                let (stack, empty) = if state == 127 {
                    (&p.items[index], &p.carried)
                } else {
                    (&p.carried, &p.items[index])
                };
                assert!(empty.is_none());
                let stack = stack.as_ref().ok_or("missing full inventory item")?;
                assert_eq!((ids.down(stack.item), stack.count), (Some(item), 1));
            }
            menus += 1;
            continue;
        }
        let ["slot", window, index, item, source, cleared] = fields.as_slice() else {
            continue;
        };
        let window: i32 = window.parse()?;
        let index: i16 = index.parse()?;
        let item: i32 = item.parse()?;
        let mut current = None;
        for (state, encoded) in [(127, source), (128, cleared)] {
            let (id, body) = session
                .clientbound(0x15, bytes(encoded))?
                .ok_or("slot dropped")?;
            let next = match play::Clientbound::decode(id, &body)? {
                play::Clientbound::SetCursorItem(p) if window == -1 => p.item,
                play::Clientbound::SetPlayerInventory(p)
                    if window == -2 && p.slot == i32::from(index) =>
                {
                    p.item
                }
                play::Clientbound::ContainerSetSlot(p)
                    if p.container == window && p.slot == index && p.state == state =>
                {
                    p.item
                }
                _ => return Err(format!("unexpected packet for {row}").into()),
            };
            if state == 127 {
                let stack = next.as_ref().ok_or("lost stack")?;
                assert_eq!(
                    (ids.down(stack.item), stack.count),
                    (Some(item), 1),
                    "{row}"
                );
            } else {
                assert!(current.is_some() && next.is_none(), "{row}");
            }
            current = next;
        }
        cases += 1;
    }
    assert!(cases > 0 && menus > 0);
    println!("{menus} full inventory transfers passed through Horizon");
    println!("{cases} stock slot updates and clears passed through Horizon");
    Ok(())
}
