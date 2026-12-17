//! Phase 13 Wave 13B proof: Cranelift-compiled native x86-64 code
//! (zero JVM, zero interpreter) executes a 500-tick item-pipe loop
//! over the pure-Rust stdlib (`501..=515`) and `Level` /
//! `BlockEntity` / `IItemHandler` capability hooks (`520..=532`),
//! with exact per-tick item conservation and a bit-identical
//! reference-interpreter twin. Also proves bulk multi-jar ATM10
//! native ELF `.o` AOT compilation with instant warm disk-cache
//! reloads.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::{
    CraneliftCompiler, HOOK_CAP_EXTRACT_ITEM, HOOK_CAP_GET_HANDLER, HOOK_CAP_INSERT_ITEM,
    HOOK_CAP_WORLD_GET_BLOCK, HOOK_HASHSET_ADD, HOOK_HASHSET_CONTAINS, HOOK_HASHSET_NEW,
    HOOK_STR_CONCAT, HOOK_STR_EQUALS, HOOK_STR_HASH, JitError, HostHookFn,
    ptr_hooks_to_fn_hooks, register_mc_and_extended_hooks,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx, merge_interp_hooks};
use mchyper_aot::object_aot::{AotDiskCache, AotObjectCompiler};
use mchyper_core::{BlockPos, ShapeHash};
use mchyper_ir::classfile::{ParsedClass, extract_jar_classes, lift_class_method, parse_class};
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::capability_thunks::{ItemSlot, register_all_extended_hooks};
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, JValue};
use mchyper_jvmrt_core::mc_thunks::{McRuntime, mc_thunk_hooks};
use mchyper_jvmrt_core::opt_hooks::opt_host_hooks;
use mchyper_jvmrt_core::stdlib_thunks::java_string_hash_code;

fn push(func: &mut IrFunc, block: u32, inst: IrInst) {
    assert!(func.push_inst(block, inst), "push to block {block}");
}

fn inst(func: &mut IrFunc, block: u32, result: Option<IrValue>, ty: IrType, op: IrOp) {
    push(func, block, IrInst::new(result, ty, op));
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

/// `pipe_tick_native(src_pos_handle, dst_pos_handle) -> moved`:
/// reads both block states, looks up both handlers, records each
/// visited slot in a fresh `HashSet`, then extracts/inserts per
/// slot (amounts ride the runtime pending words).
fn pipe_tick_func() -> IrFunc {
    let mut func = IrFunc::new("pipe_tick_native", IrType::I32, ShapeHash::new([13; 8]));
    let entry = func.add_block();
    let check_dst = func.add_block();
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
    let slots = const_i32(&mut func, entry, 16);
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
    inst(
        &mut func,
        check_dst,
        Some(dst_bad),
        IrType::Bool,
        IrOp::Le(dst_block, zero),
    );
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

    let src_h = call_host(
        &mut func,
        handlers,
        HOOK_CAP_GET_HANDLER,
        IrType::I32,
        Some(src_pos),
        None,
    );
    let src_h_bad = func.alloc_value();
    inst(
        &mut func,
        handlers,
        Some(src_h_bad),
        IrType::Bool,
        IrOp::Le(src_h, zero),
    );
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
    inst(
        &mut func,
        check_dst_h,
        Some(dst_h_bad),
        IrType::Bool,
        IrOp::Le(dst_h, zero),
    );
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
    inst(
        &mut func,
        do_visit,
        Some(empty),
        IrType::Bool,
        IrOp::Le(extracted, zero),
    );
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
    inst(
        &mut func,
        do_insert,
        Some(delta),
        IrType::I32,
        IrOp::Sub(extracted, remainder),
    );
    inst(
        &mut func,
        do_insert,
        Some(moved),
        IrType::I32,
        IrOp::Add(moved, delta),
    );
    inst(&mut func, do_insert, None, IrType::Void, IrOp::Jump(inc));

    inst(&mut func, inc, Some(i), IrType::I32, IrOp::Add(i, one));
    inst(&mut func, inc, None, IrType::Void, IrOp::Jump(head));

    inst(&mut func, exit, None, IrType::Void, IrOp::Ret(moved));
    inst(&mut func, exit_zero, None, IrType::Void, IrOp::Ret(zero));
    func
}

const ITEM_ID: i32 = 7;
const SLOT_COUNT: i32 = 16;
const TOTAL_ITEMS: i32 = 1000;
const PER_TICK_AMOUNT: i32 = 2;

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

struct PipeSetup {
    runtime: McRuntime,
    src_pos_handle: i32,
    dst_pos_handle: i32,
    src_handler: i32,
    dst_handler: i32,
}

/// Live runtime: source chest at (0,64,0) holding 15x64 + 40 = 1000
/// items of id 7, empty 16-slot drawer at (5,64,0).
fn make_pipe_runtime() -> PipeSetup {
    let mut runtime = McRuntime::new();
    let src_pos_handle = blockpos_handle(&mut runtime, 0, 64, 0);
    let dst_pos_handle = blockpos_handle(&mut runtime, 5, 64, 0);
    let src_pos = BlockPos::new(0, 64, 0);
    let dst_pos = BlockPos::new(5, 64, 0);
    runtime.capability_table.set_block(src_pos, 111);
    runtime.capability_table.set_block(dst_pos, 222);
    let src_handler = runtime
        .capability_table
        .attach_handler(src_pos, SLOT_COUNT)
        .expect("attach source handler");
    let dst_handler = runtime
        .capability_table
        .attach_handler(dst_pos, SLOT_COUNT)
        .expect("attach dest handler");
    for slot in 0..15 {
        assert_eq!(
            runtime
                .capability_table
                .insert_item(src_handler, slot, ITEM_ID, 64, false),
            Some(0),
            "fill source slot {slot}"
        );
    }
    assert_eq!(
        runtime
            .capability_table
            .insert_item(src_handler, 15, ITEM_ID, 40, false),
        Some(0),
        "fill source slot 15"
    );
    assert_eq!(
        runtime.capability_table.total_items(src_handler),
        Some(TOTAL_ITEMS)
    );
    assert_eq!(runtime.capability_table.total_items(dst_handler), Some(0));
    // Capability insert/extract ride the pending words: amount 2,
    // not simulating; the extracted item id lands in pending_key
    // and feeds the paired insert.
    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = PER_TICK_AMOUNT;
    PipeSetup {
        runtime,
        src_pos_handle,
        dst_pos_handle,
        src_handler,
        dst_handler,
    }
}

fn total(runtime: &McRuntime, handler: i32) -> i32 {
    runtime
        .capability_table
        .total_items(handler)
        .expect("handler total")
}

fn slots_of(runtime: &McRuntime, handler: i32) -> Vec<ItemSlot> {
    runtime
        .capability_table
        .handler(handler)
        .expect("handler")
        .slots
        .clone()
}

fn reset_pending(runtime: &mut McRuntime) {
    runtime.pending_slot = 0;
    runtime.pending_key = 0;
    runtime.pending_value = PER_TICK_AMOUNT;
}

#[test]
fn native_pipe_tick_500_ticks_exact_conservation_and_interp_twin_parity() {
    // The merged table must cover all three ranges exactly once.
    let merged = register_mc_and_extended_hooks(
        mc_thunk_hooks(),
        opt_host_hooks(),
        register_all_extended_hooks(),
    );
    let ids: BTreeSet<u32> = merged.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids.len(), merged.len(), "merged hook ids are unique");
    for (lo, hi, label) in [(301, 334, "mc"), (402, 411, "opt"), (501, 532, "ext")] {
        assert!(
            ids.iter().filter(|id| **id >= lo && **id <= hi).count() >= 10,
            "{label} range {lo}..={hi} registered"
        );
    }
    for required in [
        310,
        402,
        HOOK_STR_HASH,
        HOOK_HASHSET_ADD,
        HOOK_CAP_WORLD_GET_BLOCK,
        HOOK_CAP_GET_HANDLER,
        HOOK_CAP_EXTRACT_ITEM,
        HOOK_CAP_INSERT_ITEM,
    ] {
        assert!(ids.contains(&required), "hook {required} registered");
    }

    let func = pipe_tick_func();
    let compiler = CraneliftCompiler::with_mc_and_extended_hooks(
        mc_thunk_hooks(),
        opt_host_hooks(),
        register_all_extended_hooks(),
    );
    let compiled = compiler
        .compile_with_ctx(&func, 2)
        .expect("pipe tick compiles to native machine code");
    assert!(
        compiled.machine_code_bytes > 0,
        "real compiled machine code emitted"
    );
    println!("native_pipe_tick_machine_code_bytes={}", compiled.machine_code_bytes);

    // Native run: 500 ticks, exact conservation on every tick.
    let mut native = make_pipe_runtime();
    let mut native_returns: Vec<i32> = Vec::new();
    let mut prev_src = total(&native.runtime, native.src_handler);
    let mut prev_dst = total(&native.runtime, native.dst_handler);
    for tick in 0..500 {
        assert_eq!(prev_src + prev_dst, TOTAL_ITEMS, "tick {tick} pre-state");
        reset_pending(&mut native.runtime);
        let ctx = std::ptr::from_mut(&mut native.runtime).cast::<()>();
        let moved = compiled
            .call_ctx_2(ctx, native.src_pos_handle, native.dst_pos_handle)
            .expect("native pipe tick executes");
        let src_now = total(&native.runtime, native.src_handler);
        let dst_now = total(&native.runtime, native.dst_handler);
        assert_eq!(src_now + dst_now, TOTAL_ITEMS, "tick {tick} conservation");
        assert_eq!(prev_src - src_now, moved, "tick {tick} source delta == moved");
        assert_eq!(dst_now - prev_dst, moved, "tick {tick} dest delta == moved");
        assert!(moved >= 0, "tick {tick} moved={moved} never negative");
        native_returns.push(moved);
        prev_src = src_now;
        prev_dst = dst_now;
    }
    assert_eq!(prev_src, 0, "native final source total");
    assert_eq!(prev_dst, TOTAL_ITEMS, "native final dest total");
    assert_eq!(
        native_returns.iter().sum::<i32>(),
        TOTAL_ITEMS,
        "native total moved"
    );

    // Interpreter twin on an identical runtime.
    let interp_hooks = merge_interp_hooks(&[
        ptr_hooks_to_fn_hooks(&mc_thunk_hooks()),
        ptr_hooks_to_fn_hooks(&opt_host_hooks()),
        register_all_extended_hooks(),
    ]);
    let mut twin = make_pipe_runtime();
    let mut interp_returns: Vec<i32> = Vec::new();
    for (tick, &expected_native) in native_returns.iter().enumerate() {
        reset_pending(&mut twin.runtime);
        let ctx = std::ptr::from_mut(&mut twin.runtime).cast::<()>();
        let value = eval_ir_with_ctx(
            &func,
            &[twin.src_pos_handle, twin.dst_pos_handle],
            ctx,
            &interp_hooks,
            1_000_000,
        )
        .expect("interp pipe tick executes");
        assert_eq!(
            value,
            IrRuntimeVal::I32(expected_native),
            "tick {tick} interp return bit-identical to native"
        );
        let IrRuntimeVal::I32(moved) = value else {
            panic!("tick {tick} interp returned {value:?}");
        };
        interp_returns.push(moved);
        assert_eq!(
            total(&twin.runtime, twin.src_handler) + total(&twin.runtime, twin.dst_handler),
            TOTAL_ITEMS,
            "tick {tick} interp conservation"
        );
    }
    assert_eq!(interp_returns, native_returns, "500 tick returns identical");
    assert_eq!(total(&twin.runtime, twin.src_handler), 0);
    assert_eq!(total(&twin.runtime, twin.dst_handler), TOTAL_ITEMS);
    assert_eq!(
        slots_of(&native.runtime, native.src_handler),
        slots_of(&twin.runtime, twin.src_handler),
        "final source inventories slot-by-slot identical"
    );
    assert_eq!(
        slots_of(&native.runtime, native.dst_handler),
        slots_of(&twin.runtime, twin.dst_handler),
        "final dest inventories slot-by-slot identical"
    );
    println!(
        "native_pipe_ticks=500 native_pipe_machine_code_bytes={} moved_total={} src_final={} dst_final={}",
        compiled.machine_code_bytes,
        native_returns.iter().sum::<i32>(),
        prev_src,
        prev_dst
    );
}

fn unary_str_func(name: &str, hook_id: u32) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([21; 8]));
    let entry = func.add_block();
    let p0 = func.alloc_value();
    inst(&mut func, entry, Some(p0), IrType::I32, IrOp::Param(0));
    let v = call_host(&mut func, entry, hook_id, IrType::I32, Some(p0), None);
    inst(&mut func, entry, None, IrType::Void, IrOp::Ret(v));
    func
}

fn binary_str_func(name: &str, hook_id: u32) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([22; 8]));
    let entry = func.add_block();
    let p0 = func.alloc_value();
    inst(&mut func, entry, Some(p0), IrType::I32, IrOp::Param(0));
    let p1 = func.alloc_value();
    inst(&mut func, entry, Some(p1), IrType::I32, IrOp::Param(1));
    let v = call_host(
        &mut func,
        entry,
        hook_id,
        IrType::I32,
        Some(p0),
        Some(p1),
    );
    inst(&mut func, entry, None, IrType::Void, IrOp::Ret(v));
    func
}

#[test]
fn native_string_hooks_hash_equals_concat_exact_java_parity() {
    assert_eq!(java_string_hash_code("minecraft:stone"), -1_133_948_840);
    let mut runtime = McRuntime::new();
    let stone = runtime.string_pool.intern("minecraft:stone");
    let prefix = runtime.string_pool.intern("minecraft:");
    let suffix = runtime.string_pool.intern("stone");
    let ctx = std::ptr::from_mut(&mut runtime).cast::<()>();

    let compiler = CraneliftCompiler::with_mc_and_extended_hooks(
        mc_thunk_hooks(),
        opt_host_hooks(),
        register_all_extended_hooks(),
    );
    let hash_func = unary_str_func("str_hash_native", HOOK_STR_HASH);
    let hash_native = compiler
        .compile_with_ctx(&hash_func, 1)
        .expect("native String.hashCode compiles");
    assert!(hash_native.machine_code_bytes > 0);
    assert_eq!(
        hash_native.call_ctx_1(ctx, stone),
        Ok(-1_133_948_840),
        "native String.hashCode parity for \"minecraft:stone\""
    );

    let eq_func = binary_str_func("str_equals_native", HOOK_STR_EQUALS);
    let eq_native = compiler
        .compile_with_ctx(&eq_func, 2)
        .expect("native String.equals compiles");
    assert!(eq_native.machine_code_bytes > 0);
    assert_eq!(eq_native.call_ctx_2(ctx, stone, stone), Ok(1), "equals self");
    assert_eq!(
        eq_native.call_ctx_2(ctx, stone, prefix),
        Ok(0),
        "not equals prefix"
    );

    let concat_func = binary_str_func("str_concat_native", HOOK_STR_CONCAT);
    let concat_native = compiler
        .compile_with_ctx(&concat_func, 2)
        .expect("native String.concat compiles");
    assert!(concat_native.machine_code_bytes > 0);
    let joined = concat_native
        .call_ctx_2(ctx, prefix, suffix)
        .expect("native concat executes");
    assert_eq!(
        runtime.string_pool.get(joined),
        Some("minecraft:stone"),
        "native concat interned the joined string"
    );
    assert_eq!(
        hash_native.call_ctx_1(ctx, joined),
        Ok(-1_133_948_840),
        "hash of natively concatenated string matches"
    );

    // Reference interpreter agrees on the same handles.
    let hooks: Vec<(u32, HostHookFn)> = register_all_extended_hooks();
    let interp_hash = eval_ir_with_ctx(&hash_func, &[stone], ctx, &hooks, 100_000)
        .expect("interp String.hashCode");
    assert_eq!(interp_hash, IrRuntimeVal::I32(-1_133_948_840));
    println!(
        "native_str_machine_code_bytes={} java_hash={}",
        hash_native.machine_code_bytes,
        -1_133_948_840i32
    );
}

#[test]
fn unregistered_extended_hook_fails_closed() {
    let func = unary_str_func("needs_str_hash", HOOK_STR_HASH);
    let compiler = CraneliftCompiler::new();
    let err = compiler
        .compile_with_ctx(&func, 1)
        .expect_err("unregistered extended hook must fail closed natively");
    assert!(matches!(err, JitError::UnsupportedOp(_)), "got {err:?}");
    let err = eval_ir_with_ctx(&func, &[1], std::ptr::null_mut(), &[], 100_000)
        .expect_err("unregistered extended hook must fail closed in interp");
    assert!(
        err.to_string().contains("not registered"),
        "interp error names the missing hook: {err}"
    );
}

fn temp_cache_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir =
        std::env::temp_dir().join(format!("mchyper-aot-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp cache dir");
    dir
}

fn coded_method_names(class: &ParsedClass) -> Vec<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut names = Vec::new();
    for method in &class.methods {
        if method.code.is_some() && seen.insert(method.name.clone()) {
            names.push(method.name.clone());
        }
    }
    names
}

#[test]
fn atm10_multi_jar_native_object_aot_warm_cache_proof() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping multi-jar AOT proof");
        return;
    }
    let mut jars: Vec<PathBuf> = std::fs::read_dir(mods_dir)
        .expect("read mods dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                && path
                    .metadata()
                    .is_ok_and(|meta| (100_000..=2_000_000).contains(&meta.len()))
        })
        .collect();
    jars.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .cmp(b.file_name().unwrap_or_default())
    });
    jars.truncate(6);
    assert_eq!(jars.len(), 6, "six in-range ATM10 jars discovered deterministically");

    const MAX_LIFTED_PER_JAR: usize = 500;
    let cache_dir = temp_cache_dir("atm10-multi");
    type JarEntry = (
        PathBuf,
        String,
        [u8; 32],
        [u8; 32],
        Vec<String>,
        Vec<IrFunc>,
        Vec<u8>,
    );
    let mut per_jar: Vec<JarEntry> = Vec::new();
    let mut total_methods = 0usize;
    let mut total_o_bytes = 0usize;
    let cold_started = Instant::now();
    for jar in &jars {
        let jar_bytes = std::fs::read(jar).expect("read mod jar");
        let artifact_sha256 = mchyper_ir::sha256::sha256(&jar_bytes);
        let label = jar
            .file_stem()
            .map_or_else(|| "atm10".to_string(), |s| s.to_string_lossy().into_owned());
        let map_sha256 = mchyper_ir::sha256::sha256(label.as_bytes());
        let classes = extract_jar_classes(&jar_bytes).expect("extract jar classes");
        let mut lifted: Vec<IrFunc> = Vec::new();
        for (_name, class_bytes) in &classes {
            if lifted.len() >= MAX_LIFTED_PER_JAR {
                break;
            }
            let Ok(class) = parse_class(class_bytes) else {
                continue;
            };
            for method in coded_method_names(&class) {
                if lifted.len() >= MAX_LIFTED_PER_JAR {
                    break;
                }
                if let Ok(func) = lift_class_method(&class, &method) {
                    lifted.push(func);
                }
            }
        }
        let names: Vec<String> = lifted.iter().map(|f| f.name.clone()).collect();
        let funcs: Vec<(&str, &IrFunc, usize)> = names
            .iter()
            .zip(&lifted)
            .map(|(name, func)| (name.as_str(), func, 0usize))
            .collect();
        let (bytes, summary) = AotObjectCompiler::new()
            .compile_or_load(
                &cache_dir,
                &artifact_sha256,
                &map_sha256,
                &label,
                &funcs,
            )
            .expect("real jar methods compile to a native object file");
        #[cfg(not(target_os = "windows"))]
        assert!(
            bytes.len() >= 4 && bytes[..4] == [0x7f, b'E', b'L', b'F'],
            "{}: valid ELF magic",
            jar.display()
        );
        assert!(!summary.cache_hit, "{}: cold cache compiles", jar.display());
        assert_eq!(bytes.len(), summary.object_bytes);
        println!(
            "atm10_jar={} lifted={} emitted={} object_bytes={}",
            jar.display(),
            lifted.len(),
            summary.functions_emitted,
            summary.object_bytes
        );
        total_methods += summary.functions_emitted;
        total_o_bytes += summary.object_bytes;
        per_jar.push((
            jar.clone(),
            label,
            artifact_sha256,
            map_sha256,
            names,
            lifted,
            bytes,
        ));
    }
    let cold_ms = cold_started.elapsed().as_millis();
    assert!(
        total_methods >= 1000,
        "compiled methods {total_methods} (want >= 1000)"
    );
    assert!(
        total_o_bytes >= 200_000,
        "total native .o bytes {total_o_bytes} (want >= 200000)"
    );

    // Warm reload timing covers only the cache-load calls (jar
    // reads/hashes above are cold-side keying, done once).
    let warm_started = Instant::now();
    let mut cache_hits = 0usize;
    for (jar, label, artifact_sha256, map_sha256, names, lifted, cold_bytes) in &per_jar {
        let funcs: Vec<(&str, &IrFunc, usize)> = names
            .iter()
            .zip(lifted)
            .map(|(name, func)| (name.as_str(), func, 0usize))
            .collect();
        let (bytes, summary) = AotDiskCache::compile_or_load(
            &cache_dir,
            artifact_sha256,
            map_sha256,
            label,
            &funcs,
        )
        .expect("warm compile_or_load hits the disk cache");
        if summary.cache_hit {
            cache_hits += 1;
        }
        assert!(summary.cache_hit, "{}: warm cache hits", jar.display());
        assert_eq!(&bytes, cold_bytes, "{}: warm bytes identical", jar.display());
    }
    let warm_ms = warm_started.elapsed().as_millis();
    assert_eq!(cache_hits, 6, "all six jars hit the warm cache");
    assert!(warm_ms < 20, "warm reload took {warm_ms} ms (want < 20 ms)");
    println!(
        "atm10_multi_jar_aot: jars={} methods={} total_o_bytes={} cold_ms={} warm_ms={} cache_hits={}",
        jars.len(),
        total_methods,
        total_o_bytes,
        cold_ms,
        warm_ms,
        cache_hits
    );
    let _cleanup = std::fs::remove_dir_all(&cache_dir);
}
