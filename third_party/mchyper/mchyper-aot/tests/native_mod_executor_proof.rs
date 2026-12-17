//! Phase 16 Wave 16C proof: `NativeModExecutor` loads two lifted
//! pipe-tick mods (`.java`-source-shaped IR and `.class`-bytecode-
//! shaped IR — both land as [`IrFunc`]), suppresses a perf mixin
//! before compilation, and steps genuine Cranelift-compiled x86-64
//! handlers for 200 ticks over a live `McRuntime` with exact item
//! conservation and a bit-identical `eval_ir_with_ctx` twin. Also
//! safe-loads real ATM10 jars through `load_jar_safe`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::{
    HOOK_CAP_EXTRACT_ITEM, HOOK_CAP_GET_HANDLER, HOOK_CAP_INSERT_ITEM,
    HOOK_CAP_WORLD_GET_BLOCK, ptr_hooks_to_fn_hooks, register_mc_and_extended_hooks,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx, merge_interp_hooks};
use mchyper_aot::mod_executor::{LoadOutcome, NativeModExecutor};
use mchyper_core::{BlockPos, ShapeHash};
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::capability_thunks::{ItemSlot, register_all_extended_hooks};
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, JValue};
use mchyper_jvmrt_core::mc_thunks::{McRuntime, mc_thunk_hooks};
use mchyper_jvmrt_core::opt_hooks::opt_host_hooks;

fn inst(func: &mut IrFunc, block: u32, result: Option<IrValue>, ty: IrType, op: IrOp) {
    assert!(func.push_inst(block, IrInst::new(result, ty, op)), "push block {block}");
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
    inst(func, block, Some(v), ty, IrOp::CallHost { hook_id, arg0, arg1 });
    v
}

const SLOT_COUNT: i32 = 8;
const PER_SLOT_SEED: i32 = 50;
const TOTAL_ITEMS: i32 = SLOT_COUNT * PER_SLOT_SEED; // 400
const ITEM_ID: i32 = 7;
const PER_TICK_AMOUNT: i32 = 1;

/// `move_tick(src_pos, dst_pos) -> moved`: world-block guards, then
/// handler lookups, then per aligned slot extract/insert (amount
/// rides `pending_value`). Lossless by construction in this proof:
/// each source slot supplies at most `PER_SLOT_SEED` (50) items to
/// the aligned destination slot, under the 64 stack cap, so the
/// insert remainder is always 0.
fn move_tick_func(name: &str, shape_byte: u8) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([shape_byte; 8]));
    let entry = func.add_block();
    let check_dst = func.add_block();
    let handlers = func.add_block();
    let check_dst_h = func.add_block();
    let init = func.add_block();
    let head = func.add_block();
    let visit = func.add_block();
    let do_insert = func.add_block();
    let inc = func.add_block();
    let exit = func.add_block();
    let exit_zero = func.add_block();

    let src_pos = func.alloc_value();
    inst(&mut func, entry, Some(src_pos), IrType::I32, IrOp::Param(0));
    let dst_pos = func.alloc_value();
    inst(&mut func, entry, Some(dst_pos), IrType::I32, IrOp::Param(1));
    let zero = const_i32(&mut func, entry, 0);
    let one = const_i32(&mut func, entry, 1);
    let src_block = call_host(&mut func, entry, HOOK_CAP_WORLD_GET_BLOCK, IrType::I32, Some(src_pos), None);
    let src_bad = func.alloc_value();
    inst(&mut func, entry, Some(src_bad), IrType::Bool, IrOp::Le(src_block, zero));
    inst(&mut func, entry, None, IrType::Void, IrOp::BranchIf { cond: src_bad, then_block: exit_zero, else_block: check_dst });

    let dst_block = call_host(&mut func, check_dst, HOOK_CAP_WORLD_GET_BLOCK, IrType::I32, Some(dst_pos), None);
    let dst_bad = func.alloc_value();
    inst(&mut func, check_dst, Some(dst_bad), IrType::Bool, IrOp::Le(dst_block, zero));
    inst(&mut func, check_dst, None, IrType::Void, IrOp::BranchIf { cond: dst_bad, then_block: exit_zero, else_block: handlers });

    let src_h = call_host(&mut func, handlers, HOOK_CAP_GET_HANDLER, IrType::I32, Some(src_pos), None);
    let src_h_bad = func.alloc_value();
    inst(&mut func, handlers, Some(src_h_bad), IrType::Bool, IrOp::Le(src_h, zero));
    inst(&mut func, handlers, None, IrType::Void, IrOp::BranchIf { cond: src_h_bad, then_block: exit_zero, else_block: check_dst_h });

    let dst_h = call_host(&mut func, check_dst_h, HOOK_CAP_GET_HANDLER, IrType::I32, Some(dst_pos), None);
    let dst_h_bad = func.alloc_value();
    inst(&mut func, check_dst_h, Some(dst_h_bad), IrType::Bool, IrOp::Le(dst_h, zero));
    inst(&mut func, check_dst_h, None, IrType::Void, IrOp::BranchIf { cond: dst_h_bad, then_block: exit_zero, else_block: init });

    let slots = const_i32(&mut func, init, SLOT_COUNT);
    let i = func.alloc_value();
    inst(&mut func, init, Some(i), IrType::I32, IrOp::ConstI32(0));
    let moved = func.alloc_value();
    inst(&mut func, init, Some(moved), IrType::I32, IrOp::ConstI32(0));
    inst(&mut func, init, None, IrType::Void, IrOp::Jump(head));

    let cond = func.alloc_value();
    inst(&mut func, head, Some(cond), IrType::Bool, IrOp::Lt(i, slots));
    inst(&mut func, head, None, IrType::Void, IrOp::BranchIf { cond, then_block: visit, else_block: exit });

    let extracted = call_host(&mut func, visit, HOOK_CAP_EXTRACT_ITEM, IrType::I32, Some(src_h), Some(i));
    let empty = func.alloc_value();
    inst(&mut func, visit, Some(empty), IrType::Bool, IrOp::Le(extracted, zero));
    inst(&mut func, visit, None, IrType::Void, IrOp::BranchIf { cond: empty, then_block: inc, else_block: do_insert });

    let remainder = call_host(&mut func, do_insert, HOOK_CAP_INSERT_ITEM, IrType::I32, Some(dst_h), Some(i));
    let delta = func.alloc_value();
    inst(&mut func, do_insert, Some(delta), IrType::I32, IrOp::Sub(extracted, remainder));
    inst(&mut func, do_insert, Some(moved), IrType::I32, IrOp::Add(moved, delta));
    inst(&mut func, do_insert, None, IrType::Void, IrOp::Jump(inc));

    inst(&mut func, inc, Some(i), IrType::I32, IrOp::Add(i, one));
    inst(&mut func, inc, None, IrType::Void, IrOp::Jump(head));

    inst(&mut func, exit, None, IrType::Void, IrOp::Ret(moved));
    inst(&mut func, exit_zero, None, IrType::Void, IrOp::Ret(zero));
    func
}

fn blockpos_handle(runtime: &mut McRuntime, x: i32, y: i32, z: i32) -> i32 {
    let handle = runtime.heap.alloc_instance(CLASS_BLOCK_POS, 3);
    for (slot, value) in [x, y, z].into_iter().enumerate() {
        runtime.heap.set_field(handle, slot, JValue::I32(value)).expect("write BlockPos");
    }
    handle.0
}

struct ChainSetup {
    runtime: McRuntime,
    a_pos: i32,
    b_pos: i32,
    c_pos: i32,
    a_h: i32,
    b_h: i32,
    c_h: i32,
}

/// Chest A (0,64,0) seeded 8x50=400 items, Buffer B (2,64,0) empty,
/// Drawer C (5,64,0) empty — each 8 aligned slots.
fn make_chain_runtime() -> ChainSetup {
    let mut runtime = McRuntime::new();
    let a_pos = blockpos_handle(&mut runtime, 0, 64, 0);
    let b_pos = blockpos_handle(&mut runtime, 2, 64, 0);
    let c_pos = blockpos_handle(&mut runtime, 5, 64, 0);
    runtime.capability_table.set_block(BlockPos::new(0, 64, 0), 111);
    runtime.capability_table.set_block(BlockPos::new(2, 64, 0), 222);
    runtime.capability_table.set_block(BlockPos::new(5, 64, 0), 333);
    let a_h = runtime.capability_table.attach_handler(BlockPos::new(0, 64, 0), SLOT_COUNT).expect("attach A");
    let b_h = runtime.capability_table.attach_handler(BlockPos::new(2, 64, 0), SLOT_COUNT).expect("attach B");
    let c_h = runtime.capability_table.attach_handler(BlockPos::new(5, 64, 0), SLOT_COUNT).expect("attach C");
    for slot in 0..SLOT_COUNT {
        assert_eq!(runtime.capability_table.insert_item(a_h, slot, ITEM_ID, PER_SLOT_SEED, false), Some(0), "seed A slot {slot}");
    }
    assert_eq!(total(&runtime, a_h), TOTAL_ITEMS);
    assert_eq!(total(&runtime, b_h), 0);
    assert_eq!(total(&runtime, c_h), 0);
    ChainSetup { runtime, a_pos, b_pos, c_pos, a_h, b_h, c_h }
}

fn total(runtime: &McRuntime, handler: i32) -> i32 {
    runtime.capability_table.total_items(handler).expect("handler total")
}

fn slots_of(runtime: &McRuntime, handler: i32) -> Vec<ItemSlot> {
    runtime.capability_table.handler(handler).expect("handler").slots.clone()
}

fn reset_pending(runtime: &mut McRuntime) {
    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = PER_TICK_AMOUNT;
}

fn merged_hooks() -> Vec<(u32, *const u8)> {
    register_mc_and_extended_hooks(mc_thunk_hooks(), opt_host_hooks(), register_all_extended_hooks())
}

#[test]
fn dual_mod_200_tick_conservation_and_interp_twin_parity() {
    let func_a = move_tick_func("pipe_a_tick", 31);
    let func_b = move_tick_func("pipe_b_tick", 32);

    let mut suppressed: BTreeSet<String> = BTreeSet::new();
    suppressed.insert("PerfLightingOverwriteMixin".to_string());
    let mut executor = NativeModExecutor::with_host_hooks(suppressed, merged_hooks());

    let chain = make_chain_runtime();
    let outcome_a = executor.load_ir_handler(
        "example/ChestBufferPipeMod", &func_a, "java_source", chain.a_pos, chain.b_pos,
    );
    let outcome_b = executor.load_ir_handler(
        "example/DrawerPipeMod", &func_b, "jar_bytecode", chain.b_pos, chain.c_pos,
    );
    let (bytes_a, bytes_b) = match (&outcome_a, &outcome_b) {
        (LoadOutcome::Compiled { native_code_bytes: a }, LoadOutcome::Compiled { native_code_bytes: b }) => (*a, *b),
        other => panic!("both pipe mods must compile natively: {other:?}"),
    };
    assert!(bytes_a > 0 && bytes_b > 0, "genuine native code emitted: {bytes_a}+{bytes_b}");

    // Mod C: suppressed perf mixin — decided before compilation.
    let mut func_c = IrFunc::new("perf_lighting_overwrite", IrType::I32, ShapeHash::new([33; 8]));
    let entry_c = func_c.add_block();
    let ninety_nine = const_i32(&mut func_c, entry_c, 99);
    inst(&mut func_c, entry_c, None, IrType::Void, IrOp::Ret(ninety_nine));
    let bytes_before_c = executor.total_native_bytes();
    let outcome_c = executor.load_ir_handler(
        "example/PerfLightingOverwriteMixin", &func_c, "jar_bytecode", 0, 0,
    );
    assert_eq!(outcome_c, LoadOutcome::SuppressedByTrumps);
    assert_eq!(executor.suppressed_count(), 1);
    assert_eq!(executor.compiled_count(), 2, "suppressed mixin never loaded");
    assert_eq!(executor.total_native_bytes(), bytes_before_c, "suppressed mixin emitted 0 native bytes");
    assert_eq!(executor.total_native_bytes(), bytes_a + bytes_b);
    assert!(executor.handlers().iter().all(|h| h.native_code_bytes > 0));
    assert!(executor.is_suppressed("other/pkg/PerfLightingOverwriteMixin"));

    // Native run: 200 ticks, exact conservation on every tick.
    let mut native = chain;
    let mut native_returns: Vec<[i32; 2]> = Vec::new();
    let mut prev = [total(&native.runtime, native.a_h), total(&native.runtime, native.b_h), total(&native.runtime, native.c_h)];
    assert_eq!(prev.iter().sum::<i32>(), TOTAL_ITEMS);
    for tick in 0..200u64 {
        reset_pending(&mut native.runtime);
        let report = executor.step_tick(&mut native.runtime);
        assert_eq!(report.tick, tick, "tick counter");
        assert_eq!(report.handlers_called, 2, "tick {tick}: only Mods A+B run, suppressed C never runs");
        assert_eq!(report.return_values.len(), 2);
        assert_ne!(report.return_values[0], 99, "suppressed mixin return must never appear");
        assert_ne!(report.return_values[1], 99);
        let now = [total(&native.runtime, native.a_h), total(&native.runtime, native.b_h), total(&native.runtime, native.c_h)];
        assert_eq!(now.iter().sum::<i32>(), TOTAL_ITEMS, "tick {tick}: A+B+C conservation (dupes=0, losses=0)");
        let moved_a = report.return_values[0];
        let moved_b = report.return_values[1];
        assert_eq!(prev[0] - now[0], moved_a, "tick {tick}: A delta == Mod A return");
        assert_eq!(now[2] - prev[2], moved_b, "tick {tick}: C delta == Mod B return");
        assert_eq!(prev[1] + moved_a - moved_b, now[1], "tick {tick}: B balance");
        assert!(moved_a >= 0 && moved_b >= 0, "tick {tick}: moved counts never negative");
        native_returns.push([moved_a, moved_b]);
        prev = now;
    }
    let final_totals = [total(&native.runtime, native.a_h), total(&native.runtime, native.b_h), total(&native.runtime, native.c_h)];
    assert_eq!(final_totals, [0, 0, TOTAL_ITEMS], "all 400 items flowed A->B->C");
    assert!(final_totals[2] > 0 && final_totals[0] < TOTAL_ITEMS, "items physically reached Drawer C");

    // Interpreter twin on an identical runtime: bit-identical returns
    // and final inventories.
    let interp_hooks = merge_interp_hooks(&[
        ptr_hooks_to_fn_hooks(&mc_thunk_hooks()),
        ptr_hooks_to_fn_hooks(&opt_host_hooks()),
        register_all_extended_hooks(),
    ]);
    let mut twin = make_chain_runtime();
    let mut twin_returns: Vec<[i32; 2]> = Vec::new();
    for (tick, expected) in native_returns.iter().enumerate() {
        reset_pending(&mut twin.runtime);
        let ctx = std::ptr::from_mut(&mut twin.runtime).cast::<()>();
        let va = eval_ir_with_ctx(&func_a, &[twin.a_pos, twin.b_pos], ctx, &interp_hooks, 1_000_000).expect("interp Mod A");
        let vb = eval_ir_with_ctx(&func_b, &[twin.b_pos, twin.c_pos], ctx, &interp_hooks, 1_000_000).expect("interp Mod B");
        let (IrRuntimeVal::I32(ma), IrRuntimeVal::I32(mb)) = (va, vb) else {
            panic!("tick {tick}: interp returns must be i32");
        };
        assert_eq!([ma, mb], *expected, "tick {tick}: interp return bit-identical to native");
        twin_returns.push([ma, mb]);
        let t = [total(&twin.runtime, twin.a_h), total(&twin.runtime, twin.b_h), total(&twin.runtime, twin.c_h)];
        assert_eq!(t.iter().sum::<i32>(), TOTAL_ITEMS, "tick {tick}: interp conservation");
    }
    assert_eq!(twin_returns, native_returns, "200 tick returns identical native vs interp");
    for (nh, th, label) in [(native.a_h, twin.a_h, "A"), (native.b_h, twin.b_h, "B"), (native.c_h, twin.c_h, "C")] {
        assert_eq!(slots_of(&native.runtime, nh), slots_of(&twin.runtime, th), "final {label} inventory slot-identical");
    }
    println!(
        "dual_mod_ticks=200 native_bytes={} (A={} B={}) final_A={} final_B={} final_C={} suppressed={} skipped={}",
        executor.total_native_bytes(), bytes_a, bytes_b,
        final_totals[0], final_totals[1], final_totals[2],
        executor.suppressed_count(), executor.skipped_count()
    );
}

#[test]
fn unsupported_and_suppressed_handlers_fail_closed_without_panic() {
    let mut executor = NativeModExecutor::with_host_hooks(BTreeSet::new(), merged_hooks());
    // Empty function: core compiler rejects, executor records Skipped.
    let empty = IrFunc::new("empty_tick", IrType::I32, ShapeHash::ZERO);
    let outcome = executor.load_ir_handler("example/Empty", &empty, "jar_bytecode", 0, 0);
    assert!(matches!(outcome, LoadOutcome::Skipped { .. }), "empty fails closed: {outcome:?}");
    assert_eq!(executor.skipped_count(), 1);
    assert_eq!(executor.compiled_count(), 0);
    // Empty executor steps cleanly to a zero report.
    let mut runtime = McRuntime::new();
    let report = executor.step_tick(&mut runtime);
    assert_eq!(report.handlers_called, 0);
    assert!(report.return_values.is_empty());
}

#[test]
fn real_atm10_jars_safe_load_proof() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real ATM10 safe-load proof");
        return;
    }
    let mut jars: Vec<PathBuf> = std::fs::read_dir(mods_dir)
        .expect("read mods dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                && path.metadata().is_ok_and(|meta| (100_000..=2_000_000).contains(&meta.len()))
        })
        .collect();
    jars.sort_by(|a, b| a.file_name().unwrap_or_default().cmp(b.file_name().unwrap_or_default()));
    assert!(!jars.is_empty(), "ATM10 jars discovered");

    let mut proven = 0usize;
    let mut total_compiled = 0usize;
    let mut total_bytes = 0usize;
    for jar in jars.iter().take(12) {
        let mut suppressed: BTreeSet<String> = BTreeSet::new();
        suppressed.insert("PerfLightingOverwriteMixin".to_string());
        let mut executor = NativeModExecutor::with_host_hooks(suppressed, merged_hooks());
        let summary = executor.load_jar_safe(jar, 100).expect("safe jar load never panics/errors on mod content");
        println!(
            "atm10_jar={} compiled={} suppressed={} skipped={} native_bytes={}",
            jar.display(), summary.compiled, summary.suppressed, summary.skipped, summary.total_native_bytes
        );
        assert_eq!(summary.compiled, executor.compiled_count(), "summary matches executor compiled count");
        assert_eq!(summary.total_native_bytes, executor.total_native_bytes(), "summary bytes match executor (fresh per jar)");
        if summary.compiled > 0 {
            assert!(summary.total_native_bytes > 0, "compiled ATM10 methods emit native bytes");
            proven += 1;
            total_compiled += summary.compiled;
            total_bytes += summary.total_native_bytes;
            if proven == 3 {
                break;
            }
        }
    }
    assert_eq!(proven, 3, "three real ATM10 jars compiled >0 methods natively within first 12 in-range jars");
    println!("atm10_safe_load: jars_proven={proven} compiled_total={total_compiled} native_bytes_total={total_bytes}");
}
