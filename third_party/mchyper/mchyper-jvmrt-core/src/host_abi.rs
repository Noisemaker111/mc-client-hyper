//! Pure-Rust `extern "C"` host runtime ABI for compiled native mod
//! functions (zero JVM).
//!
//! Every hook shares one uniform signature ([`HostHookFn`]): a context
//! pointer plus two `i32` arguments in, one `i32` out. List hooks come
//! in two bit-identical families: stock linear `Vec<i32>` handles
//! (`HOOK_LIST_*`, IDs 1..=5, O(N) scans) and F1 Server-Map optimized
//! [`IndexedVec`] handles (`HOOK_INDEXED_LIST_*`, IDs 101..=105, O(1)
//! hash-indexed lookups). World hooks (IDs 201..=203) read/write block
//! state and the tick counter through a [`HostWorld`].
//!
//! Handle convention: list handles are 1-based (`>= 1`); handle `h`
//! indexes slot `h - 1`. Return values: `new`/`push`/`len` return the
//! resulting length (or the new 1-based handle for `new`),
//! `contains` returns 1/0, `index_of` returns the first 0-based
//! position or `-1` when absent, `world_get_block` returns the block
//! state id (0 = air when unset), and `world_set_block` returns the
//! previous state id. Null context, handles `< 1`, and out-of-bounds
//! handles all fail closed with `-1` — hooks never panic across the
//! `extern "C"` boundary.

use crate::IndexedVec;
use mchyper_core::BlockPos;
use std::collections::HashMap;

/// Stock (linear-scan) list creation hook ID.
pub const HOOK_LIST_NEW: u32 = 1;
/// Stock list append hook ID.
pub const HOOK_LIST_PUSH: u32 = 2;
/// Stock list membership hook ID.
pub const HOOK_LIST_CONTAINS: u32 = 3;
/// Stock list first-position hook ID.
pub const HOOK_LIST_INDEX_OF: u32 = 4;
/// Stock list length hook ID.
pub const HOOK_LIST_LEN: u32 = 5;
/// F1 indexed list creation hook ID.
pub const HOOK_INDEXED_LIST_NEW: u32 = 101;
/// F1 indexed list append hook ID.
pub const HOOK_INDEXED_LIST_PUSH: u32 = 102;
/// F1 indexed list membership hook ID.
pub const HOOK_INDEXED_LIST_CONTAINS: u32 = 103;
/// F1 indexed list first-position hook ID.
pub const HOOK_INDEXED_LIST_INDEX_OF: u32 = 104;
/// F1 indexed list length hook ID.
pub const HOOK_INDEXED_LIST_LEN: u32 = 105;
/// World block read hook ID.
pub const HOOK_WORLD_GET_BLOCK: u32 = 201;
/// World block write hook ID.
pub const HOOK_WORLD_SET_BLOCK: u32 = 202;
/// World tick-count hook ID.
pub const HOOK_TICK_COUNT: u32 = 203;

/// Uniform cross-OS signature shared by every host hook.
pub type HostHookFn = extern "C" fn(ctx: *mut (), arg0: i32, arg1: i32) -> i32;

/// World surface the host hooks read and mutate.
pub trait HostWorld {
    /// Block state id at `pos` (0 = air when unset).
    fn get_block(&self, pos: BlockPos) -> i32;
    /// Writes `state_id` at `pos`; returns the previous state id.
    fn set_block(&mut self, pos: BlockPos, state_id: i32) -> i32;
    /// Current tick count.
    fn current_tick(&self) -> u64;
}

/// In-memory [`HostWorld`] backed by a hash map, for tests and
/// standalone mod runs.
#[derive(Debug, Default)]
pub struct MemoryHostWorld {
    blocks: HashMap<BlockPos, i32>,
    tick: u64,
}

impl MemoryHostWorld {
    /// Creates an empty world at tick 0.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty world at the given tick.
    pub fn with_tick(tick: u64) -> Self {
        Self {
            blocks: HashMap::new(),
            tick,
        }
    }

    /// Sets the tick counter.
    pub fn set_tick(&mut self, tick: u64) {
        self.tick = tick;
    }

    /// Advances the tick counter by one (saturating).
    pub fn advance_tick(&mut self) {
        self.tick = self.tick.saturating_add(1);
    }

    /// Number of explicitly written blocks.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }
}

impl HostWorld for MemoryHostWorld {
    fn get_block(&self, pos: BlockPos) -> i32 {
        self.blocks.get(&pos).copied().unwrap_or(0)
    }

    fn set_block(&mut self, pos: BlockPos, state_id: i32) -> i32 {
        self.blocks.insert(pos, state_id).unwrap_or(0)
    }

    fn current_tick(&self) -> u64 {
        self.tick
    }
}

/// Per-run host state handed to every hook as `*mut ()`.
///
/// `selected_pos` doubles as the hook cursor: `world_get_block`
/// supplies y/z from it (`BlockPos::new(x, cursor_y, z)`), and
/// `world_set_block` writes at `(x, cursor_y, cursor_z)`. It defaults
/// to `(0, 64, 0)`.
pub struct RuntimeContext {
    /// Stock O(N) list handles, 1-based (`>= 1`).
    pub linear_lists: Vec<Vec<i32>>,
    /// F1 O(1) indexed list handles, 1-based (`>= 1`).
    pub indexed_lists: Vec<IndexedVec<i32>>,
    /// Attached world, if any; hooks fail closed with `-1` without one.
    pub world: Option<Box<dyn HostWorld>>,
    /// Cursor position supplying y (and, for writes, z) to world hooks.
    pub selected_pos: BlockPos,
    /// Successful stock `contains` hook calls.
    pub linear_contains_calls: u64,
    /// Successful F1 indexed `contains` hook calls.
    pub indexed_contains_calls: u64,
    /// Successful world-mutating hook calls.
    pub world_mut_calls: u64,
}

impl Default for RuntimeContext {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeContext {
    /// Creates an empty context with no world and cursor `(0, 64, 0)`.
    pub fn new() -> Self {
        Self {
            linear_lists: Vec::new(),
            indexed_lists: Vec::new(),
            world: None,
            selected_pos: BlockPos::new(0, 64, 0),
            linear_contains_calls: 0,
            indexed_contains_calls: 0,
            world_mut_calls: 0,
        }
    }

    /// Creates a context with `world` attached.
    pub fn with_world(world: impl HostWorld + 'static) -> Self {
        let mut ctx = Self::new();
        ctx.world = Some(Box::new(world));
        ctx
    }

    /// Moves the cursor used by the world hooks.
    pub fn set_cursor(&mut self, pos: BlockPos) {
        self.selected_pos = pos;
    }

    /// Current cursor position.
    pub fn cursor(&self) -> BlockPos {
        self.selected_pos
    }

    /// Cursor `y` used by `world_get_block`/`world_set_block`.
    pub fn cursor_y(&self) -> i32 {
        self.selected_pos.y
    }

    /// Cursor `z` used by `world_set_block`.
    pub fn cursor_z(&self) -> i32 {
        self.selected_pos.z
    }
}

/// Resolves the mutable context behind `ctx`, or `None` when null.
/// `ctx` must point at a live [`RuntimeContext`] (as `*mut ()`) or be
/// null; callers pass the pointer they received in the hook unchanged.
fn ctx_mut(ctx: *mut ()) -> Option<&'static mut RuntimeContext> {
    if ctx.is_null() {
        None
    } else {
        // SAFETY: per the hook contract the pointer aliases a live
        // RuntimeContext for the duration of the call; it is cast
        // back to `*mut ()` by the owner, never freed underneath us.
        Some(unsafe { &mut *ctx.cast::<RuntimeContext>() })
    }
}

/// Maps a 1-based handle to a 0-based slot.
fn slot(handle: i32) -> Option<usize> {
    if handle < 1 {
        None
    } else {
        usize::try_from(handle - 1).ok()
    }
}

/// Creates a stock linear list; returns its 1-based handle, or `-1`.
pub extern "C" fn mchyper_list_new(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    match ctx_mut(ctx) {
        Some(ctx) => {
            ctx.linear_lists.push(Vec::new());
            i32::try_from(ctx.linear_lists.len()).unwrap_or(-1)
        }
        None => -1,
    }
}

/// Appends `arg1` to stock list `arg0`; returns the new length, or `-1`.
pub extern "C" fn mchyper_list_push(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.linear_lists.get_mut(index) {
        Some(list) => {
            list.push(arg1);
            i32::try_from(list.len()).unwrap_or(-1)
        }
        None => -1,
    }
}

/// Returns 1 when stock list `arg0` contains `arg1`, 0 when absent,
/// `-1` on null/invalid context or handle.
pub extern "C" fn mchyper_list_contains(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.linear_lists.get_mut(index) {
        Some(list) => {
            ctx.linear_contains_calls += 1;
            if list.contains(&arg1) { 1 } else { 0 }
        }
        None => -1,
    }
}

/// Returns the first position of `arg1` in stock list `arg0`, or `-1`
/// when absent or on null/invalid context or handle.
pub extern "C" fn mchyper_list_index_of(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.linear_lists.get_mut(index) {
        Some(list) => list
            .iter()
            .position(|&value| value == arg1)
            .map_or(-1, |position| i32::try_from(position).unwrap_or(-1)),
        None => -1,
    }
}

/// Returns the length of stock list `arg0`, or `-1` on
/// null/invalid context or handle.
pub extern "C" fn mchyper_list_len(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.linear_lists.get(index) {
        Some(list) => i32::try_from(list.len()).unwrap_or(-1),
        None => -1,
    }
}

/// Creates an F1 indexed list; returns its 1-based handle, or `-1`.
pub extern "C" fn mchyper_indexed_list_new(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    match ctx_mut(ctx) {
        Some(ctx) => {
            ctx.indexed_lists.push(IndexedVec::new());
            i32::try_from(ctx.indexed_lists.len()).unwrap_or(-1)
        }
        None => -1,
    }
}

/// Appends `arg1` to F1 indexed list `arg0`; returns the new length,
/// or `-1`.
pub extern "C" fn mchyper_indexed_list_push(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.indexed_lists.get_mut(index) {
        Some(list) => {
            list.push(arg1);
            i32::try_from(list.len()).unwrap_or(-1)
        }
        None => -1,
    }
}

/// Returns 1 when F1 indexed list `arg0` contains `arg1`, 0 when
/// absent, `-1` on null/invalid context or handle.
pub extern "C" fn mchyper_indexed_list_contains(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.indexed_lists.get_mut(index) {
        Some(list) => {
            ctx.indexed_contains_calls += 1;
            if list.contains(&arg1) { 1 } else { 0 }
        }
        None => -1,
    }
}

/// Returns the first position of `arg1` in F1 indexed list `arg0`, or
/// `-1` when absent or on null/invalid context or handle.
pub extern "C" fn mchyper_indexed_list_index_of(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.indexed_lists.get_mut(index) {
        Some(list) => list
            .index_of(&arg1)
            .map_or(-1, |position| i32::try_from(position).unwrap_or(-1)),
        None => -1,
    }
}

/// Returns the length of F1 indexed list `arg0`, or `-1` on
/// null/invalid context or handle.
pub extern "C" fn mchyper_indexed_list_len(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let Some(index) = slot(arg0) else { return -1 };
    match ctx.indexed_lists.get(index) {
        Some(list) => i32::try_from(list.len()).unwrap_or(-1),
        None => -1,
    }
}

/// Reads the block at `(x, cursor_y, z)` for `x = arg0`, `z = arg1`;
/// returns `-1` when no world is attached or the context is null.
pub extern "C" fn mchyper_world_get_block(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    match ctx.world.as_deref() {
        Some(world) => world.get_block(BlockPos::new(arg0, ctx.cursor_y(), arg1)),
        None => -1,
    }
}

/// Writes state `arg1` at `(arg0, cursor_y, cursor_z)`; returns the
/// previous state id, or `-1` when no world is attached or the
/// context is null.
pub extern "C" fn mchyper_world_set_block(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    let pos = BlockPos::new(arg0, ctx.cursor_y(), ctx.cursor_z());
    match ctx.world.as_deref_mut() {
        Some(world) => {
            ctx.world_mut_calls += 1;
            world.set_block(pos, arg1)
        }
        None => -1,
    }
}

/// Returns the attached world's tick count (masked to `i32`), or `0`
/// when no world is attached; `-1` on a null context.
pub extern "C" fn mchyper_tick_count(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(ctx) = ctx_mut(ctx) else { return -1 };
    match ctx.world.as_deref() {
        Some(world) => (world.current_tick() & 0x7FFF_FFFF) as i32,
        None => 0,
    }
}

/// All 13 `(hook_id, function-pointer)` pairs, ready to register
/// straight into a native codegen builder.
pub fn default_host_hooks() -> Vec<(u32, *const u8)> {
    let hooks: [(u32, HostHookFn); 13] = [
        (HOOK_LIST_NEW, mchyper_list_new),
        (HOOK_LIST_PUSH, mchyper_list_push),
        (HOOK_LIST_CONTAINS, mchyper_list_contains),
        (HOOK_LIST_INDEX_OF, mchyper_list_index_of),
        (HOOK_LIST_LEN, mchyper_list_len),
        (HOOK_INDEXED_LIST_NEW, mchyper_indexed_list_new),
        (HOOK_INDEXED_LIST_PUSH, mchyper_indexed_list_push),
        (HOOK_INDEXED_LIST_CONTAINS, mchyper_indexed_list_contains),
        (HOOK_INDEXED_LIST_INDEX_OF, mchyper_indexed_list_index_of),
        (HOOK_INDEXED_LIST_LEN, mchyper_indexed_list_len),
        (HOOK_WORLD_GET_BLOCK, mchyper_world_get_block),
        (HOOK_WORLD_SET_BLOCK, mchyper_world_set_block),
        (HOOK_TICK_COUNT, mchyper_tick_count),
    ];
    hooks
        .into_iter()
        .map(|(id, func)| (id, func as usize as *const u8))
        .collect()
}

/// Looks up one hook function by canonical hook ID, or `None` for an
/// unknown ID. Mirrors [`default_host_hooks`] without the pointer cast.
pub fn host_hook(hook_id: u32) -> Option<HostHookFn> {
    Some(match hook_id {
        HOOK_LIST_NEW => mchyper_list_new,
        HOOK_LIST_PUSH => mchyper_list_push,
        HOOK_LIST_CONTAINS => mchyper_list_contains,
        HOOK_LIST_INDEX_OF => mchyper_list_index_of,
        HOOK_LIST_LEN => mchyper_list_len,
        HOOK_INDEXED_LIST_NEW => mchyper_indexed_list_new,
        HOOK_INDEXED_LIST_PUSH => mchyper_indexed_list_push,
        HOOK_INDEXED_LIST_CONTAINS => mchyper_indexed_list_contains,
        HOOK_INDEXED_LIST_INDEX_OF => mchyper_indexed_list_index_of,
        HOOK_INDEXED_LIST_LEN => mchyper_indexed_list_len,
        HOOK_WORLD_GET_BLOCK => mchyper_world_get_block,
        HOOK_WORLD_SET_BLOCK => mchyper_world_set_block,
        HOOK_TICK_COUNT => mchyper_tick_count,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_covers_all_thirteen_ids_in_order() {
        let hooks = default_host_hooks();
        assert_eq!(hooks.len(), 13);
        let ids: Vec<u32> = hooks.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            vec![
                HOOK_LIST_NEW,
                HOOK_LIST_PUSH,
                HOOK_LIST_CONTAINS,
                HOOK_LIST_INDEX_OF,
                HOOK_LIST_LEN,
                HOOK_INDEXED_LIST_NEW,
                HOOK_INDEXED_LIST_PUSH,
                HOOK_INDEXED_LIST_CONTAINS,
                HOOK_INDEXED_LIST_INDEX_OF,
                HOOK_INDEXED_LIST_LEN,
                HOOK_WORLD_GET_BLOCK,
                HOOK_WORLD_SET_BLOCK,
                HOOK_TICK_COUNT,
            ]
        );
        for (id, ptr) in &hooks {
            let func = host_hook(*id).expect("registered id must resolve");
            assert_eq!(*ptr, func as usize as *const u8);
        }
        assert!(host_hook(0).is_none());
        assert!(host_hook(u32::MAX).is_none());
    }
}
