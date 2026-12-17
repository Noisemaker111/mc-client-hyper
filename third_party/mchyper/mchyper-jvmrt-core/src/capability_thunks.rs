//! World, BlockEntity, and `IItemHandler` capability C-ABI thunks
//! (hook ids `520..=549`), disjoint from `host_abi` (`1..=203`),
//! `mc_thunks` (`301..=334`), `opt_hooks` (`402..=411`), and
//! `stdlib_thunks` (`501..=519`).
//!
//! Every hook shares the uniform signature
//! `extern "C" fn(*mut (), i32, i32) -> i32` over a live `McRuntime`
//! and fails closed with `-1` on a null context or an
//! invalid/freed `BlockPos` heap handle (fields `[x, y, z]`), an
//! invalid handler handle, or an out-of-bounds slot.
//!
//! Pending-word convention (two-argument hooks carry no third
//! operand): `HOOK_CAP_INSERT_ITEM` reads `item_id` from
//! `pending_key`, `count` from `pending_value`, and simulate from
//! `pending_slot != 0`, returning the remainder not inserted,
//! exactly like NeoForge/Forge `IItemHandler.insertItem`.
//! `HOOK_CAP_EXTRACT_ITEM` reads `amount` from `pending_value` and
//! simulate from `pending_slot != 0`, returns the actual extracted
//! count, and writes the extracted item id into `pending_key`
//! (0 when the slot was empty). Simulate never mutates handler
//! state. Incompatible items, non-positive item ids, and negative
//! counts never create or destroy items: incompatible inserts
//! return the full count as remainder, invalid inputs fail `-1`.

use crate::FastBuildHasher;
use crate::heap::{JValue, ObjHandle};
use crate::host_abi::{HostHookFn, HostWorld};
use crate::mc_thunks::{McRuntime, rt_mut};
use mchyper_core::BlockPos;
use std::collections::HashMap;

/// World block read hook id (`arg0 = blockpos_handle` -> state id).
pub const HOOK_WORLD_GET_BLOCK: u32 = 520;
/// World block write hook id (`arg0 = blockpos_handle`,
/// `arg1 = state_id` -> previous state id).
pub const HOOK_WORLD_SET_BLOCK: u32 = 521;
/// Handler attach hook id (`arg0 = blockpos_handle`,
/// `arg1 = slot_count` -> handler handle).
pub const HOOK_CAP_ATTACH_HANDLER: u32 = 525;
/// Handler lookup hook id (`arg0 = blockpos_handle` -> handler
/// handle, or 0 when none attached).
pub const HOOK_CAP_GET_HANDLER: u32 = 526;
/// Handler slot-count hook id (`arg0 = handler_handle`).
pub const HOOK_CAP_GET_SLOTS: u32 = 527;
/// Slot item read hook id (`arg0 = handler`, `arg1 = slot`).
pub const HOOK_CAP_GET_SLOT_ITEM: u32 = 528;
/// Slot count read hook id (`arg0 = handler`, `arg1 = slot`).
pub const HOOK_CAP_GET_SLOT_COUNT: u32 = 529;
/// `IItemHandler.insertItem` hook id (pending words; -> remainder).
pub const HOOK_CAP_INSERT_ITEM: u32 = 530;
/// `IItemHandler.extractItem` hook id (pending words; -> extracted).
pub const HOOK_CAP_EXTRACT_ITEM: u32 = 531;
/// Handler total-items hook id (`arg0 = handler` -> sum of counts).
pub const HOOK_CAP_TOTAL_ITEMS: u32 = 532;

/// Default per-slot stack cap for attached handlers.
pub const ITEM_MAX_STACK: i32 = 64;
/// Largest slot count `HOOK_CAP_ATTACH_HANDLER` accepts.
pub const MAX_HANDLER_SLOTS: i32 = 4096;

/// One `IItemHandler` slot: an item id (0 = empty), a count, and
/// the maximum stack this slot accepts (64 for attached handlers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ItemSlot {
    /// Item id; 0 means empty.
    pub item_id: i32,
    /// Items currently in the slot (`0..=max_stack`).
    pub count: i32,
    /// Maximum stack this slot accepts.
    pub max_stack: i32,
}

impl ItemSlot {
    /// An empty slot capped at `max_stack`.
    pub const fn empty(max_stack: i32) -> Self {
        Self {
            item_id: 0,
            count: 0,
            max_stack,
        }
    }

    /// Whether the slot holds no items.
    pub const fn is_empty(&self) -> bool {
        self.item_id == 0 || self.count == 0
    }
}

/// One attached `IItemHandler`: a fixed row of [`ItemSlot`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemHandler {
    /// The handler's slots, index = slot number.
    pub slots: Vec<ItemSlot>,
}

impl ItemHandler {
    /// A handler of `slot_count` empty slots capped at 64.
    pub fn new(slot_count: usize) -> Self {
        Self {
            slots: vec![ItemSlot::empty(ITEM_MAX_STACK); slot_count],
        }
    }

    /// Number of slots.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Sum of every slot's count (conservation audits).
    pub fn total_items(&self) -> i32 {
        self.slots.iter().fold(0_i32, |sum, slot| sum.saturating_add(slot.count))
    }
}

/// Runtime-owned capability state: block states by `BlockPos`,
/// item handlers by 1-based handle (`>= 1`), and the
/// position -> handler attachment map. Block writes through these
/// hooks are mirrored into `McRuntime.world` so both views agree;
/// reads fall back to the world when the table has no entry.
#[derive(Debug, Default)]
pub struct CapabilityTable {
    /// Block state id by position (absent = air, 0).
    pub blocks: HashMap<BlockPos, i32, FastBuildHasher>,
    /// Handlers by 1-based handle (`handle - 1` indexes this vec).
    pub handlers: Vec<ItemHandler>,
    /// Handler handle attached at each position.
    pub pos_handlers: HashMap<BlockPos, i32, FastBuildHasher>,
    /// Monotonic block-mutation version incremented on every `set_block`.
    pub world_version: u64,
}

impl CapabilityTable {
    /// Creates an empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Monotonic world block-mutation version.
    pub const fn world_version(&self) -> u64 {
        self.world_version
    }

    /// Block state at `pos` (0 = air when unset in the table).
    pub fn get_block(&self, pos: BlockPos) -> i32 {
        self.blocks.get(&pos).copied().unwrap_or(0)
    }

    /// Writes `state_id` at `pos`; returns the previous state id.
    pub fn set_block(&mut self, pos: BlockPos, state_id: i32) -> i32 {
        self.world_version = self.world_version.wrapping_add(1);
        self.blocks.insert(pos, state_id).unwrap_or(0)
    }

    /// Attaches a fresh handler of `slot_count` slots at `pos` and
    /// returns its handle; re-attaching returns the existing handle
    /// with its items intact. `None` when `slot_count` is outside
    /// `1..=4096`.
    pub fn attach_handler(&mut self, pos: BlockPos, slot_count: i32) -> Option<i32> {
        if !(1..=MAX_HANDLER_SLOTS).contains(&slot_count) {
            return None;
        }
        if let Some(&handle) = self.pos_handlers.get(&pos) {
            return Some(handle);
        }
        let count = usize::try_from(slot_count).ok()?;
        self.handlers.push(ItemHandler::new(count));
        let handle = i32::try_from(self.handlers.len()).ok()?;
        self.pos_handlers.insert(pos, handle);
        Some(handle)
    }

    /// Handler handle attached at `pos`, or 0 when none.
    pub fn handler_for_pos(&self, pos: BlockPos) -> i32 {
        self.pos_handlers.get(&pos).copied().unwrap_or(0)
    }

    /// The handler behind `handle`, or `None` when invalid.
    pub fn handler(&self, handle: i32) -> Option<&ItemHandler> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.handlers.get(index)
    }

    fn handler_mut(&mut self, handle: i32) -> Option<&mut ItemHandler> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.handlers.get_mut(index)
    }

    fn slot_index(handler: &ItemHandler, slot: i32) -> Option<usize> {
        if slot < 0 {
            return None;
        }
        let index = usize::try_from(slot).ok()?;
        handler.slots.get(index).map(|_| index)
    }

    /// Slot count of `handle`; `None` when invalid.
    pub fn get_slots(&self, handle: i32) -> Option<i32> {
        self.handler(handle)
            .map(|handler| i32::try_from(handler.slot_count()).unwrap_or(-1))
    }

    /// Item id in one slot (0 when empty); `None` when invalid.
    pub fn get_slot_item(&self, handle: i32, slot: i32) -> Option<i32> {
        let handler = self.handler(handle)?;
        let index = Self::slot_index(handler, slot)?;
        Some(handler.slots[index].item_id)
    }

    /// Count in one slot; `None` when invalid.
    pub fn get_slot_count(&self, handle: i32, slot: i32) -> Option<i32> {
        let handler = self.handler(handle)?;
        let index = Self::slot_index(handler, slot)?;
        Some(handler.slots[index].count)
    }

    /// Sum of all slot counts in `handle`; `None` when invalid.
    pub fn total_items(&self, handle: i32) -> Option<i32> {
        self.handler(handle).map(ItemHandler::total_items)
    }

    /// `IItemHandler.insertItem` core: returns `Some(remainder)`
    /// (the count not inserted), or `None` on an invalid
    /// handler/slot, a non-positive `item_id`, or a negative
    /// `count`. An incompatible occupied slot returns the full
    /// `count`; inserts never exceed the slot's `max_stack`.
    /// Simulate computes the remainder without mutating.
    pub fn insert_item(
        &mut self,
        handle: i32,
        slot: i32,
        item_id: i32,
        count: i32,
        simulate: bool,
    ) -> Option<i32> {
        if item_id <= 0 || count < 0 {
            return None;
        }
        let handler = self.handler_mut(handle)?;
        let index = Self::slot_index(handler, slot)?;
        let current = handler.slots[index];
        if !current.is_empty() && current.item_id != item_id {
            return Some(count);
        }
        let space = (current.max_stack - current.count).max(0);
        let inserted = count.min(space);
        if !simulate && inserted > 0 {
            handler.slots[index] = ItemSlot {
                item_id,
                count: current.count + inserted,
                max_stack: current.max_stack,
            };
        }
        Some(count - inserted)
    }

    /// `IItemHandler.extractItem` core: returns
    /// `Some((extracted, item_id))` (`item_id` 0 and extracted 0 for
    /// an empty slot), or `None` on an invalid handler/slot or a
    /// negative `amount`. Simulate reports the would-be extraction
    /// without mutating; a drained slot resets to empty.
    pub fn extract_item(
        &mut self,
        handle: i32,
        slot: i32,
        amount: i32,
        simulate: bool,
    ) -> Option<(i32, i32)> {
        if amount < 0 {
            return None;
        }
        let handler = self.handler_mut(handle)?;
        let index = Self::slot_index(handler, slot)?;
        let current = handler.slots[index];
        if current.is_empty() {
            return Some((0, 0));
        }
        let extracted = amount.min(current.count);
        if !simulate && extracted > 0 {
            let remaining = current.count - extracted;
            handler.slots[index] = if remaining == 0 {
                ItemSlot::empty(current.max_stack)
            } else {
                ItemSlot {
                    item_id: current.item_id,
                    count: remaining,
                    max_stack: current.max_stack,
                }
            };
        }
        Some((extracted, current.item_id))
    }
}

/// Resolves a heap `BlockPos` handle to its `(x, y, z)` fields, or
/// `None` on a null/invalid/freed handle or non-`I32` field.
fn pos_of(runtime: &McRuntime, handle: i32) -> Option<BlockPos> {
    if handle < 1 {
        return None;
    }
    let heap_handle = ObjHandle(handle);
    let field = |slot: usize| match runtime.heap.get_field(heap_handle, slot) {
        Ok(JValue::I32(value)) => Some(value),
        _ => None,
    };
    Some(BlockPos::new(field(0)?, field(1)?, field(2)?))
}

/// Block state at the `BlockPos` handle `arg0` (0 = air), or `-1`.
pub extern "C" fn mchyper_cap_world_get_block(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    if runtime.capability_table.blocks.contains_key(&pos) {
        runtime.capability_table.get_block(pos)
    } else {
        runtime.world.get_block(pos)
    }
}

/// Writes state `arg1` at the `BlockPos` handle `arg0`; returns the
/// previous state id (table first, then the mirrored world), or `-1`.
pub extern "C" fn mchyper_cap_world_set_block(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    let previous = if runtime.capability_table.blocks.contains_key(&pos) {
        runtime.capability_table.get_block(pos)
    } else {
        runtime.world.get_block(pos)
    };
    runtime.capability_table.set_block(pos, arg1);
    runtime.world.set_block(pos, arg1);
    previous
}

/// Attaches a handler of `arg1` slots at the `BlockPos` handle
/// `arg0`; returns its handle, or `-1` when invalid (slot count
/// must be within `1..=4096`). Re-attach returns the existing handle.
pub extern "C" fn mchyper_cap_attach_handler(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.capability_table.attach_handler(pos, arg1).unwrap_or(-1)
}

/// Handler handle at the `BlockPos` handle `arg0`: its handle, or
/// 0 when no handler is attached there, or `-1` invalid position.
pub extern "C" fn mchyper_cap_get_handler(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.capability_table.handler_for_pos(pos)
}

/// Slot count of handler `arg0`, or `-1` on null/invalid input.
pub extern "C" fn mchyper_cap_get_slots(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.capability_table.get_slots(arg0).unwrap_or(-1)
}

/// Item id in slot `arg1` of handler `arg0` (0 when empty), or `-1`.
pub extern "C" fn mchyper_cap_get_slot_item(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.capability_table.get_slot_item(arg0, arg1).unwrap_or(-1)
}

/// Count in slot `arg1` of handler `arg0`, or `-1` invalid.
pub extern "C" fn mchyper_cap_get_slot_count(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.capability_table.get_slot_count(arg0, arg1).unwrap_or(-1)
}

/// Inserts into slot `arg1` of handler `arg0` (`item_id` from
/// `pending_key`, `count` from `pending_value`, simulate from
/// `pending_slot != 0`); returns the remainder not inserted, or
/// `-1` on null/invalid/wrong-item-count input. Simulate never
/// mutates handler state.
pub extern "C" fn mchyper_cap_insert_item(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let simulate = runtime.pending_slot != 0;
    let item_id = runtime.pending_key;
    let count = runtime.pending_value;
    runtime
        .capability_table
        .insert_item(arg0, arg1, item_id, count, simulate)
        .unwrap_or(-1)
}

/// Extracts from slot `arg1` of handler `arg0` (`amount` from
/// `pending_value`, simulate from `pending_slot != 0`); returns
/// the actual extracted count and writes the extracted item id
/// into `pending_key`, or `-1` on invalid input. Simulate never
/// mutates handler state (only the `pending_key` out-word).
pub extern "C" fn mchyper_cap_extract_item(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let simulate = runtime.pending_slot != 0;
    let amount = runtime.pending_value;
    match runtime
        .capability_table
        .extract_item(arg0, arg1, amount, simulate)
    {
        Some((extracted, item_id)) => {
            runtime.pending_key = item_id;
            extracted
        }
        None => -1,
    }
}

/// Sum of all slot counts in handler `arg0`, or `-1` invalid.
pub extern "C" fn mchyper_cap_total_items(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.capability_table.total_items(arg0).unwrap_or(-1)
}

/// All 10 `(hook_id, function-pointer)` pairs (520, 521, 525–532).
pub fn register_capability_hooks() -> Vec<(u32, HostHookFn)> {
    vec![
        (HOOK_WORLD_GET_BLOCK, mchyper_cap_world_get_block),
        (HOOK_WORLD_SET_BLOCK, mchyper_cap_world_set_block),
        (HOOK_CAP_ATTACH_HANDLER, mchyper_cap_attach_handler),
        (HOOK_CAP_GET_HANDLER, mchyper_cap_get_handler),
        (HOOK_CAP_GET_SLOTS, mchyper_cap_get_slots),
        (HOOK_CAP_GET_SLOT_ITEM, mchyper_cap_get_slot_item),
        (HOOK_CAP_GET_SLOT_COUNT, mchyper_cap_get_slot_count),
        (HOOK_CAP_INSERT_ITEM, mchyper_cap_insert_item),
        (HOOK_CAP_EXTRACT_ITEM, mchyper_cap_extract_item),
        (HOOK_CAP_TOTAL_ITEMS, mchyper_cap_total_items),
    ]
}

/// Looks up one capability hook function by canonical hook ID.
pub fn capability_hook(hook_id: u32) -> Option<HostHookFn> {
    Some(match hook_id {
        HOOK_WORLD_GET_BLOCK => mchyper_cap_world_get_block,
        HOOK_WORLD_SET_BLOCK => mchyper_cap_world_set_block,
        HOOK_CAP_ATTACH_HANDLER => mchyper_cap_attach_handler,
        HOOK_CAP_GET_HANDLER => mchyper_cap_get_handler,
        HOOK_CAP_GET_SLOTS => mchyper_cap_get_slots,
        HOOK_CAP_GET_SLOT_ITEM => mchyper_cap_get_slot_item,
        HOOK_CAP_GET_SLOT_COUNT => mchyper_cap_get_slot_count,
        HOOK_CAP_INSERT_ITEM => mchyper_cap_insert_item,
        HOOK_CAP_EXTRACT_ITEM => mchyper_cap_extract_item,
        HOOK_CAP_TOTAL_ITEMS => mchyper_cap_total_items,
        _ => return None,
    })
}

/// All 21 extended `(hook_id, function-pointer)` pairs: stdlib
/// (501–519) plus capability (520–549).
pub fn register_all_extended_hooks() -> Vec<(u32, HostHookFn)> {
    let mut hooks = crate::stdlib_thunks::register_stdlib_hooks();
    hooks.extend(register_capability_hooks());
    hooks
}

/// Looks up one extended hook function by canonical hook ID.
pub fn extended_hook(hook_id: u32) -> Option<HostHookFn> {
    capability_hook(hook_id).or_else(|| crate::stdlib_thunks::stdlib_hook(hook_id))
}
