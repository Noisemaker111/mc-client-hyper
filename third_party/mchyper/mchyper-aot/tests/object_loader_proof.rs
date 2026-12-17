//! Phase 24 Wave 24A proof: direct cached `.o` -> W^X executable memory
//! loading and execution (`object_loader.rs`) with zero Cranelift
//! recompilation on the warm execution path.
//!
//! Proves:
//! 1. 500-tick item + FE energy pipe compiled once to `.o` on disk,
//!    reloaded purely via `LoadedObject::from_bytes` (zero Cranelift),
//!    executed directly over live `McRuntime` hooks (`510..=563`) with
//!    exact per-tick conservation (`src + dst == 1000`, FE `50_000`)
//!    and 100% bit-identical parity against `eval_ir_with_ctx`.
//! 2. Pure math + branching `.o` execution, `call_ctx_i64` /
//!    `call_ctx_i64_arg1` / `call_i32_i32_to_i32`, and fail-closed
//!    negative controls (`UnresolvedSymbol`, `Parse`, `SymbolNotFound`,
//!    `NoExecutableSections`).
//! 3. Real ATM10 jar `.o` loading and resolution on disk (when
//!    `/srv/t3/.mmt/packs/atm10-8.7/server/mods` is present).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::{
    HOOK_CAP_EXTRACT_ITEM, HOOK_CAP_GET_HANDLER, HOOK_CAP_INSERT_ITEM,
    HOOK_CAP_WORLD_GET_BLOCK, HOOK_ENERGY_EXTRACT, HOOK_ENERGY_GET_HANDLER, HOOK_ENERGY_RECEIVE,
    HOOK_HASHSET_ADD, HOOK_HASHSET_CONTAINS, HOOK_HASHSET_NEW, ptr_hooks_to_fn_hooks,
    register_mc_and_extended_hooks,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx, merge_interp_hooks};
use mchyper_aot::object_aot::{
    AotObjectCompiler, ColdCompilePolicy, PackAotRequest, compile_pack_jars_parallel_with_policy,
};
use mchyper_aot::object_loader::{HookSymbolTable, LoadedObject, ObjectLoadError};
use mchyper_core::{BlockPos, ShapeHash};
use mchyper_ir::sha256::sha256;
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::energy_fluid_thunks::register_all_extended_hooks;
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, JValue};
use mchyper_jvmrt_core::mc_thunks::{McRuntime, mc_thunk_hooks};
use mchyper_jvmrt_core::opt_hooks::opt_host_hooks;

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{AbiParam, InstBuilder, UserFuncName, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use object::{Object as _, ObjectSymbol as _};
use region::Protection;

const ITEM_ID: i32 = 7;
const SLOT_COUNT: i32 = 16;
const TOTAL_ITEMS: i32 = 1000;
const PER_TICK_ITEMS: i32 = 2;
const TOTAL_FE: i32 = 50_000;
const PER_TICK_FE: i32 = 100;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "mchyper-objloader-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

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

/// Multi-block item + FE energy pipe tick:
/// `pipe_energy_tick(src_pos_handle, dst_pos_handle) -> moved_items`
///
/// Exercises:
/// - `HOOK_CAP_WORLD_GET_BLOCK` (520)
/// - `HOOK_CAP_GET_HANDLER` (526), `HOOK_CAP_EXTRACT_ITEM` (531), `HOOK_CAP_INSERT_ITEM` (530)
/// - `HOOK_ENERGY_GET_HANDLER` (541), `HOOK_ENERGY_EXTRACT` (545), `HOOK_ENERGY_RECEIVE` (544)
/// - `HOOK_HASHSET_NEW` (510), `HOOK_HASHSET_ADD` (511), `HOOK_HASHSET_CONTAINS` (512)
fn pipe_energy_tick_func() -> IrFunc {
    let mut func = IrFunc::new("pipe_energy_tick", IrType::I32, ShapeHash::new([24; 8]));
    let entry = func.add_block();
    let check_dst = func.add_block();
    let energy_xfer = func.add_block();
    let check_dst_e = func.add_block();
    let handlers = func.add_block();
    let check_dst_h = func.add_block();
    let init = func.add_block();
    let head = func.add_block();
    let check = func.add_block();
    let do_visit = func.add_block();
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
    let slots = const_i32(&mut func, entry, SLOT_COUNT);
    let fe_amt = const_i32(&mut func, entry, PER_TICK_FE);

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
            else_block: energy_xfer,
        },
    );

    let src_e = call_host(
        &mut func,
        energy_xfer,
        HOOK_ENERGY_GET_HANDLER,
        IrType::I32,
        Some(src_pos),
        None,
    );
    let src_e_bad = func.alloc_value();
    inst(&mut func, energy_xfer, Some(src_e_bad), IrType::Bool, IrOp::Le(src_e, zero));
    inst(
        &mut func,
        energy_xfer,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: src_e_bad,
            then_block: exit_zero,
            else_block: check_dst_e,
        },
    );

    let dst_e = call_host(
        &mut func,
        check_dst_e,
        HOOK_ENERGY_GET_HANDLER,
        IrType::I32,
        Some(dst_pos),
        None,
    );
    let dst_e_bad = func.alloc_value();
    inst(&mut func, check_dst_e, Some(dst_e_bad), IrType::Bool, IrOp::Le(dst_e, zero));
    inst(
        &mut func,
        check_dst_e,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: dst_e_bad,
            then_block: exit_zero,
            else_block: handlers,
        },
    );

    let pulled_fe = call_host(
        &mut func,
        handlers,
        HOOK_ENERGY_EXTRACT,
        IrType::I32,
        Some(src_e),
        Some(fe_amt),
    );
    let _accepted_fe = call_host(
        &mut func,
        handlers,
        HOOK_ENERGY_RECEIVE,
        IrType::I32,
        Some(dst_e),
        Some(pulled_fe),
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

    let visited = call_host(&mut func, init, HOOK_HASHSET_NEW, IrType::I32, None, None);
    let i = func.alloc_value();
    inst(&mut func, init, Some(i), IrType::I32, IrOp::ConstI32(0));
    let moved = func.alloc_value();
    inst(&mut func, init, Some(moved), IrType::I32, IrOp::ConstI32(0));
    inst(&mut func, init, None, IrType::Void, IrOp::Jump(head));

    let cond = func.alloc_value();
    inst(&mut func, head, Some(cond), IrType::Bool, IrOp::Lt(i, slots));
    inst(
        &mut func,
        head,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond,
            then_block: check,
            else_block: exit,
        },
    );

    let contains = call_host(
        &mut func,
        check,
        HOOK_HASHSET_CONTAINS,
        IrType::Bool,
        Some(visited),
        Some(i),
    );
    inst(
        &mut func,
        check,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: contains,
            then_block: inc,
            else_block: do_visit,
        },
    );

    let _added = call_host(
        &mut func,
        do_visit,
        HOOK_HASHSET_ADD,
        IrType::Bool,
        Some(visited),
        Some(i),
    );
    let extracted = call_host(
        &mut func,
        do_visit,
        HOOK_CAP_EXTRACT_ITEM,
        IrType::I32,
        Some(src_h),
        Some(i),
    );
    let empty = func.alloc_value();
    inst(&mut func, do_visit, Some(empty), IrType::Bool, IrOp::Le(extracted, zero));
    inst(
        &mut func,
        do_visit,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: empty,
            then_block: inc,
            else_block: do_insert,
        },
    );

    let remainder = call_host(
        &mut func,
        do_insert,
        HOOK_CAP_INSERT_ITEM,
        IrType::I32,
        Some(dst_h),
        Some(i),
    );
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
        runtime
            .heap
            .set_field(handle, slot, JValue::I32(value))
            .expect("write BlockPos field");
    }
    handle.0
}

struct PipeRuntime {
    runtime: McRuntime,
    src_pos: i32,
    dst_pos: i32,
    src_item_h: i32,
    dst_item_h: i32,
    src_energy_h: i32,
    dst_energy_h: i32,
}

fn make_pipe_runtime() -> PipeRuntime {
    let mut runtime = McRuntime::new();
    let src_pos = blockpos_handle(&mut runtime, 0, 64, 0);
    let dst_pos = blockpos_handle(&mut runtime, 4, 64, 0);
    let src_bp = BlockPos::new(0, 64, 0);
    let dst_bp = BlockPos::new(4, 64, 0);
    runtime.capability_table.set_block(src_bp, 101);
    runtime.capability_table.set_block(dst_bp, 102);

    let src_item_h = runtime
        .capability_table
        .attach_handler(src_bp, SLOT_COUNT)
        .expect("attach src item");
    let dst_item_h = runtime
        .capability_table
        .attach_handler(dst_bp, SLOT_COUNT)
        .expect("attach dst item");
    for slot in 0..15 {
        assert_eq!(
            runtime
                .capability_table
                .insert_item(src_item_h, slot, ITEM_ID, 64, false),
            Some(0)
        );
    }
    assert_eq!(
        runtime
            .capability_table
            .insert_item(src_item_h, 15, ITEM_ID, 40, false),
        Some(0)
    );

    let src_energy_h = runtime
        .energy_fluid_table
        .attach_energy(src_bp, TOTAL_FE, TOTAL_FE)
        .expect("attach src energy");
    let dst_energy_h = runtime
        .energy_fluid_table
        .attach_energy(dst_bp, TOTAL_FE, PER_TICK_FE)
        .expect("attach dst energy");
    assert_eq!(
        runtime
            .energy_fluid_table
            .receive_energy(src_energy_h, TOTAL_FE, false),
        Some(TOTAL_FE)
    );

    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = PER_TICK_ITEMS;

    PipeRuntime {
        runtime,
        src_pos,
        dst_pos,
        src_item_h,
        dst_item_h,
        src_energy_h,
        dst_energy_h,
    }
}

fn reset_pending(runtime: &mut McRuntime) {
    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = PER_TICK_ITEMS;
}

fn build_mc_hook_table() -> HookSymbolTable {
    let merged = register_mc_and_extended_hooks(
        mc_thunk_hooks(),
        opt_host_hooks(),
        register_all_extended_hooks(),
    );
    let mut table = HookSymbolTable::new();
    table.insert_ptr_hooks(&merged);
    table
}

#[test]
fn cached_dot_o_executes_500_tick_pipe_without_cranelift() {
    let func = pipe_energy_tick_func();
    let dir = temp_dir("pipe");
    let o_path = dir.join("pipe_energy_tick.o");

    // Step 1: compile ONCE to a real `.o` file on disk, then drop compiler.
    {
        let compiler = AotObjectCompiler::new();
        let compiled_bytes = compiler
            .compile_batch_to_object("pipe_mod", &[("pipe_energy_tick", &func, 2)])
            .expect("compile pipe_energy_tick to .o");
        std::fs::write(&o_path, &compiled_bytes).expect("write .o to disk");
    }

    // Step 2: reload ONLY `.o` bytes from disk — zero Cranelift!
    let o_bytes = std::fs::read(&o_path).expect("read cached .o from disk");
    let hooks = build_mc_hook_table();
    let loaded = LoadedObject::from_bytes(&o_bytes, &hooks).expect("load cached .o");

    let sym = "mchyper_mod_0_pipe_energy_tick";
    let sym_ptr = loaded.lookup_ptr(sym).expect("resolved tick symbol");
    let reg = region::query(sym_ptr).expect("query code protection");
    assert_eq!(
        reg.protection(),
        Protection::READ_EXECUTE,
        "strict W^X: loaded code is READ_EXECUTE"
    );
    assert!(loaded.code_bytes() > 0);
    // Linux ELF emits 32-bit PC/PLT-relative external calls routed through adjacent
    // x86-64 trampolines; Windows COFF emits direct 64-bit ADDR64 immediates when
    // non-PIC, so trampolines are required on ELF and optional on COFF.
    #[cfg(not(target_os = "windows"))]
    assert!(loaded.trampolines_built() >= 8);

    // Step 3: execute 500 native ticks directly from loaded `.o`.
    let mut native = make_pipe_runtime();
    let mut native_returns: Vec<i32> = Vec::with_capacity(500);
    let mut prev_src_items = native
        .runtime
        .capability_table
        .total_items(native.src_item_h)
        .expect("src items");
    let mut prev_dst_items = native
        .runtime
        .capability_table
        .total_items(native.dst_item_h)
        .expect("dst items");

    for tick in 0..500 {
        reset_pending(&mut native.runtime);
        let ctx = std::ptr::from_mut(&mut native.runtime).cast::<u8>();
        let moved = unsafe {
            loaded.call_ctx_i32_arg2(sym, ctx, native.src_pos, native.dst_pos)
        }
        .expect("call loaded .o tick");

        let src_now = native
            .runtime
            .capability_table
            .total_items(native.src_item_h)
            .expect("src items");
        let dst_now = native
            .runtime
            .capability_table
            .total_items(native.dst_item_h)
            .expect("dst items");
        assert_eq!(src_now + dst_now, TOTAL_ITEMS, "tick {tick} item conservation");
        assert_eq!(prev_src_items - src_now, moved, "tick {tick} src delta");
        assert_eq!(dst_now - prev_dst_items, moved, "tick {tick} dst delta");

        let src_fe = native
            .runtime
            .energy_fluid_table
            .energy_storages[(native.src_energy_h - 1) as usize]
            .stored;
        let dst_fe = native
            .runtime
            .energy_fluid_table
            .energy_storages[(native.dst_energy_h - 1) as usize]
            .stored;
        assert_eq!(src_fe + dst_fe, TOTAL_FE, "tick {tick} FE conservation");

        native_returns.push(moved);
        prev_src_items = src_now;
        prev_dst_items = dst_now;
    }

    let total_moved: i32 = native_returns.iter().sum();
    assert_eq!(prev_src_items, 0, "final src items == 0");
    assert_eq!(prev_dst_items, TOTAL_ITEMS, "final dst items == 1000");
    assert_eq!(total_moved, TOTAL_ITEMS, "dupes == 0");
    assert_eq!(
        native.runtime.energy_fluid_table.energy_storages[(native.src_energy_h - 1) as usize]
            .stored,
        0,
        "final src FE == 0"
    );
    assert_eq!(
        native.runtime.energy_fluid_table.energy_storages[(native.dst_energy_h - 1) as usize]
            .stored,
        TOTAL_FE,
        "final dst FE == 50_000"
    );

    // Step 4: bit-identical parity against IR interpreter twin.
    let interp_hooks = merge_interp_hooks(&[
        ptr_hooks_to_fn_hooks(&mc_thunk_hooks()),
        ptr_hooks_to_fn_hooks(&opt_host_hooks()),
        register_all_extended_hooks(),
    ]);
    let mut twin = make_pipe_runtime();
    for (tick, &expected) in native_returns.iter().enumerate() {
        reset_pending(&mut twin.runtime);
        let ctx = std::ptr::from_mut(&mut twin.runtime).cast::<()>();
        let val = eval_ir_with_ctx(
            &func,
            &[twin.src_pos, twin.dst_pos],
            ctx,
            &interp_hooks,
            200_000,
        )
        .expect("eval_ir_with_ctx");
        assert_eq!(
            val,
            IrRuntimeVal::I32(expected),
            "tick {tick} parity mismatch"
        );
    }
    assert_eq!(
        twin.runtime
            .capability_table
            .total_items(twin.dst_item_h)
            .expect("twin dst items"),
        TOTAL_ITEMS
    );
    assert_eq!(
        twin.runtime.energy_fluid_table.energy_storages[(twin.dst_energy_h - 1) as usize].stored,
        TOTAL_FE
    );

    println!(
        "object_loader_pipe: o_bytes={} code_bytes={} trampolines={} ticks=500 moved={} parity=EXACT",
        o_bytes.len(),
        loaded.code_bytes(),
        loaded.trampolines_built(),
        total_moved
    );

    let _cleanup = std::fs::remove_dir_all(&dir);
}

fn pure_branch_math_ir() -> IrFunc {
    let mut func = IrFunc::new("math_branch", IrType::I32, ShapeHash::new([99; 8]));
    let entry = func.add_block();
    let then_b = func.add_block();
    let else_b = func.add_block();

    let a = func.alloc_value();
    inst(&mut func, entry, Some(a), IrType::I32, IrOp::Param(0));
    let b = func.alloc_value();
    inst(&mut func, entry, Some(b), IrType::I32, IrOp::Param(1));
    let cond = func.alloc_value();
    inst(&mut func, entry, Some(cond), IrType::Bool, IrOp::Lt(a, b));
    inst(
        &mut func,
        entry,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond,
            then_block: then_b,
            else_block: else_b,
        },
    );

    // then: (a * 7 + b) / 3 + (a % 5)
    let c7 = const_i32(&mut func, then_b, 7);
    let c3 = const_i32(&mut func, then_b, 3);
    let c5 = const_i32(&mut func, then_b, 5);
    let mul = func.alloc_value();
    inst(&mut func, then_b, Some(mul), IrType::I32, IrOp::Mul(a, c7));
    let sum = func.alloc_value();
    inst(&mut func, then_b, Some(sum), IrType::I32, IrOp::Add(mul, b));
    let div = func.alloc_value();
    inst(&mut func, then_b, Some(div), IrType::I32, IrOp::Div(sum, c3));
    let rem = func.alloc_value();
    inst(&mut func, then_b, Some(rem), IrType::I32, IrOp::Rem(a, c5));
    let out_then = func.alloc_value();
    inst(&mut func, then_b, Some(out_then), IrType::I32, IrOp::Add(div, rem));
    inst(&mut func, then_b, None, IrType::Void, IrOp::Ret(out_then));

    // else: a * a - b
    let sq = func.alloc_value();
    inst(&mut func, else_b, Some(sq), IrType::I32, IrOp::Mul(a, a));
    let out_else = func.alloc_value();
    inst(&mut func, else_b, Some(out_else), IrType::I32, IrOp::Sub(sq, b));
    inst(&mut func, else_b, None, IrType::Void, IrOp::Ret(out_else));

    func
}

fn build_abi_coverage_object() -> Vec<u8> {
    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").expect("is_pic");
    flag_builder
        .set("use_colocated_libcalls", "false")
        .expect("colocated");
    let isa = cranelift_native::builder()
        .expect("native isa builder")
        .finish(settings::Flags::new(flag_builder))
        .expect("finish isa");
    let mut module = ObjectModule::new(
        ObjectBuilder::new(isa, "abi_coverage".to_string(), default_libcall_names())
            .expect("object builder"),
    );

    let ptr_ty = module.isa().pointer_type();
    let mut ctx = module.make_context();
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut ctrl = ControlPlane::default();

    // 1. pure_i32_pair(i32, i32) -> i32
    let mut sig_i32 = module.make_signature();
    sig_i32.params.push(AbiParam::new(types::I32));
    sig_i32.params.push(AbiParam::new(types::I32));
    sig_i32.returns.push(AbiParam::new(types::I32));
    let id_i32 = module
        .declare_function("pure_i32_pair", Linkage::Export, &sig_i32)
        .expect("declare pure_i32_pair");
    ctx.func.signature = sig_i32;
    ctx.func.name = UserFuncName::user(0, id_i32.as_u32());
    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let a = bcx.block_params(entry)[0];
        let b = bcx.block_params(entry)[1];
        let prod = bcx.ins().imul(a, b);
        let res = bcx.ins().iadd_imm_s(prod, 17);
        bcx.ins().return_(&[res]);
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }
    ctx.compile(module.isa(), &mut ctrl).expect("compile pure_i32_pair");
    module.define_function(id_i32, &mut ctx).expect("define pure_i32_pair");
    module.clear_context(&mut ctx);

    // 2. ctx_i64_0(*mut u8) -> i64 (loads an i64 stored at *ctx)
    let mut sig_ctx0 = module.make_signature();
    sig_ctx0.params.push(AbiParam::new(ptr_ty));
    sig_ctx0.returns.push(AbiParam::new(types::I64));
    let id_ctx0 = module
        .declare_function("ctx_i64_0", Linkage::Export, &sig_ctx0)
        .expect("declare ctx_i64_0");
    ctx.func.signature = sig_ctx0;
    ctx.func.name = UserFuncName::user(0, id_ctx0.as_u32());
    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let p = bcx.block_params(entry)[0];
        let v = bcx.ins().load(types::I64, cranelift_codegen::ir::MachMemFlags::trusted(), p, 0);
        let out = bcx.ins().iadd_imm_s(v, 100);
        bcx.ins().return_(&[out]);
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }
    ctx.compile(module.isa(), &mut ctrl).expect("compile ctx_i64_0");
    module.define_function(id_ctx0, &mut ctx).expect("define ctx_i64_0");
    module.clear_context(&mut ctx);

    // 3. ctx_i64_1(*mut u8, i64) -> i64
    let mut sig_ctx1 = module.make_signature();
    sig_ctx1.params.push(AbiParam::new(ptr_ty));
    sig_ctx1.params.push(AbiParam::new(types::I64));
    sig_ctx1.returns.push(AbiParam::new(types::I64));
    let id_ctx1 = module
        .declare_function("ctx_i64_1", Linkage::Export, &sig_ctx1)
        .expect("declare ctx_i64_1");
    ctx.func.signature = sig_ctx1;
    ctx.func.name = UserFuncName::user(0, id_ctx1.as_u32());
    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let p = bcx.block_params(entry)[0];
        let arg1 = bcx.block_params(entry)[1];
        let v = bcx.ins().load(types::I64, cranelift_codegen::ir::MachMemFlags::trusted(), p, 0);
        let out = bcx.ins().iadd(v, arg1);
        bcx.ins().return_(&[out]);
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }
    ctx.compile(module.isa(), &mut ctrl).expect("compile ctx_i64_1");
    module.define_function(id_ctx1, &mut ctx).expect("define ctx_i64_1");
    module.clear_context(&mut ctx);

    module.finish().emit().expect("emit abi_coverage")
}

#[test]
fn cached_dot_o_pure_math_and_negative_controls() {
    let math_ir = pure_branch_math_ir();
    let compiler = AotObjectCompiler::new();
    let math_o = compiler
        .compile_batch_to_object("pure_math", &[("math_branch", &math_ir, 2)])
        .expect("compile pure math");
    let loaded_math =
        LoadedObject::from_bytes(&math_o, &HookSymbolTable::new()).expect("load pure math .o");

    for (a, b) in [(9, 15), (14, 21), (20, 7), (-4, -1), (0, 1)] {
        let expected = if a < b {
            (a * 7 + b) / 3 + (a % 5)
        } else {
            a * a - b
        };
        let actual = unsafe {
            loaded_math.call_ctx_i32_arg2(
                "mchyper_mod_0_math_branch",
                std::ptr::null_mut(),
                a,
                b,
            )
        }
        .expect("call math_branch");
        assert_eq!(actual, expected, "math_branch({a}, {b})");
    }

    // Cover call_i32_i32_to_i32, call_ctx_i64, call_ctx_i64_arg1, and SymbolNotFound.
    let abi_o = build_abi_coverage_object();
    let loaded_abi =
        LoadedObject::from_bytes(&abi_o, &HookSymbolTable::new()).expect("load abi_coverage .o");
    assert_eq!(
        unsafe { loaded_abi.call_i32_i32_to_i32("pure_i32_pair", 11, 9) },
        Ok(11 * 9 + 17)
    );
    let mut state: i64 = 123_456_789_012;
    let ctx_ptr = std::ptr::from_mut(&mut state).cast::<u8>();
    assert_eq!(
        unsafe { loaded_abi.call_ctx_i64("ctx_i64_0", ctx_ptr) },
        Ok(123_456_789_112)
    );
    assert_eq!(
        unsafe { loaded_abi.call_ctx_i64_arg1("ctx_i64_1", ctx_ptr, 888) },
        Ok(123_456_789_900)
    );

    // Negative control 1: SymbolNotFound.
    assert!(matches!(
        unsafe { loaded_abi.call_i32_i32_to_i32("does_not_exist", 1, 2) },
        Err(ObjectLoadError::SymbolNotFound(_))
    ));
    assert!(matches!(
        unsafe { loaded_abi.call_ctx_i64("missing_sym", ctx_ptr) },
        Err(ObjectLoadError::SymbolNotFound(_))
    ));
    assert!(matches!(
        unsafe { loaded_abi.call_ctx_i64_arg1("missing_sym", ctx_ptr, 1) },
        Err(ObjectLoadError::SymbolNotFound(_))
    ));

    // Negative control 2: Missing required hook -> UnresolvedSymbol.
    let pipe_ir = pipe_energy_tick_func();
    let pipe_o = compiler
        .compile_batch_to_object("missing_hook_mod", &[("pipe_energy_tick", &pipe_ir, 2)])
        .expect("compile pipe_ir");
    let missing_err = LoadedObject::from_bytes(&pipe_o, &HookSymbolTable::new())
        .expect_err("empty hook table must reject unresolved external hooks");
    assert!(
        matches!(missing_err, ObjectLoadError::UnresolvedSymbol(_)),
        "expected UnresolvedSymbol, got {missing_err:?}"
    );

    // Negative control 3: Truncated / garbage bytes -> Parse(_).
    let parse_err = LoadedObject::from_bytes(b"NOT_AN_OBJECT_FILE_1234", &HookSymbolTable::new())
        .expect_err("garbage bytes must fail closed");
    assert!(
        matches!(parse_err, ObjectLoadError::Parse(_)),
        "expected Parse, got {parse_err:?}"
    );

    // Negative control 4: Empty object with no executable sections -> NoExecutableSections.
    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").expect("is_pic");
    let isa = cranelift_native::builder()
        .expect("native isa")
        .finish(settings::Flags::new(flag_builder))
        .expect("finish isa");
    let empty_o = ObjectModule::new(
        ObjectBuilder::new(isa, "empty_obj".to_string(), default_libcall_names())
            .expect("empty builder"),
    )
    .finish()
    .emit()
    .expect("emit empty obj");
    let empty_err = LoadedObject::from_bytes(&empty_o, &HookSymbolTable::new())
        .expect_err("empty .o must reject with NoExecutableSections");
    assert!(
        matches!(empty_err, ObjectLoadError::NoExecutableSections),
        "expected NoExecutableSections, got {empty_err:?}"
    );
}

extern "C" fn stub_dynamic_hook(_ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    0
}

#[test]
fn real_atm10_jar_dot_o_loads_and_resolves_from_disk() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real ATM10 jar object_loader proof");
        return;
    }

    let mut jars: Vec<PathBuf> = std::fs::read_dir(mods_dir)
        .expect("read atm10 mods dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                && p.metadata()
                    .is_ok_and(|m| (50_000..=400_000).contains(&m.len()))
        })
        .collect();
    jars.sort_by_key(|p| p.metadata().map_or(u64::MAX, |m| m.len()));
    assert!(!jars.is_empty(), "found small ATM10 mod jars");

    let cache_dir = temp_dir("atm10-jar-load");
    let mut compiled_receipt = None;
    for jar in jars.into_iter().take(12) {
        let req = PackAotRequest::new(
            vec![jar],
            cache_dir.clone(),
            sha256(b"wave24a-atm10-loader"),
            BTreeSet::new(),
            1,
        );
        let summary = compile_pack_jars_parallel_with_policy(&req, &ColdCompilePolicy::default())
            .expect("compile single ATM10 jar");
        if let Some(receipt) = summary.per_jar.into_iter().next()
            && receipt.methods_compiled > 0
        {
            compiled_receipt = Some(receipt);
            break;
        }
    }
    let receipt = compiled_receipt.expect("at least one small ATM10 jar compiled methods");
    let o_bytes = std::fs::read(&receipt.object_path).expect("read ATM10 .o from disk");

    // Bind standard McRuntime hooks plus stubs for hashed method/field hooks.
    let mut hooks = build_mc_hook_table();
    let parsed = object::File::parse(&*o_bytes).expect("parse ATM10 .o");
    for sym in parsed.symbols() {
        if sym.is_undefined()
            && let Ok(name) = sym.name()
            && !name.is_empty()
            && hooks.get(name).is_none()
        {
            hooks.insert(name, stub_dynamic_hook as *const u8);
        }
    }

    let loaded = LoadedObject::from_bytes(&o_bytes, &hooks).expect("load ATM10 jar .o");
    assert!(loaded.code_bytes() > 0);
    assert_eq!(loaded.symbol_count(), receipt.methods_compiled);
    let first_sym = loaded.symbol_names()[0];
    let ptr = loaded.lookup_ptr(first_sym).expect("first symbol ptr");
    assert_eq!(
        region::query(ptr).expect("query protection").protection(),
        Protection::READ_EXECUTE
    );

    println!(
        "object_loader_atm10: jar={} o_bytes={} code_bytes={} symbols={} trampolines={}",
        receipt.jar_name,
        o_bytes.len(),
        loaded.code_bytes(),
        loaded.symbol_count(),
        loaded.trampolines_built()
    );

    let _cleanup = std::fs::remove_dir_all(&cache_dir);
}
