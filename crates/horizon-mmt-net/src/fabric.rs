//! Fabric API 1.21.1 DirectRegistryPacketHandler. An empty payload ends the
//! transfer. IDs are deltas from the previous run, including across namespaces.
use crate::frozen::Snapshot;
use horizon_protocol::buf::Reader;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct Registries {
    pub items: Snapshot,
    pub blocks: Snapshot,
    providers: BTreeMap<String, Snapshot>,
}

impl Registries {
    pub(crate) fn validate_providers(
        &self,
        installed: &BTreeSet<(String, String)>,
    ) -> Result<(), String> {
        for (registry, snapshot) in &self.providers {
            for name in snapshot.ids.values().filter(|name| !name.starts_with("minecraft:")) {
                if !installed.contains(&(registry.clone(), name.clone())) {
                    return Err(format!("Missing installed provider for {name} in {registry}"));
                }
            }
        }
        Ok(())
    }
}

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
        bind: impl FnOnce(&Registries) -> Result<(), String>,
    ) -> bool {
        if self.error.is_some() {
            return false;
        }
        if payload.is_empty() {
            let bytes = std::mem::take(&mut self.bytes);
            self.error = decode(&bytes)
                .ok_or_else(|| "Invalid or unsupported Fabric registry transfer".to_owned())
                .and_then(|registries| bind(&registries))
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

fn decode(bytes: &[u8]) -> Option<Registries> {
    let mut r = Reader::new(bytes);
    let mut tables = Registries::default();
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
            let mut names = BTreeSet::new();
            let mut table = match (registry_ns.as_str(), path.as_str()) {
                ("minecraft", "item") => Some(&mut tables.items),
                ("minecraft", "block") => Some(&mut tables.blocks),
                // Check the installed provider before acknowledging. Play
                // handlers decide which menu and entity payloads they can decode.
                ("minecraft", "block_entity_type" | "menu") => {
                    Some(tables.providers.entry(format!("minecraft:{path}")).or_default())
                }
                _ => None,
            };
            let mut previous = 0i32;
            for _ in 0..count(&mut r)? {
                let ns = part(&mut r, true)?;
                // Never acknowledge an unsupported modded registry.
                if table.is_none() && ns != "minecraft" {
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
                        if let Some(snapshot) = table.as_deref_mut() {
                            remaining = remaining.checked_sub(ns.len() + 1 + key.len())?;
                            let id = format!("{ns}:{key}");
                            if !names.insert(id.clone())
                                || snapshot.ids.insert(previous, id).is_some()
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
    if !r.rest().iter().all(|&b| b == 0)
        || (tables.items.ids.is_empty() && tables.blocks.ids.is_empty())
    {
        return None;
    }
    Some(tables)
}

// Fabric sends block IDs. In 1.21.1 it rebuilds the state table in raw block
// order, using each installed StateDefinition's property order.
pub(crate) fn bind_blocks(
    root: &std::path::Path,
    blocks: &Snapshot,
    layouts: &crate::connection::BlockLayouts,
    table: &mut horizon_protocol::adapter::ids::RegistryOverrides,
) -> Result<(), String> {
    use horizon_protocol::{
        adapter::{ServerVersion, ids::Remap},
        registry::Builtin,
    };
    use serde::de::IgnoredAny;
    use std::collections::{BTreeMap, HashMap};

    #[derive(serde::Deserialize)]
    struct State {
        #[serde(default)]
        properties: BTreeMap<String, String>,
    }

    #[derive(serde::Deserialize)]
    struct Facts {
        defaults: HashMap<String, i32>,
        states: Vec<(String, IgnoredAny, IgnoredAny, IgnoredAny, State)>,
    }

    let mut custom = blocks
        .ids
        .iter()
        .filter(|(_, name)| !name.starts_with("minecraft:"))
        .peekable();
    if custom.peek().is_none() {
        return Ok(());
    }
    let ids = ServerVersion::V1_21_1
        .ids()
        .ok_or("Missing 1.21.1 adapter")?;
    let Remap::Runs { up, .. } = ids.block else {
        return Err("Missing 1.21.1 block range".into());
    };
    let &(last, _, len) = up.last().ok_or("Empty block range")?;
    let mut next_block = i32::from(last) + i32::from(len);
    let mut next_state = ids.states.0 as i32;
    let path = (!root.as_os_str().is_empty())
        .then(|| Builtin::find(root))
        .flatten()
        .ok_or("Missing prepared client registries")?;
    let local = Builtin::load(&path).map_err(|e| e.to_string())?;
    let registry = local
        .get("minecraft:block")
        .ok_or("Missing client block registry")?;
    let bytes = std::fs::read(path.with_file_name("facts.json"))
        .map_err(|e| format!("Reading client block states: {e}"))?;
    let facts: Facts =
        serde_json::from_slice(&bytes).map_err(|e| format!("Reading client block states: {e}"))?;
    let mut state_ids = HashMap::<&str, BTreeMap<_, _>>::new();
    for (id, (name, _, _, _, state)) in facts.states.iter().enumerate().skip(ids.states.1 as usize) {
        if state_ids.entry(name).or_default().insert(&state.properties, id as i32).is_some() {
            return Err(format!("Duplicate client state for {name}"));
        }
    }
    for (&server, name) in custom {
        if server != next_block {
            return Err(format!(
                "Unsupported Fabric block order at {name}: expected {next_block}, got {server}"
            ));
        }
        let block = registry
            .id(name)
            .ok_or_else(|| format!("Missing client block {name}"))?;
        let default = facts
            .defaults
            .get(name)
            .copied()
            .ok_or_else(|| format!("Missing state for {name}"))?;
        let local = state_ids.get(name.as_str()).ok_or_else(|| format!("Missing client states for {name}"))?;
        let local_states = if let Some(layout) = layouts.get(name) {
            if local.len() != layout.state_count {
                return Err(format!("Installed state count differs from client for {name}"));
            }
            let ordered = (0..layout.state_count).map(|offset| {
                let values: BTreeMap<_, _> = layout.properties_at(offset)
                    .ok_or_else(|| format!("No installed state {offset} for {name}"))?.into_iter().collect();
                local.get(&values).copied()
                    .ok_or_else(|| format!("Missing client state for {name} with {values:?}"))
            }).collect::<Result<Vec<_>, _>>()?;
            if ordered.get(layout.default_offset) != Some(&default) {
                return Err(format!("Installed default state differs from client for {name}"));
            }
            ordered
        } else if local.len() == 1 && local.values().next() == Some(&default) {
            vec![default]
        } else {
            return Err(format!("Missing installed state layout for {name}"));
        };
        if !table.bind_block_states(server, block, next_state, &local_states) {
            return Err(format!("Conflicting Fabric block registration for {name}"));
        }
        next_block += 1;
        next_state += local_states.len() as i32;
    }
    Ok(())
}

#[test]
#[ignore = "requires the saved Fabric 0.116.18 Disenchanting Table registry payload"]
fn stock_transfer_requires_the_installed_menu_and_block_entity_providers() {
    let path = std::env::var_os("HORIZON_FABRIC_REGISTRY_RECEIPT").unwrap();
    let bytes = std::fs::read(path).unwrap();
    let registries = decode(&bytes).expect("stock DirectRegistryPacketHandler payload");
    assert_eq!(registries.blocks.ids[&1060], "disenchanting_table:disenchanting_table");
    assert_eq!(registries.items.ids[&1333], "disenchanting_table:disenchanting_table");
    let mut installed = BTreeSet::from([
        ("minecraft:block_entity_type".into(), "disenchanting_table:disenchanting_table".into()),
        ("minecraft:menu".into(), "disenchanting_table:disenchanting_table".into()),
        ("minecraft:menu".into(), "disenchanting_table:disenchanting_menu".into()),
    ]);
    assert!(registries.validate_providers(&installed).is_ok());
    installed.remove(&("minecraft:menu".into(), "disenchanting_table:disenchanting_menu".into()));
    assert_eq!(registries.validate_providers(&installed).unwrap_err(),
        "Missing installed provider for disenchanting_table:disenchanting_menu in minecraft:menu");
}
