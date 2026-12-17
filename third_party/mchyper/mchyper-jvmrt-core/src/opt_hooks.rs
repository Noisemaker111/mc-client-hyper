//! Unified pure-Rust C-ABI runtime hooks for the structural Server
//! Map optimization families F2–F11 (hook IDs 402–411, canonical with
//! `crates/mchyper-mmt`), zero JVM.
//!
//! Every hook shares the uniform signature
//! `extern "C" fn(*mut (), i32, i32) -> i32`: a pointer to a live
//! [`OptHostContext`] plus two `i32` arguments in, one `i32` out.
//! Null context or an invalid (negative / out-of-range) ID fails
//! closed with `-1` — hooks never panic across the FFI boundary.
//!
//! Return conventions per family:
//! - F2 dirty walk: `1` = dirty (walked, bit cleared), `0` = clean.
//! - F3 coalesce notify: `1` = newly dirtied, `0` = coalesced.
//! - F4 route slot: the exact registered slot for the item.
//! - F5 should poll: `1` = wake (changed), `0` = sleep (unchanged).
//! - F6 scan section: `1` = target bit present, `0` = absent.
//! - F7 grid delta: the new non-negative storage total.
//! - F8 tick belts: `1` = active lane advanced, `0` = idle skipped.
//! - F9 query AABB: entity count hashed to `(cell_x, cell_z)`.
//! - F10 path step: `1` = wake (topology changed), `0` = skip.
//! - F11 match recipe: recipe output item id, or `-1` on miss.

use std::collections::BTreeMap;

/// Canonical F2 host hook ID: dirty-subgraph walk.
pub const HOOK_F2_DIRTY_WALK: u32 = 402;
/// Canonical F3 host hook ID: coalesced notify.
pub const HOOK_F3_COALESCE_NOTIFY: u32 = 403;
/// Canonical F4 host hook ID: direct slot routing.
pub const HOOK_F4_ROUTE_SLOT: u32 = 404;
/// Canonical F5 host hook ID: wake-on-change poll gate.
pub const HOOK_F5_SHOULD_POLL: u32 = 405;
/// Canonical F6 host hook ID: section bitmask scan.
pub const HOOK_F6_SCAN_SECTION: u32 = 406;
/// Canonical F7 host hook ID: storage-grid delta.
pub const HOOK_F7_GRID_DELTA: u32 = 407;
/// Canonical F8 host hook ID: belt ticking.
pub const HOOK_F8_TICK_BELTS: u32 = 408;
/// Canonical F9 host hook ID: spatial AABB query.
pub const HOOK_F9_QUERY_AABB: u32 = 409;
/// Canonical F10 host hook ID: path step gate.
pub const HOOK_F10_PATH_STEP: u32 = 410;
/// Canonical F11 host hook ID: hash-indexed recipe match.
pub const HOOK_F11_MATCH_RECIPE: u32 = 411;

/// Uniform cross-OS signature shared by every optimization hook.
pub type OptHookFn = extern "C" fn(ctx: *mut (), arg0: i32, arg1: i32) -> i32;

/// Invocation counters for [`OptHostContext`]: `calls` counts every
/// valid (non-null, valid-ID) hook invocation; `skips` counts calls
/// that returned `0` (clean / coalesced / asleep / idle / absent);
/// `wakes` counts F5/F10 wake-on-change hits; `hits` counts positive
/// lookups (F6 bit present, F11 recipe hit, F9 own F4 registration
/// reuse is excluded — see per-hook docs).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OptMetrics {
    /// Valid hook invocations.
    pub calls: u64,
    /// Invocations returning `0` (work skipped).
    pub skips: u64,
    /// F5/F10 wake-on-change invocations returning `1`.
    pub wakes: u64,
    /// Positive F6/F11 lookup hits returning a present result.
    pub hits: u64,
}

/// Lightweight pure-Rust runtime state for F2–F11, handed to every
/// hook as `*mut ()`. Seed it through the `mark_*` / `set_*` /
/// `register_*` helpers, then drive it through the raw C-ABI hooks.
#[derive(Debug, Default)]
pub struct OptHostContext {
    metrics: OptMetrics,
    dirty: BTreeMap<i32, bool>,
    notifies: BTreeMap<i32, i32>,
    slot_routes: BTreeMap<i32, i32>,
    next_slot: i32,
    inv_versions: BTreeMap<i32, i32>,
    pipe_last_ver: BTreeMap<i32, i32>,
    section_masks: BTreeMap<i32, u64>,
    grid_counts: BTreeMap<i32, i32>,
    belts: BTreeMap<i32, bool>,
    entity_cells: BTreeMap<(i32, i32), i32>,
    mob_topo: BTreeMap<i32, i32>,
    recipes: BTreeMap<i32, i32>,
}

impl OptHostContext {
    /// Creates an empty context (all families clean / zero).
    pub fn new() -> Self {
        Self::default()
    }

    /// Current invocation counters.
    pub fn metrics(&self) -> OptMetrics {
        self.metrics
    }

    // -- F2 ------------------------------------------------------------
    /// Marks `net_id` dirty (next F2 walk returns `1`).
    pub fn mark_dirty(&mut self, net_id: i32) {
        if net_id >= 0 {
            self.dirty.insert(net_id, true);
        }
    }

    /// Whether `net_id` is currently dirty.
    pub fn is_dirty(&self, net_id: i32) -> bool {
        self.dirty.get(&net_id).copied().unwrap_or(false)
    }

    // -- F3 ------------------------------------------------------------
    /// Drains pending notifies in packed-position order.
    pub fn flush_notifies(&mut self) -> Vec<(i32, i32)> {
        std::mem::take(&mut self.notifies).into_iter().collect()
    }

    /// Number of pending (unflushed) notifies.
    pub fn pending_notify_count(&self) -> usize {
        self.notifies.len()
    }

    // -- F4 ------------------------------------------------------------
    /// Registers `slot` for `item_id`; returns the registered slot.
    pub fn register_slot(&mut self, item_id: i32, slot: i32) -> i32 {
        if item_id < 0 || slot < 0 {
            return -1;
        }
        self.slot_routes.insert(item_id, slot);
        slot
    }

    /// Registered slot for `item_id`, if any.
    pub fn slot_for(&self, item_id: i32) -> Option<i32> {
        self.slot_routes.get(&item_id).copied()
    }

    // -- F5 ------------------------------------------------------------
    /// Bumps the monotonic version of `inv_id`; returns the new
    /// version, or `-1` for a negative id.
    pub fn bump_inv_version(&mut self, inv_id: i32) -> i32 {
        if inv_id < 0 {
            return -1;
        }
        let version = self.inv_versions.entry(inv_id).or_insert(0);
        *version = version.saturating_add(1);
        *version
    }

    /// Current version of `inv_id` (0 when never bumped).
    pub fn inv_version(&self, inv_id: i32) -> i32 {
        self.inv_versions.get(&inv_id).copied().unwrap_or(0)
    }

    // -- F6 ------------------------------------------------------------
    /// Sets the palette bitmask of `section_id`.
    pub fn set_section_mask(&mut self, section_id: i32, mask: u64) {
        if section_id >= 0 {
            self.section_masks.insert(section_id, mask);
        }
    }

    /// Palette bitmask of `section_id` (0 when unset).
    pub fn section_mask(&self, section_id: i32) -> u64 {
        self.section_masks.get(&section_id).copied().unwrap_or(0)
    }

    // -- F7 ------------------------------------------------------------
    /// Current storage-grid total for `item_id` (0 when unset).
    pub fn grid_count(&self, item_id: i32) -> i32 {
        self.grid_counts.get(&item_id).copied().unwrap_or(0)
    }

    // -- F8 ------------------------------------------------------------
    /// Sets whether belt lane `belt_id` is active.
    pub fn set_belt_active(&mut self, belt_id: i32, active: bool) {
        if belt_id >= 0 {
            self.belts.insert(belt_id, active);
        }
    }

    /// Whether belt lane `belt_id` is active.
    pub fn belt_active(&self, belt_id: i32) -> bool {
        self.belts.get(&belt_id).copied().unwrap_or(false)
    }

    // -- F9 ------------------------------------------------------------
    /// Sets the entity count hashed to cell `(cell_x, cell_z)`.
    pub fn set_cell_entity_count(&mut self, cell_x: i32, cell_z: i32, count: i32) {
        if cell_x >= 0 && cell_z >= 0 && count >= 0 {
            self.entity_cells.insert((cell_x, cell_z), count);
        }
    }

    /// Adds one entity to cell `(cell_x, cell_z)`; returns its count.
    pub fn add_entity_to_cell(&mut self, cell_x: i32, cell_z: i32) -> i32 {
        if cell_x < 0 || cell_z < 0 {
            return -1;
        }
        let count = self.entity_cells.entry((cell_x, cell_z)).or_insert(0);
        *count = count.saturating_add(1);
        *count
    }

    /// Entity count hashed to cell `(cell_x, cell_z)` (0 when unset).
    pub fn cell_entity_count(&self, cell_x: i32, cell_z: i32) -> i32 {
        self.entity_cells
            .get(&(cell_x, cell_z))
            .copied()
            .unwrap_or(0)
    }

    // -- F10 -----------------------------------------------------------
    /// Last topology version recorded for `mob_id`, if any.
    pub fn mob_topo_version(&self, mob_id: i32) -> Option<i32> {
        self.mob_topo.get(&mob_id).copied()
    }

    // -- F11 -----------------------------------------------------------
    /// Registers recipe signature `sig_hash` -> `output_item`.
    pub fn register_recipe(&mut self, sig_hash: i32, output_item: i32) {
        if sig_hash >= 0 {
            self.recipes.insert(sig_hash, output_item);
        }
    }

    /// Output item for recipe signature `sig_hash`, if registered.
    pub fn recipe_output(&self, sig_hash: i32) -> Option<i32> {
        self.recipes.get(&sig_hash).copied()
    }
}

/// Resolves the mutable context behind `ctx`, or `None` when null.
/// `ctx` must point at a live [`OptHostContext`] (as `*mut ()`).
fn ctx_mut(ctx: *mut ()) -> Option<&'static mut OptHostContext> {
    if ctx.is_null() {
        None
    } else {
        // SAFETY: per the hook contract the pointer aliases a live
        // OptHostContext for the duration of the call.
        Some(unsafe { &mut *ctx.cast::<OptHostContext>() })
    }
}

/// F2: marks `net_id` dirty when `dirty_flag != 0`, then reports and
/// clears its dirty bit (`1` walked / `0` clean, `-1` invalid).
pub extern "C" fn mchyper_opt_f2_dirty_walk(ctx: *mut (), net_id: i32, dirty_flag: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if net_id < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    if dirty_flag != 0 {
        ctx.dirty.insert(net_id, true);
    }
    if ctx.dirty.get(&net_id).copied().unwrap_or(false) {
        ctx.dirty.insert(net_id, false);
        1
    } else {
        ctx.metrics.skips += 1;
        0
    }
}

/// F3: records a notify at `packed_pos` with `level`; `1` when newly
/// dirtied this tick, `0` when coalesced into the pending entry.
pub extern "C" fn mchyper_opt_f3_coalesce_notify(ctx: *mut (), packed_pos: i32, level: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if packed_pos < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    if let std::collections::btree_map::Entry::Vacant(entry) = ctx.notifies.entry(packed_pos) {
        entry.insert(level);
        1
    } else {
        ctx.metrics.skips += 1;
        0
    }
}

/// F4: returns the registered slot for `item_id`, registering
/// `slot_hint` (or the lowest free slot when `slot_hint < 0`) on
/// first sight.
pub extern "C" fn mchyper_opt_f4_route_slot(ctx: *mut (), item_id: i32, slot_hint: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if item_id < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    if let Some(&slot) = ctx.slot_routes.get(&item_id) {
        return slot;
    }
    let slot = if slot_hint >= 0 {
        slot_hint
    } else {
        let mut candidate = ctx.next_slot;
        while ctx.slot_routes.values().any(|&taken| taken == candidate) {
            candidate = candidate.saturating_add(1);
        }
        candidate
    };
    if slot >= ctx.next_slot {
        ctx.next_slot = slot.saturating_add(1);
    }
    ctx.slot_routes.insert(item_id, slot);
    slot
}

/// F5: `1` (wake, recording the current version) when `inv_id`'s
/// version differs from pipe `pipe_id`'s last seen version (first
/// sight always wakes), else `0` (sleep).
pub extern "C" fn mchyper_opt_f5_should_poll(ctx: *mut (), pipe_id: i32, inv_id: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if pipe_id < 0 || inv_id < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    let current = ctx.inv_versions.get(&inv_id).copied().unwrap_or(0);
    match ctx.pipe_last_ver.get(&pipe_id).copied() {
        Some(last) if last == current => {
            ctx.metrics.skips += 1;
            0
        }
        _ => {
            ctx.pipe_last_ver.insert(pipe_id, current);
            ctx.metrics.wakes += 1;
            1
        }
    }
}

/// F6: `1` when `(section_masks[section_id] & (1 << target_bit))`
/// is non-zero, else `0`; `-1` on negative id or `target_bit` outside
/// `0..64`.
pub extern "C" fn mchyper_opt_f6_scan_section(
    ctx: *mut (),
    section_id: i32,
    target_bit: i32,
) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if section_id < 0 || !(0..64).contains(&target_bit) {
        return -1;
    }
    ctx.metrics.calls += 1;
    let mask = ctx.section_masks.get(&section_id).copied().unwrap_or(0);
    if mask & (1u64 << target_bit) != 0 {
        ctx.metrics.hits += 1;
        1
    } else {
        ctx.metrics.skips += 1;
        0
    }
}

/// F7: applies `delta` to `item_id`'s storage total (clamped at 0);
/// returns the new total.
pub extern "C" fn mchyper_opt_f7_grid_delta(ctx: *mut (), item_id: i32, delta: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if item_id < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    let current = ctx.grid_counts.get(&item_id).copied().unwrap_or(0);
    let next = current.saturating_add(delta).max(0);
    ctx.grid_counts.insert(item_id, next);
    next
}

/// F8: records `active_flag` for belt `belt_id`; `1` when the lane
/// advanced (active), `0` when idle (skipped).
pub extern "C" fn mchyper_opt_f8_tick_belts(ctx: *mut (), belt_id: i32, active_flag: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if belt_id < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    let active = active_flag != 0;
    ctx.belts.insert(belt_id, active);
    if active {
        1
    } else {
        ctx.metrics.skips += 1;
        0
    }
}

/// F9: entity count hashed to cell `(cell_x, cell_z)` (0 when unset);
/// `-1` on a negative coordinate.
pub extern "C" fn mchyper_opt_f9_query_aabb(ctx: *mut (), cell_x: i32, cell_z: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if cell_x < 0 || cell_z < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    ctx.entity_cells
        .get(&(cell_x, cell_z))
        .copied()
        .unwrap_or(0)
}

/// F10: `1` (wake, recording `topo_ver`) when trapped mob `mob_id`'s
/// topology version is new/changed (first sight always wakes), else
/// `0` (skip redundant pathing).
pub extern "C" fn mchyper_opt_f10_path_step(ctx: *mut (), mob_id: i32, topo_ver: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if mob_id < 0 || topo_ver < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    match ctx.mob_topo.get(&mob_id).copied() {
        Some(last) if last == topo_ver => {
            ctx.metrics.skips += 1;
            0
        }
        _ => {
            ctx.mob_topo.insert(mob_id, topo_ver);
            ctx.metrics.wakes += 1;
            1
        }
    }
}

/// F11: O(1) recipe lookup by `sig_hash`; returns the output item
/// id, or `-1` on miss / negative signature.
pub extern "C" fn mchyper_opt_f11_match_recipe(ctx: *mut (), sig_hash: i32, _unused: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    if sig_hash < 0 {
        return -1;
    }
    ctx.metrics.calls += 1;
    match ctx.recipes.get(&sig_hash).copied() {
        Some(output) => {
            ctx.metrics.hits += 1;
            output
        }
        None => {
            ctx.metrics.skips += 1;
            -1
        }
    }
}

/// All 10 `(hook_id, function-pointer)` pairs (402–411), ready to
/// register into a native codegen builder.
pub fn opt_host_hooks() -> Vec<(u32, *const u8)> {
    let hooks: [(u32, OptHookFn); 10] = [
        (HOOK_F2_DIRTY_WALK, mchyper_opt_f2_dirty_walk),
        (HOOK_F3_COALESCE_NOTIFY, mchyper_opt_f3_coalesce_notify),
        (HOOK_F4_ROUTE_SLOT, mchyper_opt_f4_route_slot),
        (HOOK_F5_SHOULD_POLL, mchyper_opt_f5_should_poll),
        (HOOK_F6_SCAN_SECTION, mchyper_opt_f6_scan_section),
        (HOOK_F7_GRID_DELTA, mchyper_opt_f7_grid_delta),
        (HOOK_F8_TICK_BELTS, mchyper_opt_f8_tick_belts),
        (HOOK_F9_QUERY_AABB, mchyper_opt_f9_query_aabb),
        (HOOK_F10_PATH_STEP, mchyper_opt_f10_path_step),
        (HOOK_F11_MATCH_RECIPE, mchyper_opt_f11_match_recipe),
    ];
    hooks
        .into_iter()
        .map(|(id, func)| (id, func as usize as *const u8))
        .collect()
}

/// Looks up one hook function by canonical hook ID, or `None` for an
/// unknown ID. Mirrors [`opt_host_hooks`] without the pointer cast.
pub fn opt_host_hook(hook_id: u32) -> Option<OptHookFn> {
    Some(match hook_id {
        HOOK_F2_DIRTY_WALK => mchyper_opt_f2_dirty_walk,
        HOOK_F3_COALESCE_NOTIFY => mchyper_opt_f3_coalesce_notify,
        HOOK_F4_ROUTE_SLOT => mchyper_opt_f4_route_slot,
        HOOK_F5_SHOULD_POLL => mchyper_opt_f5_should_poll,
        HOOK_F6_SCAN_SECTION => mchyper_opt_f6_scan_section,
        HOOK_F7_GRID_DELTA => mchyper_opt_f7_grid_delta,
        HOOK_F8_TICK_BELTS => mchyper_opt_f8_tick_belts,
        HOOK_F9_QUERY_AABB => mchyper_opt_f9_query_aabb,
        HOOK_F10_PATH_STEP => mchyper_opt_f10_path_step,
        HOOK_F11_MATCH_RECIPE => mchyper_opt_f11_match_recipe,
        _ => return None,
    })
}
