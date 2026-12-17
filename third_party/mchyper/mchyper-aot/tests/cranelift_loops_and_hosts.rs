//! Wave 3C proof: multi-block Cranelift loops with parameters, native
//! host calls (linear list vs F1-indexed list), and fail-closed hooks.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::time::{Duration, Instant};

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::{
    CraneliftCompiler, HOOK_INDEXED_LIST_CONTAINS, HOOK_INDEXED_LIST_INDEX_OF,
    HOOK_INDEXED_LIST_LEN, HOOK_INDEXED_LIST_NEW, HOOK_INDEXED_LIST_PUSH, HOOK_LIST_CONTAINS,
    HOOK_LIST_INDEX_OF, HOOK_LIST_LEN, HOOK_LIST_NEW, HOOK_LIST_PUSH, HostHookFn, JitError,
};
use mchyper_aot::interp::{IrRuntimeVal, eval_ir_with_ctx};
use mchyper_core::ShapeHash;
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};

fn push(func: &mut IrFunc, block: u32, inst: IrInst) {
    assert!(func.push_inst(block, inst), "push to block {block}");
}

fn inst(func: &mut IrFunc, block: u32, result: Option<IrValue>, ty: IrType, op: IrOp) {
    push(func, block, IrInst::new(result, ty, op));
}

/// `sum(1..=n)` with a loop-carried pair redefined at the back-edge:
/// entry -> loop -(i<n)-> body -> loop ; loop -(exit)-> Ret(sum).
fn sum_func() -> IrFunc {
    let mut func = IrFunc::new("sum_1_to_n", IrType::I32, ShapeHash::new([3; 8]));
    let entry = func.add_block();
    let head = func.add_block();
    let body = func.add_block();
    let exit = func.add_block();
    let p = func.alloc_value();
    let i = func.alloc_value();
    let sum = func.alloc_value();
    let one = func.alloc_value();
    let cond = func.alloc_value();

    inst(&mut func, entry, Some(p), IrType::I32, IrOp::Param(0));
    inst(&mut func, entry, Some(i), IrType::I32, IrOp::ConstI32(0));
    inst(&mut func, entry, Some(sum), IrType::I32, IrOp::ConstI32(0));
    inst(&mut func, entry, Some(one), IrType::I32, IrOp::ConstI32(1));
    inst(&mut func, entry, None, IrType::Void, IrOp::Jump(head));

    inst(&mut func, head, Some(cond), IrType::Bool, IrOp::Lt(i, p));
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

    // i += 1 (redefines loop-carried i), then sum += i (redefines sum).
    inst(&mut func, body, Some(i), IrType::I32, IrOp::Add(i, one));
    inst(&mut func, body, Some(sum), IrType::I32, IrOp::Add(sum, i));
    inst(&mut func, body, None, IrType::Void, IrOp::Jump(head));

    inst(&mut func, exit, None, IrType::Void, IrOp::Ret(sum));
    func
}

#[test]
fn native_cranelift_loop_parity_with_params() {
    let compiler = CraneliftCompiler::new();
    let func = sum_func();
    let compiled = compiler
        .compile_with_ctx(&func, 1)
        .expect("sum loop compiles natively");
    assert!(compiled.machine_code_bytes > 0, "real machine code emitted");
    println!(
        "sum_loop_machine_code_bytes={}",
        compiled.machine_code_bytes
    );
    for n in [0i32, 1, 10, 1000] {
        let expected = n * (n + 1) / 2;
        assert!(expected > 0 || n == 0, "non-trivial except n=0 edge");
        let interp = eval_ir_with_ctx(&func, &[n], std::ptr::null_mut(), &[], 1_000_000)
            .expect("interp sum");
        assert_eq!(interp, IrRuntimeVal::I32(expected), "interp n={n}");
        let native = compiled
            .call_ctx_1(std::ptr::null_mut(), n)
            .expect("native sum call");
        assert_eq!(native, expected, "native n={n} bit-identical vs interp");
    }
}

// ---- Host contexts: linear Vec lists vs F1-indexed (value -> position) ----
pub struct LinearCtx {
    lists: HashMap<i32, Vec<i32>>,
    next: i32,
}

impl LinearCtx {
    fn new() -> Self {
        Self {
            lists: HashMap::new(),
            next: 1,
        }
    }
}

extern "C" fn linear_new(ctx: *mut (), _a0: i32, _a1: i32) -> i32 {
    let c = unsafe { &mut *(ctx as *mut LinearCtx) };
    let id = c.next;
    c.next += 1;
    c.lists.insert(id, Vec::new());
    id
}

extern "C" fn linear_push(ctx: *mut (), list: i32, elem: i32) -> i32 {
    let c = unsafe { &mut *(ctx as *mut LinearCtx) };
    c.lists.entry(list).or_default().push(elem);
    0
}

extern "C" fn linear_contains(ctx: *mut (), list: i32, elem: i32) -> i32 {
    let c = unsafe { &*(ctx as *const LinearCtx) };
    i32::from(c.lists.get(&list).is_some_and(|v| v.contains(&elem)))
}

extern "C" fn linear_index_of(ctx: *mut (), list: i32, elem: i32) -> i32 {
    let c = unsafe { &*(ctx as *const LinearCtx) };
    c.lists
        .get(&list)
        .and_then(|v| v.iter().position(|x| *x == elem))
        .map_or(-1, |i| i as i32)
}

extern "C" fn linear_len(ctx: *mut (), list: i32, _a1: i32) -> i32 {
    let c = unsafe { &*(ctx as *const LinearCtx) };
    c.lists.get(&list).map_or(0, |v| v.len() as i32)
}

/// FxHash-style fast hasher for i32 keys (F1 index maps).
#[derive(Default)]
struct FastHasher {
    hash: u64,
}

impl FastHasher {
    fn add(&mut self, v: u64) {
        self.hash = (self.hash.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.hash
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.add(u64::from(*b));
        }
    }
    fn write_i32(&mut self, v: i32) {
        self.add(v as u32 as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.add(u64::from(v));
    }
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

pub struct IndexedCtx {
    lists: FastMap<i32, Vec<i32>>,
    index: FastMap<i32, FastMap<i32, usize>>,
    next: i32,
}

impl IndexedCtx {
    fn new() -> Self {
        Self {
            lists: FastMap::default(),
            index: FastMap::default(),
            next: 1,
        }
    }
}

extern "C" fn indexed_new(ctx: *mut (), _a0: i32, _a1: i32) -> i32 {
    let c = unsafe { &mut *(ctx as *mut IndexedCtx) };
    let id = c.next;
    c.next += 1;
    c.lists.insert(id, Vec::new());
    c.index.insert(id, FastMap::default());
    id
}

extern "C" fn indexed_push(ctx: *mut (), list: i32, elem: i32) -> i32 {
    let c = unsafe { &mut *(ctx as *mut IndexedCtx) };
    let pos = c.lists.entry(list).or_default().len();
    c.lists.get_mut(&list).expect("list exists").push(elem);
    c.index.entry(list).or_default().insert(elem, pos);
    0
}

extern "C" fn indexed_contains(ctx: *mut (), list: i32, elem: i32) -> i32 {
    let c = unsafe { &*(ctx as *const IndexedCtx) };
    i32::from(c.index.get(&list).is_some_and(|m| m.contains_key(&elem)))
}

extern "C" fn indexed_index_of(ctx: *mut (), list: i32, elem: i32) -> i32 {
    let c = unsafe { &*(ctx as *const IndexedCtx) };
    c.index
        .get(&list)
        .and_then(|m| m.get(&elem))
        .map_or(-1, |i| *i as i32)
}

extern "C" fn indexed_len(ctx: *mut (), list: i32, _a1: i32) -> i32 {
    let c = unsafe { &*(ctx as *const IndexedCtx) };
    c.lists.get(&list).map_or(0, |v| v.len() as i32)
}

fn linear_hooks() -> Vec<(u32, *const u8)> {
    vec![
        (HOOK_LIST_NEW, linear_new as HostHookFn as *const u8),
        (HOOK_LIST_PUSH, linear_push as HostHookFn as *const u8),
        (
            HOOK_LIST_CONTAINS,
            linear_contains as HostHookFn as *const u8,
        ),
        (
            HOOK_LIST_INDEX_OF,
            linear_index_of as HostHookFn as *const u8,
        ),
        (HOOK_LIST_LEN, linear_len as HostHookFn as *const u8),
    ]
}

fn indexed_hooks() -> Vec<(u32, *const u8)> {
    vec![
        (
            HOOK_INDEXED_LIST_NEW,
            indexed_new as HostHookFn as *const u8,
        ),
        (
            HOOK_INDEXED_LIST_PUSH,
            indexed_push as HostHookFn as *const u8,
        ),
        (
            HOOK_INDEXED_LIST_CONTAINS,
            indexed_contains as HostHookFn as *const u8,
        ),
        (
            HOOK_INDEXED_LIST_INDEX_OF,
            indexed_index_of as HostHookFn as *const u8,
        ),
        (
            HOOK_INDEXED_LIST_LEN,
            indexed_len as HostHookFn as *const u8,
        ),
    ]
}

fn linear_interp_hooks() -> Vec<(u32, HostHookFn)> {
    vec![
        (HOOK_LIST_NEW, linear_new),
        (HOOK_LIST_PUSH, linear_push),
        (HOOK_LIST_CONTAINS, linear_contains),
        (HOOK_LIST_INDEX_OF, linear_index_of),
        (HOOK_LIST_LEN, linear_len),
    ]
}

fn indexed_interp_hooks() -> Vec<(u32, HostHookFn)> {
    vec![
        (HOOK_INDEXED_LIST_NEW, indexed_new),
        (HOOK_INDEXED_LIST_PUSH, indexed_push),
        (HOOK_INDEXED_LIST_CONTAINS, indexed_contains),
        (HOOK_INDEXED_LIST_INDEX_OF, indexed_index_of),
        (HOOK_INDEXED_LIST_LEN, indexed_len),
    ]
}

/// `visited`: for i in 0..n { if !list.contains(i) { list.push(i) } } return len.
/// `list` uses List ops when `indexed` is false, CallHost(HOOK_INDEXED_LIST_*)
/// when true — the exact same loop shape either way.
fn visited_func(indexed: bool) -> IrFunc {
    let mut func = IrFunc::new(
        if indexed {
            "visited_indexed"
        } else {
            "visited_linear"
        },
        IrType::I32,
        ShapeHash::new([if indexed { 5 } else { 4 }; 8]),
    );
    let entry = func.add_block();
    let head = func.add_block();
    let check = func.add_block();
    let do_push = func.add_block();
    let skip = func.add_block();
    let inc = func.add_block();
    let exit = func.add_block();

    let p = func.alloc_value();
    let list = func.alloc_value();
    let i = func.alloc_value();
    let one = func.alloc_value();
    let cond = func.alloc_value();
    let contains = func.alloc_value();
    let len = func.alloc_value();

    inst(&mut func, entry, Some(p), IrType::I32, IrOp::Param(0));
    if indexed {
        inst(
            &mut func,
            entry,
            Some(list),
            IrType::Ref,
            IrOp::CallHost {
                hook_id: HOOK_INDEXED_LIST_NEW,
                arg0: None,
                arg1: None,
            },
        );
    } else {
        inst(&mut func, entry, Some(list), IrType::Ref, IrOp::ListNew);
    }
    inst(&mut func, entry, Some(i), IrType::I32, IrOp::ConstI32(0));
    inst(&mut func, entry, Some(one), IrType::I32, IrOp::ConstI32(1));
    inst(&mut func, entry, None, IrType::Void, IrOp::Jump(head));

    inst(&mut func, head, Some(cond), IrType::Bool, IrOp::Lt(i, p));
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

    if indexed {
        inst(
            &mut func,
            check,
            Some(contains),
            IrType::Bool,
            IrOp::CallHost {
                hook_id: HOOK_INDEXED_LIST_CONTAINS,
                arg0: Some(list),
                arg1: Some(i),
            },
        );
    } else {
        inst(
            &mut func,
            check,
            Some(contains),
            IrType::Bool,
            IrOp::ListContains { list, elem: i },
        );
    }
    inst(
        &mut func,
        check,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: contains,
            then_block: skip,
            else_block: do_push,
        },
    );

    if indexed {
        inst(
            &mut func,
            do_push,
            None,
            IrType::Void,
            IrOp::CallHost {
                hook_id: HOOK_INDEXED_LIST_PUSH,
                arg0: Some(list),
                arg1: Some(i),
            },
        );
    } else {
        inst(
            &mut func,
            do_push,
            None,
            IrType::Void,
            IrOp::ListPush { list, elem: i },
        );
    }
    inst(&mut func, do_push, None, IrType::Void, IrOp::Jump(inc));
    inst(&mut func, skip, None, IrType::Void, IrOp::Jump(inc));

    inst(&mut func, inc, Some(i), IrType::I32, IrOp::Add(i, one));
    inst(&mut func, inc, None, IrType::Void, IrOp::Jump(head));

    if indexed {
        inst(
            &mut func,
            exit,
            Some(len),
            IrType::I32,
            IrOp::CallHost {
                hook_id: HOOK_INDEXED_LIST_LEN,
                arg0: Some(list),
                arg1: None,
            },
        );
    } else {
        inst(&mut func, exit, Some(len), IrType::I32, IrOp::ListLen(list));
    }
    inst(&mut func, exit, None, IrType::Void, IrOp::Ret(len));
    func
}

fn best_of<F: FnMut() -> i32>(runs: usize, mut f: F) -> (i32, Duration) {
    let mut best: Option<Duration> = None;
    let mut last = 0i32;
    for _ in 0..runs {
        let start = Instant::now();
        last = f();
        let elapsed = start.elapsed();
        best = Some(match best {
            Some(b) if b <= elapsed => b,
            _ => elapsed,
        });
    }
    (last, best.expect("at least one run"))
}

#[test]
fn native_host_call_visited_linear_vs_indexed_speedup() {
    let linear = visited_func(false);
    let indexed = visited_func(true);

    // Interpreter oracle at n=200 for both shapes.
    let mut lctx = LinearCtx::new();
    let li = eval_ir_with_ctx(
        &linear,
        &[200],
        (&mut lctx as *mut LinearCtx).cast::<()>(),
        &linear_interp_hooks(),
        1_000_000,
    )
    .expect("linear interp");
    assert_eq!(li, IrRuntimeVal::I32(200), "linear interp n=200");
    let mut ictx = IndexedCtx::new();
    let ii = eval_ir_with_ctx(
        &indexed,
        &[200],
        (&mut ictx as *mut IndexedCtx).cast::<()>(),
        &indexed_interp_hooks(),
        1_000_000,
    )
    .expect("indexed interp");
    assert_eq!(ii, IrRuntimeVal::I32(200), "indexed interp n=200");

    // Compile both natively through Cranelift host calls.
    let linear_compiler = CraneliftCompiler::with_host_hooks(linear_hooks());
    let linear_native = linear_compiler
        .compile_with_ctx(&linear, 1)
        .expect("linear native compile");
    let indexed_compiler = CraneliftCompiler::with_host_hooks(indexed_hooks());
    let indexed_native = indexed_compiler
        .compile_with_ctx(&indexed, 1)
        .expect("indexed native compile");
    assert!(linear_native.machine_code_bytes > 0);
    assert!(indexed_native.machine_code_bytes > 0);
    println!(
        "visited_linear_machine_code_bytes={} visited_indexed_machine_code_bytes={}",
        linear_native.machine_code_bytes, indexed_native.machine_code_bytes
    );

    const N: i32 = 3000;
    let (_r, linear_best) = best_of(5, || {
        let mut c = LinearCtx::new();
        linear_native
            .call_ctx_1((&mut c as *mut LinearCtx).cast::<()>(), N)
            .expect("linear native run")
    });
    let linear_result = {
        let mut c = LinearCtx::new();
        linear_native
            .call_ctx_1((&mut c as *mut LinearCtx).cast::<()>(), N)
            .expect("linear native verify")
    };
    assert_eq!(linear_result, N, "linear native n=3000 returns 3000");

    let (_r, indexed_best) = best_of(5, || {
        let mut c = IndexedCtx::new();
        indexed_native
            .call_ctx_1((&mut c as *mut IndexedCtx).cast::<()>(), N)
            .expect("indexed native run")
    });
    let indexed_result = {
        let mut c = IndexedCtx::new();
        indexed_native
            .call_ctx_1((&mut c as *mut IndexedCtx).cast::<()>(), N)
            .expect("indexed native verify")
    };
    assert_eq!(indexed_result, N, "indexed native n=3000 returns 3000");

    let linear_us = linear_best.as_secs_f64() * 1_000_000.0;
    let indexed_us = indexed_best.as_secs_f64() * 1_000_000.0;
    let speedup = linear_us / indexed_us.max(f64::MIN_POSITIVE);
    println!(
        "visited n={N}: linear_us={linear_us:.1} indexed_us={indexed_us:.1} speedup_x={speedup:.2}"
    );
    assert!(
        indexed_best < linear_best,
        "F1-indexed native loop must beat linear: linear_us={linear_us:.1} indexed_us={indexed_us:.1} speedup_x={speedup:.2}"
    );
}

#[test]
fn missing_hook_fails_closed() {
    let mut func = IrFunc::new("needs_hook", IrType::I32, ShapeHash::new([9; 8]));
    let entry = func.add_block();
    let v = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(v),
        IrType::I32,
        IrOp::CallHost {
            hook_id: 9999,
            arg0: None,
            arg1: None,
        },
    );
    inst(&mut func, entry, None, IrType::Void, IrOp::Ret(v));

    let compiler = CraneliftCompiler::new();
    let err = compiler
        .compile_with_ctx(&func, 0)
        .expect_err("unregistered hook must fail closed");
    assert!(
        matches!(err, JitError::UnsupportedOp(_)),
        "expected UnsupportedOp, got {err:?}"
    );
    // And via the inferred compile_executable path as well.
    let err2 = compiler
        .compile_executable(&func)
        .expect_err("unregistered hook must fail closed (inferred)");
    assert!(matches!(err2, JitError::UnsupportedOp(_)), "got {err2:?}");
}
