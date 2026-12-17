//! Phase 9 Wave 9C proof: Cranelift native machine code executes
//! directly against Wave 7B's pure-Rust `ObjectHeap` + Minecraft API
//! C-ABI thunks (zero JVM), and real lifted mod bytecode — fixture
//! classes and genuine ATM10 Pipez / Functional Storage jars —
//! compiles natively via Cranelift `0.138`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::CraneliftCompiler;
use mchyper_core::ShapeHash;
use mchyper_ir::classfile::{ParsedClass, extract_jar_classes, lift_class_method, parse_class};
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::heap::{CLASS_BLOCK_POS, CLASS_HASH_MAP, CLASS_ITEM_STACK, JValue, ObjHandle};
use mchyper_jvmrt_core::mc_thunks::{
    HOOK_BLOCKPOS_GET_Y, HOOK_BLOCKPOS_NEW, HOOK_BLOCKPOS_OFFSET_Y, HOOK_BLOCKPOS_SET_Y,
    HOOK_HASHMAP_CONTAINS_I32, HOOK_HASHMAP_NEW, HOOK_HASHMAP_PUT_I32, HOOK_ITEMSTACK_GET_COUNT,
    HOOK_ITEMSTACK_GROW, HOOK_ITEMSTACK_NEW, McRuntime, mc_thunk_hooks,
};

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

/// Native loop over the real heap thunks: `BlockPos` y starts at 100
/// and is offset by +3 five times (unreachable temp `BlockPos`
/// allocated per iteration), then an `ItemStack` created with count
/// 100 (clamped to 64) grows by -14, and a `HashMap` stores/lookup
/// proves contains. Returns `y + count + contains*100`.
fn heap_loop_func() -> IrFunc {
    let mut func = IrFunc::new("heap_loop", IrType::I32, ShapeHash::new([9; 8]));
    let entry = func.add_block();
    let head = func.add_block();
    let body = func.add_block();
    let exit = func.add_block();

    let x = const_i32(&mut func, entry, 10);
    let z = const_i32(&mut func, entry, 20);
    let pos = call_host(
        &mut func,
        entry,
        HOOK_BLOCKPOS_NEW,
        IrType::Ref,
        Some(x),
        Some(z),
    );
    let y100 = const_i32(&mut func, entry, 100);
    let _set_y = call_host(
        &mut func,
        entry,
        HOOK_BLOCKPOS_SET_Y,
        IrType::I32,
        Some(pos),
        Some(y100),
    );
    let i = func.alloc_value();
    inst(&mut func, entry, Some(i), IrType::I32, IrOp::ConstI32(0));
    let limit = const_i32(&mut func, entry, 5);
    let one = const_i32(&mut func, entry, 1);
    let delta = const_i32(&mut func, entry, 3);
    inst(&mut func, entry, None, IrType::Void, IrOp::Jump(head));

    let cond = func.alloc_value();
    inst(&mut func, head, Some(cond), IrType::Bool, IrOp::Lt(i, limit));
    inst(
        &mut func,
        head,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond,
            then_block: body,
            else_block: exit,
        },
    );

    // Unreachable temporary per iteration (GC fodder), then offset y.
    let _temp = call_host(
        &mut func,
        body,
        HOOK_BLOCKPOS_NEW,
        IrType::Ref,
        Some(i),
        Some(i),
    );
    let _offset = call_host(
        &mut func,
        body,
        HOOK_BLOCKPOS_OFFSET_Y,
        IrType::I32,
        Some(pos),
        Some(delta),
    );
    // Loop-carried i redefined at the back-edge (phi via Cranelift var).
    inst(&mut func, body, Some(i), IrType::I32, IrOp::Add(i, one));
    inst(&mut func, body, None, IrType::Void, IrOp::Jump(head));

    let y = call_host(
        &mut func,
        exit,
        HOOK_BLOCKPOS_GET_Y,
        IrType::I32,
        Some(pos),
        None,
    );
    let item_id = const_i32(&mut func, exit, 7);
    let count100 = const_i32(&mut func, exit, 100);
    let stack = call_host(
        &mut func,
        exit,
        HOOK_ITEMSTACK_NEW,
        IrType::Ref,
        Some(item_id),
        Some(count100),
    );
    let neg14 = const_i32(&mut func, exit, -14);
    let _grown = call_host(
        &mut func,
        exit,
        HOOK_ITEMSTACK_GROW,
        IrType::I32,
        Some(stack),
        Some(neg14),
    );
    let count = call_host(
        &mut func,
        exit,
        HOOK_ITEMSTACK_GET_COUNT,
        IrType::I32,
        Some(stack),
        None,
    );
    let map = call_host(
        &mut func,
        exit,
        HOOK_HASHMAP_NEW,
        IrType::Ref,
        None,
        None,
    );
    let key = const_i32(&mut func, exit, 123);
    let _put = call_host(
        &mut func,
        exit,
        HOOK_HASHMAP_PUT_I32,
        IrType::I32,
        Some(map),
        Some(key),
    );
    let contains = call_host(
        &mut func,
        exit,
        HOOK_HASHMAP_CONTAINS_I32,
        IrType::I32,
        Some(map),
        Some(key),
    );
    let sum = func.alloc_value();
    inst(&mut func, exit, Some(sum), IrType::I32, IrOp::Add(y, count));
    let hundred = const_i32(&mut func, exit, 100);
    let scaled = func.alloc_value();
    inst(
        &mut func,
        exit,
        Some(scaled),
        IrType::I32,
        IrOp::Mul(contains, hundred),
    );
    let result = func.alloc_value();
    inst(
        &mut func,
        exit,
        Some(result),
        IrType::I32,
        IrOp::Add(sum, scaled),
    );
    inst(&mut func, exit, None, IrType::Void, IrOp::Ret(result));
    func
}

fn field_i32(runtime: &McRuntime, handle: ObjHandle, slot: usize) -> i32 {
    match runtime.heap.get_field(handle, slot) {
        Ok(JValue::I32(value)) => value,
        other => panic!("field {slot} of handle {} is {other:?}", handle.0),
    }
}

#[test]
fn cranelift_executes_object_heap_blockpos_itemstack_hashmap_and_gc() {
    let mut runtime = McRuntime::new();
    // HOOK_HASHMAP_PUT_I32 reads its value from pending_value.
    runtime.set_pending_value(777);

    let compiler = CraneliftCompiler::with_host_hooks(mc_thunk_hooks());
    let func = heap_loop_func();
    let compiled = compiler
        .compile_with_ctx(&func, 0)
        .expect("heap loop compiles to native machine code");
    assert!(
        compiled.machine_code_bytes > 0,
        "real native machine code emitted"
    );

    let result = compiled
        .call_ctx_0(std::ptr::from_mut(&mut runtime).cast::<()>())
        .expect("native heap loop executes");
    // y = 100 + 5*3 = 115; count = clamp(100)=64, then -14 => 50;
    // contains(123) = 1 => 115 + 50 + 1*100 = 265.
    assert_eq!(result, 265, "native result encodes y/count/contains");

    // Real heap effects: pos + 5 temps + stack + map = 8 live objects.
    assert_eq!(
        runtime.heap.live_count(),
        8,
        "pos + 5 loop temps + ItemStack + HashMap allocated by native code"
    );
    let mut pos_handle: Option<ObjHandle> = None;
    let mut temp_handle: Option<ObjHandle> = None;
    let mut stack_handle: Option<ObjHandle> = None;
    let mut map_handle: Option<ObjHandle> = None;
    for raw in 1..=runtime.heap.slot_count() {
        let handle = ObjHandle(i32::try_from(raw).expect("handle fits i32"));
        if !runtime.heap.is_live(handle) {
            continue;
        }
        match runtime.heap.class_id_of(handle) {
            Some(CLASS_BLOCK_POS)
                if field_i32(&runtime, handle, 0) == 10
                    && field_i32(&runtime, handle, 2) == 20 =>
            {
                pos_handle = Some(handle);
            }
            Some(CLASS_BLOCK_POS) => {
                temp_handle.get_or_insert(handle);
            }
            Some(CLASS_ITEM_STACK) => stack_handle = Some(handle),
            Some(CLASS_HASH_MAP) => map_handle = Some(handle),
            _ => {}
        }
    }
    let pos_handle = pos_handle.expect("kept BlockPos found on heap");
    let temp_handle = temp_handle.expect("loop temp BlockPos found on heap");
    let stack_handle = stack_handle.expect("ItemStack found on heap");
    let map_handle = map_handle.expect("HashMap found on heap");

    assert_eq!(field_i32(&runtime, pos_handle, 1), 115, "BlockPos y mutated");
    assert_eq!(
        field_i32(&runtime, stack_handle, 1),
        50,
        "ItemStack count clamped 100->64 then grown by -14"
    );
    assert_eq!(
        runtime.heap.hash_map_contains(map_handle, 123),
        Ok(true),
        "HashMap contains the natively inserted key"
    );
    assert_eq!(
        runtime.heap.hash_map_get(map_handle, 123),
        Ok(Some(JValue::I32(777))),
        "HashMap value is the pending value stored by native put"
    );

    // GC: only the kept BlockPos is reachable; temps/stack/map die.
    let stats = runtime.heap.collect_garbage(&[pos_handle]);
    assert_eq!(stats.freed, 7, "5 temps + ItemStack + HashMap reclaimed");
    assert_eq!(stats.live, 1, "only the rooted BlockPos survives");
    assert!(runtime.heap.is_live(pos_handle));
    assert!(!runtime.heap.is_live(temp_handle), "temp reclaimed");
    assert!(!runtime.heap.is_live(stack_handle), "stack reclaimed");
    assert!(!runtime.heap.is_live(map_handle), "map reclaimed");
    assert_eq!(
        field_i32(&runtime, pos_handle, 1),
        115,
        "kept BlockPos intact after GC"
    );
}

/// Pure-Rust dispatcher for unmapped `CallHost` ids in real mod code.
extern "C" fn fallback_hook(_ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    0
}

fn fallback_compiler() -> CraneliftCompiler {
    CraneliftCompiler::with_host_hooks_and_fallback(
        mc_thunk_hooks(),
        fallback_hook as *const () as *const u8,
    )
}

/// Distinct method names with a `Code` attribute (the lifter is
/// name-based; overloads share the first coded overload's shape).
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

fn compile_one(compiler: &CraneliftCompiler, func: &IrFunc) -> usize {
    let compiled = compiler
        .compile_executable(func)
        .unwrap_or_else(|e| panic!("`{}` compiles natively: {e}", func.name));
    assert!(
        compiled.machine_code_bytes > 0,
        "`{}` emitted real native machine code",
        func.name
    );
    compiled.machine_code_bytes
}

#[test]
fn real_fixture_and_atm10_jar_classes_compile_to_native_machine_code() {
    let compiler = fallback_compiler();
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/map/fixtures/classes/mod/mod");

    // Fixture Network.walk / walkSet and every coded Pusher method.
    let network_bytes = std::fs::read(fixture_dir.join("Network.class")).expect("Network.class");
    let network = parse_class(&network_bytes).expect("parse Network.class");
    for name in ["walk", "walkSet"] {
        let func = lift_class_method(&network, name)
            .unwrap_or_else(|e| panic!("lift Network.{name}: {e:?}"));
        let bytes = compile_one(&compiler, &func);
        println!("fixture Network.{name} native_bytes={bytes}");
    }
    let pusher_bytes = std::fs::read(fixture_dir.join("Pusher.class")).expect("Pusher.class");
    let pusher = parse_class(&pusher_bytes).expect("parse Pusher.class");
    for name in coded_method_names(&pusher) {
        let func = lift_class_method(&pusher, &name)
            .unwrap_or_else(|e| panic!("lift Pusher.{name}: {e:?}"));
        let bytes = compile_one(&compiler, &func);
        println!("fixture Pusher.{name} native_bytes={bytes}");
    }

    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real jar compilation");
        return;
    }
    let find_jar = |prefix: &str| -> PathBuf {
        std::fs::read_dir(mods_dir)
            .expect("read mods dir")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy().to_lowercase();
                    name.starts_with(prefix) && name.ends_with(".jar")
                })
            })
            .unwrap_or_else(|| panic!("{prefix} jar present in ATM10 mods dir"))
    };

    let started = Instant::now();
    let mut pipez_compiled = 0usize;
    let mut functionalstorage_compiled = 0usize;
    let mut total_native_bytes = 0usize;
    for (label, prefix, counter) in [
        ("pipez", "pipez", &mut pipez_compiled),
        (
            "functionalstorage",
            "functionalstorage",
            &mut functionalstorage_compiled,
        ),
    ] {
        let jar = find_jar(prefix);
        let jar_bytes = std::fs::read(&jar).expect("read mod jar");
        let classes = extract_jar_classes(&jar_bytes).expect("extract jar classes");
        let mut rejected = 0usize;
        for (_name, class_bytes) in &classes {
            let Ok(class) = parse_class(class_bytes) else {
                continue;
            };
            for method in coded_method_names(&class) {
                let Ok(func) = lift_class_method(&class, &method) else {
                    continue;
                };
                match compiler.compile_executable(&func) {
                    Ok(compiled) if compiled.machine_code_bytes > 0 => {
                        *counter += 1;
                        total_native_bytes += compiled.machine_code_bytes;
                    }
                    Ok(_) => panic!("{label} {} emitted no machine code", func.name),
                    Err(_) => rejected += 1,
                }
            }
        }
        println!(
            "{label}_jar={} classes={classes_len} {label}_rejected={rejected}",
            jar.display(),
            classes_len = classes.len()
        );
    }
    let elapsed_ms = started.elapsed().as_millis();
    let compiled_methods = pipez_compiled + functionalstorage_compiled;
    println!(
        "pipez_compiled={pipez_compiled} functionalstorage_compiled={functionalstorage_compiled} \
         compiled_methods={compiled_methods} total_native_bytes={total_native_bytes} \
         elapsed_ms={elapsed_ms}"
    );
    assert!(
        compiled_methods >= 50,
        "at least 50 real ATM10 methods compiled natively, got {compiled_methods}"
    );
    assert!(
        total_native_bytes > 10_000,
        "real native machine code emitted, got {total_native_bytes} bytes"
    );
}

#[test]
fn ctx_params_void_and_const_i64_lowering() {
    let compiler = CraneliftCompiler::new();

    // call_ctx_4: sum of four i32 params.
    let mut func = IrFunc::new("sum4", IrType::I32, ShapeHash::new([4; 8]));
    let entry = func.add_block();
    let mut acc = func.alloc_value();
    inst(&mut func, entry, Some(acc), IrType::I32, IrOp::Param(0));
    for idx in 1..4 {
        let p = func.alloc_value();
        inst(&mut func, entry, Some(p), IrType::I32, IrOp::Param(idx));
        let next = func.alloc_value();
        inst(&mut func, entry, Some(next), IrType::I32, IrOp::Add(acc, p));
        acc = next;
    }
    inst(&mut func, entry, None, IrType::Void, IrOp::Ret(acc));
    let compiled = compiler
        .compile_with_ctx(&func, 4)
        .expect("sum4 compiles with 4 ctx params");
    assert!(compiled.machine_code_bytes > 0);
    assert_eq!(
        compiled.call_ctx_4(std::ptr::null_mut(), 1, 2, 3, 4),
        Ok(10)
    );
    assert!(compiled.call_ctx_3(std::ptr::null_mut(), 1, 2, 3).is_err());

    // Void under compile_with_ctx: RetVoid yields 0 via call_ctx_*.
    let mut void_func = IrFunc::new("noop", IrType::Void, ShapeHash::new([5; 8]));
    let entry = void_func.add_block();
    let v = void_func.alloc_value();
    inst(&mut void_func, entry, Some(v), IrType::I32, IrOp::ConstI32(9));
    inst(&mut void_func, entry, None, IrType::Void, IrOp::RetVoid);
    let compiled = compiler
        .compile_with_ctx(&void_func, 2)
        .expect("void ctx func compiles");
    assert!(compiled.machine_code_bytes > 0);
    assert_eq!(
        compiled.call_ctx_2(std::ptr::null_mut(), 40, 2),
        Ok(0),
        "RetVoid under ctx returns Ok(0)"
    );

    // ConstI64 lowering: 5_000_000_000i64 == itself, as Bool ret.
    let mut i64_func = IrFunc::new("i64eq", IrType::Bool, ShapeHash::new([6; 8]));
    let entry = i64_func.add_block();
    let lo = i64_func.alloc_value();
    inst(
        &mut i64_func,
        entry,
        Some(lo),
        IrType::I64,
        IrOp::ConstI64(5_000_000_000),
    );
    let hi = i64_func.alloc_value();
    inst(
        &mut i64_func,
        entry,
        Some(hi),
        IrType::I64,
        IrOp::ConstI64(5_000_000_000),
    );
    let eq = i64_func.alloc_value();
    inst(&mut i64_func, entry, Some(eq), IrType::Bool, IrOp::Eq(lo, hi));
    inst(&mut i64_func, entry, None, IrType::Void, IrOp::Ret(eq));
    let compiled = compiler
        .compile_executable(&i64_func)
        .expect("ConstI64 func compiles natively");
    assert!(compiled.machine_code_bytes > 0);
    assert_eq!(compiled.call_bool(), Ok(true));
}
