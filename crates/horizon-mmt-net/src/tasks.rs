use crate::{ModdedHandshake, encode_channel_register};
use horizon_protocol::{
    buf::Reader,
    payload_negotiation::{Flow, Phase},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct Entry {
    id: String,
    version: String,
    flow: Option<i32>,
    optional: bool,
}
#[derive(Deserialize)]
struct Contract {
    minecraft: String,
    protocol: i32,
    loader: String,
    builtin: Vec<String>,
    channels: BTreeMap<i32, Vec<Entry>>,
}

impl ModdedHandshake {
    pub fn install_neoforge_configuration(&mut self) -> Result<(), String> {
        let layer = horizon_mmt::load_client_layer(None).map_err(|e| e.to_string())?;
        self.install_neoforge_from(&layer.root)
    }

    pub fn install_neoforge_from(&mut self, root: &horizon_mmt::MmtRoot) -> Result<(), String> {
        let path = root.knowledge_dir().join("neoforge-network-1.21.1.json");
        let data = std::fs::read(&path).map_err(|e| format!("MMT contract {}: {e}", path.display()))?;
        let mut contract: Contract = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        if contract.minecraft != "1.21.1"
            || contract.protocol != 767
            || contract.loader != "neoforge"
        {
            return Err("incompatible MMT network contract".into());
        }
        for entry in contract
            .channels
            .remove(&4)
            .ok_or("no configuration channels")?
        {
            match entry.id.as_str() {
                crate::frozen::START
                | crate::frozen::COMPLETE
                | crate::frozen::SNAPSHOT
                | "neoforge:known_registry_data_maps"
                | "neoforge:known_registry_data_maps_reply"
                | "neoforge:extensible_enum_data"
                | "neoforge:extensible_enum_ack"
                | "neoforge:feature_flags"
                | "neoforge:feature_flags_ack" => (),
                _ if entry.optional => continue,
                _ => return Err(format!("unsupported required channel {}", entry.id)),
            }
            let flow = match entry.flow {
                None => Flow::Bidirectional,
                Some(1) => Flow::ToClient,
                Some(0) => Flow::ToServer,
                _ => return Err("invalid channel direction".into()),
            };
            self.register_channel(
                &entry.id,
                Phase::Configuration,
                flow,
                &entry.version,
                entry.optional,
            )
            .map_err(|e| e.to_string())?;
        }
        self.builtin = contract.builtin;
        Ok(())
    }
}

fn count(r: &mut Reader<'_>) -> Option<usize> {
    let n = usize::try_from(r.varint().ok()?).ok()?;
    (n <= r.remaining()).then_some(n)
}

pub fn reply(h: &ModdedHandshake, channel: &str, bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut r = Reader::new(bytes);
    let (id, data) = match channel {
        "neoforge:network" => {
            let mut ids = h.builtin.clone();
            let mut seen = BTreeSet::new();
            let mut phases = BTreeSet::new();
            for _ in 0..count(&mut r)? {
                let phase = match r.varint().ok()? {
                    1 => Phase::Play,
                    4 => Phase::Configuration,
                    _ => return None,
                };
                if !phases.insert(phase) {
                    return None;
                }
                for _ in 0..count(&mut r)? {
                    let key = r.string(32767).ok()?;
                    let name = r.string(32767).ok()?;
                    let version = r.string(32767).ok()?;
                    if key != name
                        || !seen.insert((phase, name.clone()))
                        || !h
                            .channels()
                            .any(|c| c.phase == phase && c.channel == name && c.version == version)
                    {
                        return None;
                    }
                    if phase == Phase::Configuration {
                        ids.push(name)
                    }
                }
            }
            if h.channels()
                .any(|c| !c.optional && !seen.contains(&(c.phase, c.channel.clone())))
            {
                return None;
            }
            ("minecraft:register", encode_channel_register(&ids))
        }
        "neoforge:known_registry_data_maps" => {
            for _ in 0..count(&mut r)? {
                r.string(32767).ok()?;
                for _ in 0..count(&mut r)? {
                    r.string(32767).ok()?;
                    if r.u8().ok()? != 0 {
                        return None;
                    }
                }
            }
            // No data-map codecs installed. Only optional maps can be omitted.
            ("neoforge:known_registry_data_maps_reply", vec![0])
        }
        "neoforge:extensible_enum_data" => {
            for _ in 0..count(&mut r)? {
                if r.string(32767).ok()?.is_empty()
                    || !matches!(
                        r.string(32).ok()?.as_str(),
                        "CLIENTBOUND" | "SERVERBOUND" | "BIDIRECTIONAL"
                    )
                    || r.u8().ok()? != 0
                {
                    return None;
                }
            }
            ("neoforge:extensible_enum_ack", vec![])
        }
        "neoforge:feature_flags" if bytes == [0] => {
            return Some(("neoforge:feature_flags_ack".into(), vec![]));
        }
        _ => return None,
    };
    (r.remaining() == 0).then(|| (id.into(), data))
}
