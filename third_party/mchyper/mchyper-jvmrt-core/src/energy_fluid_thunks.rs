//! Pure-Rust C-ABI capability thunks for FE/RF energy
//! (`IEnergyStorage`, hooks `540..=545`), Fluid Tanks (`IFluidHandler`,
//! hooks `550..=555`), and Redstone / BlockEntity Dirty-Wake state
//! (`560..=563`), powering F5 sleep-on-unchanged without any JVM.
//!
//! Every hook shares the uniform `extern "C" fn(*mut (), i32, i32) -> i32`
//! signature over a live [`McRuntime`] and fails closed with `-1` on a
//! null context, invalid/freed `BlockPos` heap handle, invalid storage/
//! tank handle, or negative transfer amount.
//!
//! Pending-word conventions (matching `capability_thunks`):
//! - `HOOK_ENERGY_ATTACH` reads optional `max_transfer` from
//!   `pending_value` if `> 0`, otherwise defaults to `capacity`.
//! - `HOOK_ENERGY_RECEIVE` and `HOOK_ENERGY_EXTRACT` read `simulate`
//!   from `pending_slot != 0`; simulate never mutates stored energy.
//! - `HOOK_FLUID_FILL` reads `fluid_id` from `pending_key` (`> 0`) and
//!   `simulate` from `pending_slot != 0`.
//! - `HOOK_FLUID_DRAIN` reads `simulate` from `pending_slot != 0` and
//!   writes the drained `fluid_id` (or `0` when empty) to `pending_key`.

use crate::FastBuildHasher;
use crate::heap::{JValue, ObjHandle};
use crate::host_abi::HostHookFn;
use crate::mc_thunks::{McRuntime, rt_mut};
use mchyper_core::BlockPos;
use std::collections::HashMap;

/// FE/RF energy attach hook id (`arg0 = blockpos_handle`,
/// `arg1 = capacity`; optional `max_transfer` from `pending_value`).
pub const HOOK_ENERGY_ATTACH: u32 = 540;
/// FE/RF energy handler lookup hook id (`arg0 = blockpos_handle` ->
/// `energy_handle >= 1`, `0` if none, `-1` if invalid pos).
pub const HOOK_ENERGY_GET_HANDLER: u32 = 541;
/// FE/RF stored energy read hook id (`arg0 = energy_handle` ->
/// stored FE, or `-1`).
pub const HOOK_ENERGY_GET_STORED: u32 = 542;
/// FE/RF energy capacity read hook id (`arg0 = energy_handle` ->
/// capacity FE, or `-1`).
pub const HOOK_ENERGY_GET_CAPACITY: u32 = 543;
/// FE/RF energy receive hook id (`arg0 = energy_handle`,
/// `arg1 = amount`; `simulate` from `pending_slot != 0`).
pub const HOOK_ENERGY_RECEIVE: u32 = 544;
/// FE/RF energy extract hook id (`arg0 = energy_handle`,
/// `arg1 = amount`; `simulate` from `pending_slot != 0`).
pub const HOOK_ENERGY_EXTRACT: u32 = 545;

/// Fluid tank attach hook id (`arg0 = blockpos_handle`,
/// `arg1 = capacity_mb` -> `fluid_handle >= 1`).
pub const HOOK_FLUID_ATTACH: u32 = 550;
/// Fluid tank lookup hook id (`arg0 = blockpos_handle` ->
/// `fluid_handle >= 1`, `0` if none, `-1` if invalid pos).
pub const HOOK_FLUID_GET_HANDLER: u32 = 551;
/// Fluid tank fluid-id read hook id (`arg0 = fluid_handle` ->
/// current `fluid_id` or `0` if empty, `-1` if invalid).
pub const HOOK_FLUID_GET_ID: u32 = 552;
/// Fluid tank amount read hook id (`arg0 = fluid_handle` ->
/// current mB, or `-1` if invalid).
pub const HOOK_FLUID_GET_AMOUNT: u32 = 553;
/// Fluid tank fill hook id (`arg0 = fluid_handle`, `arg1 = amount_mb`;
/// `fluid_id` from `pending_key`, `simulate` from `pending_slot != 0`).
pub const HOOK_FLUID_FILL: u32 = 554;
/// Fluid tank drain hook id (`arg0 = fluid_handle`, `arg1 = amount_mb`;
/// `simulate` from `pending_slot != 0`, writes drained `fluid_id` to
/// `pending_key`).
pub const HOOK_FLUID_DRAIN: u32 = 555;

/// Redstone signal read hook id (`arg0 = blockpos_handle` -> `0..=15`,
/// default `0`, `-1` if invalid).
pub const HOOK_REDSTONE_GET: u32 = 560;
/// Redstone signal write hook id (`arg0 = blockpos_handle`,
/// `arg1 = level` clamped `0..=15` -> previous level).
pub const HOOK_REDSTONE_SET: u32 = 561;
/// BlockEntity dirty mark hook id (`arg0 = blockpos_handle` ->
/// new monotonic `version: i32`).
pub const HOOK_BE_MARK_DIRTY: u32 = 562;
/// BlockEntity dirty version read hook id (`arg0 = blockpos_handle` ->
/// current `version: i32`, default `0`).
pub const HOOK_BE_GET_VERSION: u32 = 563;

/// Maximum Minecraft redstone signal level.
pub const REDSTONE_MAX_LEVEL: i32 = 15;

const ORTHOGONAL_OFFSETS: [(i32, i32, i32); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];

/// One attached FE/RF `IEnergyStorage` instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnergyStorage {
    /// Energy currently stored in FE (`0..=capacity`).
    pub stored: i32,
    /// Maximum energy capacity in FE (`> 0`).
    pub capacity: i32,
    /// Maximum per-call transfer rate in FE (`> 0`).
    pub max_transfer: i32,
}

impl EnergyStorage {
    /// Creates an empty energy storage with the given capacity and transfer rate.
    pub const fn new(capacity: i32, max_transfer: i32) -> Self {
        Self {
            stored: 0,
            capacity,
            max_transfer,
        }
    }
}

/// One attached `IFluidHandler` single-tank instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FluidTank {
    /// Current fluid id (`0` when empty).
    pub fluid_id: i32,
    /// Current fluid volume in millibuckets (`0..=capacity_mb`).
    pub amount_mb: i32,
    /// Maximum tank capacity in millibuckets (`> 0`).
    pub capacity_mb: i32,
}

impl FluidTank {
    /// Creates an empty fluid tank with the given mB capacity.
    pub const fn new(capacity_mb: i32) -> Self {
        Self {
            fluid_id: 0,
            amount_mb: 0,
            capacity_mb,
        }
    }

    /// Whether the tank holds no fluid.
    pub const fn is_empty(&self) -> bool {
        self.amount_mb == 0 || self.fluid_id == 0
    }
}

/// Runtime-owned energy, fluid, redstone, and BlockEntity dirty-wake
/// state, keyed by 1-based capability handles and `BlockPos`.
#[derive(Debug, Default)]
pub struct EnergyFluidTable {
    /// Energy storages indexed by `energy_handle - 1`.
    pub energy_storages: Vec<EnergyStorage>,
    /// Energy handle attached at each `BlockPos`.
    pub pos_energy: HashMap<BlockPos, i32, FastBuildHasher>,
    /// Fluid tanks indexed by `fluid_handle - 1`.
    pub fluid_tanks: Vec<FluidTank>,
    /// Fluid tank handle attached at each `BlockPos`.
    pub pos_fluid: HashMap<BlockPos, i32, FastBuildHasher>,
    /// Redstone signal level (`1..=15`; absent means `0`).
    pub redstone: HashMap<BlockPos, i32, FastBuildHasher>,
    /// Monotonic BlockEntity dirty versions by `BlockPos` (absent = `0`).
    pub be_versions: HashMap<BlockPos, i32, FastBuildHasher>,
}

impl EnergyFluidTable {
    /// Creates an empty energy, fluid, redstone, and dirty-wake table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attaches a fresh `EnergyStorage` at `pos`, or returns the
    /// existing handle if one is already attached. Fails with `None`
    /// when `capacity <= 0`.
    pub fn attach_energy(
        &mut self,
        pos: BlockPos,
        capacity: i32,
        max_transfer_hint: i32,
    ) -> Option<i32> {
        if capacity <= 0 {
            return None;
        }
        if let Some(&handle) = self.pos_energy.get(&pos) {
            return Some(handle);
        }
        let max_transfer = if max_transfer_hint > 0 {
            max_transfer_hint
        } else {
            capacity
        };
        self.energy_storages
            .push(EnergyStorage::new(capacity, max_transfer));
        let handle = i32::try_from(self.energy_storages.len()).ok()?;
        self.pos_energy.insert(pos, handle);
        Some(handle)
    }

    /// Energy handle attached at `pos`, or `0` when none.
    pub fn energy_for_pos(&self, pos: BlockPos) -> i32 {
        self.pos_energy.get(&pos).copied().unwrap_or(0)
    }

    /// Reads an `EnergyStorage` by 1-based handle.
    pub fn energy(&self, handle: i32) -> Option<&EnergyStorage> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.energy_storages.get(index)
    }

    fn energy_mut(&mut self, handle: i32) -> Option<&mut EnergyStorage> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.energy_storages.get_mut(index)
    }

    /// Current stored FE of `handle`, or `None` if invalid.
    pub fn get_energy_stored(&self, handle: i32) -> Option<i32> {
        self.energy(handle).map(|storage| storage.stored)
    }

    /// Capacity FE of `handle`, or `None` if invalid.
    pub fn get_energy_capacity(&self, handle: i32) -> Option<i32> {
        self.energy(handle).map(|storage| storage.capacity)
    }

    /// `IEnergyStorage.receiveEnergy`: accepts `0..=min(amount, max_transfer, free_space)`.
    /// Returns `None` on invalid handle or negative `amount`.
    pub fn receive_energy(&mut self, handle: i32, amount: i32, simulate: bool) -> Option<i32> {
        if amount < 0 {
            return None;
        }
        let storage = self.energy_mut(handle)?;
        let free_space = storage.capacity.saturating_sub(storage.stored).max(0);
        let accepted = amount.min(storage.max_transfer).min(free_space);
        if !simulate && accepted > 0 {
            storage.stored += accepted;
        }
        Some(accepted)
    }

    /// `IEnergyStorage.extractEnergy`: extracts `0..=min(amount, max_transfer, stored)`.
    /// Returns `None` on invalid handle or negative `amount`.
    pub fn extract_energy(&mut self, handle: i32, amount: i32, simulate: bool) -> Option<i32> {
        if amount < 0 {
            return None;
        }
        let storage = self.energy_mut(handle)?;
        let extracted = amount.min(storage.max_transfer).min(storage.stored.max(0));
        if !simulate && extracted > 0 {
            storage.stored -= extracted;
        }
        Some(extracted)
    }

    /// Attaches a fresh `FluidTank` at `pos`, or returns the existing
    /// handle if one is already attached. Fails with `None` when
    /// `capacity_mb <= 0`.
    pub fn attach_fluid(&mut self, pos: BlockPos, capacity_mb: i32) -> Option<i32> {
        if capacity_mb <= 0 {
            return None;
        }
        if let Some(&handle) = self.pos_fluid.get(&pos) {
            return Some(handle);
        }
        self.fluid_tanks.push(FluidTank::new(capacity_mb));
        let handle = i32::try_from(self.fluid_tanks.len()).ok()?;
        self.pos_fluid.insert(pos, handle);
        Some(handle)
    }

    /// Fluid handle attached at `pos`, or `0` when none.
    pub fn fluid_for_pos(&self, pos: BlockPos) -> i32 {
        self.pos_fluid.get(&pos).copied().unwrap_or(0)
    }

    /// Reads a `FluidTank` by 1-based handle.
    pub fn fluid(&self, handle: i32) -> Option<&FluidTank> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.fluid_tanks.get(index)
    }

    fn fluid_mut(&mut self, handle: i32) -> Option<&mut FluidTank> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.fluid_tanks.get_mut(index)
    }

    /// Current fluid id of `handle` (`0` if empty), or `None` if invalid.
    pub fn get_fluid_id(&self, handle: i32) -> Option<i32> {
        self.fluid(handle)
            .map(|tank| if tank.is_empty() { 0 } else { tank.fluid_id })
    }

    /// Current fluid amount in mB of `handle`, or `None` if invalid.
    pub fn get_fluid_amount(&self, handle: i32) -> Option<i32> {
        self.fluid(handle).map(|tank| tank.amount_mb)
    }

    /// `IFluidHandler.fill`: returns accepted mB, rejecting an
    /// incompatible fluid in a non-empty tank with `0` without mutating.
    /// Returns `None` on invalid handle, `fluid_id <= 0`, or `amount_mb < 0`.
    pub fn fill_fluid(
        &mut self,
        handle: i32,
        fluid_id: i32,
        amount_mb: i32,
        simulate: bool,
    ) -> Option<i32> {
        if fluid_id <= 0 || amount_mb < 0 {
            return None;
        }
        let tank = self.fluid_mut(handle)?;
        if !tank.is_empty() && tank.fluid_id != fluid_id {
            return Some(0);
        }
        let free_mb = tank.capacity_mb.saturating_sub(tank.amount_mb).max(0);
        let accepted = amount_mb.min(free_mb);
        if !simulate && accepted > 0 {
            tank.fluid_id = fluid_id;
            tank.amount_mb += accepted;
        }
        Some(accepted)
    }

    /// `IFluidHandler.drain`: returns `(drained_mb, drained_fluid_id)`
    /// (`0, 0` when empty or `amount_mb == 0`). Resets `fluid_id` to
    /// `0` when the tank reaches `0 mB`.
    pub fn drain_fluid(
        &mut self,
        handle: i32,
        amount_mb: i32,
        simulate: bool,
    ) -> Option<(i32, i32)> {
        if amount_mb < 0 {
            return None;
        }
        let tank = self.fluid_mut(handle)?;
        if tank.is_empty() {
            return Some((0, 0));
        }
        let drained = amount_mb.min(tank.amount_mb);
        let drained_id = if drained > 0 { tank.fluid_id } else { 0 };
        if !simulate && drained > 0 {
            tank.amount_mb -= drained;
            if tank.amount_mb == 0 {
                tank.fluid_id = 0;
            }
        }
        Some((drained, drained_id))
    }

    /// Redstone signal level at `pos` (`0..=15`, default `0`).
    pub fn get_redstone(&self, pos: BlockPos) -> i32 {
        self.redstone.get(&pos).copied().unwrap_or(0)
    }

    /// Writes `level` (clamped `0..=15`) at `pos` and returns the
    /// previous level. When the level actually changes, bumps the
    /// BlockEntity dirty version at `pos` and all 6 orthogonal neighbors.
    pub fn set_redstone(&mut self, pos: BlockPos, level: i32) -> i32 {
        let clamped = level.clamp(0, REDSTONE_MAX_LEVEL);
        let previous = self.get_redstone(pos);
        if clamped != previous {
            if clamped == 0 {
                self.redstone.remove(&pos);
            } else {
                self.redstone.insert(pos, clamped);
            }
            self.mark_dirty(pos);
            for (dx, dy, dz) in ORTHOGONAL_OFFSETS {
                self.mark_dirty(pos.offset(dx, dy, dz));
            }
        }
        previous
    }

    /// Bumps the monotonic BlockEntity dirty version at `pos` and
    /// returns the new version.
    pub fn mark_dirty(&mut self, pos: BlockPos) -> i32 {
        let entry = self.be_versions.entry(pos).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }

    /// Current BlockEntity dirty version at `pos` (default `0`).
    pub fn get_version(&self, pos: BlockPos) -> i32 {
        self.be_versions.get(&pos).copied().unwrap_or(0)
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

/// Attaches an `IEnergyStorage` of capacity `arg1` (and optional
/// `max_transfer` from `pending_value` if `> 0`) at `BlockPos` `arg0`.
pub extern "C" fn mchyper_energy_attach(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    let max_transfer = runtime.pending_value;
    runtime
        .energy_fluid_table
        .attach_energy(pos, arg1, max_transfer)
        .unwrap_or(-1)
}

/// Energy handle at `BlockPos` `arg0` (`0` if none, `-1` if invalid).
pub extern "C" fn mchyper_energy_get_handler(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.energy_fluid_table.energy_for_pos(pos)
}

/// Stored FE of energy handle `arg0`, or `-1` on invalid input.
pub extern "C" fn mchyper_energy_get_stored(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .energy_fluid_table
        .get_energy_stored(arg0)
        .unwrap_or(-1)
}

/// Capacity FE of energy handle `arg0`, or `-1` on invalid input.
pub extern "C" fn mchyper_energy_get_capacity(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .energy_fluid_table
        .get_energy_capacity(arg0)
        .unwrap_or(-1)
}

/// Receives `arg1` FE into energy handle `arg0` (`simulate` from
/// `pending_slot != 0`); returns accepted FE, or `-1` on invalid input.
pub extern "C" fn mchyper_energy_receive(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let simulate = runtime.pending_slot != 0;
    runtime
        .energy_fluid_table
        .receive_energy(arg0, arg1, simulate)
        .unwrap_or(-1)
}

/// Extracts `arg1` FE from energy handle `arg0` (`simulate` from
/// `pending_slot != 0`); returns extracted FE, or `-1` on invalid input.
pub extern "C" fn mchyper_energy_extract(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let simulate = runtime.pending_slot != 0;
    runtime
        .energy_fluid_table
        .extract_energy(arg0, arg1, simulate)
        .unwrap_or(-1)
}

/// Attaches a `FluidTank` of `arg1` mB capacity at `BlockPos` `arg0`.
pub extern "C" fn mchyper_fluid_attach(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime
        .energy_fluid_table
        .attach_fluid(pos, arg1)
        .unwrap_or(-1)
}

/// Fluid handle at `BlockPos` `arg0` (`0` if none, `-1` if invalid).
pub extern "C" fn mchyper_fluid_get_handler(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.energy_fluid_table.fluid_for_pos(pos)
}

/// Fluid id in tank `arg0` (`0` if empty), or `-1` on invalid input.
pub extern "C" fn mchyper_fluid_get_id(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.energy_fluid_table.get_fluid_id(arg0).unwrap_or(-1)
}

/// Fluid amount in mB in tank `arg0`, or `-1` on invalid input.
pub extern "C" fn mchyper_fluid_get_amount(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime
        .energy_fluid_table
        .get_fluid_amount(arg0)
        .unwrap_or(-1)
}

/// Fills `arg1` mB into tank `arg0` (`fluid_id` from `pending_key`,
/// `simulate` from `pending_slot != 0`); returns accepted mB, `0` on
/// incompatible fluid, or `-1` on invalid input.
pub extern "C" fn mchyper_fluid_fill(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let fluid_id = runtime.pending_key;
    let simulate = runtime.pending_slot != 0;
    runtime
        .energy_fluid_table
        .fill_fluid(arg0, fluid_id, arg1, simulate)
        .unwrap_or(-1)
}

/// Drains `arg1` mB from tank `arg0` (`simulate` from `pending_slot != 0`);
/// returns drained mB and writes drained `fluid_id` to `pending_key`,
/// or `-1` on invalid input.
pub extern "C" fn mchyper_fluid_drain(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let simulate = runtime.pending_slot != 0;
    match runtime
        .energy_fluid_table
        .drain_fluid(arg0, arg1, simulate)
    {
        Some((drained, fluid_id)) => {
            runtime.pending_key = fluid_id;
            drained
        }
        None => -1,
    }
}

/// Redstone signal level (`0..=15`) at `BlockPos` `arg0`, or `-1`.
pub extern "C" fn mchyper_redstone_get(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.energy_fluid_table.get_redstone(pos)
}

/// Writes redstone level `arg1` (clamped `0..=15`) at `BlockPos` `arg0`;
/// returns previous level and bumps dirty versions at `pos` and its 6
/// orthogonal neighbors when the level changes.
pub extern "C" fn mchyper_redstone_set(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.energy_fluid_table.set_redstone(pos, arg1)
}

/// Bumps the monotonic BlockEntity dirty version at `BlockPos` `arg0`
/// and returns the new version, or `-1`.
pub extern "C" fn mchyper_be_mark_dirty(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.energy_fluid_table.mark_dirty(pos)
}

/// Reads the BlockEntity dirty version at `BlockPos` `arg0` (default
/// `0`), or `-1`.
pub extern "C" fn mchyper_be_get_version(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let Some(pos) = pos_of(runtime, arg0) else { return -1 };
    runtime.energy_fluid_table.get_version(pos)
}

/// All 16 energy, fluid, redstone, and dirty-wake `(hook_id, fn)` pairs
/// (`540..=545`, `550..=555`, `560..=563`).
pub fn register_energy_fluid_hooks() -> Vec<(u32, HostHookFn)> {
    vec![
        (HOOK_ENERGY_ATTACH, mchyper_energy_attach),
        (HOOK_ENERGY_GET_HANDLER, mchyper_energy_get_handler),
        (HOOK_ENERGY_GET_STORED, mchyper_energy_get_stored),
        (HOOK_ENERGY_GET_CAPACITY, mchyper_energy_get_capacity),
        (HOOK_ENERGY_RECEIVE, mchyper_energy_receive),
        (HOOK_ENERGY_EXTRACT, mchyper_energy_extract),
        (HOOK_FLUID_ATTACH, mchyper_fluid_attach),
        (HOOK_FLUID_GET_HANDLER, mchyper_fluid_get_handler),
        (HOOK_FLUID_GET_ID, mchyper_fluid_get_id),
        (HOOK_FLUID_GET_AMOUNT, mchyper_fluid_get_amount),
        (HOOK_FLUID_FILL, mchyper_fluid_fill),
        (HOOK_FLUID_DRAIN, mchyper_fluid_drain),
        (HOOK_REDSTONE_GET, mchyper_redstone_get),
        (HOOK_REDSTONE_SET, mchyper_redstone_set),
        (HOOK_BE_MARK_DIRTY, mchyper_be_mark_dirty),
        (HOOK_BE_GET_VERSION, mchyper_be_get_version),
    ]
}

/// Looks up one energy/fluid/redstone/dirty-wake hook by canonical id.
pub fn energy_fluid_hook(hook_id: u32) -> Option<HostHookFn> {
    Some(match hook_id {
        HOOK_ENERGY_ATTACH => mchyper_energy_attach,
        HOOK_ENERGY_GET_HANDLER => mchyper_energy_get_handler,
        HOOK_ENERGY_GET_STORED => mchyper_energy_get_stored,
        HOOK_ENERGY_GET_CAPACITY => mchyper_energy_get_capacity,
        HOOK_ENERGY_RECEIVE => mchyper_energy_receive,
        HOOK_ENERGY_EXTRACT => mchyper_energy_extract,
        HOOK_FLUID_ATTACH => mchyper_fluid_attach,
        HOOK_FLUID_GET_HANDLER => mchyper_fluid_get_handler,
        HOOK_FLUID_GET_ID => mchyper_fluid_get_id,
        HOOK_FLUID_GET_AMOUNT => mchyper_fluid_get_amount,
        HOOK_FLUID_FILL => mchyper_fluid_fill,
        HOOK_FLUID_DRAIN => mchyper_fluid_drain,
        HOOK_REDSTONE_GET => mchyper_redstone_get,
        HOOK_REDSTONE_SET => mchyper_redstone_set,
        HOOK_BE_MARK_DIRTY => mchyper_be_mark_dirty,
        HOOK_BE_GET_VERSION => mchyper_be_get_version,
        _ => return None,
    })
}

/// All 37 extended `(hook_id, function-pointer)` pairs: stdlib
/// (`501..=519`), item/world capability (`520..=532`), plus energy,
/// fluid, redstone, and dirty-wake (`540..=563`).
pub fn register_all_extended_hooks() -> Vec<(u32, HostHookFn)> {
    let mut hooks = crate::capability_thunks::register_all_extended_hooks();
    hooks.extend(register_energy_fluid_hooks());
    hooks
}

/// Looks up one extended hook function by canonical hook ID across
/// stdlib, item/world capability, and energy/fluid/redstone/dirty-wake.
pub fn extended_hook(hook_id: u32) -> Option<HostHookFn> {
    energy_fluid_hook(hook_id).or_else(|| crate::capability_thunks::extended_hook(hook_id))
}
