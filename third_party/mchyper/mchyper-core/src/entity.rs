//! Generational entity table with a spatial chunk index.
//!
//! IDs are generational: despawning bumps the slot generation, so a
//! stale [`EntityId`] saved before despawn can never resolve to a
//! newly spawned entity that reuses the slot. The chunk index is kept
//! in exact bijection with the live entities — every live entity
//! appears exactly once, in the bucket for its own chunk, and no
//! bucket ever contains a dangling reference.

use std::collections::{BTreeMap, BTreeSet};

use crate::{BlockPos, ChunkPos};

/// A generational entity handle. Stale handles (older generation for
/// the same index) never resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId {
    /// Slot index into the table.
    pub index: u32,
    /// Generation of the slot when this handle was issued.
    pub generation: u32,
}

/// A live entity record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityRecord {
    /// This entity's generational handle.
    pub id: EntityId,
    /// Caller-defined entity kind tag.
    pub kind: u16,
    /// World position (blocks).
    pub pos: [f64; 3],
    /// World velocity (blocks per tick).
    pub vel: [f64; 3],
    /// Chunk column containing `pos`; kept in sync by the table.
    pub chunk: ChunkPos,
}

/// Errors returned by fallible [`EntityTable`] operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityError {
    /// A position or velocity component was `NaN` or infinite.
    NonFiniteCoordinate,
    /// The handle is stale (despawned) or out of bounds.
    StaleId,
}

/// Computes the chunk column for a world position.
fn chunk_of(pos: [f64; 3]) -> ChunkPos {
    BlockPos::new(
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    )
    .chunk()
}

/// A generational entity arena plus a chunk-keyed spatial index.
///
/// Fields are public so tests can plant corruption and verify
/// [`EntityTable::check_invariants`] catches it; production code
/// should mutate through the methods, which maintain the invariants.
#[derive(Debug, Clone, Default)]
pub struct EntityTable {
    /// Slot storage; `None` is a vacant slot.
    pub slots: Vec<Option<EntityRecord>>,
    /// Current generation per slot (parallel to `slots`).
    pub generations: Vec<u32>,
    /// Spatial index: chunk -> IDs of live entities in that chunk.
    pub chunk_index: BTreeMap<ChunkPos, Vec<EntityId>>,
    /// Indices of vacant slots available for reuse.
    pub freelist: Vec<u32>,
}

impl EntityTable {
    /// Creates an empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of slots allocated (live + vacant).
    pub const fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Number of live entities.
    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Spawns an entity of `kind` at `pos` with velocity `vel`.
    /// Rejects non-finite coordinates. Reuses a freelist slot when
    /// available, otherwise allocates a new slot.
    pub fn spawn(
        &mut self,
        kind: u16,
        pos: [f64; 3],
        vel: [f64; 3],
    ) -> Result<EntityId, EntityError> {
        if !pos.iter().chain(&vel).all(|v| v.is_finite()) {
            return Err(EntityError::NonFiniteCoordinate);
        }
        let chunk = chunk_of(pos);
        let (index, record_id) = match self.freelist.pop() {
            Some(index) => {
                let generation = self.generations[index as usize];
                (index, EntityId { index, generation })
            }
            None => {
                let index = self.slots.len() as u32;
                self.slots.push(None);
                self.generations.push(0);
                (index, EntityId { index, generation: 0 })
            }
        };
        self.slots[index as usize] = Some(EntityRecord {
            id: record_id,
            kind,
            pos,
            vel,
            chunk,
        });
        self.chunk_index.entry(chunk).or_default().push(record_id);
        Ok(record_id)
    }

    /// Despawns `id`: removes its record, removes it from the spatial
    /// index, bumps the slot generation (invalidating `id` forever),
    /// and returns the slot to the freelist. Returns `false` if `id`
    /// did not resolve to a live entity.
    pub fn despawn(&mut self, id: EntityId) -> bool {
        let Some(record) = self.get(id).copied() else {
            return false;
        };
        self.slots[id.index as usize] = None;
        remove_from_bucket(&mut self.chunk_index, record.chunk, id);
        self.generations[id.index as usize] =
            self.generations[id.index as usize].wrapping_add(1);
        self.freelist.push(id.index);
        true
    }

    /// Resolves `id` to its live record. Fails closed (`None`) on a
    /// stale generation or an out-of-bounds index.
    pub fn get(&self, id: EntityId) -> Option<&EntityRecord> {
        let record = self.slots.get(id.index as usize)?.as_ref()?;
        if record.id.generation != id.generation
            || self.generations.get(id.index as usize) != Some(&id.generation)
        {
            return None;
        }
        Some(record)
    }

    /// Replaces the position and velocity of a live entity, updating
    /// the spatial chunk index atomically when the entity crosses a
    /// chunk boundary. Rejects non-finite coordinates and stale IDs.
    pub fn set_motion(
        &mut self,
        id: EntityId,
        pos: [f64; 3],
        vel: [f64; 3],
    ) -> Result<(), EntityError> {
        if self.get(id).is_none() {
            return Err(EntityError::StaleId);
        }
        if !pos.iter().chain(&vel).all(|v| v.is_finite()) {
            return Err(EntityError::NonFiniteCoordinate);
        }
        let new_chunk = chunk_of(pos);
        let old_chunk = self.get(id).expect("checked live above").chunk;
        if new_chunk != old_chunk {
            remove_from_bucket(&mut self.chunk_index, old_chunk, id);
            self.chunk_index.entry(new_chunk).or_default().push(id);
        }
        let record = self.slots[id.index as usize]
            .as_mut()
            .expect("checked live above");
        record.pos = pos;
        record.vel = vel;
        record.chunk = new_chunk;
        Ok(())
    }

    /// IDs of live entities whose chunk is `chunk`, in no particular
    /// order. Empty when the chunk has no indexed entities.
    pub fn entities_in_chunk(&self, chunk: ChunkPos) -> &[EntityId] {
        self.chunk_index.get(&chunk).map_or(&[], Vec::as_slice)
    }

    /// Verifies all table invariants:
    /// - every live entity has finite `pos`/`vel` and its stored
    ///   `chunk` matches the chunk computed from `pos`;
    /// - the chunk index is an exact bijection with the live
    ///   entities: every indexed ID resolves to a live entity whose
    ///   chunk equals the bucket key, with zero dangling references
    ///   and zero duplicates;
    /// - every freelist index is in bounds, duplicate-free, and
    ///   currently vacant.
    pub fn check_invariants(&self) -> Result<(), String> {
        if self.generations.len() != self.slots.len() {
            return Err(format!(
                "generations len {} != slots len {}",
                self.generations.len(),
                self.slots.len()
            ));
        }
        let mut live: BTreeSet<EntityId> = BTreeSet::new();
        for (slot_index, slot) in self.slots.iter().enumerate() {
            let Some(record) = slot else { continue };
            if !record.pos.iter().chain(&record.vel).all(|v| v.is_finite()) {
                return Err(format!(
                    "entity {:?} has non-finite pos/vel",
                    record.id
                ));
            }
            let expected_chunk = chunk_of(record.pos);
            if record.chunk != expected_chunk {
                return Err(format!(
                    "entity {:?} chunk {:?} != computed {:?}",
                    record.id, record.chunk, expected_chunk
                ));
            }
            if record.id.index as usize != slot_index {
                return Err(format!(
                    "entity {:?} stored in wrong slot {slot_index}",
                    record.id
                ));
            }
            if self.generations[slot_index] != record.id.generation {
                return Err(format!(
                    "entity {:?} generation != slot generation {}",
                    record.id, self.generations[slot_index]
                ));
            }
            if !live.insert(record.id) {
                return Err(format!("duplicate live entity {:?}", record.id));
            }
        }
        // Freelist: in bounds, vacant, duplicate-free.
        let mut free: BTreeSet<u32> = BTreeSet::new();
        for &index in &self.freelist {
            if !free.insert(index) {
                return Err(format!("index {index} duplicated on freelist"));
            }
            match self.slots.get(index as usize) {
                None => return Err(format!("freelist index {index} out of bounds")),
                Some(Some(record)) => {
                    return Err(format!(
                        "freelist index {index} is live ({:?})",
                        record.id
                    ));
                }
                Some(None) => {}
            }
        }
        // Chunk index: exact bijection with the live set.
        let mut indexed: BTreeSet<EntityId> = BTreeSet::new();
        for (chunk, bucket) in &self.chunk_index {
            for &id in bucket {
                if !indexed.insert(id) {
                    return Err(format!("entity {id:?} duplicated in chunk index"));
                }
                match self.get(id) {
                    None => {
                        return Err(format!(
                            "chunk index holds dangling entity {id:?} under {chunk:?}"
                        ));
                    }
                    Some(record) if record.chunk != *chunk => {
                        return Err(format!(
                            "entity {id:?} live in chunk {:?} but indexed under {chunk:?}",
                            record.chunk
                        ));
                    }
                    Some(_) => {}
                }
            }
        }
        if indexed != live {
            return Err(format!(
                "chunk index bijection broken: {} indexed vs {} live",
                indexed.len(),
                live.len()
            ));
        }
        Ok(())
    }
}

/// Removes one occurrence of `id` from `chunk`'s bucket, dropping the
/// bucket when it becomes empty.
fn remove_from_bucket(
    chunk_index: &mut BTreeMap<ChunkPos, Vec<EntityId>>,
    chunk: ChunkPos,
    id: EntityId,
) {
    if let Some(bucket) = chunk_index.get_mut(&chunk) {
        bucket.retain(|&existing| existing != id);
        if bucket.is_empty() {
            chunk_index.remove(&chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_id_never_aliases_respawned_entity() {
        let mut table = EntityTable::new();
        let first = table.spawn(1, [0.0, 64.0, 0.0], [0.0; 3]).unwrap();
        assert!(table.despawn(first));
        let second = table.spawn(2, [5.0, 64.0, 5.0], [0.0; 3]).unwrap();
        assert_eq!(second.index, first.index);
        assert_ne!(second.generation, first.generation);
        assert!(table.get(first).is_none());
        assert_eq!(table.get(second).unwrap().kind, 2);
        table.check_invariants().unwrap();
    }

    #[test]
    fn set_motion_moves_across_chunk_boundary() {
        let mut table = EntityTable::new();
        let id = table.spawn(1, [15.9, 64.0, 0.0], [0.0; 3]).unwrap();
        assert_eq!(table.entities_in_chunk(ChunkPos::new(0, 0)), &[id]);
        table.set_motion(id, [16.1, 64.0, 0.0], [1.0, 0.0, 0.0]).unwrap();
        assert!(table.entities_in_chunk(ChunkPos::new(0, 0)).is_empty());
        assert_eq!(table.entities_in_chunk(ChunkPos::new(1, 0)), &[id]);
        assert_eq!(table.get(id).unwrap().chunk, ChunkPos::new(1, 0));
        table.check_invariants().unwrap();
    }

    #[test]
    fn non_finite_spawn_and_motion_are_rejected() {
        let mut table = EntityTable::new();
        assert_eq!(
            table.spawn(1, [f64::NAN, 0.0, 0.0], [0.0; 3]),
            Err(EntityError::NonFiniteCoordinate)
        );
        assert_eq!(
            table.spawn(1, [0.0; 3], [f64::INFINITY, 0.0, 0.0]),
            Err(EntityError::NonFiniteCoordinate)
        );
        let id = table.spawn(1, [0.0; 3], [0.0; 3]).unwrap();
        assert_eq!(
            table.set_motion(id, [f64::NAN; 3], [0.0; 3]),
            Err(EntityError::NonFiniteCoordinate)
        );
        assert_eq!(
            table.set_motion(
                EntityId {
                    index: id.index,
                    generation: id.generation + 1,
                },
                [0.0; 3],
                [0.0; 3],
            ),
            Err(EntityError::StaleId)
        );
        table.check_invariants().unwrap();
    }
}
