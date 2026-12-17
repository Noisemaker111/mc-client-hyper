//! Phase 25 Wave 25A proof: zero-Cranelift warm `CachedObjectExecutor`
//! over `AotSymbolManifest` (`manifest.mchaot`) + `LoadedObject` W^X `.o`
//! loading.
//!
//! Proves:
//! 1. Warm `CachedObjectExecutor::open` reads `manifest.mchaot` in O(1)
//!    with `loaded_object_count() == 0` (zero Cranelift, zero eager `.o`
//!    loads). Calling Object A's 500-tick item+FE pipe lazily maps Object
//!    A once (`loaded_object_count() == 1`) with exact per-tick
//!    conservation and bit-identical IR-interpreter parity; calling
//!    Object B's pure arithmetic mod symbol lazily maps Object B once
//!    (`loaded_object_count() == 2`).
//! 2. Fail-closed negative controls for missing symbol, missing/corrupt
//!    `.o` file, corrupt/missing manifest, and `..` / outside-root path
//!    traversal.
//! 3. Real ATM10 multi-jar `compile_pack_with_manifest` -> warm
//!    `CachedObjectExecutor::open` + lazy `.o` load (skipped gracefully
//!    when `/srv/t3/.mmt/packs/atm10-8.7/server/mods` is absent).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MachMemFlags, UserFuncName, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use mchyper_aot::IrFunc;
use mchyper_aot::cached_executor::{CachedExecError, CachedObjectExecutor, MANIFEST_FILENAME};
use mchyper_aot::cranelift_jit::{
    HOOK_CAP_EXTRACT_ITEM, HOOK_CAP_GET_HANDLER, HOOK_CAP_INSERT_ITEM,
    HOOK_CAP_WORLD_GET_BLOCK, HOOK_ENERGY_EXTRACT, HOOK_ENERGY_GET_HANDLER, HOOK_ENERGY_RECEIVE,
    HOOK_HASHSET_ADD, HOOK_HASHSET_CONTAINS, HOOK_HASHSET_NEW, ptr_hooks_to_fn_hooks,
    register_mc_and_extended_hooks,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx, merge_interp_hooks};
use mchyper_aot::object_aot::{
    AotObjectCompiler, AotSymbolEntry, AotSymbolManifest, PackAotRequest,
    compile_pack_with_manifest,
};
use mchyper_aot::object_loader::{HookSymbolTable, ObjectLoadError};
use mchyper_core::{BlockPos, ShapeHash};
use mchyper_ir::sha256::sha256;
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::energy_fluid_thunks::register_all_extended_hooks;
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, JValue};
use mchyper_jvmrt_core::mc_thunks::{McRuntime, mc_thunk_hooks};
use mchyper_jvmrt_core::opt_hooks::opt_host_hooks;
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
        "mchyper-cached-exec-{tag}-{}-{nanos}",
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

fn pipe_energy_tick_func() -> IrFunc {
    let mut func = IrFunc::new("pipe_energy_tick", IrType::I32, ShapeHash::new([25; 8]));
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

fn build_math_and_ctx_object() -> Vec<u8> {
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
        ObjectBuilder::new(isa, "math_mod_obj".to_string(), default_libcall_names())
            .expect("object builder"),
    );

    let ptr_ty = module.isa().pointer_type();
    let mut ctx = module.make_context();
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut ctrl = ControlPlane::default();

    // 1. mod_scale_add(a: i32, b: i32) -> i32 = (a * 13) + (b * 5) + 7
    let mut sig_i32 = module.make_signature();
    sig_i32.params.push(AbiParam::new(types::I32));
    sig_i32.params.push(AbiParam::new(types::I32));
    sig_i32.returns.push(AbiParam::new(types::I32));
    let id_scale = module
        .declare_function("mod_scale_add", Linkage::Export, &sig_i32)
        .expect("declare mod_scale_add");
    ctx.func.signature = sig_i32;
    ctx.func.name = UserFuncName::user(0, id_scale.as_u32());
    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let a = bcx.block_params(entry)[0];
        let b = bcx.block_params(entry)[1];
        let a_scaled = bcx.ins().imul_imm_s(a, 13);
        let b_scaled = bcx.ins().imul_imm_s(b, 5);
        let sum = bcx.ins().iadd(a_scaled, b_scaled);
        let res = bcx.ins().iadd_imm_s(sum, 7);
        bcx.ins().return_(&[res]);
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }
    ctx.compile(module.isa(), &mut ctrl).expect("compile mod_scale_add");
    module.define_function(id_scale, &mut ctx).expect("define mod_scale_add");
    module.clear_context(&mut ctx);

    // 2. mod_ctx_bonus(*mut u8) -> i64 = (*ctx as i64) + 420
    let mut sig_ctx0 = module.make_signature();
    sig_ctx0.params.push(AbiParam::new(ptr_ty));
    sig_ctx0.returns.push(AbiParam::new(types::I64));
    let id_ctx0 = module
        .declare_function("mod_ctx_bonus", Linkage::Export, &sig_ctx0)
        .expect("declare mod_ctx_bonus");
    ctx.func.signature = sig_ctx0;
    ctx.func.name = UserFuncName::user(0, id_ctx0.as_u32());
    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let p = bcx.block_params(entry)[0];
        let v = bcx.ins().load(types::I64, MachMemFlags::trusted(), p, 0);
        let out = bcx.ins().iadd_imm_s(v, 420);
        bcx.ins().return_(&[out]);
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }
    ctx.compile(module.isa(), &mut ctrl).expect("compile mod_ctx_bonus");
    module.define_function(id_ctx0, &mut ctx).expect("define mod_ctx_bonus");
    module.clear_context(&mut ctx);

    // 3. mod_ctx_accum(*mut u8, delta: i64) -> i64 = (*ctx as i64) + delta * 3
    let mut sig_ctx1 = module.make_signature();
    sig_ctx1.params.push(AbiParam::new(ptr_ty));
    sig_ctx1.params.push(AbiParam::new(types::I64));
    sig_ctx1.returns.push(AbiParam::new(types::I64));
    let id_ctx1 = module
        .declare_function("mod_ctx_accum", Linkage::Export, &sig_ctx1)
        .expect("declare mod_ctx_accum");
    ctx.func.signature = sig_ctx1;
    ctx.func.name = UserFuncName::user(0, id_ctx1.as_u32());
    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let p = bcx.block_params(entry)[0];
        let delta = bcx.block_params(entry)[1];
        let v = bcx.ins().load(types::I64, MachMemFlags::trusted(), p, 0);
        let scaled = bcx.ins().imul_imm_s(delta, 3);
        let out = bcx.ins().iadd(v, scaled);
        bcx.ins().return_(&[out]);
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }
    ctx.compile(module.isa(), &mut ctrl).expect("compile mod_ctx_accum");
    module.define_function(id_ctx1, &mut ctx).expect("define mod_ctx_accum");
    module.clear_context(&mut ctx);

    module.finish().emit().expect("emit math_mod_obj")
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
fn zero_cranelift_two_object_pack_warm_execution_500_ticks() {
    let cache_dir = temp_dir("two-obj-warm");
    let pipe_ir = pipe_energy_tick_func();

    // Phase 1 (Cold): compile Object A (pipe mod) + Object B (pure math/ctx),
    // write MCHAOT01 manifest indexing both, and drop ALL Cranelift compilers.
    {
        let compiler = AotObjectCompiler::new();
        let pipe_bytes = compiler
            .compile_batch_to_object("pipe_mod", &[("pipe_energy_tick", &pipe_ir, 2)])
            .expect("compile Object A (pipe)");
        std::fs::write(cache_dir.join("pipe_mod.o"), &pipe_bytes).expect("write pipe_mod.o");

        let math_bytes = build_math_and_ctx_object();
        std::fs::write(cache_dir.join("math_mod.o"), &math_bytes).expect("write math_mod.o");

        let manifest = AotSymbolManifest::from_entries(vec![
            AotSymbolEntry {
                jar_name: "pipe-mod.jar".into(),
                class_name: "mod/pipe/EnergyPipe".into(),
                method_name: "tick".into(),
                symbol_name: "mchyper_mod_0_pipe_energy_tick".into(),
                shape_hash: [11u8; 8],
                object_file: "pipe_mod.o".into(),
            },
            AotSymbolEntry {
                jar_name: "math-mod.jar".into(),
                class_name: "mod/math/Scaler".into(),
                method_name: "scaleAdd".into(),
                symbol_name: "mod_scale_add".into(),
                shape_hash: [22u8; 8],
                object_file: "math_mod.o".into(),
            },
            AotSymbolEntry {
                jar_name: "math-mod.jar".into(),
                class_name: "mod/math/Scaler".into(),
                method_name: "ctxBonus".into(),
                symbol_name: "mod_ctx_bonus".into(),
                shape_hash: [33u8; 8],
                object_file: "math_mod.o".into(),
            },
            AotSymbolEntry {
                jar_name: "math-mod.jar".into(),
                class_name: "mod/math/Scaler".into(),
                method_name: "ctxAccum".into(),
                symbol_name: "mod_ctx_accum".into(),
                shape_hash: [44u8; 8],
                object_file: "math_mod.o".into(),
            },
        ]);
        manifest
            .save_to_file(&cache_dir.join(MANIFEST_FILENAME))
            .expect("save MCHAOT01 manifest");
    }

    // Phase 2 (Warm, ZERO Cranelift): open cache_dir and verify lazy loading.
    let hooks = build_mc_hook_table();
    let mut executor =
        CachedObjectExecutor::open(&cache_dir, hooks).expect("open warm cache_dir");
    assert_eq!(executor.symbol_count(), 4);
    assert_eq!(
        executor.loaded_object_count(),
        0,
        "warm open must not eagerly load any .o files"
    );
    assert!(executor.contains_symbol("mchyper_mod_0_pipe_energy_tick"));
    assert!(executor.contains_symbol("mod/pipe/EnergyPipe::tick"));
    assert!(executor.contains_symbol("mod_scale_add"));
    assert!(!executor.contains_symbol("unknown_symbol"));

    // Execute Object A's pipe tick 500 times over live McRuntime.
    let mut native = make_pipe_runtime();
    let mut native_returns = Vec::with_capacity(500);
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
            executor.call_ctx_i32_arg2(
                "mchyper_mod_0_pipe_energy_tick",
                ctx,
                native.src_pos,
                native.dst_pos,
            )
        }
        .expect("call Object A pipe tick");

        assert_eq!(
            executor.loaded_object_count(),
            1,
            "only Object A must be loaded after pipe tick {tick}"
        );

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
        assert_eq!(src_now + dst_now, TOTAL_ITEMS, "tick {tick} conservation");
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
    assert_eq!(prev_src_items, 0);
    assert_eq!(prev_dst_items, TOTAL_ITEMS);
    assert_eq!(total_moved, TOTAL_ITEMS);
    assert_eq!(
        native.runtime.energy_fluid_table.energy_storages[(native.src_energy_h - 1) as usize]
            .stored,
        0
    );
    assert_eq!(
        native.runtime.energy_fluid_table.energy_storages[(native.dst_energy_h - 1) as usize]
            .stored,
        TOTAL_FE
    );

    // Bit-identical parity against IR interpreter.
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
            &pipe_ir,
            &[twin.src_pos, twin.dst_pos],
            ctx,
            &interp_hooks,
            200_000,
        )
        .expect("eval_ir_with_ctx");
        assert_eq!(val, IrRuntimeVal::I32(expected), "tick {tick} parity");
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

    // Call Object B's pure arithmetic + i64 ctx symbols -> lazy-loads Object B once.
    let scaled = unsafe { executor.call_i32_i32_to_i32("mod_scale_add", 9, 4) }
        .expect("call Object B mod_scale_add");
    assert_eq!(scaled, 9 * 13 + 4 * 5 + 7);
    assert_eq!(executor.loaded_object_count(), 2);

    let mut state: i64 = 10_000;
    let state_ptr = std::ptr::from_mut(&mut state).cast::<u8>();
    assert_eq!(
        unsafe { executor.call_ctx_i64("mod_ctx_bonus", state_ptr) }.expect("mod_ctx_bonus"),
        10_420
    );
    assert_eq!(
        unsafe { executor.call_ctx_i64_arg1("mod_ctx_accum", state_ptr, 25) }
            .expect("mod_ctx_accum"),
        10_075
    );
    assert_eq!(executor.loaded_object_count(), 2);
    assert_eq!(executor.preload_all().expect("preload_all"), 2);

    println!(
        "cached_executor_proof: symbols={} loaded_objects={} ticks=500 moved={} parity=EXACT",
        executor.symbol_count(),
        executor.loaded_object_count(),
        total_moved
    );

    let _cleanup = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn fail_closed_missing_symbol_missing_file_and_path_traversal() {
    let cache_dir = temp_dir("fail-closed");
    let valid_math = build_math_and_ctx_object();
    std::fs::write(cache_dir.join("valid_math.o"), &valid_math).expect("write valid_math.o");
    std::fs::write(cache_dir.join("corrupt.o"), b"NOT_AN_OBJECT_BYTES")
        .expect("write corrupt.o");

    // Place a real object OUTSIDE cache_dir to prove path traversal & absolute escape fail closed.
    let outside_dir = temp_dir("outside-escape");
    let outside_o = outside_dir.join("escape.o");
    std::fs::write(&outside_o, &valid_math).expect("write outside escape.o");

    let manifest = AotSymbolManifest::from_entries(vec![
        AotSymbolEntry {
            jar_name: "ok.jar".into(),
            class_name: "mod/Ok".into(),
            method_name: "scale".into(),
            symbol_name: "mod_scale_add".into(),
            shape_hash: [1u8; 8],
            object_file: "valid_math.o".into(),
        },
        AotSymbolEntry {
            jar_name: "missing.jar".into(),
            class_name: "mod/Missing".into(),
            method_name: "fn".into(),
            symbol_name: "missing_file_sym".into(),
            shape_hash: [2u8; 8],
            object_file: "does_not_exist.o".into(),
        },
        AotSymbolEntry {
            jar_name: "corrupt.jar".into(),
            class_name: "mod/Corrupt".into(),
            method_name: "fn".into(),
            symbol_name: "corrupt_file_sym".into(),
            shape_hash: [3u8; 8],
            object_file: "corrupt.o".into(),
        },
        AotSymbolEntry {
            jar_name: "evil1.jar".into(),
            class_name: "mod/Evil1".into(),
            method_name: "fn".into(),
            symbol_name: "traversal_dotdot_sym".into(),
            shape_hash: [4u8; 8],
            object_file: "../escape.o".into(),
        },
        AotSymbolEntry {
            jar_name: "evil2.jar".into(),
            class_name: "mod/Evil2".into(),
            method_name: "fn".into(),
            symbol_name: "traversal_nested_sym".into(),
            shape_hash: [5u8; 8],
            object_file: "sub/../../escape.o".into(),
        },
        AotSymbolEntry {
            jar_name: "evil3.jar".into(),
            class_name: "mod/Evil3".into(),
            method_name: "fn".into(),
            symbol_name: "traversal_backslash_sym".into(),
            shape_hash: [6u8; 8],
            object_file: "..\\escape.o".into(),
        },
        AotSymbolEntry {
            jar_name: "evil4.jar".into(),
            class_name: "mod/Evil4".into(),
            method_name: "fn".into(),
            symbol_name: "outside_abs_sym".into(),
            shape_hash: [7u8; 8],
            object_file: outside_o.to_string_lossy().into_owned(),
        },
    ]);

    let mut executor =
        CachedObjectExecutor::from_manifest(&cache_dir, manifest, HookSymbolTable::new());
    assert_eq!(executor.loaded_object_count(), 0);

    // 1. Nonexistent symbol -> SymbolNotInManifest.
    let missing_sym_err = executor
        .ensure_loaded_for_symbol("never_indexed_sym")
        .expect_err("nonexistent symbol must fail closed");
    assert!(
        matches!(missing_sym_err, CachedExecError::SymbolNotInManifest(ref s) if s == "never_indexed_sym"),
        "expected SymbolNotInManifest, got {missing_sym_err:?}"
    );

    // 2. Missing .o on disk -> MissingObjectFile.
    let missing_file_err = executor
        .ensure_loaded_for_symbol("missing_file_sym")
        .expect_err("missing .o must fail closed");
    assert!(
        matches!(missing_file_err, CachedExecError::MissingObjectFile(_)),
        "expected MissingObjectFile, got {missing_file_err:?}"
    );

    // 3. Corrupt .o on disk -> ObjectLoad(Parse(_)).
    let corrupt_err = executor
        .ensure_loaded_for_symbol("corrupt_file_sym")
        .expect_err("corrupt .o must fail closed");
    assert!(
        matches!(
            corrupt_err,
            CachedExecError::ObjectLoad(ObjectLoadError::Parse(_))
        ),
        "expected ObjectLoad(Parse), got {corrupt_err:?}"
    );

    // 4. Path traversal & outside-cache_dir absolute path -> Manifest(_).
    for evil_sym in [
        "traversal_dotdot_sym",
        "traversal_nested_sym",
        "traversal_backslash_sym",
        "outside_abs_sym",
    ] {
        let err = executor
            .ensure_loaded_for_symbol(evil_sym)
            .expect_err("path traversal must fail closed");
        assert!(
            matches!(err, CachedExecError::Manifest(_)),
            "expected Manifest error for `{evil_sym}`, got {err:?}"
        );
    }
    assert_eq!(
        executor.loaded_object_count(),
        0,
        "failed loads must never populate cache"
    );

    // Valid symbol still loads cleanly after negative checks.
    let out = unsafe { executor.call_i32_i32_to_i32("mod_scale_add", 3, 2) }
        .expect("valid symbol succeeds");
    assert_eq!(out, 3 * 13 + 2 * 5 + 7);
    assert_eq!(executor.loaded_object_count(), 1);

    // Missing / corrupt manifest on open() fails closed cleanly.
    let missing_manifest_err = CachedObjectExecutor::open(&cache_dir, HookSymbolTable::new())
        .expect_err("missing manifest.mchaot must fail closed");
    assert!(matches!(missing_manifest_err, CachedExecError::Io(_)));

    std::fs::write(cache_dir.join(MANIFEST_FILENAME), b"MCHAOT01_BROKEN")
        .expect("write corrupt manifest");
    let corrupt_manifest_err = CachedObjectExecutor::open(&cache_dir, HookSymbolTable::new())
        .expect_err("corrupt manifest.mchaot must fail closed");
    assert!(matches!(corrupt_manifest_err, CachedExecError::Manifest(_)));

    let _cleanup1 = std::fs::remove_dir_all(&cache_dir);
    let _cleanup2 = std::fs::remove_dir_all(&outside_dir);
}

extern "C" fn stub_dynamic_hook(_ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    0
}

#[test]
fn real_atm10_multi_jar_manifest_warm_open_and_lazy_load() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real ATM10 multi-jar warm executor proof");
        return;
    }

    let mut jars: Vec<PathBuf> = std::fs::read_dir(mods_dir)
        .expect("read atm10 mods dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                && p.metadata()
                    .is_ok_and(|m| (50_000..=300_000).contains(&m.len()))
        })
        .collect();
    jars.sort_by_key(|p| p.metadata().map_or(u64::MAX, |m| m.len()));
    assert!(jars.len() >= 2, "need >= 2 small ATM10 jars");

    // Pick 2 small jars that yield compiled native symbols.
    let probe_dir = temp_dir("atm10-probe");
    let mut selected_jars = Vec::new();
    for jar in jars.into_iter().take(12) {
        let req = PackAotRequest::new(
            vec![jar.clone()],
            probe_dir.clone(),
            sha256(b"wave25a-atm10-probe"),
            BTreeSet::new(),
            1,
        );
        let (summary, _) = compile_pack_with_manifest(&req).expect("probe ATM10 jar");
        if summary.methods_compiled > 0 {
            selected_jars.push(jar);
            if selected_jars.len() == 2 {
                break;
            }
        }
    }
    let _cleanup_probe = std::fs::remove_dir_all(&probe_dir);
    assert_eq!(selected_jars.len(), 2, "found 2 compilable small ATM10 jars");

    let cache_dir = temp_dir("atm10-warm");
    let expected_symbols = {
        let req = PackAotRequest::new(
            selected_jars,
            cache_dir.clone(),
            sha256(b"wave25a-atm10-warm"),
            BTreeSet::new(),
            2,
        );
        let (summary, manifest) =
            compile_pack_with_manifest(&req).expect("compile 2 ATM10 jars with manifest");
        assert_eq!(summary.jars_processed, 2);
        assert!(!manifest.is_empty());
        manifest.len()
    };

    // Populate HookSymbolTable with MC hooks plus stubs for hashed dynamic hooks in the .o files.
    let mut hooks = build_mc_hook_table();
    for entry in std::fs::read_dir(&cache_dir)
        .expect("read cache_dir")
        .flatten()
    {
        let p = entry.path();
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("o")) {
            let bytes = std::fs::read(&p).expect("read cached .o");
            let parsed = object::File::parse(&*bytes).expect("parse cached .o");
            for sym in parsed.symbols() {
                if sym.is_undefined()
                    && let Ok(name) = sym.name()
                    && !name.is_empty()
                    && hooks.get(name).is_none()
                {
                    hooks.insert(name, stub_dynamic_hook as *const u8);
                }
            }
        }
    }

    let mut executor =
        CachedObjectExecutor::open(&cache_dir, hooks).expect("warm open ATM10 cache");
    assert_eq!(executor.symbol_count(), expected_symbols);
    assert!(executor.symbol_count() > 0);
    assert_eq!(executor.loaded_object_count(), 0);

    let first_symbol = executor.manifest().entries()[0].symbol_name.clone();
    let (loaded, resolved) = executor
        .ensure_loaded_for_symbol(&first_symbol)
        .expect("lazy load first ATM10 .o");
    assert_eq!(resolved, first_symbol);
    let ptr = loaded.lookup_ptr(&resolved).expect("resolved symbol ptr");
    assert_eq!(
        region::query(ptr).expect("query protection").protection(),
        Protection::READ_EXECUTE
    );
    assert_eq!(executor.loaded_object_count(), 1);

    println!(
        "cached_executor_atm10: jars=2 symbols={} loaded_objects={}",
        executor.symbol_count(),
        executor.loaded_object_count()
    );

    let _cleanup = std::fs::remove_dir_all(&cache_dir);
}
