//! Phase 20 Wave 20A proof: genuine Cranelift-compiled x86-64 native
//! machine code (zero JVM) runs a 350-tick modded Generator (FE) ->
//! Redstone-Gated Powered Fluid/Item Machine -> Steam Fluid Tank + Item
//! Drawer pipeline inside `NativeModExecutor` over `McRuntime` hooks
//! `1..=563`, proving zero sleep drift (50 ticks), exact per-tick
//! multi-resource conservation (FE + Fluid + Items, dupes=0, losses=0),
//! and 100% bit-identical parity against `eval_ir_with_ctx`. Also
//! includes the opt-in ATM10 full-pack parallel AOT manifest benchmark.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::{
    CraneliftCompiler, HOOK_BE_GET_VERSION, HOOK_BE_MARK_DIRTY, HOOK_CAP_EXTRACT_ITEM,
    HOOK_CAP_GET_HANDLER, HOOK_CAP_INSERT_ITEM, HOOK_ENERGY_ATTACH, HOOK_ENERGY_EXTRACT,
    HOOK_ENERGY_GET_CAPACITY, HOOK_ENERGY_GET_HANDLER, HOOK_ENERGY_GET_STORED, HOOK_ENERGY_RECEIVE,
    HOOK_FLUID_ATTACH, HOOK_FLUID_DRAIN, HOOK_FLUID_FILL, HOOK_FLUID_GET_AMOUNT,
    HOOK_FLUID_GET_HANDLER, HOOK_FLUID_GET_ID, HOOK_REDSTONE_GET, HOOK_REDSTONE_SET,
    merge_host_hooks, ptr_hooks_to_fn_hooks, register_mc_and_extended_hooks,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx, merge_interp_hooks};
use mchyper_aot::mod_executor::{LoadOutcome, NativeModExecutor};
use mchyper_aot::object_aot::{PackAotRequest, compile_pack_with_manifest};
use mchyper_core::{BlockPos, ShapeHash};
use mchyper_ir::sha256::sha256;
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::capability_thunks::ItemSlot;
use mchyper_jvmrt_core::energy_fluid_thunks::{self as ef, energy_fluid_hook, register_all_extended_hooks};
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, JValue};
use mchyper_jvmrt_core::host_abi::default_host_hooks;
use mchyper_jvmrt_core::mc_thunks::{HOOK_HASHMAP_NEW, HOOK_HASHMAP_PUT_I32, McRuntime, mc_thunk_hooks};
use mchyper_jvmrt_core::opt_hooks::opt_host_hooks;

const FLUID_WATER: i32 = 101;
const FLUID_STEAM: i32 = 103;
const ITEM_RAW: i32 = 301;
const ITEM_PROCESSED: i32 = 302;

const SLOT_COUNT: i32 = 6;
const PER_SLOT_SEED: i32 = 50;
const INITIAL_ITEMS: i32 = SLOT_COUNT * PER_SLOT_SEED; // 300
const INITIAL_FE: i32 = 50_000;
const INITIAL_WATER_MB: i32 = 10_000;
const FE_PER_TICK: i32 = 100;
const FLUID_PER_TICK_MB: i32 = 20;
const SLEEP_TICKS: usize = 50;
const ACTIVE_TICKS: usize = 300;
const TOTAL_TICKS: usize = SLEEP_TICKS + ACTIVE_TICKS;

fn inst(func: &mut IrFunc, block: u32, result: Option<IrValue>, ty: IrType, op: IrOp) {
    assert!(
        func.push_inst(block, IrInst::new(result, ty, op)),
        "push inst to block {block}"
    );
}

fn const_i32(func: &mut IrFunc, block: u32, x: i32) -> IrValue {
    let v = func.alloc_value();
    inst(func, block, Some(v), IrType::I32, IrOp::ConstI32(x));
    v
}

fn call_host(
    func: &mut IrFunc,
    block: u32,
    hook_id: u32,
    ty: IrType,
    arg0: Option<IrValue>,
    arg1: Option<IrValue>,
) -> IrValue {
    let v = func.alloc_value();
    inst(
        func,
        block,
        Some(v),
        ty,
        IrOp::CallHost {
            hook_id,
            arg0,
            arg1,
        },
    );
    v
}

fn guard_le_zero(
    func: &mut IrFunc,
    block: u32,
    val: IrValue,
    zero: IrValue,
    fail_block: u32,
    next_block: u32,
) {
    let bad = func.alloc_value();
    inst(func, block, Some(bad), IrType::Bool, IrOp::Le(val, zero));
    inst(
        func,
        block,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: bad,
            then_block: fail_block,
            else_block: next_block,
        },
    );
}

fn guard_ne(
    func: &mut IrFunc,
    block: u32,
    lhs: IrValue,
    rhs: IrValue,
    fail_block: u32,
    next_block: u32,
) {
    let bad = func.alloc_value();
    inst(func, block, Some(bad), IrType::Bool, IrOp::Ne(lhs, rhs));
    inst(
        func,
        block,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: bad,
            then_block: fail_block,
            else_block: next_block,
        },
    );
}

/// Multi-block native IR machine tick:
/// `powered_fluid_machine_tick(machine_pos_handle, target_pos_handle) -> 0|1`
fn powered_fluid_machine_tick() -> IrFunc {
    let mut func = IrFunc::new(
        "powered_fluid_machine_tick",
        IrType::I32,
        ShapeHash::new([20; 8]),
    );
    let entry = func.add_block();
    let check_in_fluid = func.add_block();
    let check_out_fluid = func.add_block();
    let check_in_item = func.add_block();
    let check_out_item = func.add_block();
    let check_fe = func.add_block();
    let check_water = func.add_block();
    let extract_fe = func.add_block();
    let drain_water = func.add_block();
    let fill_steam = func.add_block();
    let item_extract_init = func.add_block();
    let item_extract_head = func.add_block();
    let item_extract_body = func.add_block();
    let item_extract_next = func.add_block();
    let item_insert_init = func.add_block();
    let item_insert_head = func.add_block();
    let item_insert_body = func.add_block();
    let item_insert_next = func.add_block();
    let mark_dirty = func.add_block();
    let sleep_exit = func.add_block();

    let machine_pos = func.alloc_value();
    inst(&mut func, entry, Some(machine_pos), IrType::I32, IrOp::Param(0));
    let target_pos = func.alloc_value();
    inst(&mut func, entry, Some(target_pos), IrType::I32, IrOp::Param(1));
    let zero = const_i32(&mut func, entry, 0);
    let one = const_i32(&mut func, entry, 1);
    let fe_cost = const_i32(&mut func, entry, FE_PER_TICK);
    let fluid_mb = const_i32(&mut func, entry, FLUID_PER_TICK_MB);
    let slots = const_i32(&mut func, entry, SLOT_COUNT);
    let steam_id = const_i32(&mut func, entry, FLUID_STEAM);
    let processed_id = const_i32(&mut func, entry, ITEM_PROCESSED);

    // 1. Redstone sleep check: 0 -> sleep immediately, zero mutations.
    let rs = call_host(
        &mut func,
        entry,
        HOOK_REDSTONE_GET,
        IrType::I32,
        Some(machine_pos),
        None,
    );
    guard_le_zero(&mut func, entry, rs, zero, sleep_exit, check_in_fluid);

    // 2. Lookup energy, fluid, and item capability handlers.
    let energy_h = call_host(
        &mut func,
        check_in_fluid,
        HOOK_ENERGY_GET_HANDLER,
        IrType::I32,
        Some(machine_pos),
        None,
    );
    guard_le_zero(
        &mut func,
        check_in_fluid,
        energy_h,
        zero,
        sleep_exit,
        check_out_fluid,
    );

    let in_fluid_h = call_host(
        &mut func,
        check_out_fluid,
        HOOK_FLUID_GET_HANDLER,
        IrType::I32,
        Some(machine_pos),
        None,
    );
    guard_le_zero(
        &mut func,
        check_out_fluid,
        in_fluid_h,
        zero,
        sleep_exit,
        check_in_item,
    );

    let out_fluid_h = call_host(
        &mut func,
        check_in_item,
        HOOK_FLUID_GET_HANDLER,
        IrType::I32,
        Some(target_pos),
        None,
    );
    guard_le_zero(
        &mut func,
        check_in_item,
        out_fluid_h,
        zero,
        sleep_exit,
        check_out_item,
    );

    let in_item_h = call_host(
        &mut func,
        check_out_item,
        HOOK_CAP_GET_HANDLER,
        IrType::I32,
        Some(machine_pos),
        None,
    );
    guard_le_zero(
        &mut func,
        check_out_item,
        in_item_h,
        zero,
        sleep_exit,
        check_fe,
    );

    let out_item_h = call_host(
        &mut func,
        check_fe,
        HOOK_CAP_GET_HANDLER,
        IrType::I32,
        Some(target_pos),
        None,
    );
    guard_le_zero(
        &mut func,
        check_fe,
        out_item_h,
        zero,
        sleep_exit,
        check_water,
    );

    // 3. Pre-check stored FE >= 100 and input water >= 20 mB.
    let stored_fe = call_host(
        &mut func,
        check_water,
        HOOK_ENERGY_GET_STORED,
        IrType::I32,
        Some(energy_h),
        None,
    );
    let low_fe = func.alloc_value();
    inst(
        &mut func,
        check_water,
        Some(low_fe),
        IrType::Bool,
        IrOp::Lt(stored_fe, fe_cost),
    );
    inst(
        &mut func,
        check_water,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: low_fe,
            then_block: sleep_exit,
            else_block: extract_fe,
        },
    );

    let water_amt = call_host(
        &mut func,
        extract_fe,
        HOOK_FLUID_GET_AMOUNT,
        IrType::I32,
        Some(in_fluid_h),
        None,
    );
    let low_water = func.alloc_value();
    inst(
        &mut func,
        extract_fe,
        Some(low_water),
        IrType::Bool,
        IrOp::Lt(water_amt, fluid_mb),
    );
    inst(
        &mut func,
        extract_fe,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: low_water,
            then_block: sleep_exit,
            else_block: drain_water,
        },
    );

    // 4. Consume 100 FE, drain 20 mB water, and fill 20 mB steam.
    let extracted_fe = call_host(
        &mut func,
        drain_water,
        HOOK_ENERGY_EXTRACT,
        IrType::I32,
        Some(energy_h),
        Some(fe_cost),
    );
    guard_ne(
        &mut func,
        drain_water,
        extracted_fe,
        fe_cost,
        sleep_exit,
        fill_steam,
    );

    let drained_water = call_host(
        &mut func,
        fill_steam,
        HOOK_FLUID_DRAIN,
        IrType::I32,
        Some(in_fluid_h),
        Some(fluid_mb),
    );
    guard_ne(
        &mut func,
        fill_steam,
        drained_water,
        fluid_mb,
        sleep_exit,
        item_extract_init,
    );

    // Allocate a tiny scratch HashMap to write `pending_key = FLUID_STEAM`
    // while leaving `pending_value = 1` and `pending_slot = 0` intact.
    let scratch = call_host(&mut func, item_extract_init, HOOK_HASHMAP_NEW, IrType::I32, None, None);
    let _set_steam = call_host(
        &mut func,
        item_extract_init,
        HOOK_HASHMAP_PUT_I32,
        IrType::I32,
        Some(scratch),
        Some(steam_id),
    );
    let filled_steam = call_host(
        &mut func,
        item_extract_init,
        HOOK_FLUID_FILL,
        IrType::I32,
        Some(out_fluid_h),
        Some(drained_water),
    );
    let steam_bad = func.alloc_value();
    inst(
        &mut func,
        item_extract_init,
        Some(steam_bad),
        IrType::Bool,
        IrOp::Ne(filled_steam, fluid_mb),
    );
    let in_slot = func.alloc_value();
    inst(
        &mut func,
        item_extract_init,
        Some(in_slot),
        IrType::I32,
        IrOp::ConstI32(0),
    );
    inst(
        &mut func,
        item_extract_init,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: steam_bad,
            then_block: sleep_exit,
            else_block: item_extract_head,
        },
    );

    // 5. Extract 1 raw item from first non-empty input slot.
    let in_cond = func.alloc_value();
    inst(
        &mut func,
        item_extract_head,
        Some(in_cond),
        IrType::Bool,
        IrOp::Lt(in_slot, slots),
    );
    inst(
        &mut func,
        item_extract_head,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: in_cond,
            then_block: item_extract_body,
            else_block: sleep_exit,
        },
    );

    let extracted_item = call_host(
        &mut func,
        item_extract_body,
        HOOK_CAP_EXTRACT_ITEM,
        IrType::I32,
        Some(in_item_h),
        Some(in_slot),
    );
    let got_item = func.alloc_value();
    inst(
        &mut func,
        item_extract_body,
        Some(got_item),
        IrType::Bool,
        IrOp::Eq(extracted_item, one),
    );
    inst(
        &mut func,
        item_extract_body,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: got_item,
            then_block: item_insert_init,
            else_block: item_extract_next,
        },
    );

    inst(
        &mut func,
        item_extract_next,
        Some(in_slot),
        IrType::I32,
        IrOp::Add(in_slot, one),
    );
    inst(
        &mut func,
        item_extract_next,
        None,
        IrType::Void,
        IrOp::Jump(item_extract_head),
    );

    // 6. Set `pending_key = ITEM_PROCESSED` and insert into first open drawer slot.
    let _set_proc = call_host(
        &mut func,
        item_insert_init,
        HOOK_HASHMAP_PUT_I32,
        IrType::I32,
        Some(scratch),
        Some(processed_id),
    );
    let out_slot = func.alloc_value();
    inst(
        &mut func,
        item_insert_init,
        Some(out_slot),
        IrType::I32,
        IrOp::ConstI32(0),
    );
    inst(
        &mut func,
        item_insert_init,
        None,
        IrType::Void,
        IrOp::Jump(item_insert_head),
    );

    let out_cond = func.alloc_value();
    inst(
        &mut func,
        item_insert_head,
        Some(out_cond),
        IrType::Bool,
        IrOp::Lt(out_slot, slots),
    );
    inst(
        &mut func,
        item_insert_head,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: out_cond,
            then_block: item_insert_body,
            else_block: sleep_exit,
        },
    );

    let rem = call_host(
        &mut func,
        item_insert_body,
        HOOK_CAP_INSERT_ITEM,
        IrType::I32,
        Some(out_item_h),
        Some(out_slot),
    );
    let inserted_ok = func.alloc_value();
    inst(
        &mut func,
        item_insert_body,
        Some(inserted_ok),
        IrType::Bool,
        IrOp::Eq(rem, zero),
    );
    inst(
        &mut func,
        item_insert_body,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: inserted_ok,
            then_block: mark_dirty,
            else_block: item_insert_next,
        },
    );

    inst(
        &mut func,
        item_insert_next,
        Some(out_slot),
        IrType::I32,
        IrOp::Add(out_slot, one),
    );
    inst(
        &mut func,
        item_insert_next,
        None,
        IrType::Void,
        IrOp::Jump(item_insert_head),
    );

    // 7. Mark BlockEntity dirty and return 1 processed item.
    let _ver = call_host(
        &mut func,
        mark_dirty,
        HOOK_BE_MARK_DIRTY,
        IrType::I32,
        Some(machine_pos),
        None,
    );
    inst(&mut func, mark_dirty, None, IrType::Void, IrOp::Ret(one));

    inst(&mut func, sleep_exit, None, IrType::Void, IrOp::Ret(zero));
    func
}

fn all_hooks_1_to_563() -> Vec<(u32, *const u8)> {
    register_mc_and_extended_hooks(
        merge_host_hooks(&[default_host_hooks(), mc_thunk_hooks()]),
        opt_host_hooks(),
        register_all_extended_hooks(),
    )
}

fn blockpos_handle(runtime: &mut McRuntime, x: i32, y: i32, z: i32) -> i32 {
    let handle = runtime.heap.alloc_instance(CLASS_BLOCK_POS, 3);
    for (slot, value) in [x, y, z].into_iter().enumerate() {
        runtime
            .heap
            .set_field(handle, slot, JValue::I32(value))
            .expect("write BlockPos");
    }
    handle.0
}

struct MachineSetup {
    runtime: McRuntime,
    machine_pos: i32,
    target_pos: i32,
    machine_bpos: BlockPos,
    energy_h: i32,
    in_fluid_h: i32,
    out_fluid_h: i32,
    in_item_h: i32,
    out_item_h: i32,
}

fn make_trifecta_runtime() -> MachineSetup {
    let mut runtime = McRuntime::new();
    let machine_bpos = BlockPos::new(10, 64, 10);
    let target_bpos = BlockPos::new(11, 64, 10);
    let machine_pos = blockpos_handle(&mut runtime, 10, 64, 10);
    let target_pos = blockpos_handle(&mut runtime, 11, 64, 10);

    runtime.capability_table.set_block(machine_bpos, 1001);
    runtime.capability_table.set_block(target_bpos, 1002);

    let energy_h = runtime
        .energy_fluid_table
        .attach_energy(machine_bpos, INITIAL_FE, INITIAL_FE)
        .expect("attach machine energy");
    assert_eq!(
        runtime
            .energy_fluid_table
            .receive_energy(energy_h, INITIAL_FE, false),
        Some(INITIAL_FE)
    );

    let in_fluid_h = runtime
        .energy_fluid_table
        .attach_fluid(machine_bpos, INITIAL_WATER_MB)
        .expect("attach water tank");
    assert_eq!(
        runtime
            .energy_fluid_table
            .fill_fluid(in_fluid_h, FLUID_WATER, INITIAL_WATER_MB, false),
        Some(INITIAL_WATER_MB)
    );
    let out_fluid_h = runtime
        .energy_fluid_table
        .attach_fluid(target_bpos, INITIAL_WATER_MB)
        .expect("attach steam tank");

    let in_item_h = runtime
        .capability_table
        .attach_handler(machine_bpos, SLOT_COUNT)
        .expect("attach input items");
    let out_item_h = runtime
        .capability_table
        .attach_handler(target_bpos, SLOT_COUNT)
        .expect("attach output drawer");
    for slot in 0..SLOT_COUNT {
        assert_eq!(
            runtime
                .capability_table
                .insert_item(in_item_h, slot, ITEM_RAW, PER_SLOT_SEED, false),
            Some(0)
        );
    }

    assert_eq!(runtime.energy_fluid_table.get_redstone(machine_bpos), 0);
    assert_eq!(runtime.energy_fluid_table.get_version(machine_bpos), 0);
    MachineSetup {
        runtime,
        machine_pos,
        target_pos,
        machine_bpos,
        energy_h,
        in_fluid_h,
        out_fluid_h,
        in_item_h,
        out_item_h,
    }
}

fn reset_pending(runtime: &mut McRuntime) {
    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = 1;
}

fn stored_fe(setup: &MachineSetup) -> i32 {
    setup
        .runtime
        .energy_fluid_table
        .get_energy_stored(setup.energy_h)
        .expect("stored FE")
}

fn fluid_mb(setup: &MachineSetup, handle: i32) -> i32 {
    setup
        .runtime
        .energy_fluid_table
        .get_fluid_amount(handle)
        .expect("fluid mB")
}

fn total_items(setup: &MachineSetup, handle: i32) -> i32 {
    setup
        .runtime
        .capability_table
        .total_items(handle)
        .expect("total items")
}

fn slots_of(setup: &MachineSetup, handle: i32) -> Vec<ItemSlot> {
    setup
        .runtime
        .capability_table
        .handler(handle)
        .expect("handler")
        .slots
        .clone()
}

#[test]
fn hook_table_covers_all_1_to_563_ranges_and_constants_match() {
    assert_eq!(HOOK_ENERGY_ATTACH, ef::HOOK_ENERGY_ATTACH);
    assert_eq!(HOOK_ENERGY_GET_HANDLER, ef::HOOK_ENERGY_GET_HANDLER);
    assert_eq!(HOOK_ENERGY_GET_STORED, ef::HOOK_ENERGY_GET_STORED);
    assert_eq!(HOOK_ENERGY_GET_CAPACITY, ef::HOOK_ENERGY_GET_CAPACITY);
    assert_eq!(HOOK_ENERGY_RECEIVE, ef::HOOK_ENERGY_RECEIVE);
    assert_eq!(HOOK_ENERGY_EXTRACT, ef::HOOK_ENERGY_EXTRACT);
    assert_eq!(HOOK_FLUID_ATTACH, ef::HOOK_FLUID_ATTACH);
    assert_eq!(HOOK_FLUID_GET_HANDLER, ef::HOOK_FLUID_GET_HANDLER);
    assert_eq!(HOOK_FLUID_GET_ID, ef::HOOK_FLUID_GET_ID);
    assert_eq!(HOOK_FLUID_GET_AMOUNT, ef::HOOK_FLUID_GET_AMOUNT);
    assert_eq!(HOOK_FLUID_FILL, ef::HOOK_FLUID_FILL);
    assert_eq!(HOOK_FLUID_DRAIN, ef::HOOK_FLUID_DRAIN);
    assert_eq!(HOOK_REDSTONE_GET, ef::HOOK_REDSTONE_GET);
    assert_eq!(HOOK_REDSTONE_SET, ef::HOOK_REDSTONE_SET);
    assert_eq!(HOOK_BE_MARK_DIRTY, ef::HOOK_BE_MARK_DIRTY);
    assert_eq!(HOOK_BE_GET_VERSION, ef::HOOK_BE_GET_VERSION);

    let hooks = all_hooks_1_to_563();
    let ids: HashSet<u32> = hooks.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids.len(), hooks.len(), "no duplicate hook IDs");
    for expected in (1..=5)
        .chain(101..=105)
        .chain(201..=203)
        .chain(301..=303)
        .chain(310..=315)
        .chain(320..=323)
        .chain(330..=334)
        .chain(402..=411)
        .chain(501..=505)
        .chain(510..=515)
        .chain([520, 521])
        .chain(525..=532)
        .chain(540..=545)
        .chain(550..=555)
        .chain(560..=563)
    {
        assert!(ids.contains(&expected), "missing hook id {expected}");
    }

    // Verify `with_mc_and_extended_hooks` compiles hooks across 540..=563 natively.
    let compiler = CraneliftCompiler::with_mc_and_extended_hooks(
        mc_thunk_hooks(),
        opt_host_hooks(),
        register_all_extended_hooks(),
    );
    let mut probe = IrFunc::new("trifecta_probe", IrType::I32, ShapeHash::new([21; 8]));
    let entry = probe.add_block();
    let pos = probe.alloc_value();
    inst(&mut probe, entry, Some(pos), IrType::I32, IrOp::Param(0));
    let rs = call_host(&mut probe, entry, HOOK_REDSTONE_GET, IrType::I32, Some(pos), None);
    let ver = call_host(&mut probe, entry, HOOK_BE_GET_VERSION, IrType::I32, Some(pos), None);
    let eh = call_host(&mut probe, entry, HOOK_ENERGY_GET_HANDLER, IrType::I32, Some(pos), None);
    let fh = call_host(&mut probe, entry, HOOK_FLUID_GET_HANDLER, IrType::I32, Some(pos), None);
    let sum0 = probe.alloc_value();
    inst(&mut probe, entry, Some(sum0), IrType::I32, IrOp::Add(rs, ver));
    let sum1 = probe.alloc_value();
    inst(&mut probe, entry, Some(sum1), IrType::I32, IrOp::Add(eh, fh));
    let sum2 = probe.alloc_value();
    inst(&mut probe, entry, Some(sum2), IrType::I32, IrOp::Add(sum0, sum1));
    inst(&mut probe, entry, None, IrType::Void, IrOp::Ret(sum2));
    let compiled = compiler
        .compile_with_ctx(&probe, 1)
        .expect("compile probe with 540..=563 hooks");
    assert!(compiled.machine_code_bytes > 0);
}

#[test]
fn native_350_tick_redstone_fe_fluid_item_machine_conservation_and_parity() {
    let func = powered_fluid_machine_tick();
    let mut executor = NativeModExecutor::with_host_hooks(BTreeSet::new(), all_hooks_1_to_563());
    let mut native = make_trifecta_runtime();

    let outcome = executor.load_ir_handler(
        "example/PoweredFluidMachine",
        &func,
        "jar_bytecode",
        native.machine_pos,
        native.target_pos,
    );
    let native_bytes = match outcome {
        LoadOutcome::Compiled { native_code_bytes } => native_code_bytes,
        other => panic!("powered_fluid_machine_tick must compile natively: {other:?}"),
    };
    assert!(native_bytes > 0 && executor.total_native_bytes() > 0);

    let redstone_set = energy_fluid_hook(HOOK_REDSTONE_SET).expect("HOOK_REDSTONE_SET");

    let mut native_returns: Vec<i32> = Vec::with_capacity(TOTAL_TICKS);
    let mut consumed_fe: i32 = 0;
    let mut dupes: i32 = 0;
    let mut losses: i32 = 0;

    let mut prev_fe = stored_fe(&native);
    let mut prev_water = fluid_mb(&native, native.in_fluid_h);
    let mut prev_steam = fluid_mb(&native, native.out_fluid_h);
    let mut prev_in_items = total_items(&native, native.in_item_h);
    let mut prev_out_items = total_items(&native, native.out_item_h);

    for tick in 0..TOTAL_TICKS {
        if tick == SLEEP_TICKS {
            let ctx = ptr::from_mut(&mut native.runtime).cast::<()>();
            assert_eq!(redstone_set(ctx, native.machine_pos, 15), 0);
            assert_eq!(
                native.runtime.energy_fluid_table.get_redstone(native.machine_bpos),
                15
            );
            assert_eq!(
                native.runtime.energy_fluid_table.get_version(native.machine_bpos),
                1
            );
        }

        reset_pending(&mut native.runtime);
        let report = executor.step_tick(&mut native.runtime);
        assert_eq!(report.tick, tick as u64);
        assert_eq!(report.handlers_called, 1);
        assert_eq!(report.return_values.len(), 1);
        let processed = report.return_values[0];
        native_returns.push(processed);

        let cur_fe = stored_fe(&native);
        let cur_water = fluid_mb(&native, native.in_fluid_h);
        let cur_steam = fluid_mb(&native, native.out_fluid_h);
        let cur_in_items = total_items(&native, native.in_item_h);
        let cur_out_items = total_items(&native, native.out_item_h);

        if tick < SLEEP_TICKS {
            assert_eq!(processed, 0, "sleep tick {tick}: must return 0");
            assert_eq!(cur_fe, INITIAL_FE, "sleep tick {tick}: zero FE drift");
            assert_eq!(cur_water, INITIAL_WATER_MB, "sleep tick {tick}: zero water drift");
            assert_eq!(cur_steam, 0, "sleep tick {tick}: zero steam drift");
            assert_eq!(cur_in_items, INITIAL_ITEMS, "sleep tick {tick}: zero input item drift");
            assert_eq!(cur_out_items, 0, "sleep tick {tick}: zero output item drift");
            assert_eq!(
                native.runtime.energy_fluid_table.get_version(native.machine_bpos),
                0,
                "sleep tick {tick}: zero dirty version bump"
            );
        } else {
            assert_eq!(processed, 1, "active tick {tick}: must process 1 item");
            assert_eq!(prev_fe - cur_fe, FE_PER_TICK, "tick {tick}: FE delta");
            assert_eq!(prev_water - cur_water, FLUID_PER_TICK_MB, "tick {tick}: water delta");
            assert_eq!(cur_steam - prev_steam, FLUID_PER_TICK_MB, "tick {tick}: steam delta");
            assert_eq!(prev_in_items - cur_in_items, 1, "tick {tick}: input item delta");
            assert_eq!(cur_out_items - prev_out_items, 1, "tick {tick}: output item delta");
        }

        consumed_fe += prev_fe - cur_fe;
        let fe_sum = cur_fe + consumed_fe;
        let fluid_sum = cur_water + cur_steam;
        let item_sum = cur_in_items + cur_out_items;
        for (actual, expected) in [
            (fe_sum, INITIAL_FE),
            (fluid_sum, INITIAL_WATER_MB),
            (item_sum, INITIAL_ITEMS),
        ] {
            if actual > expected {
                dupes += actual - expected;
            } else if actual < expected {
                losses += expected - actual;
            }
        }
        assert_eq!(fe_sum, INITIAL_FE, "tick {tick}: FE conservation");
        assert_eq!(fluid_sum, INITIAL_WATER_MB, "tick {tick}: fluid conservation");
        assert_eq!(item_sum, INITIAL_ITEMS, "tick {tick}: item conservation");

        prev_fe = cur_fe;
        prev_water = cur_water;
        prev_steam = cur_steam;
        prev_in_items = cur_in_items;
        prev_out_items = cur_out_items;
    }

    assert_eq!(dupes, 0, "zero dupes across all 350 ticks");
    assert_eq!(losses, 0, "zero losses across all 350 ticks");
    assert_eq!(stored_fe(&native), 20_000);
    assert_eq!(consumed_fe, 30_000);
    assert_eq!(fluid_mb(&native, native.in_fluid_h), 4_000);
    assert_eq!(fluid_mb(&native, native.out_fluid_h), 6_000);
    assert_eq!(
        native.runtime.energy_fluid_table.get_fluid_id(native.out_fluid_h),
        Some(FLUID_STEAM)
    );
    assert_eq!(total_items(&native, native.in_item_h), 0);
    assert_eq!(total_items(&native, native.out_item_h), 300);
    assert_eq!(
        native.runtime.energy_fluid_table.get_version(native.machine_bpos),
        301
    );

    // Reference interpreter twin across all 350 ticks.
    let interp_hooks = merge_interp_hooks(&[
        ptr_hooks_to_fn_hooks(&mc_thunk_hooks()),
        ptr_hooks_to_fn_hooks(&opt_host_hooks()),
        register_all_extended_hooks(),
    ]);
    let mut twin = make_trifecta_runtime();
    let mut twin_returns: Vec<i32> = Vec::with_capacity(TOTAL_TICKS);

    for (tick, &expected_ret) in native_returns.iter().enumerate() {
        let ctx = ptr::from_mut(&mut twin.runtime).cast::<()>();
        if tick == SLEEP_TICKS {
            assert_eq!(redstone_set(ctx, twin.machine_pos, 15), 0);
        }
        reset_pending(&mut twin.runtime);
        let val = eval_ir_with_ctx(
            &func,
            &[twin.machine_pos, twin.target_pos],
            ctx,
            &interp_hooks,
            1_000_000,
        )
        .expect("eval_ir_with_ctx tick");
        let IrRuntimeVal::I32(ret) = val else {
            panic!("tick {tick}: interpreter return must be i32");
        };
        assert_eq!(
            ret, expected_ret,
            "tick {tick}: native vs interpreter return must be bit-identical"
        );
        twin_returns.push(ret);
    }

    assert_eq!(twin_returns, native_returns);
    assert_eq!(stored_fe(&native), stored_fe(&twin));
    assert_eq!(
        native.runtime.energy_fluid_table.get_fluid_id(native.in_fluid_h),
        twin.runtime.energy_fluid_table.get_fluid_id(twin.in_fluid_h)
    );
    assert_eq!(
        fluid_mb(&native, native.in_fluid_h),
        fluid_mb(&twin, twin.in_fluid_h)
    );
    assert_eq!(
        native.runtime.energy_fluid_table.get_fluid_id(native.out_fluid_h),
        twin.runtime.energy_fluid_table.get_fluid_id(twin.out_fluid_h)
    );
    assert_eq!(
        fluid_mb(&native, native.out_fluid_h),
        fluid_mb(&twin, twin.out_fluid_h)
    );
    assert_eq!(
        slots_of(&native, native.in_item_h),
        slots_of(&twin, twin.in_item_h)
    );
    assert_eq!(
        slots_of(&native, native.out_item_h),
        slots_of(&twin, twin.out_item_h)
    );
    assert_eq!(
        native.runtime.energy_fluid_table.get_redstone(native.machine_bpos),
        twin.runtime.energy_fluid_table.get_redstone(twin.machine_bpos)
    );
    assert_eq!(
        native.runtime.energy_fluid_table.get_version(native.machine_bpos),
        twin.runtime.energy_fluid_table.get_version(twin.machine_bpos)
    );

    println!(
        "native_trifecta: ticks=350 sleep=50 active=300 native_bytes={} stored_fe={} consumed_fe={} water_mb={} steam_mb={} in_items={} out_items={} be_version={} dupes={} losses={} parity=100%",
        executor.total_native_bytes(),
        stored_fe(&native),
        consumed_fe,
        fluid_mb(&native, native.in_fluid_h),
        fluid_mb(&native, native.out_fluid_h),
        total_items(&native, native.in_item_h),
        total_items(&native, native.out_item_h),
        native.runtime.energy_fluid_table.get_version(native.machine_bpos),
        dupes,
        losses,
    );
}

fn temp_case(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "mchyper-aot-trifecta-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp case dir");
    dir
}

fn assert_host_object_magic(bytes: &[u8], context: &str) {
    #[cfg(target_os = "windows")]
    {
        assert!(
            bytes.len() >= 2 && bytes[0] == 0x64 && matches!(bytes[1], 0x86 | 0xAA),
            "{context}: expected COFF magic, got {:02x?}",
            &bytes[..bytes.len().min(4)]
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        assert!(
            bytes.len() >= 4 && bytes[..4] == [0x7f, b'E', b'L', b'F'],
            "{context}: expected ELF magic, got {:02x?}",
            &bytes[..bytes.len().min(4)]
        );
    }
}

#[test]
fn real_atm10_full_468_jar_parallel_aot_manifest() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping full-pack AOT manifest benchmark");
        return;
    }

    let full_468 = std::env::var("MCHYPER_FULL_468_AOT").is_ok_and(|v| v == "1");
    let mut jars: Vec<PathBuf> = Vec::new();
    let mut fallback_jars: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(mods_dir).expect("read ATM10 mods dir") {
        let entry = entry.expect("mods dir entry");
        let path = entry.path();
        let is_jar = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"));
        if !is_jar {
            continue;
        }
        let size = entry.metadata().expect("jar metadata").len();
        fallback_jars.push(path.clone());
        if full_468 || (50_000..=3_000_000).contains(&size) {
            jars.push(path);
        }
    }
    if !full_468 && jars.len() < 16 {
        jars = fallback_jars;
    }
    jars.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });
    if !full_468 {
        assert!(jars.len() >= 16, "need >= 16 ATM10 jars, got {}", jars.len());
        jars.truncate(16);
    } else {
        assert!(!jars.is_empty(), "ATM10 mods dir has no jars");
    }

    let jar_count = jars.len();
    let base = temp_case("atm10-full");
    let cache_dir = base.join("cache");
    let req = PackAotRequest {
        jar_paths: jars,
        cache_dir,
        map_hash: sha256(b"atm10-full-pack-aot-manifest-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 0,
    };

    let (cold_summary, cold_manifest) =
        compile_pack_with_manifest(&req).expect("cold compile_pack_with_manifest");
    assert_eq!(cold_summary.jars_processed, jar_count);
    assert_eq!(cold_summary.jars_compiled_cold, jar_count);
    assert_eq!(cold_manifest.jars_indexed(), jar_count);
    assert!(!cold_manifest.is_empty(), "manifest indexed real symbols");
    assert!(cold_summary.total_object_bytes > 0);

    let (warm_summary, warm_manifest) =
        compile_pack_with_manifest(&req).expect("warm compile_pack_with_manifest");
    assert_eq!(warm_summary.jars_processed, jar_count);
    assert_eq!(warm_summary.jars_cache_hit, jar_count);
    assert_eq!(warm_summary.jars_compiled_cold, 0);
    assert_eq!(warm_manifest.entries(), cold_manifest.entries());

    let sample = &warm_manifest.entries()[warm_manifest.len() / 2];
    let hit = warm_manifest
        .lookup(&sample.class_name, &sample.method_name)
        .expect("indexed symbol resolves");
    assert_eq!(hit, sample);
    let obj_bytes = std::fs::read(&hit.object_file).expect("read .o file");
    assert_host_object_magic(&obj_bytes, &hit.symbol_name);

    println!(
        "atm10_full_pack_aot: jars={} symbols={} o_bytes={} cold_ms={} warm_ms={} cache_hits={}",
        cold_summary.jars_processed,
        cold_manifest.len(),
        cold_summary.total_object_bytes,
        cold_summary.elapsed_ms,
        warm_summary.elapsed_ms,
        warm_summary.jars_cache_hit,
    );
    let cleanup = std::fs::remove_dir_all(&base);
    assert!(cleanup.is_ok(), "cleanup temp case dir");
}
