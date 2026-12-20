//! Version-agnostic Minecraft API runtime thunks over the uniform
//! `extern "C" fn(*mut (), i32, i32) -> i32` C-ABI shared with
//! Cranelift-compiled native mod code (zero JVM).
//!
//! Hook ids live in `301..=334`, disjoint from `host_abi`'s
//! `1..=203`. Every hook takes a `*mut ()` pointing at a live
//! [`McRuntime`]; a null context or a null/invalid/freed heap handle
//! fails closed with `-1` and never panics across the boundary.
//!
//! Two-argument hooks cannot carry a third operand, so
//! `HOOK_OBJ_SET_FIELD_I32` reads its slot from
//! [`McRuntime::pending_slot`] and its value from
//! [`McRuntime::pending_value`], and `HOOK_HASHMAP_PUT_I32` reads its
//! value from `pending_value` (its key is `arg1`). Both pending words
//! default to `0` and are set with `set_pending_slot` /
//! `set_pending_value` before the call; [`McRuntime::set_pending_packed`]
//! (with [`pack_slot_value`]) fills both from one packed word for
//! callers that prefer `slot << 24 | value24`.
//!
//! Object layouts (instance field slots): `BlockPos` is
//! `[x, y, z]` (slots 0, 1, 2; new positions default `y = 64`) and
//! `ItemStack` is `[item_id, count]` (slots 0, 1; count clamped to
//! `0..=64` on every write).

use std::collections::{BTreeMap, HashMap};

use crate::capability_thunks::CapabilityTable;
use crate::energy_fluid_thunks::EnergyFluidTable;
use crate::gameplay_thunks::GameplayTable;
use crate::heap::{
    ClassId, HeapError, JValue, ObjHandle, ObjectHeap, VTable, CLASS_BLOCK_POS, CLASS_ITEM_STACK,
};
use crate::host_abi::{HostHookFn, MemoryHostWorld};
use crate::stdlib_thunks::{HashSetTable, StringPool};

/// Generic instance allocation hook id (`arg0 = class_id`).
pub const HOOK_OBJ_ALLOC: u32 = 301;
/// Field read hook id (`arg0 = handle`, `arg1 = slot`).
pub const HOOK_OBJ_GET_FIELD_I32: u32 = 302;
/// Field write hook id (`arg0 = handle`; slot/value from pending).
pub const HOOK_OBJ_SET_FIELD_I32: u32 = 303;
/// `BlockPos(x, 64, z)` creation hook id (`arg0 = x`, `arg1 = z`).
pub const HOOK_BLOCKPOS_NEW: u32 = 310;
/// `BlockPos` y-write hook id (`arg0 = handle`, `arg1 = y`).
pub const HOOK_BLOCKPOS_SET_Y: u32 = 311;
/// `BlockPos` x-read hook id (`arg0 = handle`).
pub const HOOK_BLOCKPOS_GET_X: u32 = 312;
/// `BlockPos` y-read hook id (`arg0 = handle`).
pub const HOOK_BLOCKPOS_GET_Y: u32 = 313;
/// `BlockPos` z-read hook id (`arg0 = handle`).
pub const HOOK_BLOCKPOS_GET_Z: u32 = 314;
/// `BlockPos` y-shift hook id (`arg0 = handle`, `arg1 = delta`).
pub const HOOK_BLOCKPOS_OFFSET_Y: u32 = 315;
/// `ItemStack(item_id, count)` creation hook id (`arg0 = item_id`,
/// `arg1 = count`, clamped `0..=64`).
pub const HOOK_ITEMSTACK_NEW: u32 = 320;
/// `ItemStack` count-read hook id (`arg0 = handle`).
pub const HOOK_ITEMSTACK_GET_COUNT: u32 = 321;
/// `ItemStack` count-shift hook id (`arg0 = handle`, `arg1 = delta`,
/// clamped `0..=64`).
pub const HOOK_ITEMSTACK_GROW: u32 = 322;
/// `ItemStack` emptiness hook id (`arg0 = handle`; 1/0 result).
pub const HOOK_ITEMSTACK_IS_EMPTY: u32 = 323;
/// `HashMap` creation hook id.
pub const HOOK_HASHMAP_NEW: u32 = 330;
/// `HashMap` insert hook id (`arg0 = handle`, `arg1 = key`; value
/// from pending).
pub const HOOK_HASHMAP_PUT_I32: u32 = 331;
/// `HashMap` lookup hook id (`arg0 = handle`, `arg1 = key`; `-1`
/// when the key is absent).
pub const HOOK_HASHMAP_GET_I32: u32 = 332;
/// `HashMap` membership hook id (`arg0 = handle`, `arg1 = key`;
/// 1/0 result).
pub const HOOK_HASHMAP_CONTAINS_I32: u32 = 333;
/// `HashMap` size hook id (`arg0 = handle`).
pub const HOOK_HASHMAP_LEN: u32 = 334;

/// Default `y` for [`HOOK_BLOCKPOS_NEW`].
pub const BLOCKPOS_DEFAULT_Y: i32 = 64;
/// Maximum `ItemStack` count (all writes clamp into `0..=64`).
pub const ITEMSTACK_MAX_COUNT: i32 = 64;

/// Packs a field slot (top byte) and a 24-bit signed value (low
/// three bytes) into one word for [`McRuntime::set_pending_packed`].
pub const fn pack_slot_value(slot: i32, value: i32) -> i32 {
    (slot << 24) | (value & 0x00FF_FFFF)
}

/// Exact `StateDefinition` state-space layout of one registered modded
/// block, matching Minecraft's `ImmutableSortedMap` (alphabetical property
/// order) Cartesian product and `NeoForgeRegistryCallbacks.BlockCallbacks`
/// sequential `BLOCKSTATE_TO_ID_MAP` baking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModdedBlockStateLayout {
    /// Total number of `BlockState`s registered for this block (`>= 1`).
    pub state_count: usize,
    /// Zero-based index of `defaultBlockState()` within `0..state_count`.
    pub default_offset: usize,
    properties: BTreeMap<String, Vec<String>>,
}

impl Default for ModdedBlockStateLayout {
    fn default() -> Self {
        Self {
            state_count: 1,
            default_offset: 0,
            properties: BTreeMap::new(),
        }
    }
}

impl ModdedBlockStateLayout {
    /// Property values in their original state-definition order.
    pub fn property_domains(&self) -> &BTreeMap<String, Vec<String>> {
        &self.properties
    }

    /// Computes the exact state count and default-state offset from
    /// alphabetically-ordered `(property_name -> ordered_possible_values)`
    /// and the default state's `(property_name -> value_name)` assignments.
    /// Matches Minecraft's `StateDefinition`: first property alphabetically
    /// is most-significant, last property alphabetically is least-significant.
    #[must_use]
    pub fn from_properties(
        properties: &BTreeMap<String, Vec<String>>,
        default_values: &HashMap<String, String>,
    ) -> Self {
        let mut state_count = 1_usize;
        let mut default_offset = 0_usize;
        for (prop_name, values) in properties {
            let radix = values.len().max(1);
            let digit = default_values
                .get(prop_name)
                .and_then(|val| {
                    values
                        .iter()
                        .position(|candidate| candidate.eq_ignore_ascii_case(val))
                })
                .unwrap_or(0);
            state_count = state_count.saturating_mul(radix);
            default_offset = default_offset.saturating_mul(radix).saturating_add(digit);
        }
        Self {
            state_count: state_count.max(1),
            default_offset: default_offset.min(state_count.saturating_sub(1)),
            properties: properties.clone(),
        }
    }

    /// Decode a negotiated state into the named values used in an Anvil palette.
    pub fn properties_at(&self, mut offset: usize) -> Option<Vec<(String, String)>> {
        if offset >= self.state_count {
            return None;
        }
        let mut values = Vec::with_capacity(self.properties.len());
        for (name, domain) in self.properties.iter().rev() {
            let value = domain.get(offset % domain.len().max(1))?;
            values.push((name.clone(), value.clone()));
            offset /= domain.len();
        }
        values.reverse();
        Some(values)
    }

    /// Encode the saved named values in this session's state ordering.
    pub fn offset_for(&self, values: &[(String, String)]) -> Option<usize> {
        if values.len() != self.properties.len() {
            return None;
        }
        let mut offset = 0_usize;
        for (name, domain) in &self.properties {
            let (_, value) = values.iter().find(|(key, _)| key == name)?;
            let digit = domain.iter().position(|candidate| candidate == value)?;
            offset = offset.checked_mul(domain.len())?.checked_add(digit)?;
        }
        Some(offset)
    }
}

/// Per-run Minecraft runtime handed to every thunk as `*mut ()`:
/// the object heap compiled mod code allocates into, the dispatch
/// table, the world, and the pending operand words.
pub struct McRuntime {
    /// JVM object heap (`BlockPos` / `ItemStack` / `HashMap` /
    /// mod-class instances live here).
    pub heap: ObjectHeap,
    /// Virtual dispatch table and class hierarchy.
    pub vtable: VTable,
    /// The world `Level` objects act on.
    pub world: MemoryHostWorld,
    /// Field slot consumed by [`HOOK_OBJ_SET_FIELD_I32`].
    pub pending_slot: i32,
    /// Key mirror kept in sync by [`HOOK_HASHMAP_PUT_I32`]
    /// (`arg1` is authoritative for the call itself).
    pub pending_key: i32,
    /// Value consumed by [`HOOK_OBJ_SET_FIELD_I32`] and
    /// [`HOOK_HASHMAP_PUT_I32`].
    pub pending_value: i32,
    /// Interned strings for the stdlib thunks (handles `>= 1`).
    pub string_pool: StringPool,
    /// `HashSet` instances for the stdlib thunks (handles `>= 1`).
    pub hash_set_table: HashSetTable,
    /// World blocks + `IItemHandler` capability state.
    pub capability_table: CapabilityTable,
    /// FE/RF energy, fluid tanks, redstone, and dirty-wake state.
    pub energy_fluid_table: EnergyFluidTable,
    /// Entity AI (`F9`/`F10`), Crafting Stations (`F11`), and Multiblocks.
    pub gameplay_table: GameplayTable,
    /// Server config file names registered through
    /// `ModContainer.registerConfig` for the `SERVER` config type
    /// (deduped).
    pub registered_server_configs: Vec<String>,
    /// `(registry_kind, namespace, path)` triples recorded when mods
    /// register deferred entries (blocks, items, block entities, menus).
    pub registered_mod_entries: Vec<(String, String, String)>,
    /// Successful direct Registry.register writes (registry, location) in
    /// call order. Deferred suppliers have not yet registered their values.
    pub registry_writes: Vec<(String, String)>,
    /// Direct registrations can occur in either order. Join BlockItem's
    /// constructor argument to the registered block by object identity.
    pub direct_blocks: HashMap<i32, String>,
    pub direct_items: BTreeMap<String, i32>,
    pub block_item_targets: HashMap<i32, i32>,
    /// `(block_id, supplier)` pairs captured from `DeferredRegister`
    /// block registrations so block constructors and
    /// `createBlockStateDefinition` can be materialized after `<clinit>`.
    pub registered_block_suppliers: Vec<(String, JValue)>,
    /// Exact materialized `StateDefinition` layouts for registered
    /// modded blocks (`ns:path -> ModdedBlockStateLayout`).
    pub registered_block_states: BTreeMap<String, ModdedBlockStateLayout>,
    /// Property handle -> `(property_name, ordered_possible_values)`.
    pub property_possible_values: HashMap<i32, (String, Vec<String>)>,
    /// `StateDefinition$Builder` handle -> alphabetically sorted properties.
    pub state_def_builders: HashMap<i32, BTreeMap<String, Vec<String>>>,
    /// Block handle -> builder used by its constructor.
    pub block_state_builders: HashMap<i32, i32>,
    /// Block handle -> default state's `(property_name -> value_string)`.
    pub block_default_props: HashMap<i32, HashMap<String, String>>,
    /// Active `@Mod` id during structural mod entrypoint construction
    /// (`ModContainer.getModId()` / `registerConfig` fallback).
    pub active_mod_id: Option<String>,
}

impl Default for McRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl McRuntime {
    /// Creates an empty runtime: empty heap, well-known class
    /// hierarchy, empty world, pending words zeroed.
    pub fn new() -> Self {
        Self {
            heap: ObjectHeap::new(),
            vtable: VTable::with_well_known_hierarchy(),
            world: MemoryHostWorld::new(),
            pending_slot: 0,
            pending_key: 0,
            pending_value: 0,
            string_pool: StringPool::new(),
            hash_set_table: HashSetTable::new(),
            capability_table: CapabilityTable::new(),
            energy_fluid_table: EnergyFluidTable::new(),
            gameplay_table: GameplayTable::new(),
            registered_server_configs: Vec::new(),
            registered_mod_entries: Vec::new(),
            registry_writes: Vec::new(),
            direct_blocks: HashMap::new(),
            direct_items: BTreeMap::new(),
            block_item_targets: HashMap::new(),
            registered_block_suppliers: Vec::new(),
            registered_block_states: BTreeMap::new(),
            property_possible_values: HashMap::new(),
            state_def_builders: HashMap::new(),
            block_state_builders: HashMap::new(),
            block_default_props: HashMap::new(),
            active_mod_id: None,
        }
    }

    /// Records a `SERVER` config file name registered by a mod,
    /// ignoring duplicates.
    pub fn record_server_config(&mut self, file_name: String) {
        if !self.registered_server_configs.contains(&file_name) {
            self.registered_server_configs.push(file_name);
        }
    }

    /// Records one deferred registry entry (`registry_kind`,
    /// `namespace`, `path`).
    pub fn record_mod_entry(&mut self, registry: String, namespace: String, path: String) {
        self.registered_mod_entries.push((registry, namespace, path));
    }

    /// Creates a runtime over an existing world.
    pub fn with_world(world: MemoryHostWorld) -> Self {
        let mut runtime = Self::new();
        runtime.world = world;
        runtime
    }

    /// Sets the field slot [`HOOK_OBJ_SET_FIELD_I32`] will write.
    pub fn set_pending_slot(&mut self, slot: i32) {
        self.pending_slot = slot;
    }

    /// Sets the key word (informational; `HOOK_HASHMAP_PUT_I32`
    /// takes its key from `arg1`).
    pub fn set_pending_key(&mut self, key: i32) {
        self.pending_key = key;
    }

    /// Sets the value [`HOOK_OBJ_SET_FIELD_I32`] /
    /// [`HOOK_HASHMAP_PUT_I32`] will write.
    pub fn set_pending_value(&mut self, value: i32) {
        self.pending_value = value;
    }

    /// Fills `pending_slot` / `pending_value` from one packed word
    /// (`slot << 24 | value24`, value sign-extended from 24 bits).
    pub fn set_pending_packed(&mut self, packed: i32) {
        self.pending_slot = packed >> 24;
        self.pending_value = (packed << 8) >> 8;
    }

    /// All 18 `(hook_id, function-pointer)` pairs for this runtime
    /// surface; identical to [`mc_thunk_hooks`].
    pub fn mc_thunk_hooks(&self) -> Vec<(u32, *const u8)> {
        mc_thunk_hooks()
    }

    /// All 18 `(hook_id, function-pointer)` pairs. Alias of
    /// [`McRuntime::mc_thunk_hooks`] without a receiver.
    pub fn thunk_hooks(&self) -> Vec<(u32, *const u8)> {
        mc_thunk_hooks()
    }

    /// All 37 extended stdlib + capability + energy/fluid/redstone
    /// `(hook_id, function-pointer)` pairs; identical to
    /// [`register_all_extended_hooks`].
    pub fn extended_hooks(&self) -> Vec<(u32, HostHookFn)> {
        register_all_extended_hooks()
    }
}

/// All 37 extended `(hook_id, function-pointer)` pairs across stdlib,
/// item/world capabilities, and energy/fluid/redstone/dirty-wake thunks.
pub fn register_all_extended_hooks() -> Vec<(u32, HostHookFn)> {
    crate::energy_fluid_thunks::register_all_extended_hooks()
}

/// Resolves the mutable runtime behind `ctx`, or `None` when null.
/// `ctx` must point at a live [`McRuntime`] (as `*mut ()`) or be
/// null; callers pass the pointer they received in the hook
/// unchanged.
pub(crate) fn rt_mut(ctx: *mut ()) -> Option<&'static mut McRuntime> {
    if ctx.is_null() {
        None
    } else {
        // SAFETY: per the hook contract the pointer aliases a live
        // McRuntime for the duration of the call; it is cast back
        // to `*mut ()` by the owner, never freed underneath us.
        Some(unsafe { &mut *ctx.cast::<McRuntime>() })
    }
}

/// Converts a signed `i32` argument to a heap handle, failing closed
/// (returns `None`) below 1.
fn handle_of(arg: i32) -> Option<ObjHandle> {
    if arg < 1 { None } else { Some(ObjHandle(arg)) }
}

/// Reads an `I32` field slot, or `-1` on any failure (null/invalid/
/// freed handle, wrong kind, out of bounds, non-`I32` value).
fn field_i32(heap: &ObjectHeap, handle: ObjHandle, slot: usize) -> i32 {
    match heap.get_field(handle, slot) {
        Ok(JValue::I32(value)) => value,
        _ => -1,
    }
}

/// Writes an `I32` field slot; returns `false` on any failure.
fn write_field_i32(heap: &mut ObjectHeap, handle: ObjHandle, slot: usize, value: i32) -> bool {
    heap.set_field(handle, slot, JValue::I32(value)).is_ok()
}

/// Clamps an `ItemStack` count into `0..=64`.
const fn clamp_count(count: i32) -> i32 {
    if count < 0 {
        0
    } else if count > ITEMSTACK_MAX_COUNT {
        ITEMSTACK_MAX_COUNT
    } else {
        count
    }
}

/// Allocates an instance: `arg0 = class_id`, `arg1 = field_count`;
/// returns the new handle, or `-1` when either argument is negative
/// (or the class id is zero).
pub extern "C" fn mchyper_obj_alloc(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    if arg0 < 1 || arg1 < 0 {
        return -1;
    }
    let class_id = ClassId(arg0 as u32);
    let handle = runtime.heap.alloc_instance(class_id, arg1 as usize);
    handle.0
}

/// Reads field `arg1` of handle `arg0` as `i32`; returns `-1` on
/// null/invalid/freed handles, bad slots, or non-`I32` fields.
pub extern "C" fn mchyper_obj_get_field_i32(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    if arg1 < 0 {
        return -1;
    }
    field_i32(&runtime.heap, handle, arg1 as usize)
}

/// Writes `pending_value` into `pending_slot` of handle `arg0`;
/// returns the value written (after success), or `-1` on any
/// failure. Set the pending words first (see the module docs).
pub extern "C" fn mchyper_obj_set_field_i32(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    if runtime.pending_slot < 0 {
        return -1;
    }
    let slot = runtime.pending_slot as usize;
    let value = runtime.pending_value;
    if write_field_i32(&mut runtime.heap, handle, slot, value) {
        value
    } else {
        -1
    }
}

/// Creates a `BlockPos(x, 64, z)` from `x = arg0`, `z = arg1`;
/// returns the new handle.
pub extern "C" fn mchyper_blockpos_new(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let handle = runtime.heap.alloc_instance(CLASS_BLOCK_POS, 3);
    let fields = [
        JValue::I32(arg0),
        JValue::I32(BLOCKPOS_DEFAULT_Y),
        JValue::I32(arg1),
    ];
    for (slot, value) in fields.iter().enumerate() {
        let write_result: Result<(), HeapError> = runtime.heap.set_field(handle, slot, *value);
        if write_result.is_err() {
            return -1;
        }
    }
    handle.0
}

/// Sets `y` (field 1) of a `BlockPos` handle from `arg1`; returns
/// the new `y`, or `-1` on failure.
pub extern "C" fn mchyper_blockpos_set_y(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    if write_field_i32(&mut runtime.heap, handle, 1, arg1) {
        arg1
    } else {
        -1
    }
}

/// Shared `BlockPos` field read behind the three getters.
fn blockpos_field(ctx: *mut (), arg0: i32, slot: usize) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    field_i32(&runtime.heap, handle, slot)
}

/// Reads `x` (field 0) of a `BlockPos` handle; `-1` on failure.
pub extern "C" fn mchyper_blockpos_get_x(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    blockpos_field(ctx, arg0, 0)
}

/// Reads `y` (field 1) of a `BlockPos` handle; `-1` on failure.
pub extern "C" fn mchyper_blockpos_get_y(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    blockpos_field(ctx, arg0, 1)
}

/// Reads `z` (field 2) of a `BlockPos` handle; `-1` on failure.
pub extern "C" fn mchyper_blockpos_get_z(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    blockpos_field(ctx, arg0, 2)
}

/// Shifts `y` (field 1) of a `BlockPos` handle by `arg1`
/// (saturating); returns the new `y`, or `-1` on failure.
pub extern "C" fn mchyper_blockpos_offset_y(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    match runtime.heap.get_field(handle, 1) {
        Ok(JValue::I32(current)) => {
            let next = current.saturating_add(arg1);
            if write_field_i32(&mut runtime.heap, handle, 1, next) {
                next
            } else {
                -1
            }
        }
        _ => -1,
    }
}

/// Creates an `ItemStack(item_id, count)` from `arg0 = item_id`,
/// `arg1 = count` (clamped `0..=64`); returns the new handle.
pub extern "C" fn mchyper_itemstack_new(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let handle = runtime.heap.alloc_instance(CLASS_ITEM_STACK, 2);
    let count = clamp_count(arg1);
    for (slot, value) in [JValue::I32(arg0), JValue::I32(count)].iter().enumerate() {
        let write_result: Result<(), HeapError> = runtime.heap.set_field(handle, slot, *value);
        if write_result.is_err() {
            return -1;
        }
    }
    handle.0
}

/// Reads the count (field 1) of an `ItemStack` handle; `-1` on
/// failure.
pub extern "C" fn mchyper_itemstack_get_count(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    field_i32(&runtime.heap, handle, 1)
}

/// Shifts the count of an `ItemStack` handle by `arg1`, clamped to
/// `0..=64`; returns the new count, or `-1` on failure.
pub extern "C" fn mchyper_itemstack_grow(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    match runtime.heap.get_field(handle, 1) {
        Ok(JValue::I32(current)) => {
            let next = clamp_count(current.saturating_add(arg1));
            if write_field_i32(&mut runtime.heap, handle, 1, next) {
                next
            } else {
                -1
            }
        }
        _ => -1,
    }
}

/// Returns 1 when an `ItemStack` handle's count is 0, 0 when it is
/// non-zero, `-1` on failure.
pub extern "C" fn mchyper_itemstack_is_empty(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    match runtime.heap.get_field(handle, 1) {
        Ok(JValue::I32(count)) => i32::from(count == 0),
        _ => -1,
    }
}

/// Creates an empty `HashMap`; returns the new handle.
pub extern "C" fn mchyper_hashmap_new(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.heap.alloc_hash_map().0
}

/// Inserts `pending_value` under key `arg1` in the `HashMap` handle
/// `arg0`; returns the new entry count, or `-1` on failure.
pub extern "C" fn mchyper_hashmap_put_i32(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    runtime.pending_key = arg1;
    let value = JValue::I32(runtime.pending_value);
    match runtime
        .heap
        .hash_map_put(handle, i64::from(arg1), value)
    {
        Ok(_) => match runtime.heap.hash_map_len(handle) {
            Ok(len) => i32::try_from(len).unwrap_or(-1),
            Err(_) => -1,
        },
        Err(_) => -1,
    }
}

/// Looks up key `arg1` in the `HashMap` handle `arg0`; returns its
/// `i32` value, or `-1` when absent or on failure.
pub extern "C" fn mchyper_hashmap_get_i32(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    match runtime.heap.hash_map_get(handle, i64::from(arg1)) {
        Ok(Some(JValue::I32(value))) => value,
        _ => -1,
    }
}

/// Returns 1 when key `arg1` is present in the `HashMap` handle
/// `arg0`, 0 when absent, `-1` on failure.
pub extern "C" fn mchyper_hashmap_contains_i32(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    match runtime.heap.hash_map_contains(handle, i64::from(arg1)) {
        Ok(present) => i32::from(present),
        Err(_) => -1,
    }
}

/// Returns the entry count of the `HashMap` handle `arg0`, or `-1`
/// on failure.
pub extern "C" fn mchyper_hashmap_len(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(handle) = handle_of(arg0) else { return -1 };
    match runtime.heap.hash_map_len(handle) {
        Ok(len) => i32::try_from(len).unwrap_or(-1),
        Err(_) => -1,
    }
}

/// All 18 `(hook_id, function-pointer)` pairs, ready to register
/// straight into a native codegen builder.
pub fn mc_thunk_hooks() -> Vec<(u32, *const u8)> {
    let hooks: [(u32, HostHookFn); 18] = [
        (HOOK_OBJ_ALLOC, mchyper_obj_alloc),
        (HOOK_OBJ_GET_FIELD_I32, mchyper_obj_get_field_i32),
        (HOOK_OBJ_SET_FIELD_I32, mchyper_obj_set_field_i32),
        (HOOK_BLOCKPOS_NEW, mchyper_blockpos_new),
        (HOOK_BLOCKPOS_SET_Y, mchyper_blockpos_set_y),
        (HOOK_BLOCKPOS_GET_X, mchyper_blockpos_get_x),
        (HOOK_BLOCKPOS_GET_Y, mchyper_blockpos_get_y),
        (HOOK_BLOCKPOS_GET_Z, mchyper_blockpos_get_z),
        (HOOK_BLOCKPOS_OFFSET_Y, mchyper_blockpos_offset_y),
        (HOOK_ITEMSTACK_NEW, mchyper_itemstack_new),
        (HOOK_ITEMSTACK_GET_COUNT, mchyper_itemstack_get_count),
        (HOOK_ITEMSTACK_GROW, mchyper_itemstack_grow),
        (HOOK_ITEMSTACK_IS_EMPTY, mchyper_itemstack_is_empty),
        (HOOK_HASHMAP_NEW, mchyper_hashmap_new),
        (HOOK_HASHMAP_PUT_I32, mchyper_hashmap_put_i32),
        (HOOK_HASHMAP_GET_I32, mchyper_hashmap_get_i32),
        (HOOK_HASHMAP_CONTAINS_I32, mchyper_hashmap_contains_i32),
        (HOOK_HASHMAP_LEN, mchyper_hashmap_len),
    ];
    hooks
        .into_iter()
        .map(|(id, func)| (id, func as usize as *const u8))
        .collect()
}

/// Looks up one thunk function by canonical hook ID, or `None` for
/// an unknown ID.
pub fn mc_hook(hook_id: u32) -> Option<HostHookFn> {
    Some(match hook_id {
        HOOK_OBJ_ALLOC => mchyper_obj_alloc,
        HOOK_OBJ_GET_FIELD_I32 => mchyper_obj_get_field_i32,
        HOOK_OBJ_SET_FIELD_I32 => mchyper_obj_set_field_i32,
        HOOK_BLOCKPOS_NEW => mchyper_blockpos_new,
        HOOK_BLOCKPOS_SET_Y => mchyper_blockpos_set_y,
        HOOK_BLOCKPOS_GET_X => mchyper_blockpos_get_x,
        HOOK_BLOCKPOS_GET_Y => mchyper_blockpos_get_y,
        HOOK_BLOCKPOS_GET_Z => mchyper_blockpos_get_z,
        HOOK_BLOCKPOS_OFFSET_Y => mchyper_blockpos_offset_y,
        HOOK_ITEMSTACK_NEW => mchyper_itemstack_new,
        HOOK_ITEMSTACK_GET_COUNT => mchyper_itemstack_get_count,
        HOOK_ITEMSTACK_GROW => mchyper_itemstack_grow,
        HOOK_ITEMSTACK_IS_EMPTY => mchyper_itemstack_is_empty,
        HOOK_HASHMAP_NEW => mchyper_hashmap_new,
        HOOK_HASHMAP_PUT_I32 => mchyper_hashmap_put_i32,
        HOOK_HASHMAP_GET_I32 => mchyper_hashmap_get_i32,
        HOOK_HASHMAP_CONTAINS_I32 => mchyper_hashmap_contains_i32,
        HOOK_HASHMAP_LEN => mchyper_hashmap_len,
        _ => return None,
    })
}
