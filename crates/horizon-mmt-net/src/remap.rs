//! Dynamic modded registry ID remapping (`ModdedRegistryRemap`).
//!
//! A modded server assigns registry ids in its own synced-registry order:
//! vanilla entries first (in that release's numbering), then modded entries
//! appended above the vanilla range. Horizon pins its local `ContentMod`
//! ids to the 26.3 numbering. This table joins both spaces by entry *name*:
//!
//! * vanilla (`minecraft:`) entries take their pinned 26.3 id through
//!   `horizon_protocol::adapter::ids` for the server's [`ServerVersion`]
//!   (identity for [`ServerVersion::Current`]);
//! * modded entries — server ids above vanilla's pinned range — are allocated
//!   fresh local ids starting at the pinned vanilla count for that registry,
//!   in ascending server-id order, so allocation is deterministic.
//!
//! Conservation: `encode(server packet) -> remap to local -> remap back to
//! server == original`, for every registered id, in both directions.

use std::collections::BTreeMap;

use horizon_protocol::adapter::ServerVersion;
use horizon_protocol::adapter::ids::{Ids, Remap};
use horizon_protocol::buf::{Reader, Writer};
use serde::Serialize;

/// A synced registry whose ids a modded server renumbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum RegistryKind {
    Block,
    BlockState,
    Item,
    EntityType,
    Menu,
    BlockEntityType,
    MobEffect,
    SoundEvent,
}

impl RegistryKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::BlockState => "block_state",
            Self::Item => "item",
            Self::EntityType => "entity_type",
            Self::Menu => "menu",
            Self::BlockEntityType => "block_entity_type",
            Self::MobEffect => "mob_effect",
            Self::SoundEvent => "sound_event",
        }
    }

    fn remap(self, ids: &Ids) -> Remap {
        match self {
            Self::Block => ids.block,
            Self::BlockState => ids.block_state,
            Self::Item => ids.item,
            Self::EntityType => ids.entity_type,
            Self::Menu => ids.menu,
            Self::BlockEntityType => ids.block_entity_type,
            Self::MobEffect => ids.mob_effect,
            Self::SoundEvent => ids.sound_event,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemapError {
    NegativeServerId { kind: RegistryKind, name: String, server_id: i32 },
    DuplicateName { kind: RegistryKind, name: String },
    DuplicateServerId { kind: RegistryKind, server_id: i32 },
    UnknownServerId { kind: RegistryKind, server_id: i32 },
    UnknownLocalId { kind: RegistryKind, local_id: i32 },
    UnknownName { kind: RegistryKind, name: String },
}

impl std::fmt::Display for RemapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NegativeServerId { kind, name, server_id } => {
                write!(f, "negative server id {server_id} for {name} ({})", kind.name())
            }
            Self::DuplicateName { kind, name } => write!(f, "duplicate {} entry {name}", kind.name()),
            Self::DuplicateServerId { kind, server_id } => {
                write!(f, "duplicate {} server id {server_id}", kind.name())
            }
            Self::UnknownServerId { kind, server_id } => {
                write!(f, "unknown {} server id {server_id}", kind.name())
            }
            Self::UnknownLocalId { kind, local_id } => {
                write!(f, "unknown {} local id {local_id}", kind.name())
            }
            Self::UnknownName { kind, name } => write!(f, "unknown {} entry {name}", kind.name()),
        }
    }
}
impl std::error::Error for RemapError {}

/// One synced-registry entry as the server announced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryEntry {
    pub kind: RegistryKind,
    pub name: String,
    pub server_id: i32,
}

/// Pinned vanilla count for a registry: the top of its pinned range in the
/// adapter tables. Derived from the `down` runs (pinned -> older), whose
/// `from` fields span the pinned numbering. `Same` remaps (incl. the pinned
/// version itself) fall back to the newest older release's table, which
/// shares the pinned count for registries that did not change numbering.
fn pinned_vanilla_count(kind: RegistryKind, version: ServerVersion) -> i32 {
    fn count_from(remap: Remap) -> Option<i32> {
        match remap {
            Remap::Same => None,
            Remap::Runs { down, .. } => down
                .iter()
                .map(|&(from, _, len)| i32::from(from) + i32::from(len))
                .max(),
        }
    }
    if kind == RegistryKind::BlockState
        && let Some(ids) = version.ids()
    {
        return ids.states.1 as i32;
    }
    if let Some(ids) = version.ids()
        && let Some(c) = count_from(kind.remap(ids))
    {
        return c;
    }
    if let Some(ids) = ServerVersion::V1_21_1.ids()
        && let Some(c) = count_from(kind.remap(ids))
    {
        return c;
    }
    0
}

/// Server-id <-> local (Horizon `ContentMod`) id table for one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModdedRegistryRemap {
    pub server_version: ServerVersion,
    // (kind, server_id) -> (name, local_id)
    by_server: BTreeMap<(RegistryKind, i32), (String, i32)>,
    // (kind, local_id) -> (name, server_id)
    by_local: BTreeMap<(RegistryKind, i32), (String, i32)>,
    // (kind, name) -> (server_id, local_id)
    by_name: BTreeMap<(RegistryKind, String), (i32, i32)>,
    vanilla_counts: BTreeMap<RegistryKind, i32>,
}

impl ModdedRegistryRemap {
    /// Build from the synced-registry snapshot a server announced.
    /// Deterministic: entries are processed in `(kind, server_id, name)` order.
    pub fn build(
        server_version: ServerVersion,
        entries: impl IntoIterator<Item = RegistryEntry>,
    ) -> Result<Self, RemapError> {
        let mut entries: Vec<RegistryEntry> = entries.into_iter().collect();
        entries.sort_by(|a, b| {
            (a.kind, a.server_id, &a.name).cmp(&(b.kind, b.server_id, &b.name))
        });
        let ids = server_version.ids();
        let mut vanilla_counts: BTreeMap<RegistryKind, i32> = BTreeMap::new();
        let mut next_local: BTreeMap<RegistryKind, i32> = BTreeMap::new();
        let mut table = Self {
            server_version,
            by_server: BTreeMap::new(),
            by_local: BTreeMap::new(),
            by_name: BTreeMap::new(),
            vanilla_counts: BTreeMap::new(),
        };
        for entry in entries {
            if entry.server_id < 0 {
                return Err(RemapError::NegativeServerId {
                    kind: entry.kind,
                    name: entry.name.clone(),
                    server_id: entry.server_id,
                });
            }
            if table.by_name.contains_key(&(entry.kind, entry.name.clone())) {
                return Err(RemapError::DuplicateName {
                    kind: entry.kind,
                    name: entry.name.clone(),
                });
            }
            if table.by_server.contains_key(&(entry.kind, entry.server_id)) {
                return Err(RemapError::DuplicateServerId {
                    kind: entry.kind,
                    server_id: entry.server_id,
                });
            }
            let base = *vanilla_counts
                .entry(entry.kind)
                .or_insert_with(|| pinned_vanilla_count(entry.kind, server_version));
            // Vanilla entries take their pinned id through the adapter table;
            // everything else is allocated above the pinned vanilla range.
            let local_id = if entry.name.starts_with("minecraft:") {
                match ids {
                    Some(ids) => kind_remap(entry.kind, ids)
                        .up(entry.server_id)
                        .unwrap_or(entry.server_id),
                    None => entry.server_id,
                }
            } else {
                let next = next_local.entry(entry.kind).or_insert(base);
                let allocated = *next;
                *next += 1;
                allocated
            };
            table.by_server.insert(
                (entry.kind, entry.server_id),
                (entry.name.clone(), local_id),
            );
            table.by_local.insert((entry.kind, local_id), (entry.name.clone(), entry.server_id));
            table.by_name.insert((entry.kind, entry.name), (entry.server_id, local_id));
        }
        table.vanilla_counts = vanilla_counts;
        Ok(table)
    }

    /// Horizon target Minecraft version local ids are pinned to (26.3),
    /// via the live `mmt-layer` ingestion in `horizon-mmt`.
    pub fn target_mc_version(&self) -> &'static str {
        horizon_mmt::HORIZON_MC_VERSION
    }

    /// Pinned vanilla count (allocation base) for a registry in this table.
    pub fn vanilla_count(&self, kind: RegistryKind) -> i32 {
        self.vanilla_counts
            .get(&kind)
            .copied()
            .unwrap_or_else(|| pinned_vanilla_count(kind, self.server_version))
    }

    pub fn to_local(&self, kind: RegistryKind, server_id: i32) -> Result<i32, RemapError> {
        self.by_server
            .get(&(kind, server_id))
            .map(|(_, local)| *local)
            .ok_or(RemapError::UnknownServerId { kind, server_id })
    }

    pub fn to_server(&self, kind: RegistryKind, local_id: i32) -> Result<i32, RemapError> {
        self.by_local
            .get(&(kind, local_id))
            .map(|(_, server)| *server)
            .ok_or(RemapError::UnknownLocalId { kind, local_id })
    }

    pub fn local_id_of(&self, kind: RegistryKind, name: &str) -> Result<i32, RemapError> {
        self.by_name
            .get(&(kind, name.to_string()))
            .map(|(_, local)| *local)
            .ok_or(RemapError::UnknownName {
                kind,
                name: name.to_string(),
            })
    }

    pub fn name_of_server(&self, kind: RegistryKind, server_id: i32) -> Result<&str, RemapError> {
        self.by_server
            .get(&(kind, server_id))
            .map(|(n, _)| n.as_str())
            .ok_or(RemapError::UnknownServerId { kind, server_id })
    }

    pub fn len(&self) -> usize {
        self.by_server.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_server.is_empty()
    }

    /// Encode a server packet: VarInt count, then `(kind-tag, server-id)`
    /// pairs as VarInts, then the opaque payload bytes verbatim.
    pub fn encode_server_packet(
        &self,
        tagged_ids: &[(RegistryKind, i32)],
        payload: &[u8],
    ) -> Vec<u8> {
        let mut w = Writer::new();
        w.varint(tagged_ids.len() as i32);
        for (kind, id) in tagged_ids {
            w.varint(kind_tag(*kind));
            w.varint(*id);
        }
        w.bytes(payload);
        w.data
    }

    /// Decode a server packet and remap every id to its local id.
    pub fn decode_to_local(
        &self,
        bytes: &[u8],
    ) -> Result<(Vec<(RegistryKind, i32)>, Vec<u8>), RemapError> {
        let mut r = Reader::new(bytes);
        let count = r.varint().map_err(|_| RemapError::UnknownServerId {
            kind: RegistryKind::Block,
            server_id: -1,
        })?;
        if count < 0 {
            return Err(RemapError::UnknownServerId {
                kind: RegistryKind::Block,
                server_id: count,
            });
        }
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let tag = r.varint().map_err(|_| RemapError::UnknownLocalId {
                kind: RegistryKind::Block,
                local_id: -1,
            })?;
            let kind = kind_from_tag(tag).ok_or(RemapError::UnknownLocalId {
                kind: RegistryKind::Block,
                local_id: tag,
            })?;
            let server_id = r.varint().map_err(|_| RemapError::UnknownServerId {
                kind,
                server_id: -1,
            })?;
            out.push((kind, self.to_local(kind, server_id)?));
        }
        Ok((out, r.rest().to_vec()))
    }

    /// Encode a local packet (inverse framing of [`Self::encode_server_packet`]
    /// but with local ids), and [`Self::decode_to_server`] maps it back, so
    /// `decode_to_server(encode_local(decode_to_local(p))) == p` byte-for-byte
    /// whenever the tag order and payload are preserved.
    pub fn encode_local_packet(
        &self,
        tagged_ids: &[(RegistryKind, i32)],
        payload: &[u8],
    ) -> Vec<u8> {
        self.encode_server_packet(tagged_ids, payload)
    }

    pub fn decode_to_server(
        &self,
        bytes: &[u8],
    ) -> Result<(Vec<(RegistryKind, i32)>, Vec<u8>), RemapError> {
        let mut r = Reader::new(bytes);
        let count = r.varint().map_err(|_| RemapError::UnknownLocalId {
            kind: RegistryKind::Block,
            local_id: -1,
        })?;
        if count < 0 {
            return Err(RemapError::UnknownLocalId {
                kind: RegistryKind::Block,
                local_id: count,
            });
        }
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let tag = r.varint().map_err(|_| RemapError::UnknownLocalId {
                kind: RegistryKind::Block,
                local_id: -1,
            })?;
            let kind = kind_from_tag(tag).ok_or(RemapError::UnknownLocalId {
                kind: RegistryKind::Block,
                local_id: tag,
            })?;
            let local_id = r.varint().map_err(|_| RemapError::UnknownLocalId {
                kind,
                local_id: -1,
            })?;
            out.push((kind, self.to_server(kind, local_id)?));
        }
        Ok((out, r.rest().to_vec()))
    }
}

fn kind_remap(kind: RegistryKind, ids: &Ids) -> Remap {
    kind.remap(ids)
}

fn kind_tag(kind: RegistryKind) -> i32 {
    match kind {
        RegistryKind::Block => 0,
        RegistryKind::BlockState => 1,
        RegistryKind::Item => 2,
        RegistryKind::EntityType => 3,
        RegistryKind::Menu => 4,
        RegistryKind::BlockEntityType => 5,
        RegistryKind::MobEffect => 6,
        RegistryKind::SoundEvent => 7,
    }
}

fn kind_from_tag(tag: i32) -> Option<RegistryKind> {
    Some(match tag {
        0 => RegistryKind::Block,
        1 => RegistryKind::BlockState,
        2 => RegistryKind::Item,
        3 => RegistryKind::EntityType,
        4 => RegistryKind::Menu,
        5 => RegistryKind::BlockEntityType,
        6 => RegistryKind::MobEffect,
        7 => RegistryKind::SoundEvent,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: RegistryKind, name: &str, server_id: i32) -> RegistryEntry {
        RegistryEntry {
            kind,
            name: name.to_string(),
            server_id,
        }
    }

    fn fixture(version: ServerVersion) -> ModdedRegistryRemap {
        // Vanilla stone item is id 1 in both 1.21.1 and 26.3; modded items
        // sit above the vanilla range at server ids 5000+.
        ModdedRegistryRemap::build(
            version,
            [
                entry(RegistryKind::Item, "minecraft:stone", 1),
                entry(RegistryKind::Item, "demo_mod:widget", 5000),
                entry(RegistryKind::Item, "demo_mod:gadget", 5001),
                entry(RegistryKind::Block, "demo_mod:machine", 900),
                entry(RegistryKind::BlockState, "demo_mod:machine[on=true]", 30000),
                entry(RegistryKind::EntityType, "demo_mod:robot", 700),
                entry(RegistryKind::Menu, "demo_mod:machine_menu", 120),
            ],
        )
        .unwrap()
    }

    #[test]
    fn modded_ids_allocate_above_vanilla_pinned_range_deterministically() {
        for version in [ServerVersion::V1_21_1, ServerVersion::Current] {
            let t = fixture(version);
            let base = t.vanilla_count(RegistryKind::Item);
            assert!(base > 1, "vanilla base {base}");
            let widget = t.local_id_of(RegistryKind::Item, "demo_mod:widget").unwrap();
            let gadget = t.local_id_of(RegistryKind::Item, "demo_mod:gadget").unwrap();
            assert_eq!((widget, gadget), (base, base + 1), "{version:?}");
            assert_eq!(t.to_server(RegistryKind::Item, widget).unwrap(), 5000);
            assert_eq!(t.name_of_server(RegistryKind::Item, 5001).unwrap(), "demo_mod:gadget");
        }
    }

    #[test]
    fn encode_remap_decode_round_trip_conserves_original_ids_and_bytes() {
        for version in ServerVersion::ALL {
            let t = fixture(version);
            let server_ids = vec![
                (RegistryKind::Item, 1),
                (RegistryKind::Item, 5000),
                (RegistryKind::Block, 900),
                (RegistryKind::BlockState, 30000),
                (RegistryKind::EntityType, 700),
                (RegistryKind::Menu, 120),
            ];
            let payload = b"\x00\x01demo-bytes\xff".to_vec();
            let packet = t.encode_server_packet(&server_ids, &payload);
            let (local_ids, local_payload) = t.decode_to_local(&packet).unwrap();
            assert_eq!(local_payload, payload, "{version:?}");
            let local_packet = t.encode_local_packet(&local_ids, &local_payload);
            let (back, back_payload) = t.decode_to_server(&local_packet).unwrap();
            assert_eq!(back, server_ids, "{version:?} ids conserved");
            assert_eq!(back_payload, payload, "{version:?}");
            assert_eq!(t.encode_server_packet(&back, &back_payload), packet, "{version:?} bytes conserved");
        }
    }

    #[test]
    fn vanilla_item_uses_adapter_pinned_id() {
        // Diamond: 926 in 26.2, 1012 in 26.3 (adapter tables).
        let ids = ServerVersion::V26_2.ids().unwrap();
        assert_eq!(ids.item.up(926), Some(1012));
        let t = ModdedRegistryRemap::build(
            ServerVersion::V26_2,
            [entry(RegistryKind::Item, "minecraft:diamond", 926)],
        )
        .unwrap();
        assert_eq!(t.local_id_of(RegistryKind::Item, "minecraft:diamond").unwrap(), 1012);
        assert_eq!(t.to_server(RegistryKind::Item, 1012).unwrap(), 926);
    }

    #[test]
    fn duplicates_and_unknown_ids_are_errors() {
        assert!(matches!(
            ModdedRegistryRemap::build(
                ServerVersion::V1_21_1,
                [
                    entry(RegistryKind::Item, "demo_mod:a", 5),
                    entry(RegistryKind::Item, "demo_mod:a", 6),
                ],
            ),
            Err(RemapError::DuplicateName { .. })
        ));
        assert!(matches!(
            ModdedRegistryRemap::build(
                ServerVersion::V1_21_1,
                [
                    entry(RegistryKind::Item, "demo_mod:a", 5),
                    entry(RegistryKind::Item, "demo_mod:b", 5),
                ],
            ),
            Err(RemapError::DuplicateServerId { .. })
        ));
        let t = fixture(ServerVersion::V1_21_1);
        assert!(matches!(
            t.to_local(RegistryKind::Item, 9999),
            Err(RemapError::UnknownServerId { .. })
        ));
        assert!(matches!(
            t.to_server(RegistryKind::Menu, 424242),
            Err(RemapError::UnknownLocalId { .. })
        ));
    }
}
