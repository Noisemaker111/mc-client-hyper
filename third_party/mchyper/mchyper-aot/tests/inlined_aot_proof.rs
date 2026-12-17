//! Phase 28 Wave 28B proof: IR helper inliner, constant folder, and
//! pure DCE wired into [`AotObjectCompiler`] (`object_aot.rs`) and
//! executed natively via [`LoadedObject`] (zero Cranelift at runtime).

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::{
    HOOK_CAP_EXTRACT_ITEM, HOOK_CAP_GET_HANDLER, HOOK_CAP_INSERT_ITEM, HOOK_CAP_WORLD_GET_BLOCK,
    HOOK_CAP_WORLD_SET_BLOCK, HostHookFn, ptr_hooks_to_fn_hooks, register_mc_and_extended_hooks,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx, merge_interp_hooks};
use mchyper_aot::object_aot::{AotObjectCompiler, ColdCompilePolicy};
use mchyper_aot::object_loader::{HookSymbolTable, LoadedObject};
use mchyper_core::{BlockPos, ShapeHash};
use mchyper_ir::inline_pass::InlineConfig;
use mchyper_ir::lower::hook_id;
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::energy_fluid_thunks::register_all_extended_hooks;
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, JValue};
use mchyper_jvmrt_core::mc_thunks::{McRuntime, mc_thunk_hooks};
use mchyper_jvmrt_core::opt_hooks::opt_host_hooks;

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
    hid: u32,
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
            hook_id: hid,
            arg0,
            arg1,
        },
    );
    v
}

/// Pure single-block helper: `double_plus_const(a) = a * 2 + 7`.
fn double_plus_const_func() -> IrFunc {
    let mut func = IrFunc::new("double_plus_const", IrType::I32, ShapeHash::new([28; 8]));
    let b = func.add_block();
    let a = func.alloc_value();
    inst(&mut func, b, Some(a), IrType::I32, IrOp::Param(0));
    let two = const_i32(&mut func, b, 2);
    let seven = const_i32(&mut func, b, 7);
    let prod = func.alloc_value();
    inst(&mut func, b, Some(prod), IrType::I32, IrOp::Mul(a, two));
    let sum = func.alloc_value();
    inst(&mut func, b, Some(sum), IrType::I32, IrOp::Add(prod, seven));
    inst(&mut func, b, None, IrType::Void, IrOp::Ret(sum));
    func
}

/// Pure single-block helper: `scale_and_bias(a, b) = a * 3 + b`.
fn scale_and_bias_func() -> IrFunc {
    let mut func = IrFunc::new("scale_and_bias", IrType::I32, ShapeHash::new([29; 8]));
    let block = func.add_block();
    let a = func.alloc_value();
    inst(&mut func, block, Some(a), IrType::I32, IrOp::Param(0));
    let b = func.alloc_value();
    inst(&mut func, block, Some(b), IrType::I32, IrOp::Param(1));
    let three = const_i32(&mut func, block, 3);
    let scaled = func.alloc_value();
    inst(&mut func, block, Some(scaled), IrType::I32, IrOp::Mul(a, three));
    let sum = func.alloc_value();
    inst(&mut func, block, Some(sum), IrType::I32, IrOp::Add(scaled, b));
    inst(&mut func, block, None, IrType::Void, IrOp::Ret(sum));
    func
}

/// Caller combining algebraic identities (`x * 1 + 0`), constant arithmetic
/// (`(10 * 4) + 2`), and two helper calls (`double_plus_const`, `scale_and_bias`).
fn hot_tick_func() -> IrFunc {
    let mut func = IrFunc::new("hot_tick", IrType::I32, ShapeHash::new([30; 8]));
    let b = func.add_block();
    let x = func.alloc_value();
    inst(&mut func, b, Some(x), IrType::I32, IrOp::Param(0));
    let y = func.alloc_value();
    inst(&mut func, b, Some(y), IrType::I32, IrOp::Param(1));

    let one = const_i32(&mut func, b, 1);
    let zero = const_i32(&mut func, b, 0);
    let x_mul_one = func.alloc_value();
    inst(&mut func, b, Some(x_mul_one), IrType::I32, IrOp::Mul(x, one));
    let x_ident = func.alloc_value();
    inst(&mut func, b, Some(x_ident), IrType::I32, IrOp::Add(x_mul_one, zero));

    let c10 = const_i32(&mut func, b, 10);
    let c4 = const_i32(&mut func, b, 4);
    let c2 = const_i32(&mut func, b, 2);
    let prod = func.alloc_value();
    inst(&mut func, b, Some(prod), IrType::I32, IrOp::Mul(c10, c4));
    let k42 = func.alloc_value();
    inst(&mut func, b, Some(k42), IrType::I32, IrOp::Add(prod, c2));

    let h1 = call_host(
        &mut func,
        b,
        hook_id("double_plus_const"),
        IrType::I32,
        Some(x_ident),
        None,
    );
    let h2 = call_host(
        &mut func,
        b,
        hook_id("scale_and_bias"),
        IrType::I32,
        Some(h1),
        Some(y),
    );
    let out = func.alloc_value();
    inst(&mut func, b, Some(out), IrType::I32, IrOp::Add(h2, k42));
    inst(&mut func, b, None, IrType::Void, IrOp::Ret(out));
    func
}

/// Foldable-constant-only function for direct unoptimized vs optimized `.o` `code_bytes` check.
fn const_chain_func() -> IrFunc {
    let mut func = IrFunc::new("const_chain", IrType::I32, ShapeHash::new([31; 8]));
    let b = func.add_block();
    let x = func.alloc_value();
    inst(&mut func, b, Some(x), IrType::I32, IrOp::Param(0));
    let y = func.alloc_value();
    inst(&mut func, b, Some(y), IrType::I32, IrOp::Param(1));

    let one = const_i32(&mut func, b, 1);
    let zero = const_i32(&mut func, b, 0);
    let x1 = func.alloc_value();
    inst(&mut func, b, Some(x1), IrType::I32, IrOp::Mul(x, one));
    let x2 = func.alloc_value();
    inst(&mut func, b, Some(x2), IrType::I32, IrOp::Add(x1, zero));

    let c10 = const_i32(&mut func, b, 10);
    let c4 = const_i32(&mut func, b, 4);
    let c2 = const_i32(&mut func, b, 2);
    let c6 = const_i32(&mut func, b, 6);
    let c3 = const_i32(&mut func, b, 3);
    let p1 = func.alloc_value();
    inst(&mut func, b, Some(p1), IrType::I32, IrOp::Mul(c10, c4));
    let s1 = func.alloc_value();
    inst(&mut func, b, Some(s1), IrType::I32, IrOp::Add(p1, c2));
    let p2 = func.alloc_value();
    inst(&mut func, b, Some(p2), IrType::I32, IrOp::Mul(c6, c3));
    let s2 = func.alloc_value();
    inst(&mut func, b, Some(s2), IrType::I32, IrOp::Add(s1, p2));

    let sum = func.alloc_value();
    inst(&mut func, b, Some(sum), IrType::I32, IrOp::Add(x2, y));
    let total = func.alloc_value();
    inst(&mut func, b, Some(total), IrType::I32, IrOp::Add(sum, s2));
    inst(&mut func, b, None, IrType::Void, IrOp::Ret(total));
    func
}

extern "C" fn twin_double_plus_const(_ctx: *mut (), a: i32, _b: i32) -> i32 {
    a.wrapping_mul(2).wrapping_add(7)
}

extern "C" fn twin_scale_and_bias(_ctx: *mut (), a: i32, b: i32) -> i32 {
    a.wrapping_mul(3).wrapping_add(b)
}

#[test]
fn inlined_dot_o_is_smaller_and_executes_bit_identical_native_code() {
    let f_helper1 = double_plus_const_func();
    let f_helper2 = scale_and_bias_func();
    let f_hot = hot_tick_func();

    let batch = [
        ("double_plus_const", &f_helper1, 1usize),
        ("scale_and_bias", &f_helper2, 2usize),
        ("hot_tick", &f_hot, 2usize),
    ];

    let compiler = AotObjectCompiler::new();
    let cfg = InlineConfig::default();

    let unopt_bytes = compiler
        .compile_batch_to_object("inline_proof", &batch)
        .expect("compile unoptimized batch");
    let (opt_bytes, inline_stats) = compiler
        .compile_batch_optimized_to_object("inline_proof", &batch, &cfg)
        .expect("compile optimized batch");

    assert!(inline_stats.verified_ok, "optimized IR must verify");
    assert!(
        inline_stats.calls_inlined >= 2,
        "expected >= 2 inlined calls, got {}",
        inline_stats.calls_inlined
    );
    assert!(
        inline_stats.consts_folded >= 1,
        "expected >= 1 folded constant, got {}",
        inline_stats.consts_folded
    );
    assert!(
        inline_stats.insts_after < inline_stats.insts_before,
        "expected instruction shrinkage: {} -> {}",
        inline_stats.insts_before,
        inline_stats.insts_after
    );

    // Optimized `.o` has ZERO remaining external helper calls, so an empty HookSymbolTable loads it cleanly.
    let empty_hooks = HookSymbolTable::new();
    let opt_loaded = LoadedObject::from_bytes(&opt_bytes, &empty_hooks)
        .expect("load optimized .o with zero external hooks");

    // Verify policy-aware entrypoint preserves symbol names and counts too.
    let policy = ColdCompilePolicy::default();
    let (pol_bytes, emitted, guarded, pol_stats) = compiler
        .compile_batch_optimized_with_policy("inline_proof", &batch, &policy, &cfg)
        .expect("compile optimized batch with policy");
    assert_eq!(emitted, 3);
    assert_eq!(guarded, 0);
    assert_eq!(pol_stats, inline_stats);
    let pol_loaded = LoadedObject::from_bytes(&pol_bytes, &empty_hooks)
        .expect("load policy-compiled optimized .o");
    assert_eq!(
        pol_loaded.symbol_names(),
        vec![
            "mchyper_mod_0_double_plus_const",
            "mchyper_mod_1_scale_and_bias",
            "mchyper_mod_2_hot_tick",
        ]
    );

    // Unoptimized `.o` still calls external symbols `mchyper_hook_<hid>` for both helpers.
    let mut unopt_hooks = HookSymbolTable::new();
    let hid_double = hook_id("double_plus_const");
    let hid_scale = hook_id("scale_and_bias");
    unopt_hooks.insert_fn_hooks(&[
        (hid_double, twin_double_plus_const),
        (hid_scale, twin_scale_and_bias),
    ]);
    let unopt_loaded =
        LoadedObject::from_bytes(&unopt_bytes, &unopt_hooks).expect("load unoptimized .o");
    assert!(
        opt_loaded.code_bytes() < unopt_loaded.code_bytes(),
        "expected optimized .text {} < unoptimized .text {}",
        opt_loaded.code_bytes(),
        unopt_loaded.code_bytes()
    );

    // Also prove direct native `.text` shrinkage on a foldable-constant-only function.
    let chain = const_chain_func();
    let chain_unopt = compiler
        .compile_batch_to_object("const_chain_mod", &[("const_chain", &chain, 2)])
        .expect("compile unopt const_chain");
    let (chain_opt, chain_stats) = compiler
        .compile_batch_optimized_to_object("const_chain_mod", &[("const_chain", &chain, 2)], &cfg)
        .expect("compile opt const_chain");
    assert!(chain_stats.consts_folded >= 5);
    let chain_unopt_loaded = LoadedObject::from_bytes(&chain_unopt, &empty_hooks).unwrap();
    let chain_opt_loaded = LoadedObject::from_bytes(&chain_opt, &empty_hooks).unwrap();
    assert!(
        chain_opt_loaded.code_bytes() < chain_unopt_loaded.code_bytes(),
        "const_chain opt .text {} < unopt .text {}",
        chain_opt_loaded.code_bytes(),
        chain_unopt_loaded.code_bytes()
    );

    // Execute 50 varied non-zero/negative (x, y) cases natively (zero Cranelift)
    // and check 100% bit-identical parity against both unoptimized `.o` and IR interpreter.
    let interp_hooks: Vec<(u32, HostHookFn)> = vec![
        (hid_double, twin_double_plus_const),
        (hid_scale, twin_scale_and_bias),
    ];
    let sym = "mchyper_mod_2_hot_tick";
    for i in 0..50_i32 {
        let x = if i % 2 == 0 {
            (i + 1) * 13 - 317
        } else {
            -((i + 3) * 29) + 17
        };
        let y = if i % 3 == 0 {
            -(i * 41 + 9)
        } else {
            i * 37 - 511
        };

        let opt_val = unsafe { opt_loaded.call_ctx_i32_arg2(sym, std::ptr::null_mut(), x, y) }
            .expect("call optimized native hot_tick");
        let unopt_val = unsafe { unopt_loaded.call_ctx_i32_arg2(sym, std::ptr::null_mut(), x, y) }
            .expect("call unoptimized native hot_tick");
        let interp_val =
            eval_ir_with_ctx(&f_hot, &[x, y], std::ptr::null_mut(), &interp_hooks, 10_000)
                .expect("eval unoptimized IR");

        assert_eq!(
            IrRuntimeVal::I32(opt_val),
            interp_val,
            "case {i} ({x}, {y}) opt vs IR interpreter mismatch"
        );
        assert_eq!(
            opt_val, unopt_val,
            "case {i} ({x}, {y}) opt vs unopt native mismatch"
        );

        let chain_opt_val = unsafe {
            chain_opt_loaded.call_ctx_i32_arg2(
                "mchyper_mod_0_const_chain",
                std::ptr::null_mut(),
                x,
                y,
            )
        }
        .expect("call optimized const_chain");
        let chain_unopt_val = unsafe {
            chain_unopt_loaded.call_ctx_i32_arg2(
                "mchyper_mod_0_const_chain",
                std::ptr::null_mut(),
                x,
                y,
            )
        }
        .expect("call unoptimized const_chain");
        assert_eq!(chain_opt_val, chain_unopt_val);
    }

    println!(
        "inlined_aot_proof: insts={}->{} calls_inlined={} consts_folded={} code_bytes={} cases=50 parity=EXACT",
        inline_stats.insts_before,
        inline_stats.insts_after,
        inline_stats.calls_inlined,
        inline_stats.consts_folded,
        opt_loaded.code_bytes()
    );
}

// ------------------------------------------------ Test 2: side-effecting host calls

const ITEM_ID: i32 = 7;
const SLOT_COUNT: i32 = 8;
const TOTAL_ITEMS: i32 = 200;
const PER_TICK_ITEMS: i32 = 2;
const MARKER_BLOCK_STATE: i32 = 205;

/// Pure helper: `resolve_pipe_slot(base) = base * 1 + (3 * 4 - 12)`.
fn resolve_pipe_slot_func() -> IrFunc {
    let mut func = IrFunc::new("resolve_pipe_slot", IrType::I32, ShapeHash::new([32; 8]));
    let b = func.add_block();
    let base = func.alloc_value();
    inst(&mut func, b, Some(base), IrType::I32, IrOp::Param(0));
    let one = const_i32(&mut func, b, 1);
    let c3 = const_i32(&mut func, b, 3);
    let c4 = const_i32(&mut func, b, 4);
    let c12 = const_i32(&mut func, b, 12);

    let mul1 = func.alloc_value();
    inst(&mut func, b, Some(mul1), IrType::I32, IrOp::Mul(base, one));
    let prod = func.alloc_value();
    inst(&mut func, b, Some(prod), IrType::I32, IrOp::Mul(c3, c4));
    let diff = func.alloc_value();
    inst(&mut func, b, Some(diff), IrType::I32, IrOp::Sub(prod, c12));
    let out = func.alloc_value();
    inst(&mut func, b, Some(out), IrType::I32, IrOp::Add(mul1, diff));
    inst(&mut func, b, None, IrType::Void, IrOp::Ret(out));
    func
}

/// Item pipe tick combining a pure helper call + constant folding with real
/// side-effecting `McRuntime` capability hooks (`520`, `521`, `526`, `530`, `531`),
/// using strict SSA across 4 slot-probe stages.
fn item_pipe_tick_func() -> IrFunc {
    let mut func = IrFunc::new("item_pipe_tick", IrType::I32, ShapeHash::new([33; 8]));
    let entry = func.add_block();
    let check_dst = func.add_block();
    let handlers = func.add_block();
    let check_dst_h = func.add_block();
    let init = func.add_block();
    let exit_zero = func.add_block();

    let src_pos = func.alloc_value();
    inst(&mut func, entry, Some(src_pos), IrType::I32, IrOp::Param(0));
    let dst_pos = func.alloc_value();
    inst(&mut func, entry, Some(dst_pos), IrType::I32, IrOp::Param(1));
    let zero = const_i32(&mut func, entry, 0);
    let one = const_i32(&mut func, entry, 1);

    let src_block = call_host(
        &mut func,
        entry,
        HOOK_CAP_WORLD_GET_BLOCK,
        IrType::I32,
        Some(src_pos),
        None,
    );
    let src_bad = func.alloc_value();
    inst(&mut func, entry, Some(src_bad), IrType::Bool, IrOp::Le(src_block, zero));
    inst(
        &mut func,
        entry,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: src_bad,
            then_block: exit_zero,
            else_block: check_dst,
        },
    );

    let dst_block = call_host(
        &mut func,
        check_dst,
        HOOK_CAP_WORLD_GET_BLOCK,
        IrType::I32,
        Some(dst_pos),
        None,
    );
    let dst_bad = func.alloc_value();
    inst(&mut func, check_dst, Some(dst_bad), IrType::Bool, IrOp::Le(dst_block, zero));
    inst(
        &mut func,
        check_dst,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: dst_bad,
            then_block: exit_zero,
            else_block: handlers,
        },
    );

    // Unused-result side-effecting CallHost (521): DCE must NOT drop it.
    let marker = const_i32(&mut func, handlers, MARKER_BLOCK_STATE);
    let _prev_state = call_host(
        &mut func,
        handlers,
        HOOK_CAP_WORLD_SET_BLOCK,
        IrType::I32,
        Some(src_pos),
        Some(marker),
    );

    let src_h = call_host(
        &mut func,
        handlers,
        HOOK_CAP_GET_HANDLER,
        IrType::I32,
        Some(src_pos),
        None,
    );
    let src_h_bad = func.alloc_value();
    inst(&mut func, handlers, Some(src_h_bad), IrType::Bool, IrOp::Le(src_h, zero));
    inst(
        &mut func,
        handlers,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: src_h_bad,
            then_block: exit_zero,
            else_block: check_dst_h,
        },
    );

    let dst_h = call_host(
        &mut func,
        check_dst_h,
        HOOK_CAP_GET_HANDLER,
        IrType::I32,
        Some(dst_pos),
        None,
    );
    let dst_h_bad = func.alloc_value();
    inst(&mut func, check_dst_h, Some(dst_h_bad), IrType::Bool, IrOp::Le(dst_h, zero));
    inst(
        &mut func,
        check_dst_h,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: dst_h_bad,
            then_block: exit_zero,
            else_block: init,
        },
    );

    // Pure helper call + foldable constant offset to compute starting slot 0.
    let c10 = const_i32(&mut func, init, 10);
    let c4 = const_i32(&mut func, init, 4);
    let c2 = const_i32(&mut func, init, 2);
    let c42 = const_i32(&mut func, init, 42);
    let prod = func.alloc_value();
    inst(&mut func, init, Some(prod), IrType::I32, IrOp::Mul(c10, c4));
    let s42 = func.alloc_value();
    inst(&mut func, init, Some(s42), IrType::I32, IrOp::Add(prod, c2));
    let fold_zero = func.alloc_value();
    inst(&mut func, init, Some(fold_zero), IrType::I32, IrOp::Sub(s42, c42));
    let helper_slot = call_host(
        &mut func,
        init,
        hook_id("resolve_pipe_slot"),
        IrType::I32,
        Some(zero),
        None,
    );
    let slot0 = func.alloc_value();
    inst(&mut func, init, Some(slot0), IrType::I32, IrOp::Add(helper_slot, fold_zero));

    let try_blocks: Vec<u32> = (0..4).map(|_| func.add_block()).collect();
    let insert_blocks: Vec<u32> = (0..4).map(|_| func.add_block()).collect();
    inst(&mut func, init, None, IrType::Void, IrOp::Jump(try_blocks[0]));

    let mut cur_slot = slot0;
    for idx in 0..4 {
        let try_b = try_blocks[idx];
        let ins_b = insert_blocks[idx];
        let next_b = if idx + 1 < 4 { try_blocks[idx + 1] } else { exit_zero };

        let extracted = call_host(
            &mut func,
            try_b,
            HOOK_CAP_EXTRACT_ITEM,
            IrType::I32,
            Some(src_h),
            Some(cur_slot),
        );
        let empty = func.alloc_value();
        inst(&mut func, try_b, Some(empty), IrType::Bool, IrOp::Le(extracted, zero));
        inst(
            &mut func,
            try_b,
            None,
            IrType::Void,
            IrOp::BranchIf {
                cond: empty,
                then_block: next_b,
                else_block: ins_b,
            },
        );

        let remainder = call_host(
            &mut func,
            ins_b,
            HOOK_CAP_INSERT_ITEM,
            IrType::I32,
            Some(dst_h),
            Some(cur_slot),
        );
        let moved = func.alloc_value();
        inst(&mut func, ins_b, Some(moved), IrType::I32, IrOp::Sub(extracted, remainder));
        inst(&mut func, ins_b, None, IrType::Void, IrOp::Ret(moved));

        if idx + 1 < 4 {
            let next_slot = func.alloc_value();
            inst(&mut func, next_b, Some(next_slot), IrType::I32, IrOp::Add(cur_slot, one));
            cur_slot = next_slot;
        }
    }

    inst(&mut func, exit_zero, None, IrType::Void, IrOp::Ret(zero));
    func
}

struct ItemPipeState {
    runtime: McRuntime,
    src_pos: i32,
    dst_pos: i32,
    src_bp: BlockPos,
    src_h: i32,
    dst_h: i32,
}

fn blockpos_handle(runtime: &mut McRuntime, x: i32, y: i32, z: i32) -> i32 {
    let handle = runtime.heap.alloc_instance(CLASS_BLOCK_POS, 3);
    for (slot, value) in [x, y, z].into_iter().enumerate() {
        runtime
            .heap
            .set_field(handle, slot, JValue::I32(value))
            .expect("write BlockPos field");
    }
    handle.0
}

fn make_item_pipe_state() -> ItemPipeState {
    let mut runtime = McRuntime::new();
    let src_bp = BlockPos::new(1, 64, 1);
    let dst_bp = BlockPos::new(2, 64, 1);
    let src_pos = blockpos_handle(&mut runtime, 1, 64, 1);
    let dst_pos = blockpos_handle(&mut runtime, 2, 64, 1);
    runtime.capability_table.set_block(src_bp, 101);
    runtime.capability_table.set_block(dst_bp, 102);

    let src_h = runtime
        .capability_table
        .attach_handler(src_bp, SLOT_COUNT)
        .expect("attach src");
    let dst_h = runtime
        .capability_table
        .attach_handler(dst_bp, SLOT_COUNT)
        .expect("attach dst");

    for (slot, count) in [(0, 64), (1, 64), (2, 64), (3, 8)] {
        assert_eq!(
            runtime
                .capability_table
                .insert_item(src_h, slot, ITEM_ID, count, false),
            Some(0)
        );
    }
    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = PER_TICK_ITEMS;

    ItemPipeState {
        runtime,
        src_pos,
        dst_pos,
        src_bp,
        src_h,
        dst_h,
    }
}

extern "C" fn twin_resolve_pipe_slot(_ctx: *mut (), base: i32, _unused: i32) -> i32 {
    base
}

#[test]
fn side_effecting_host_calls_survive_optimized_aot_and_conserve_items() {
    let helper = resolve_pipe_slot_func();
    let pipe = item_pipe_tick_func();
    let batch = [
        ("resolve_pipe_slot", &helper, 1usize),
        ("item_pipe_tick", &pipe, 2usize),
    ];

    let compiler = AotObjectCompiler::new();
    let (opt_bytes, stats) = compiler
        .compile_batch_optimized_to_object("item_pipe_mod", &batch, &InlineConfig::default())
        .expect("compile optimized item pipe");

    assert!(stats.verified_ok);
    assert!(stats.calls_inlined >= 1, "pure helper should inline");
    assert!(stats.consts_folded >= 1, "constants should fold");
    assert!(
        stats.insts_after < stats.insts_before,
        "insts should shrink: {} -> {}",
        stats.insts_before,
        stats.insts_after
    );

    let merged = register_mc_and_extended_hooks(
        mc_thunk_hooks(),
        opt_host_hooks(),
        register_all_extended_hooks(),
    );
    let mut hooks = HookSymbolTable::new();
    hooks.insert_ptr_hooks(&merged);

    // Note: `resolve_pipe_slot` hook is NOT bound in `hooks`, proving it was
    // inlined out of `item_pipe_tick`, while side-effecting `McRuntime` hooks remain!
    let loaded =
        LoadedObject::from_bytes(&opt_bytes, &hooks).expect("load optimized item pipe .o");
    let sym = "mchyper_mod_1_item_pipe_tick";

    let mut state = make_item_pipe_state();
    let mut total_moved = 0i32;
    let mut native_returns = Vec::with_capacity(100);
    let mut prev_src = state
        .runtime
        .capability_table
        .total_items(state.src_h)
        .expect("src items");
    let mut prev_dst = state
        .runtime
        .capability_table
        .total_items(state.dst_h)
        .expect("dst items");

    for tick in 0..100 {
        state.runtime.pending_slot = 0;
        state.runtime.pending_key = 0;
        state.runtime.pending_value = PER_TICK_ITEMS;
        let ctx = std::ptr::from_mut(&mut state.runtime).cast::<u8>();
        let moved = unsafe { loaded.call_ctx_i32_arg2(sym, ctx, state.src_pos, state.dst_pos) }
            .expect("call optimized item_pipe_tick");

        let src_now = state
            .runtime
            .capability_table
            .total_items(state.src_h)
            .expect("src items");
        let dst_now = state
            .runtime
            .capability_table
            .total_items(state.dst_h)
            .expect("dst items");
        assert_eq!(src_now + dst_now, TOTAL_ITEMS, "tick {tick} conservation");
        assert_eq!(prev_src - src_now, moved, "tick {tick} src delta");
        assert_eq!(dst_now - prev_dst, moved, "tick {tick} dst delta");

        total_moved += moved;
        native_returns.push(moved);
        prev_src = src_now;
        prev_dst = dst_now;
    }

    let dupes = (prev_src + prev_dst) - TOTAL_ITEMS;
    assert_eq!(dupes, 0, "dupes == 0");
    assert_eq!(prev_src, 0, "all items drained from src");
    assert_eq!(prev_dst, TOTAL_ITEMS, "all items arrived at dst");
    assert_eq!(total_moved, TOTAL_ITEMS, "exact total moved");
    assert_eq!(
        state.runtime.capability_table.get_block(state.src_bp),
        MARKER_BLOCK_STATE,
        "unused-result side-effecting CallHost (521) must survive DCE"
    );

    // Bit-identical parity against IR interpreter over unoptimized IR.
    let interp_hooks = merge_interp_hooks(&[
        ptr_hooks_to_fn_hooks(&mc_thunk_hooks()),
        ptr_hooks_to_fn_hooks(&opt_host_hooks()),
        register_all_extended_hooks(),
        vec![(hook_id("resolve_pipe_slot"), twin_resolve_pipe_slot as HostHookFn)],
    ]);
    let mut twin = make_item_pipe_state();
    for (tick, &expected) in native_returns.iter().enumerate() {
        twin.runtime.pending_slot = 0;
        twin.runtime.pending_key = 0;
        twin.runtime.pending_value = PER_TICK_ITEMS;
        let ctx = std::ptr::from_mut(&mut twin.runtime).cast::<()>();
        let val = eval_ir_with_ctx(
            &pipe,
            &[twin.src_pos, twin.dst_pos],
            ctx,
            &interp_hooks,
            50_000,
        )
        .expect("eval unoptimized item_pipe_tick");
        assert_eq!(
            val,
            IrRuntimeVal::I32(expected),
            "tick {tick} native vs IR parity mismatch"
        );
    }
    assert_eq!(
        twin.runtime.capability_table.total_items(twin.dst_h),
        Some(TOTAL_ITEMS)
    );
}
