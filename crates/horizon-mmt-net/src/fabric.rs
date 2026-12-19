//! Fabric API 1.21.1 DirectRegistryPacketHandler. An empty payload ends the
//! transfer. IDs are deltas from the previous run, including across namespaces.
use crate::frozen::Snapshot;
use horizon_protocol::buf::Reader;
use std::collections::BTreeSet;

pub const COMPLETE: &str = "fabric:registry/sync/complete";
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Transfer {
    bytes: Vec<u8>,
    error: Option<String>,
    pub advertised: bool,
}

impl Transfer {
    pub fn validate(&self, finishing: bool) -> horizon_protocol::Result<()> {
        if let Some(error) = &self.error {
            return Err(horizon_protocol::Error::new(error.clone()));
        }
        if finishing && !self.bytes.is_empty() {
            return Err(horizon_protocol::Error::new(
                "Incomplete Fabric registry transfer",
            ));
        }
        Ok(())
    }

    pub fn receive(
        &mut self,
        payload: &[u8],
        bind: impl FnOnce(&Snapshot) -> Result<(), String>,
    ) -> bool {
        if self.error.is_some() {
            return false;
        }
        if payload.is_empty() {
            let bytes = std::mem::take(&mut self.bytes);
            self.error = decode(&bytes)
                .ok_or_else(|| "Invalid or unsupported Fabric registry transfer".to_owned())
                .and_then(|items| bind(&items))
                .err();
            return self.error.is_none();
        }
        if payload.len() > MAX_BYTES - self.bytes.len() {
            self.error = Some("Fabric registry transfer exceeds 32 MiB".to_owned());
        } else {
            self.bytes.extend_from_slice(payload);
        }
        false
    }
}

fn count(r: &mut Reader<'_>) -> Option<usize> {
    let n = usize::try_from(r.varint().ok()?).ok()?;
    (n <= r.remaining()).then_some(n)
}

fn part(r: &mut Reader<'_>, namespace: bool) -> Option<String> {
    let value = r.string(32767).ok()?;
    if namespace && value.is_empty() {
        return Some("minecraft".into());
    }
    (!value.is_empty()
        && value.bytes().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, b'.' | b'_' | b'-')
                || (!namespace && c == b'/')
        }))
    .then_some(value)
}

fn decode(bytes: &[u8]) -> Option<Snapshot> {
    let mut r = Reader::new(bytes);
    let mut items = Snapshot::default();
    let mut names = BTreeSet::new();
    let mut registries = BTreeSet::new();
    // One namespace can prefix every key in a run. Bound expanded strings
    // and map entries independently of the encoded transfer size.
    let mut remaining = MAX_BYTES;
    let mut entries = 1_000_000usize;
    for _ in 0..count(&mut r)? {
        let registry_ns = part(&mut r, true)?;
        for _ in 0..count(&mut r)? {
            let path = part(&mut r, false)?;
            remaining = remaining.checked_sub(registry_ns.len() + 1 + path.len())?;
            entries = entries.checked_sub(1)?;
            if !registries.insert(format!("{registry_ns}:{path}")) {
                return None;
            }
            let item = registry_ns == "minecraft" && path == "item";
            let mut previous = 0i32;
            for _ in 0..count(&mut r)? {
                let ns = part(&mut r, true)?;
                // The live adapter has an item binding only. Never acknowledge
                // a missing modded block/state or other unsupported binding.
                if !item && ns != "minecraft" {
                    return None;
                }
                for _ in 0..count(&mut r)? {
                    let start = previous.checked_add(r.varint().ok()?)?;
                    let len = count(&mut r)?;
                    if start < 0 || len == 0 {
                        return None;
                    }
                    entries = entries.checked_sub(len)?;
                    for offset in 0..len {
                        previous = start.checked_add(i32::try_from(offset).ok()?)?;
                        let key = part(&mut r, false)?;
                        if item {
                            remaining = remaining.checked_sub(ns.len() + 1 + key.len())?;
                            let id = format!("{ns}:{key}");
                            if !names.insert(id.clone()) || items.ids.insert(previous, id).is_some()
                            {
                                return None;
                            }
                        }
                    }
                }
            }
        }
    }
    // Fabric 0.116.18 sends the entire backing array, including zero padding.
    if !r.rest().iter().all(|&b| b == 0) || items.ids.is_empty() {
        return None;
    }
    Some(items)
}
