//! Pure-Rust C-ABI gameplay thunks (`570..=596`), disjoint from
//! `host_abi` (`1..=203`), `mc_thunks` (`301..=334`), `opt_hooks`
//! (`402..=411`), `stdlib_thunks` (`501..=519`), `capability_thunks`
//! (`520..=532`), and `energy_fluid_thunks` (`540..=563`).
//!
//! Subsystems:
//! - Entity AI (`570..=579`): `F9` O(1) spatial hash grid + `F10`
//!   trapped-mob exponential backoff woken on exact
//!   `CapabilityTable::world_version()` bumps.
//! - Crafting Stations (`580..=586`): `F11` O(1) recipe index by input
//!   item hash + `F5` idle sleep + atomic item/FE conservation.
//! - Multiblock Controllers (`590..=596`): O(1) `world_version`-cached
//!   shell/core validation + exact fuel/FE conservation (`40 FE / mB`).
//!
//! Every hook shares the uniform `extern "C" fn(*mut (), i32, i32) -> i32`
//! signature over a live [`McRuntime`] and fails closed with `-1` on a
//! null context or invalid handle/arguments.

use crate::FastBuildHasher;
use crate::capability_thunks::CapabilityTable;
use crate::host_abi::{HostHookFn, HostWorld};
use crate::mc_thunks::{McRuntime, rt_mut};
use mchyper_core::BlockPos;
use std::collections::HashMap;

/// Entity spawn hook id (`arg0 = type_hash`, `arg1 = packed_xz`; `y`
/// from `pending_value`, default `64` -> `entity_handle >= 1`).
pub const HOOK_ENTITY_SPAWN: u32 = 570;
/// Entity X coordinate read hook id (`arg0 = entity_handle`).
pub const HOOK_ENTITY_GET_X: u32 = 571;
/// Entity Y coordinate read hook id (`arg0 = entity_handle`).
pub const HOOK_ENTITY_GET_Y: u32 = 572;
/// Entity Z coordinate read hook id (`arg0 = entity_handle`).
pub const HOOK_ENTITY_GET_Z: u32 = 573;
/// Entity 1-step movement hook id (`arg0 = entity_handle`,
/// `arg1 = packed_dx_dz`; `dy` from `pending_value` -> `1`/`0`).
pub const HOOK_ENTITY_STEP_MOVE: u32 = 574;
/// Entity `F9` spatial-grid nearby query hook id (`arg0 = entity_handle`,
/// `arg1 = radius` -> count of alive other entities within `radius`).
pub const HOOK_ENTITY_QUERY_NEARBY: u32 = 575;
/// Entity `F10` greedy path step with trapped backoff hook id
/// (`arg0 = entity_handle`, `arg1 = packed_goal_xz`; `goal_y` from
/// `pending_value` -> `1` moved, `0` at goal, `-1` blocked/backoff).
pub const HOOK_ENTITY_PATH_STEP_F10: u32 = 576;
/// Entity current backoff window read hook id (`arg0 = entity_handle`).
pub const HOOK_ENTITY_GET_BACKOFF_TICKS: u32 = 577;
/// Entity skipped path evaluations counter hook id (`arg0 = entity_handle`).
pub const HOOK_ENTITY_SKIPPED_PATH_EVALS: u32 = 578;
/// Entity health update hook id (`arg0 = entity_handle`, `arg1 = hp_x100`
/// -> previous `hp_x100`; `<= 0` marks dead and removes from grid).
pub const HOOK_ENTITY_SET_HEALTH: u32 = 579;

/// Crafting recipe registration hook id (`arg0 = in_item_hash`,
/// `arg1 = out_item_hash`; `in_count` from `pending_slot`, `out_count`
/// from `pending_value`, both clamped `>= 1` -> `recipe_id >= 1`).
pub const HOOK_CRAFT_REGISTER_RECIPE: u32 = 580;
/// Crafting recipe cost configuration hook id (`arg0 = recipe_id`,
/// `arg1 = fe_cost`; `ticks_needed` from `pending_value`, min `1` -> `1`).
pub const HOOK_CRAFT_SET_RECIPE_COST: u32 = 581;
/// Crafting O(1) `F11` recipe lookup hook id (`arg0 = in_item_hash`,
/// `arg1 = count` -> `recipe_id` or `-1`).
pub const HOOK_CRAFT_MATCH_INPUT: u32 = 582;
/// Crafting station creation hook id (`arg0 = in_inv_h`,
/// `arg1 = out_inv_h`; `energy_h` from `pending_value`, `0` = unpowered).
pub const HOOK_CRAFT_STATION_NEW: u32 = 583;
/// Crafting station tick hook id (`arg0 = station_handle`, `arg1 = 0` ->
/// `0` idle/sleep, `1` processing, `2` completed).
pub const HOOK_CRAFT_STATION_TICK: u32 = 584;
/// Crafting station progress read hook id (`arg0 = station_handle`).
pub const HOOK_CRAFT_STATION_PROGRESS: u32 = 585;
/// Crafting station completed-crafts read hook id (`arg0 = station_handle`).
pub const HOOK_CRAFT_STATION_COMPLETED: u32 = 586;

/// Multiblock controller creation hook id (`arg0 = packed_min_xz`,
/// `arg1 = packed_max_xz`; `min_y` from `pending_slot`, `max_y` from
/// `pending_value` -> `mb_handle >= 1`).
pub const HOOK_MULTIBLOCK_NEW: u32 = 590;
/// Multiblock O(1) `world_version`-cached validation hook id
/// (`arg0 = mb_handle`, `arg1 = required_frame_state`;
/// `required_core_state` from `pending_value` -> `1` formed, `0` unformed).
pub const HOOK_MULTIBLOCK_VALIDATE: u32 = 591;
/// Multiblock port attachment hook id (`arg0 = mb_handle`,
/// `arg1 = fuel_fluid_h`; `energy_out_h` from `pending_value` -> `1`).
pub const HOOK_MULTIBLOCK_ATTACH_PORTS: u32 = 592;
/// Multiblock tick hook id (`arg0 = mb_handle`, `arg1 = burn_rate_mb` ->
/// FE generated = `burn_rate_mb * 40`, or `0` if unformed/empty/full).
pub const HOOK_MULTIBLOCK_TICK: u32 = 593;
/// Multiblock cached formation read hook id (`arg0 = mb_handle` -> `1`/`0`).
pub const HOOK_MULTIBLOCK_IS_FORMED: u32 = 594;
/// Multiblock cumulative FE generated read hook id (`arg0 = mb_handle`).
pub const HOOK_MULTIBLOCK_TOTAL_FE: u32 = 595;
/// Multiblock full-scan validation count read hook id (`arg0 = mb_handle`).
pub const HOOK_MULTIBLOCK_VALIDATIONS: u32 = 596;

/// Default Y coordinate for [`HOOK_ENTITY_SPAWN`] when `pending_value == 0`.
pub const ENTITY_DEFAULT_Y: i32 = 64;
/// Default entity HP in hundredths (20.0 HP).
pub const ENTITY_DEFAULT_HP_X100: i32 = 2000;
/// Maximum `F10` exponential backoff period in ticks.
pub const F10_MAX_BACKOFF_TICKS: i32 = 64;
/// Spatial hash grid cell shift (16×16×16 cells).
const SPATIAL_CELL_SHIFT: i32 = 4;
/// Default crafting recipe FE cost.
pub const CRAFT_DEFAULT_FE_COST: i32 = 100;
/// Default crafting recipe duration in ticks.
pub const CRAFT_DEFAULT_TICKS_NEEDED: i32 = 4;
/// FE generated per mB of fuel burned by a multiblock reactor.
pub const MULTIBLOCK_FE_PER_MB: i32 = 40;
/// Maximum bounding-box volume accepted by [`HOOK_MULTIBLOCK_NEW`].
const MAX_MULTIBLOCK_VOLUME: i64 = 262_144;

/// Packs signed 16-bit `(x, z)` coordinates into one `i32` (`(x << 16) | (z & 0xFFFF)`).
pub const fn pack_xz(x: i32, z: i32) -> i32 {
    (x << 16) | (z & 0xFFFF)
}

/// Unpacks `(x, z)` from a packed `i32` produced by [`pack_xz`], sign-extending both halves.
pub const fn unpack_xz(packed: i32) -> (i32, i32) {
    (packed >> 16, (packed << 16) >> 16)
}

const fn cell_of(pos: BlockPos) -> (i32, i32, i32) {
    (
        pos.x >> SPATIAL_CELL_SHIFT,
        pos.y >> SPATIAL_CELL_SHIFT,
        pos.z >> SPATIAL_CELL_SHIFT,
    )
}

/// Live or dead entity tracked by the `F9`/`F10` AI subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityRecord {
    /// Mod-defined entity type hash.
    pub type_hash: i32,
    /// Current integer block position.
    pub pos: BlockPos,
    /// Health in hundredths (`<= 0` means dead).
    pub hp_x100: i32,
    /// Whether the entity is alive and indexed in the spatial grid.
    pub alive: bool,
    /// Current `F10` exponential backoff window (`0`, `2`, `4`, ..., `64`).
    pub backoff_ticks: i32,
    /// Remaining ticks to skip before the next `F10` path evaluation.
    pub backoff_remaining: i32,
    /// Total path evaluations skipped via `F10` backoff.
    pub skipped_path_evals: i32,
    /// Last `CapabilityTable::world_version()` observed by `F10`.
    pub last_world_version: u64,
}

/// Registered crafting recipe indexed O(1) by `in_item_hash`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CraftRecipe {
    /// 1-based recipe identifier.
    pub id: i32,
    /// Required input item hash/id (`> 0`).
    pub in_item_hash: i32,
    /// Required input item count (`>= 1`).
    pub in_count: i32,
    /// Produced output item hash/id (`> 0`).
    pub out_item_hash: i32,
    /// Produced output item count (`>= 1`).
    pub out_count: i32,
    /// Total FE cost per craft (`>= 0`).
    pub fe_cost: i32,
    /// Total ticks required per craft (`>= 1`).
    pub ticks_needed: i32,
}

/// Stateful crafting station connected to capability inventories and optional FE buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CraftStation {
    /// Input `IItemHandler` handle.
    pub in_inv_h: i32,
    /// Output `IItemHandler` handle.
    pub out_inv_h: i32,
    /// Optional `IEnergyStorage` handle (`0` = unpowered).
    pub energy_h: i32,
    /// Currently active recipe id, if mid-craft.
    pub active_recipe_id: Option<i32>,
    /// Elapsed ticks on the active craft.
    pub progress_ticks: i32,
    /// FE already drained toward the active craft.
    pub fe_paid: i32,
    /// Total completed crafts.
    pub completed_crafts: i32,
}

/// Multiblock controller with `world_version`-cached shell/core validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultiblockController {
    /// Inclusive minimum corner.
    pub min: BlockPos,
    /// Inclusive maximum corner.
    pub max: BlockPos,
    /// Attached fuel `IFluidHandler` handle (`0` = unattached).
    pub fuel_fluid_h: i32,
    /// Attached energy `IEnergyStorage` handle (`0` = unattached).
    pub energy_out_h: i32,
    /// Last `world_version` at which a full scan ran.
    pub last_validated_version: Option<u64>,
    /// Frame state id used in the cached validation.
    pub last_frame_state: i32,
    /// Core state id used in the cached validation.
    pub last_core_state: i32,
    /// Cached formation status.
    pub is_formed: bool,
    /// Number of full bounding-box scans executed.
    pub validations_run: i32,
    /// Cumulative FE generated across all ticks.
    pub total_fe_generated: i32,
}

/// Runtime-owned Entity AI, Crafting Station, and Multiblock state.
#[derive(Debug, Default)]
pub struct GameplayTable {
    /// Entities indexed by `entity_handle - 1`.
    pub entities: Vec<EntityRecord>,
    /// `F9` spatial hash grid mapping 16³ cell -> alive entity handles.
    pub spatial_grid: HashMap<(i32, i32, i32), Vec<i32>, FastBuildHasher>,
    /// Crafting recipes indexed by `recipe_id - 1`.
    pub recipes: Vec<CraftRecipe>,
    /// `F11` O(1) index from `in_item_hash` -> `recipe_id`.
    pub recipes_by_input: HashMap<i32, i32, FastBuildHasher>,
    /// Crafting stations indexed by `station_handle - 1`.
    pub stations: Vec<CraftStation>,
    /// Multiblock controllers indexed by `mb_handle - 1`.
    pub multiblocks: Vec<MultiblockController>,
}

impl GameplayTable {
    /// Creates an empty gameplay runtime table.
    pub fn new() -> Self {
        Self::default()
    }

    fn entity(&self, handle: i32) -> Option<&EntityRecord> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.entities.get(index)
    }

    fn entity_mut(&mut self, handle: i32) -> Option<&mut EntityRecord> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.entities.get_mut(index)
    }

    fn recipe(&self, id: i32) -> Option<&CraftRecipe> {
        let index = usize::try_from(id.checked_sub(1)?).ok()?;
        self.recipes.get(index)
    }

    fn recipe_mut(&mut self, id: i32) -> Option<&mut CraftRecipe> {
        let index = usize::try_from(id.checked_sub(1)?).ok()?;
        self.recipes.get_mut(index)
    }

    fn station(&self, handle: i32) -> Option<&CraftStation> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.stations.get(index)
    }

    fn station_mut(&mut self, handle: i32) -> Option<&mut CraftStation> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.stations.get_mut(index)
    }

    fn multiblock(&self, handle: i32) -> Option<&MultiblockController> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.multiblocks.get(index)
    }

    fn multiblock_mut(&mut self, handle: i32) -> Option<&mut MultiblockController> {
        let index = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.multiblocks.get_mut(index)
    }

    fn grid_insert(&mut self, handle: i32, pos: BlockPos) {
        self.spatial_grid.entry(cell_of(pos)).or_default().push(handle);
    }

    fn grid_remove(&mut self, handle: i32, pos: BlockPos) {
        let cell = cell_of(pos);
        if let Some(bucket) = self.spatial_grid.get_mut(&cell) {
            if let Some(idx) = bucket.iter().position(|&h| h == handle) {
                bucket.swap_remove(idx);
            }
            if bucket.is_empty() {
                self.spatial_grid.remove(&cell);
            }
        }
    }

    fn move_entity_to(&mut self, handle: i32, new_pos: BlockPos) {
        let old_pos = match self.entity_mut(handle) {
            Some(entity) => {
                let prev = entity.pos;
                entity.pos = new_pos;
                prev
            }
            None => return,
        };
        if cell_of(old_pos) != cell_of(new_pos) {
            self.grid_remove(handle, old_pos);
            self.grid_insert(handle, new_pos);
        }
    }

    /// Spawns an entity at `(x, y, z)`, returning its 1-based handle.
    pub fn spawn_entity(&mut self, type_hash: i32, pos: BlockPos, world_version: u64) -> Option<i32> {
        let handle = i32::try_from(self.entities.len() + 1).ok()?;
        self.entities.push(EntityRecord {
            type_hash,
            pos,
            hp_x100: ENTITY_DEFAULT_HP_X100,
            alive: true,
            backoff_ticks: 0,
            backoff_remaining: 0,
            skipped_path_evals: 0,
            last_world_version: world_version,
        });
        self.grid_insert(handle, pos);
        Some(handle)
    }

    /// Counts alive entities (excluding `handle` itself) within Euclidean `radius`.
    pub fn query_nearby(&self, handle: i32, radius: i32) -> Option<i32> {
        if radius < 0 {
            return None;
        }
        let origin = self.entity(handle)?;
        if !origin.alive {
            return None;
        }
        let origin_pos = origin.pos;
        let r_sq = i64::from(radius) * i64::from(radius);
        let min_cell = cell_of(BlockPos::new(
            origin_pos.x.saturating_sub(radius),
            origin_pos.y.saturating_sub(radius),
            origin_pos.z.saturating_sub(radius),
        ));
        let max_cell = cell_of(BlockPos::new(
            origin_pos.x.saturating_add(radius),
            origin_pos.y.saturating_add(radius),
            origin_pos.z.saturating_add(radius),
        ));
        let span_x = i128::from(max_cell.0) - i128::from(min_cell.0) + 1;
        let span_y = i128::from(max_cell.1) - i128::from(min_cell.1) + 1;
        let span_z = i128::from(max_cell.2) - i128::from(min_cell.2) + 1;
        let query_cells = span_x * span_y * span_z;

        let mut count: i32 = 0;
        let mut accumulate = |bucket: &[i32]| {
            for &other_h in bucket {
                if other_h == handle {
                    continue;
                }
                if let Some(other) = self.entity(other_h)
                    && other.alive
                {
                    let dx = i64::from(other.pos.x) - i64::from(origin_pos.x);
                    let dy = i64::from(other.pos.y) - i64::from(origin_pos.y);
                    let dz = i64::from(other.pos.z) - i64::from(origin_pos.z);
                    if dx * dx + dy * dy + dz * dz <= r_sq {
                        count = count.saturating_add(1);
                    }
                }
            }
        };

        if query_cells <= i128::try_from(self.spatial_grid.len()).unwrap_or(i128::MAX) {
            for cx in min_cell.0..=max_cell.0 {
                for cy in min_cell.1..=max_cell.1 {
                    for cz in min_cell.2..=max_cell.2 {
                        if let Some(bucket) = self.spatial_grid.get(&(cx, cy, cz)) {
                            accumulate(bucket);
                        }
                    }
                }
            }
        } else {
            for ((cx, cy, cz), bucket) in &self.spatial_grid {
                if (min_cell.0..=max_cell.0).contains(cx)
                    && (min_cell.1..=max_cell.1).contains(cy)
                    && (min_cell.2..=max_cell.2).contains(cz)
                {
                    accumulate(bucket);
                }
            }
        }
        Some(count)
    }
}

fn block_state(runtime: &McRuntime, pos: BlockPos) -> i32 {
    if runtime.capability_table.blocks.contains_key(&pos) {
        runtime.capability_table.get_block(pos)
    } else {
        runtime.world.get_block(pos)
    }
}

fn greedy_candidates(pos: BlockPos, goal: BlockPos) -> [Option<BlockPos>; 3] {
    let dx = goal.x - pos.x;
    let dy = goal.y - pos.y;
    let dz = goal.z - pos.z;
    let mut axes = [
        (dx.abs(), (dx.signum(), 0, 0)),
        (dz.abs(), (0, 0, dz.signum())),
        (dy.abs(), (0, dy.signum(), 0)),
    ];
    axes.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out = [None, None, None];
    for (idx, (dist, (sx, sy, sz))) in axes.into_iter().enumerate() {
        if dist > 0 {
            out[idx] = Some(BlockPos::new(pos.x + sx, pos.y + sy, pos.z + sz));
        }
    }
    out
}

fn find_matching_slot_recipe(
    cap: &CapabilityTable,
    gameplay: &GameplayTable,
    in_inv_h: i32,
) -> Option<CraftRecipe> {
    let handler = cap.handler(in_inv_h)?;
    for slot in &handler.slots {
        if slot.is_empty() {
            continue;
        }
        if let Some(&recipe_id) = gameplay.recipes_by_input.get(&slot.item_id)
            && let Some(&recipe) = gameplay.recipe(recipe_id)
        {
            let available: i32 = handler
                .slots
                .iter()
                .filter(|s| s.item_id == recipe.in_item_hash)
                .fold(0_i32, |acc, s| acc.saturating_add(s.count));
            if available >= recipe.in_count {
                return Some(recipe);
            }
        }
    }
    None
}

fn transfer_extract_total(
    cap: &mut CapabilityTable,
    handle: i32,
    item_id: i32,
    amount: i32,
    simulate: bool,
) -> bool {
    let Some(num_slots) = cap.get_slots(handle) else {
        return false;
    };
    let mut remaining = amount;
    for slot in 0..num_slots {
        if cap.get_slot_item(handle, slot) != Some(item_id) {
            continue;
        }
        let Some((extracted, _)) = cap.extract_item(handle, slot, remaining, simulate) else {
            return false;
        };
        remaining -= extracted;
        if remaining == 0 {
            return true;
        }
    }
    remaining == 0
}

fn transfer_insert_total(
    cap: &mut CapabilityTable,
    handle: i32,
    item_id: i32,
    amount: i32,
    simulate: bool,
) -> bool {
    let Some(num_slots) = cap.get_slots(handle) else {
        return false;
    };
    let mut remaining = amount;
    for slot in 0..num_slots {
        let Some(after) = cap.insert_item(handle, slot, item_id, remaining, simulate) else {
            return false;
        };
        remaining = after;
        if remaining == 0 {
            return true;
        }
    }
    remaining == 0
}

fn validate_multiblock_cached(
    runtime: &mut McRuntime,
    mb_handle: i32,
    required_frame_state: i32,
    required_core_state: i32,
) -> Option<bool> {
    if required_frame_state <= 0 {
        return None;
    }
    let world_version = runtime.capability_table.world_version();
    let mb_snapshot = *runtime.gameplay_table.multiblock(mb_handle)?;
    if mb_snapshot.last_validated_version == Some(world_version)
        && mb_snapshot.last_frame_state == required_frame_state
        && mb_snapshot.last_core_state == required_core_state
    {
        return Some(mb_snapshot.is_formed);
    }

    let min = mb_snapshot.min;
    let max = mb_snapshot.max;
    let mut formed = true;
    'scan: for x in min.x..=max.x {
        for y in min.y..=max.y {
            for z in min.z..=max.z {
                let is_shell = x == min.x
                    || x == max.x
                    || y == min.y
                    || y == max.y
                    || z == min.z
                    || z == max.z;
                let expected = if is_shell {
                    required_frame_state
                } else {
                    required_core_state
                };
                if block_state(runtime, BlockPos::new(x, y, z)) != expected {
                    formed = false;
                    break 'scan;
                }
            }
        }
    }

    let mb = runtime.gameplay_table.multiblock_mut(mb_handle)?;
    mb.last_validated_version = Some(world_version);
    mb.last_frame_state = required_frame_state;
    mb.last_core_state = required_core_state;
    mb.is_formed = formed;
    mb.validations_run = mb.validations_run.saturating_add(1);
    Some(formed)
}

// ------------------------------------------------------------ Entity AI (570..=579)

/// Spawns an entity (`arg0 = type_hash`, `arg1 = packed_xz`, `y` from
/// `pending_value` or default `64`); returns `entity_handle >= 1`, or `-1`.
pub extern "C" fn mchyper_entity_spawn(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let (x, z) = unpack_xz(arg1);
    let y = if runtime.pending_value == 0 {
        ENTITY_DEFAULT_Y
    } else {
        runtime.pending_value
    };
    let world_version = runtime.capability_table.world_version();
    runtime
        .gameplay_table
        .spawn_entity(arg0, BlockPos::new(x, y, z), world_version)
        .unwrap_or(-1)
}

/// Reads entity X coordinate (`arg0 = entity_handle`), or `-1`.
pub extern "C" fn mchyper_entity_get_x(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .entity(arg0)
        .map_or(-1, |e| e.pos.x)
}

/// Reads entity Y coordinate (`arg0 = entity_handle`), or `-1`.
pub extern "C" fn mchyper_entity_get_y(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .entity(arg0)
        .map_or(-1, |e| e.pos.y)
}

/// Reads entity Z coordinate (`arg0 = entity_handle`), or `-1`.
pub extern "C" fn mchyper_entity_get_z(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .entity(arg0)
        .map_or(-1, |e| e.pos.z)
}

/// Attempts a 1-step relative move (`arg0 = entity_handle`,
/// `arg1 = packed_dx_dz`, `dy` from `pending_value`); returns `1` if
/// destination is passable, `0` if solid, or `-1` on invalid/dead entity.
pub extern "C" fn mchyper_entity_step_move(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(&entity) = runtime.gameplay_table.entity(arg0) else {
        return -1;
    };
    if !entity.alive {
        return -1;
    }
    let (dx, dz) = unpack_xz(arg1);
    let dy = runtime.pending_value;
    let next_pos = BlockPos::new(
        entity.pos.x.saturating_add(dx),
        entity.pos.y.saturating_add(dy),
        entity.pos.z.saturating_add(dz),
    );
    if block_state(runtime, next_pos) != 0 {
        return 0;
    }
    runtime.gameplay_table.move_entity_to(arg0, next_pos);
    1
}

/// Counts alive entities (excluding `arg0`) within `arg1` blocks via the
/// `F9` spatial hash grid, or `-1` on invalid input/dead entity.
pub extern "C" fn mchyper_entity_query_nearby(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .query_nearby(arg0, arg1)
        .unwrap_or(-1)
}

/// Executes one `F10` greedy path step (`arg0 = entity_handle`,
/// `arg1 = packed_goal_xz`, `goal_y` from `pending_value`, defaulting
/// to current `y` if `0`); returns `1` stepped, `0` at goal, `-1`
/// blocked/backoff/invalid.
pub extern "C" fn mchyper_entity_path_step_f10(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let world_version = runtime.capability_table.world_version();
    let (gx, gz) = unpack_xz(arg1);
    let pending_goal_y = runtime.pending_value;

    let Some(entity_snapshot) = runtime.gameplay_table.entity(arg0).copied() else {
        return -1;
    };
    if !entity_snapshot.alive {
        return -1;
    }
    let goal_y = if pending_goal_y == 0 {
        entity_snapshot.pos.y
    } else {
        pending_goal_y
    };
    let goal = BlockPos::new(gx, goal_y, gz);

    let mut entity = entity_snapshot;
    if entity.last_world_version != world_version {
        entity.backoff_ticks = 0;
        entity.backoff_remaining = 0;
        entity.last_world_version = world_version;
    }
    if entity.backoff_remaining > 0 {
        entity.backoff_remaining -= 1;
        entity.skipped_path_evals = entity.skipped_path_evals.saturating_add(1);
        if let Some(slot) = runtime.gameplay_table.entity_mut(arg0) {
            *slot = entity;
        }
        return -1;
    }

    if entity.pos == goal {
        entity.backoff_ticks = 0;
        entity.backoff_remaining = 0;
        if let Some(slot) = runtime.gameplay_table.entity_mut(arg0) {
            *slot = entity;
        }
        return 0;
    }

    for candidate in greedy_candidates(entity.pos, goal).into_iter().flatten() {
        if block_state(runtime, candidate) == 0 {
            if let Some(slot) = runtime.gameplay_table.entity_mut(arg0) {
                entity.backoff_ticks = 0;
                entity.backoff_remaining = 0;
                *slot = entity;
            }
            runtime.gameplay_table.move_entity_to(arg0, candidate);
            return 1;
        }
    }

    let next_backoff = if entity.backoff_ticks == 0 {
        2
    } else {
        (entity.backoff_ticks.saturating_mul(2)).min(F10_MAX_BACKOFF_TICKS)
    };
    entity.backoff_ticks = next_backoff;
    entity.backoff_remaining = next_backoff;
    entity.last_world_version = world_version;
    if let Some(slot) = runtime.gameplay_table.entity_mut(arg0) {
        *slot = entity;
    }
    -1
}

/// Reads current `F10` backoff window in ticks (`arg0 = entity_handle`), or `-1`.
pub extern "C" fn mchyper_entity_get_backoff_ticks(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .entity(arg0)
        .map_or(-1, |e| e.backoff_ticks)
}

/// Reads total skipped path evaluations (`arg0 = entity_handle`), or `-1`.
pub extern "C" fn mchyper_entity_skipped_path_evals(
    ctx: *mut (),
    arg0: i32,
    _arg1: i32,
) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .entity(arg0)
        .map_or(-1, |e| e.skipped_path_evals)
}

/// Updates entity health (`arg0 = entity_handle`, `arg1 = hp_x100`);
/// returns previous `hp_x100`, or `-1`. When `<= 0`, marks dead and
/// removes from the spatial grid.
pub extern "C" fn mchyper_entity_set_health(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some((prev_hp, was_alive, pos)) = runtime
        .gameplay_table
        .entity(arg0)
        .map(|e| (e.hp_x100, e.alive, e.pos))
    else {
        return -1;
    };
    let clamped_hp = arg1.max(0);
    let now_alive = clamped_hp > 0;
    if let Some(entity) = runtime.gameplay_table.entity_mut(arg0) {
        entity.hp_x100 = clamped_hp;
        entity.alive = now_alive;
    }
    if was_alive && !now_alive {
        runtime.gameplay_table.grid_remove(arg0, pos);
    } else if !was_alive && now_alive {
        runtime.gameplay_table.grid_insert(arg0, pos);
    }
    prev_hp
}

// ----------------------------------------------------- Crafting Stations (580..=586)

/// Registers a crafting recipe (`arg0 = in_item_hash`, `arg1 = out_item_hash`;
/// `in_count` from `pending_slot` clamped `>= 1`, `out_count` from
/// `pending_value` clamped `>= 1`); returns `recipe_id >= 1`, or `-1`.
pub extern "C" fn mchyper_craft_register_recipe(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    if arg0 <= 0 || arg1 <= 0 {
        return -1;
    }
    let in_count = runtime.pending_slot.max(1);
    let out_count = runtime.pending_value.max(1);
    let Some(recipe_id) = i32::try_from(runtime.gameplay_table.recipes.len() + 1).ok() else {
        return -1;
    };
    runtime.gameplay_table.recipes.push(CraftRecipe {
        id: recipe_id,
        in_item_hash: arg0,
        in_count,
        out_item_hash: arg1,
        out_count,
        fe_cost: CRAFT_DEFAULT_FE_COST,
        ticks_needed: CRAFT_DEFAULT_TICKS_NEEDED,
    });
    runtime.gameplay_table.recipes_by_input.insert(arg0, recipe_id);
    recipe_id
}

/// Configures recipe FE cost and duration (`arg0 = recipe_id`,
/// `arg1 = fe_cost`, `ticks_needed` from `pending_value`, min `1`) -> `1`, or `-1`.
pub extern "C" fn mchyper_craft_set_recipe_cost(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    if arg1 < 0 {
        return -1;
    }
    let ticks_needed = runtime.pending_value.max(1);
    let Some(recipe) = runtime.gameplay_table.recipe_mut(arg0) else {
        return -1;
    };
    recipe.fe_cost = arg1;
    recipe.ticks_needed = ticks_needed;
    1
}

/// O(1) `F11` recipe lookup (`arg0 = in_item_hash`, `arg1 = count` ->
/// `recipe_id` if matched and `count >= in_count`, else `-1`).
pub extern "C" fn mchyper_craft_match_input(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(&recipe_id) = runtime.gameplay_table.recipes_by_input.get(&arg0) else {
        return -1;
    };
    let Some(&recipe) = runtime.gameplay_table.recipe(recipe_id) else {
        return -1;
    };
    if arg1 >= recipe.in_count {
        recipe_id
    } else {
        -1
    }
}

/// Creates a crafting station (`arg0 = in_inv_h`, `arg1 = out_inv_h`,
/// `energy_h` from `pending_value`, `0` = unpowered) -> `station_handle >= 1`, or `-1`.
pub extern "C" fn mchyper_craft_station_new(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    if runtime.capability_table.handler(arg0).is_none()
        || runtime.capability_table.handler(arg1).is_none()
    {
        return -1;
    }
    let energy_h = runtime.pending_value;
    if energy_h < 0
        || (energy_h > 0 && runtime.energy_fluid_table.energy(energy_h).is_none())
    {
        return -1;
    }
    let Some(handle) = i32::try_from(runtime.gameplay_table.stations.len() + 1).ok() else {
        return -1;
    };
    runtime.gameplay_table.stations.push(CraftStation {
        in_inv_h: arg0,
        out_inv_h: arg1,
        energy_h,
        active_recipe_id: None,
        progress_ticks: 0,
        fe_paid: 0,
        completed_crafts: 0,
    });
    handle
}

/// Ticks a crafting station (`arg0 = station_handle`): returns `0`
/// idle/sleep, `1` processing (drains FE slice), `2` completed (atomic
/// extract + insert with zero dupes/losses), or `-1` on invalid handle.
pub extern "C" fn mchyper_craft_station_tick(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(mut station) = runtime.gameplay_table.station(arg0).copied() else {
        return -1;
    };

    let Some(recipe) =
        find_matching_slot_recipe(&runtime.capability_table, &runtime.gameplay_table, station.in_inv_h)
    else {
        station.active_recipe_id = None;
        station.progress_ticks = 0;
        station.fe_paid = 0;
        if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
            *slot = station;
        }
        return 0;
    };

    if station.active_recipe_id != Some(recipe.id) {
        station.active_recipe_id = Some(recipe.id);
        station.progress_ticks = 0;
        station.fe_paid = 0;
    }

    if !transfer_insert_total(
        &mut runtime.capability_table,
        station.out_inv_h,
        recipe.out_item_hash,
        recipe.out_count,
        true,
    ) {
        if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
            *slot = station;
        }
        return 0;
    }

    if recipe.fe_cost > 0 {
        if station.energy_h == 0 {
            if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
                *slot = station;
            }
            return 0;
        }
        let remaining_ticks = (recipe.ticks_needed - station.progress_ticks).max(1);
        let remaining_fe = (recipe.fe_cost - station.fe_paid).max(0);
        let slice = if remaining_fe == 0 {
            0
        } else {
            ((i64::from(remaining_fe) + i64::from(remaining_ticks) - 1)
                / i64::from(remaining_ticks)) as i32
        };
        if slice > 0 {
            let can_extract = runtime
                .energy_fluid_table
                .extract_energy(station.energy_h, slice, true)
                == Some(slice);
            if !can_extract {
                if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
                    *slot = station;
                }
                return 0;
            }
            runtime
                .energy_fluid_table
                .extract_energy(station.energy_h, slice, false);
            station.fe_paid = station.fe_paid.saturating_add(slice);
        }
    }

    station.progress_ticks = station.progress_ticks.saturating_add(1);
    if station.progress_ticks >= recipe.ticks_needed {
        let can_extract = transfer_extract_total(
            &mut runtime.capability_table,
            station.in_inv_h,
            recipe.in_item_hash,
            recipe.in_count,
            true,
        );
        let can_insert = transfer_insert_total(
            &mut runtime.capability_table,
            station.out_inv_h,
            recipe.out_item_hash,
            recipe.out_count,
            true,
        );
        if !can_extract || !can_insert {
            if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
                *slot = station;
            }
            return 0;
        }
        transfer_extract_total(
            &mut runtime.capability_table,
            station.in_inv_h,
            recipe.in_item_hash,
            recipe.in_count,
            false,
        );
        transfer_insert_total(
            &mut runtime.capability_table,
            station.out_inv_h,
            recipe.out_item_hash,
            recipe.out_count,
            false,
        );
        station.active_recipe_id = None;
        station.progress_ticks = 0;
        station.fe_paid = 0;
        station.completed_crafts = station.completed_crafts.saturating_add(1);
        if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
            *slot = station;
        }
        return 2;
    }

    if let Some(slot) = runtime.gameplay_table.station_mut(arg0) {
        *slot = station;
    }
    1
}

/// Reads crafting station progress ticks (`arg0 = station_handle`), or `-1`.
pub extern "C" fn mchyper_craft_station_progress(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .station(arg0)
        .map_or(-1, |s| s.progress_ticks)
}

/// Reads total completed crafts (`arg0 = station_handle`), or `-1`.
pub extern "C" fn mchyper_craft_station_completed(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .station(arg0)
        .map_or(-1, |s| s.completed_crafts)
}

// -------------------------------------------------- Multiblock Controllers (590..=596)

/// Creates a multiblock controller (`arg0 = packed_min_xz`,
/// `arg1 = packed_max_xz`, `min_y` from `pending_slot`, `max_y` from
/// `pending_value`) -> `mb_handle >= 1`, or `-1` on invalid bounds.
pub extern "C" fn mchyper_multiblock_new(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let (min_x, min_z) = unpack_xz(arg0);
    let (max_x, max_z) = unpack_xz(arg1);
    let min_y = runtime.pending_slot;
    let max_y = runtime.pending_value;
    if min_x > max_x || min_y > max_y || min_z > max_z {
        return -1;
    }
    let vol = i64::from(max_x - min_x + 1)
        .saturating_mul(i64::from(max_y - min_y + 1))
        .saturating_mul(i64::from(max_z - min_z + 1));
    if vol <= 0 || vol > MAX_MULTIBLOCK_VOLUME {
        return -1;
    }
    let Some(handle) = i32::try_from(runtime.gameplay_table.multiblocks.len() + 1).ok() else {
        return -1;
    };
    runtime.gameplay_table.multiblocks.push(MultiblockController {
        min: BlockPos::new(min_x, min_y, min_z),
        max: BlockPos::new(max_x, max_y, max_z),
        fuel_fluid_h: 0,
        energy_out_h: 0,
        last_validated_version: None,
        last_frame_state: 0,
        last_core_state: 0,
        is_formed: false,
        validations_run: 0,
        total_fe_generated: 0,
    });
    handle
}

/// Validates a multiblock controller (`arg0 = mb_handle`,
/// `arg1 = required_frame_state`, `required_core_state` from
/// `pending_value`), O(1)-cached by `CapabilityTable::world_version()`.
pub extern "C" fn mchyper_multiblock_validate(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let required_core_state = runtime.pending_value;
    match validate_multiblock_cached(runtime, arg0, arg1, required_core_state) {
        Some(formed) => i32::from(formed),
        None => -1,
    }
}

/// Attaches fluid fuel input and energy output ports (`arg0 = mb_handle`,
/// `arg1 = fuel_fluid_h`, `energy_out_h` from `pending_value`) -> `1`, or `-1`.
pub extern "C" fn mchyper_multiblock_attach_ports(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let energy_out_h = runtime.pending_value;
    if runtime.energy_fluid_table.fluid(arg1).is_none()
        || runtime.energy_fluid_table.energy(energy_out_h).is_none()
    {
        return -1;
    }
    let Some(mb) = runtime.gameplay_table.multiblock_mut(arg0) else {
        return -1;
    };
    mb.fuel_fluid_h = arg1;
    mb.energy_out_h = energy_out_h;
    1
}

/// Ticks a multiblock controller (`arg0 = mb_handle`,
/// `arg1 = burn_rate_mb`): re-validates O(1) via `world_version()`, then
/// atomically drains `burn_rate_mb` fuel and pushes `burn_rate_mb * 40` FE;
/// returns FE generated, `0` if unformed/empty/full, or `-1` on invalid input.
pub extern "C" fn mchyper_multiblock_tick(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    if arg1 < 0 {
        return -1;
    }
    let Some(mut mb) = runtime.gameplay_table.multiblock(arg0).copied() else {
        return -1;
    };
    if mb.last_validated_version.is_none() || mb.last_frame_state <= 0 {
        return 0;
    }
    let world_version = runtime.capability_table.world_version();
    if mb.last_validated_version != Some(world_version) {
        let Some(formed) =
            validate_multiblock_cached(runtime, arg0, mb.last_frame_state, mb.last_core_state)
        else {
            return -1;
        };
        let Some(updated) = runtime.gameplay_table.multiblock(arg0).copied() else {
            return -1;
        };
        mb = updated;
        if !formed {
            return 0;
        }
    }
    if !mb.is_formed || arg1 == 0 || mb.fuel_fluid_h <= 0 || mb.energy_out_h <= 0 {
        return 0;
    }
    let Some(fe_produced) = arg1.checked_mul(MULTIBLOCK_FE_PER_MB) else {
        return -1;
    };
    let fuel_ok = matches!(
        runtime
            .energy_fluid_table
            .drain_fluid(mb.fuel_fluid_h, arg1, true),
        Some((drained, _)) if drained == arg1
    );
    if !fuel_ok {
        return 0;
    }
    let energy_ok = matches!(
        runtime
            .energy_fluid_table
            .receive_energy(mb.energy_out_h, fe_produced, true),
        Some(accepted) if accepted == fe_produced
    );
    if !energy_ok {
        return 0;
    }

    runtime
        .energy_fluid_table
        .drain_fluid(mb.fuel_fluid_h, arg1, false);
    runtime
        .energy_fluid_table
        .receive_energy(mb.energy_out_h, fe_produced, false);
    if let Some(slot) = runtime.gameplay_table.multiblock_mut(arg0) {
        slot.total_fe_generated = slot.total_fe_generated.saturating_add(fe_produced);
    }
    fe_produced
}

/// Reads multiblock formation flag (`arg0 = mb_handle` -> `1`/`0`, or `-1`).
pub extern "C" fn mchyper_multiblock_is_formed(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .multiblock(arg0)
        .map_or(-1, |mb| i32::from(mb.is_formed))
}

/// Reads cumulative FE generated by the multiblock (`arg0 = mb_handle`), or `-1`.
pub extern "C" fn mchyper_multiblock_total_fe(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .multiblock(arg0)
        .map_or(-1, |mb| mb.total_fe_generated)
}

/// Reads full-scan validation count (`arg0 = mb_handle`), or `-1`.
pub extern "C" fn mchyper_multiblock_validations(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .gameplay_table
        .multiblock(arg0)
        .map_or(-1, |mb| mb.validations_run)
}

// ------------------------------------------------------------------ Registry

/// All 24 gameplay `(hook_id, function-pointer)` pairs (`570..=596`).
pub fn gameplay_thunk_hooks() -> Vec<(u32, HostHookFn)> {
    vec![
        (HOOK_ENTITY_SPAWN, mchyper_entity_spawn),
        (HOOK_ENTITY_GET_X, mchyper_entity_get_x),
        (HOOK_ENTITY_GET_Y, mchyper_entity_get_y),
        (HOOK_ENTITY_GET_Z, mchyper_entity_get_z),
        (HOOK_ENTITY_STEP_MOVE, mchyper_entity_step_move),
        (HOOK_ENTITY_QUERY_NEARBY, mchyper_entity_query_nearby),
        (HOOK_ENTITY_PATH_STEP_F10, mchyper_entity_path_step_f10),
        (HOOK_ENTITY_GET_BACKOFF_TICKS, mchyper_entity_get_backoff_ticks),
        (HOOK_ENTITY_SKIPPED_PATH_EVALS, mchyper_entity_skipped_path_evals),
        (HOOK_ENTITY_SET_HEALTH, mchyper_entity_set_health),
        (HOOK_CRAFT_REGISTER_RECIPE, mchyper_craft_register_recipe),
        (HOOK_CRAFT_SET_RECIPE_COST, mchyper_craft_set_recipe_cost),
        (HOOK_CRAFT_MATCH_INPUT, mchyper_craft_match_input),
        (HOOK_CRAFT_STATION_NEW, mchyper_craft_station_new),
        (HOOK_CRAFT_STATION_TICK, mchyper_craft_station_tick),
        (HOOK_CRAFT_STATION_PROGRESS, mchyper_craft_station_progress),
        (HOOK_CRAFT_STATION_COMPLETED, mchyper_craft_station_completed),
        (HOOK_MULTIBLOCK_NEW, mchyper_multiblock_new),
        (HOOK_MULTIBLOCK_VALIDATE, mchyper_multiblock_validate),
        (HOOK_MULTIBLOCK_ATTACH_PORTS, mchyper_multiblock_attach_ports),
        (HOOK_MULTIBLOCK_TICK, mchyper_multiblock_tick),
        (HOOK_MULTIBLOCK_IS_FORMED, mchyper_multiblock_is_formed),
        (HOOK_MULTIBLOCK_TOTAL_FE, mchyper_multiblock_total_fe),
        (HOOK_MULTIBLOCK_VALIDATIONS, mchyper_multiblock_validations),
    ]
}

/// Inserts all 24 gameplay `(hook_id, function-pointer)` pairs into `map`.
pub fn register_all_gameplay_hooks(map: &mut HashMap<u32, HostHookFn>) {
    for (id, func) in gameplay_thunk_hooks() {
        map.insert(id, func);
    }
}

/// Looks up one gameplay hook function by canonical id (`570..=596`).
pub fn gameplay_hook(hook_id: u32) -> Option<HostHookFn> {
    Some(match hook_id {
        HOOK_ENTITY_SPAWN => mchyper_entity_spawn,
        HOOK_ENTITY_GET_X => mchyper_entity_get_x,
        HOOK_ENTITY_GET_Y => mchyper_entity_get_y,
        HOOK_ENTITY_GET_Z => mchyper_entity_get_z,
        HOOK_ENTITY_STEP_MOVE => mchyper_entity_step_move,
        HOOK_ENTITY_QUERY_NEARBY => mchyper_entity_query_nearby,
        HOOK_ENTITY_PATH_STEP_F10 => mchyper_entity_path_step_f10,
        HOOK_ENTITY_GET_BACKOFF_TICKS => mchyper_entity_get_backoff_ticks,
        HOOK_ENTITY_SKIPPED_PATH_EVALS => mchyper_entity_skipped_path_evals,
        HOOK_ENTITY_SET_HEALTH => mchyper_entity_set_health,
        HOOK_CRAFT_REGISTER_RECIPE => mchyper_craft_register_recipe,
        HOOK_CRAFT_SET_RECIPE_COST => mchyper_craft_set_recipe_cost,
        HOOK_CRAFT_MATCH_INPUT => mchyper_craft_match_input,
        HOOK_CRAFT_STATION_NEW => mchyper_craft_station_new,
        HOOK_CRAFT_STATION_TICK => mchyper_craft_station_tick,
        HOOK_CRAFT_STATION_PROGRESS => mchyper_craft_station_progress,
        HOOK_CRAFT_STATION_COMPLETED => mchyper_craft_station_completed,
        HOOK_MULTIBLOCK_NEW => mchyper_multiblock_new,
        HOOK_MULTIBLOCK_VALIDATE => mchyper_multiblock_validate,
        HOOK_MULTIBLOCK_ATTACH_PORTS => mchyper_multiblock_attach_ports,
        HOOK_MULTIBLOCK_TICK => mchyper_multiblock_tick,
        HOOK_MULTIBLOCK_IS_FORMED => mchyper_multiblock_is_formed,
        HOOK_MULTIBLOCK_TOTAL_FE => mchyper_multiblock_total_fe,
        HOOK_MULTIBLOCK_VALIDATIONS => mchyper_multiblock_validations,
        _ => return None,
    })
}
