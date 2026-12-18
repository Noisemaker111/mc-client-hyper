//! Compare state changes and response bytes with NeoForge's actual payload codecs.
use horizon_mmt_net::{CHANNEL_REGISTER_C, CHANNEL_REGISTER_MINECRAFT, ModLoader, ModdedHandshake};
use horizon_protocol::{
    adapter::ServerVersion,
    payload_negotiation::{Flow, Phase},
};

fn main() {
    let rows = std::fs::read_to_string(std::env::args_os().nth(1).unwrap()).unwrap();
    let mut cases = 0;
    for row in rows.lines() {
        let mut fields = row.split(' ');
        assert_eq!(fields.next(), Some("VECTOR"));
        let name = fields.next().unwrap();
        let hex = fields.next().unwrap();
        let input = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let mut h = ModdedHandshake::new(ModLoader::NeoForge121, ServerVersion::V1_21_1);
        h.begin_login().unwrap();
        h.begin_configuration().unwrap();
        if name == "decode" {
            let expected = fields.next().unwrap();
            let before = h.clone();
            match h.configuration_reply(CHANNEL_REGISTER_MINECRAFT, &input) {
                Ok(_) => {
                    let mut ids = h.peer_channels().to_vec();
                    ids.sort();
                    assert_eq!(ids.join(","), expected, "{hex}");
                }
                Err(_) => {
                    assert_eq!(expected, "ERROR", "{hex}");
                    assert_eq!(h, before);
                }
            }
            cases += 1;
            continue;
        }
        let (channel, n) = match name.split_once('-') {
            Some(("common", n)) => (CHANNEL_REGISTER_C, n.parse().unwrap()),
            Some(("minecraft", n)) => (CHANNEL_REGISTER_MINECRAFT, n.parse().unwrap()),
            None if name == "version" => ("c:version", 0),
            _ => panic!("{name}"),
        };
        let mut expected: Vec<String> = (0..n).map(|i| format!("probe:path/{i}")).collect();
        expected.sort();
        for id in &expected {
            h.register_channel(id, Phase::Play, Flow::ToClient, "1", true)
                .unwrap();
        }
        if channel == CHANNEL_REGISTER_C {
            h.register_channel("probe:server", Phase::Play, Flow::ToServer, "1", true)
                .unwrap();
            h.register_channel("probe:mandatory", Phase::Play, Flow::ToClient, "1", false)
                .unwrap();
            h.register_channel(
                "probe:config",
                Phase::Configuration,
                Flow::ToClient,
                "1",
                true,
            )
            .unwrap();
        }
        let reply = h.configuration_reply(channel, &input).unwrap();
        assert_eq!(h.peer_channels(), expected);
        assert_eq!(reply, input, "{name}");
        if channel == CHANNEL_REGISTER_C {
            let before = h.clone();
            assert!(
                h.configuration_reply(channel, &input[..input.len() - 1])
                    .is_err()
            );
            assert_eq!(h, before);
        }
        cases += 1;
    }
    assert_eq!(cases, 23);
    println!("{cases} NeoForge channel vectors matched, truncated lists rejected");
}
