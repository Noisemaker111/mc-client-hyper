//! NeoForge RegistrySnapshot wire format. A server sends a complete generation
//! between start and completed. Never publish a partial or stale generation.
use horizon_protocol::buf::{Reader, Writer};
use std::collections::{BTreeMap, BTreeSet};

pub const START: &str = "neoforge:frozen_registry_sync_start";
pub const SNAPSHOT: &str = "neoforge:frozen_registry";
pub const COMPLETE: &str = "neoforge:frozen_registry_sync_completed";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub ids: BTreeMap<i32, String>,
    pub aliases: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrozenSync {
    expected: Option<BTreeSet<String>>,
    pending: BTreeMap<String, Snapshot>,
    active: BTreeMap<String, Snapshot>,
}

fn count(r: &mut Reader<'_>) -> Result<usize, &'static str> {
    let n = r.varint().map_err(|_| "missing count")?;
    usize::try_from(n)
        .ok()
        .filter(|&n| n <= r.remaining())
        .ok_or("invalid count")
}

fn key(r: &mut Reader<'_>) -> Result<String, &'static str> {
    let id = r.string(32767).map_err(|_| "bad resource location")?;
    let (ns, path) = id.split_once(':').ok_or("missing namespace")?;
    let valid =
        |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_');
    if ns.is_empty() || !ns.bytes().all(valid) || !path.bytes().all(|c| valid(c) || c == b'/') {
        return Err("invalid resource location");
    }
    Ok(id)
}

impl Snapshot {
    pub fn decode(bytes: &[u8]) -> Result<(String, Self), &'static str> {
        let mut r = Reader::new(bytes);
        let name = key(&mut r)?;
        let mut snapshot = Self::default();
        let mut names = BTreeSet::new();
        for _ in 0..count(&mut r)? {
            let id = r.varint().map_err(|_| "missing network id")?;
            let entry = key(&mut r)?;
            if id < 0 || !names.insert(entry.clone()) || snapshot.ids.insert(id, entry).is_some() {
                return Err("invalid or duplicate registry entry");
            }
        }
        for _ in 0..count(&mut r)? {
            let alias = key(&mut r)?;
            let target = key(&mut r)?;
            if snapshot.aliases.insert(alias, target).is_some() {
                return Err("duplicate alias");
            }
        }
        if r.remaining() != 0 {
            return Err("trailing snapshot data");
        }
        Ok((name, snapshot))
    }

    pub fn encode(&self, name: &str) -> Vec<u8> {
        let mut out = Writer::new();
        out.string(name);
        out.varint(i32::try_from(self.ids.len()).expect("wire count"));
        for (id, key) in &self.ids {
            out.varint(*id);
            out.string(key);
        }
        out.varint(i32::try_from(self.aliases.len()).expect("wire count"));
        for (from, to) in &self.aliases {
            out.string(from);
            out.string(to);
        }
        out.data
    }
}

impl FrozenSync {
    pub fn active(&self) -> &BTreeMap<String, Snapshot> {
        &self.active
    }

    pub fn receive(&mut self, channel: &str, bytes: &[u8]) -> Result<bool, &'static str> {
        match channel {
            START => {
                let mut r = Reader::new(bytes);
                let mut expected = BTreeSet::new();
                for _ in 0..count(&mut r)? {
                    if !expected.insert(key(&mut r)?) {
                        return Err("duplicate registry");
                    }
                }
                if r.remaining() != 0 {
                    return Err("trailing registry list");
                }
                self.pending.clear();
                self.expected = Some(expected);
            }
            SNAPSHOT => {
                let (name, snapshot) = Snapshot::decode(bytes)?;
                if !self
                    .expected
                    .as_mut()
                    .ok_or("snapshot before start")?
                    .remove(&name)
                {
                    return Err("unannounced or repeated registry");
                }
                self.pending.insert(name, snapshot);
            }
            COMPLETE => {
                if !bytes.is_empty() || !self.expected.as_ref().is_some_and(BTreeSet::is_empty) {
                    return Err("incomplete registry sync");
                }
                self.expected = None;
                self.active = std::mem::take(&mut self.pending);
                return Ok(true);
            }
            _ => return Err("unexpected channel"),
        }
        Ok(false)
    }
}
