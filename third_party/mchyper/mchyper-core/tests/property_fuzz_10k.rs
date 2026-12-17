//! 10,000-step seeded property fuzzer for `Inventory` (two of them)
//! and `EntityTable`, modeled after OpenARK's `property_fuzz_10k.rs`.
//!
//! After EVERY step this asserts:
//! - strict item conservation: `total_inserted - total_removed`
//!   tracked independently here equals the combined `item_totals()`
//!   of both inventories;
//! - `check_invariants()` passes for both inventories and the entity
//!   table;
//! - no stale `EntityId` ever resolves again.
//!
//! The brief's second suggested seed `0xMC49_0002` is not valid hex
//! (`M`/`C` are not hex digits), so `0x0C49_0002` is used instead.

use std::collections::BTreeMap;

use mchyper_core::entity::{EntityError, EntityId, EntityTable};
use mchyper_core::inventory::{Inventory, ItemId, ItemStack};
use mchyper_core::{ChunkPos, SplitMix64};

const STEPS: usize = 10_000;
const ITEM_KINDS: u64 = 4;
const MAX_ENTITY_LIVE: usize = 24;

fn combined_totals(a: &Inventory, b: &Inventory) -> BTreeMap<ItemId, u64> {
    let mut totals = BTreeMap::new();
    for (item, count) in a.item_totals().into_iter().chain(b.item_totals()) {
        *totals.entry(item).or_insert(0) += count;
    }
    // Prune zero entries so a fully drained item compares equal to an
    // expectation that never recorded it.
    totals.retain(|_, v| *v > 0);
    totals
}

fn rand_coord(rng: &mut SplitMix64) -> f64 {
    // -100.0..100.0 in 0.5 steps: crosses chunk boundaries often.
    (rng.next_below(401) as f64 - 100.0) * 0.5
}

fn run_fuzz(seed: u64) {
    let mut rng = SplitMix64::new(seed);
    let mut inv_a = Inventory::new(12);
    let mut inv_b = Inventory::new(8);
    let mut entities = EntityTable::new();
    let mut expected: BTreeMap<ItemId, u64> = BTreeMap::new();
    let mut live_ids: Vec<EntityId> = Vec::new();
    let mut stale_ids: Vec<EntityId> = Vec::new();

    for step in 0..STEPS {
        match rng.next_below(10) {
            // 0-1: insert into A or B.
            0 | 1 => {
                let item = ItemId(rng.next_below(ITEM_KINDS) as u32);
                let count = (rng.next_below(20) + 1) as u16;
                let max_stack = match rng.next_below(3) {
                    0 => 16,
                    1 => 64,
                    _ => 8,
                };
                let leftover = if rng.next_below(2) == 0 {
                    inv_a.insert(item, count, max_stack)
                } else {
                    inv_b.insert(item, count, max_stack)
                };
                let added = u64::from(count - leftover);
                *expected.entry(item).or_insert(0) += added;
            }
            // 2: take from A or B.
            2 => {
                let in_a = rng.next_below(2) == 0;
                let (inv, slots) = if in_a {
                    (&mut inv_a, 12)
                } else {
                    (&mut inv_b, 8)
                };
                let slot = rng.next_below(slots) as usize;
                let amount = (rng.next_below(20) + 1) as u16;
                if let Some(taken) = inv.take(slot, amount) {
                    let entry = expected.entry(taken.item).or_insert(0);
                    *entry = entry.saturating_sub(u64::from(taken.count));
                }
            }
            // 3: swap slots within one inventory.
            3 => {
                let x = rng.next_below(12) as usize;
                let y = rng.next_below(12) as usize;
                if rng.next_below(2) == 0 {
                    inv_a.swap_slots(x, y).expect("bounds within A");
                } else {
                    inv_b
                        .swap_slots(x % 8, y % 8)
                        .expect("bounds within B");
                }
            }
            // 4: transfer A -> B or B -> A.
            4 => {
                let amount = (rng.next_below(24) + 1) as u16;
                if rng.next_below(2) == 0 {
                    let src = rng.next_below(12) as usize;
                    let dst = rng.next_below(8) as usize;
                    inv_a
                        .transfer_to(src, &mut inv_b, dst, amount)
                        .expect("bounds A->B");
                } else {
                    let src = rng.next_below(8) as usize;
                    let dst = rng.next_below(12) as usize;
                    inv_b
                        .transfer_to(src, &mut inv_a, dst, amount)
                        .expect("bounds B->A");
                }
            }
            // 5: spawn an entity (preferred when below the live cap).
            5 => {
                if live_ids.len() < MAX_ENTITY_LIVE {
                    let kind = rng.next_below(8) as u16;
                    let pos = [rand_coord(&mut rng), 64.0, rand_coord(&mut rng)];
                    let vel = [rand_coord(&mut rng) * 0.1, 0.0, rand_coord(&mut rng) * 0.1];
                    let id = entities.spawn(kind, pos, vel).expect("finite spawn");
                    // A fresh spawn must never resurrect a stale handle.
                    for stale in &stale_ids {
                        assert!(
                            entities.get(*stale).is_none(),
                            "stale {stale:?} resolved after respawn at step {step}"
                        );
                    }
                    live_ids.push(id);
                }
            }
            // 6: despawn a random live entity; its ID goes stale.
            6 => {
                if !live_ids.is_empty() {
                    let pick = rng.next_below(live_ids.len() as u64) as usize;
                    let id = live_ids.swap_remove(pick);
                    assert!(entities.despawn(id), "live id {id:?} must despawn");
                    assert!(
                        entities.get(id).is_none(),
                        "despawned {id:?} still resolves at step {step}"
                    );
                    stale_ids.push(id);
                }
            }
            // 7: move a random live entity (finite, often cross-chunk).
            7 => {
                if !live_ids.is_empty() {
                    let pick = rng.next_below(live_ids.len() as u64) as usize;
                    let id = live_ids[pick];
                    let pos = [rand_coord(&mut rng), 64.0, rand_coord(&mut rng)];
                    let vel = [rand_coord(&mut rng) * 0.1, 0.0, rand_coord(&mut rng) * 0.1];
                    entities.set_motion(id, pos, vel).expect("finite live motion");
                    assert_eq!(
                        entities.get(id).unwrap().chunk,
                        mchyper_core::BlockPos::new(
                            pos[0].floor() as i32,
                            pos[1].floor() as i32,
                            pos[2].floor() as i32,
                        )
                        .chunk(),
                        "chunk must track position at step {step}"
                    );
                }
            }
            // 8: non-finite spawn/motion must be rejected, state intact.
            8 => {
                let bad = if rng.next_below(2) == 0 {
                    f64::NAN
                } else {
                    f64::INFINITY
                };
                assert_eq!(
                    entities.spawn(1, [bad, 0.0, 0.0], [0.0; 3]),
                    Err(EntityError::NonFiniteCoordinate)
                );
                if !live_ids.is_empty() {
                    let id = live_ids[rng.next_below(live_ids.len() as u64) as usize];
                    assert_eq!(
                        entities.set_motion(id, [0.0, bad, 0.0], [0.0; 3]),
                        Err(EntityError::NonFiniteCoordinate)
                    );
                    // The rejected motion must leave the record untouched.
                    let record = entities.get(id).expect("still live");
                    assert!(
                        record.pos.iter().chain(&record.vel).all(|v| v.is_finite()),
                        "rejected motion corrupted record at step {step}"
                    );
                }
            }
            // 9: entity lookups — live resolves, chunk index agrees.
            _ => {
                if !live_ids.is_empty() {
                    let id = live_ids[rng.next_below(live_ids.len() as u64) as usize];
                    let record = entities.get(id).expect("tracked live id resolves");
                    let bucket = entities.entities_in_chunk(record.chunk);
                    assert!(
                        bucket.contains(&id),
                        "live {id:?} missing from its chunk bucket at step {step}"
                    );
                }
                // Random stale handles must never resolve, sampled each step.
                if !stale_ids.is_empty() {
                    let stale = stale_ids[rng.next_below(stale_ids.len() as u64) as usize];
                    assert!(
                        entities.get(stale).is_none(),
                        "stale {stale:?} resolved at step {step}"
                    );
                }
            }
        }

        // Mandatory per-step proofs.
        let expected_pruned: BTreeMap<ItemId, u64> = expected
            .iter()
            .filter(|(_, v)| **v > 0)
            .map(|(k, v)| (*k, *v))
            .collect();
        assert_eq!(
            combined_totals(&inv_a, &inv_b),
            expected_pruned,
            "item conservation broken at step {step} (seed {seed:#x})"
        );
        inv_a
            .check_invariants()
            .unwrap_or_else(|e| panic!("inv_a invariant broken at step {step}: {e}"));
        inv_b
            .check_invariants()
            .unwrap_or_else(|e| panic!("inv_b invariant broken at step {step}: {e}"));
        entities
            .check_invariants()
            .unwrap_or_else(|e| panic!("entity invariant broken at step {step}: {e}"));
    }

    // Final sweep: every saved stale ID is dead, every live ID resolves.
    for stale in &stale_ids {
        assert!(entities.get(*stale).is_none());
    }
    for id in &live_ids {
        assert!(entities.get(*id).is_some());
    }
    assert_eq!(entities.live_count(), live_ids.len());
}

#[test]
fn property_fuzz_10k_seed_8849_0001() {
    run_fuzz(0x8849_0001);
}

#[test]
fn property_fuzz_10k_seed_0c49_0002() {
    run_fuzz(0x0C49_0002);
}

/// Every planted corruption must be caught by `check_invariants`
/// (or, for a silent item drop, by the conservation totals).
#[test]
fn planted_bugs_are_caught() {
    // (a) Inventory corruptions.
    let mut inv = Inventory::new(4);
    assert_eq!(inv.insert(ItemId(3), 10, 16), 0);
    inv.check_invariants().unwrap();
    let good_totals = inv.item_totals();

    // Zero-count stack present.
    inv.slots[0] = Some(ItemStack {
        item: ItemId(3),
        count: 0,
        max_stack: 16,
    });
    assert!(inv.check_invariants().is_err(), "zero-count stack not caught");
    inv.slots[0] = Some(ItemStack {
        item: ItemId(3),
        count: 10,
        max_stack: 16,
    });

    // Count exceeds max_stack.
    inv.slots[0] = Some(ItemStack {
        item: ItemId(3),
        count: 17,
        max_stack: 16,
    });
    assert!(inv.check_invariants().is_err(), "count > max_stack not caught");
    inv.slots[0] = Some(ItemStack {
        item: ItemId(3),
        count: 10,
        max_stack: 16,
    });

    // Silent drop of one item: invariants still hold, but the
    // conservation totals must disagree with the known-good totals.
    inv.slots[0] = Some(ItemStack {
        item: ItemId(3),
        count: 9,
        max_stack: 16,
    });
    assert!(inv.check_invariants().is_ok());
    assert_ne!(inv.item_totals(), good_totals, "dropped item not caught");
    inv.slots[0] = Some(ItemStack {
        item: ItemId(3),
        count: 10,
        max_stack: 16,
    });
    assert_eq!(inv.item_totals(), good_totals);

    // Selected hotbar out of bounds.
    inv.selected_hotbar = 4;
    assert!(inv.check_invariants().is_err(), "bad hotbar not caught");
    inv.selected_hotbar = 0;
    inv.check_invariants().unwrap();

    // (b) Entity corruptions.
    let mut table = EntityTable::new();
    let id = table.spawn(1, [8.0, 64.0, 8.0], [0.0; 3]).unwrap();
    table.check_invariants().unwrap();
    let chunk = ChunkPos::new(0, 0);
    assert_eq!(table.entities_in_chunk(chunk), &[id]);

    // Dangling/stale ID planted in the spatial bucket.
    let dangling = EntityId {
        index: 999,
        generation: 0,
    };
    table.chunk_index.entry(chunk).or_default().push(dangling);
    assert!(table.check_invariants().is_err(), "dangling bucket entry not caught");
    table.chunk_index.get_mut(&chunk).unwrap().retain(|&x| x != dangling);

    // Duplicate live ID planted in a wrong bucket.
    table
        .chunk_index
        .entry(ChunkPos::new(3, 3))
        .or_default()
        .push(id);
    assert!(table.check_invariants().is_err(), "duplicated/wrong-bucket id not caught");
    table.chunk_index.remove(&ChunkPos::new(3, 3));
    table.check_invariants().unwrap();

    // Stale-generation ID planted in the bucket.
    let stale = EntityId {
        index: id.index,
        generation: id.generation + 1,
    };
    table.chunk_index.entry(chunk).or_default().push(stale);
    assert!(table.check_invariants().is_err(), "stale bucket entry not caught");
    table.chunk_index.get_mut(&chunk).unwrap().retain(|&x| x != stale);
    table.check_invariants().unwrap();

    // NaN velocity on the live record.
    table.slots[id.index as usize]
        .as_mut()
        .unwrap()
        .vel = [f64::NAN, 0.0, 0.0];
    assert!(table.check_invariants().is_err(), "NaN velocity not caught");
    table.slots[id.index as usize].as_mut().unwrap().vel = [0.0; 3];
    table.check_invariants().unwrap();

    // Stored chunk disagrees with position.
    table.slots[id.index as usize].as_mut().unwrap().chunk = ChunkPos::new(9, 9);
    assert!(table.check_invariants().is_err(), "chunk mismatch not caught");
}
