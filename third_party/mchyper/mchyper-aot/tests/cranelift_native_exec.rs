//! Real native execution proof: IrFuncs are compiled by Cranelift to
//! host machine code, executed in-process (zero JVM), and differentially
//! proven bit-identical against the pure-Rust reference interpreter.

use mchyper_aot::cranelift_jit::CraneliftCompiler;
use mchyper_aot::interp::{IrRuntimeVal, eval_ir};
use mchyper_aot::{CompileResult, CompileUnit, Compiler, IrFunc};
use mchyper_core::{ShapeHash, SplitMix64};
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};

fn push(func: &mut IrFunc, block: u32, inst: IrInst) {
    assert!(func.push_inst(block, inst), "push to block {block}");
}

fn const_i32(func: &mut IrFunc, block: u32, x: i32) -> IrValue {
    let v = func.alloc_value();
    push(
        func,
        block,
        IrInst::new(Some(v), IrType::I32, IrOp::ConstI32(x)),
    );
    v
}

fn binop(
    func: &mut IrFunc,
    block: u32,
    op: fn(IrValue, IrValue) -> IrOp,
    ty: IrType,
    a: IrValue,
    b: IrValue,
) -> IrValue {
    let v = func.alloc_value();
    push(func, block, IrInst::new(Some(v), ty, op(a, b)));
    v
}

/// (1337 * -42) + (99999 - 12345), built as real SSA IR.
fn arithmetic_func() -> IrFunc {
    let mut func = IrFunc::new("arith", IrType::I32, ShapeHash::new([7; 8]));
    let entry = func.add_block();
    let a = const_i32(&mut func, entry, 1337);
    let b = const_i32(&mut func, entry, -42);
    let prod = binop(&mut func, entry, IrOp::Mul, IrType::I32, a, b);
    let c = const_i32(&mut func, entry, 99999);
    let d = const_i32(&mut func, entry, 12345);
    let diff = binop(&mut func, entry, IrOp::Sub, IrType::I32, c, d);
    let sum = binop(&mut func, entry, IrOp::Add, IrType::I32, prod, diff);
    push(
        &mut func,
        entry,
        IrInst::new(None, IrType::Void, IrOp::Ret(sum)),
    );
    func
}

/// (6 * 7) == rhs, built as real SSA IR returning Bool.
fn eq_func(rhs: i32) -> IrFunc {
    let mut func = IrFunc::new("eq42", IrType::Bool, ShapeHash::new([9; 8]));
    let entry = func.add_block();
    let a = const_i32(&mut func, entry, 6);
    let b = const_i32(&mut func, entry, 7);
    let prod = binop(&mut func, entry, IrOp::Mul, IrType::I32, a, b);
    let c = const_i32(&mut func, entry, rhs);
    let eq = binop(&mut func, entry, IrOp::Eq, IrType::Bool, prod, c);
    push(
        &mut func,
        entry,
        IrInst::new(None, IrType::Void, IrOp::Ret(eq)),
    );
    func
}

#[test]
fn direct_native_execution_zero_jvm() {
    let compiler = CraneliftCompiler;
    let func = arithmetic_func();
    let expected: i32 = 1337i32.wrapping_mul(-42).wrapping_add(99999 - 12345);
    assert_eq!(expected, 31_500);
    assert_eq!(eval_ir(&func), Ok(IrRuntimeVal::I32(expected)));

    let compiled = compiler.compile_executable(&func).expect("native compile");
    assert!(compiled.machine_code_bytes > 0, "real machine code emitted");
    assert_eq!(compiled.call_i32(), Ok(expected));
    assert!(
        compiled.call_bool().is_err(),
        "bool call on i32 fn rejected"
    );

    let result = compiler.compile(&CompileUnit::new(func));
    assert!(result.is_compiled(), "Compiler trait compiles: {result:?}");
    match result {
        CompileResult::Compiled { instruction_count } => {
            assert!(instruction_count > 0, "native byte count reported");
        }
        other => panic!("expected Compiled, got {other:?}"),
    }

    let eq_true = compiler
        .compile_executable(&eq_func(42))
        .expect("eq native");
    assert!(eq_true.machine_code_bytes > 0);
    assert_eq!(eq_true.call_bool(), Ok(true));
    assert!(eq_true.call_i32().is_err(), "i32 call on bool fn rejected");

    let eq_false = compiler
        .compile_executable(&eq_func(41))
        .expect("eq native");
    assert_eq!(eq_false.call_bool(), Ok(false));
    assert_eq!(eval_ir(&eq_func(41)), Ok(IrRuntimeVal::Bool(false)));
}

const SPECIALS: [i32; 10] = [
    i32::MIN,
    i32::MAX,
    0,
    -1,
    1,
    -42,
    1337,
    99999,
    -12345,
    65_536,
];

fn pick_i32(rng: &mut SplitMix64) -> i32 {
    if rng.next_below(3) == 0 {
        SPECIALS[(rng.next_below(SPECIALS.len() as u64)) as usize]
    } else {
        rng.next_u64() as u32 as i32
    }
}

/// One random multi-op function plus its expected (tracked) outcome.
fn fuzz_func(rng: &mut SplitMix64, index: u64) -> (IrFunc, IrRuntimeVal) {
    // Decide the return shape up-front so the header type is honest.
    let ret_bool = rng.next_below(10) >= 7;
    let ret = if ret_bool { IrType::Bool } else { IrType::I32 };
    let mut func = IrFunc::new(
        format!("fuzz_{index}"),
        ret,
        ShapeHash::new([(index % 251) as u8; 8]),
    );
    let entry = func.add_block();
    // Pool of (SSA value, known i32 value).
    let mut pool: Vec<(IrValue, i32)> = Vec::new();
    for _ in 0..2 {
        let x = pick_i32(rng);
        let v = const_i32(&mut func, entry, x);
        pool.push((v, x));
    }
    let n_ops = 3 + rng.next_below(8); // 3..=10 extra ops
    for _ in 0..n_ops {
        match rng.next_below(5) {
            0 => {
                let x = pick_i32(rng);
                let v = const_i32(&mut func, entry, x);
                pool.push((v, x));
            }
            kind => {
                let ia = (rng.next_below(pool.len() as u64)) as usize;
                let ib = (rng.next_below(pool.len() as u64)) as usize;
                let (av, ax) = pool[ia];
                let (bv, bx) = pool[ib];
                let (opfn, value) = match kind {
                    1 => (
                        IrOp::Add as fn(IrValue, IrValue) -> IrOp,
                        ax.wrapping_add(bx),
                    ),
                    2 => (
                        IrOp::Sub as fn(IrValue, IrValue) -> IrOp,
                        ax.wrapping_sub(bx),
                    ),
                    _ => (
                        IrOp::Mul as fn(IrValue, IrValue) -> IrOp,
                        ax.wrapping_mul(bx),
                    ),
                };
                let v = binop(&mut func, entry, opfn, IrType::I32, av, bv);
                pool.push((v, value));
            }
        }
    }
    let expected = if ret_bool {
        let ia = (rng.next_below(pool.len() as u64)) as usize;
        let ib = (rng.next_below(pool.len() as u64)) as usize;
        let (av, ax) = pool[ia];
        let (bv, bx) = pool[ib];
        let eq = binop(&mut func, entry, IrOp::Eq, IrType::Bool, av, bv);
        push(
            &mut func,
            entry,
            IrInst::new(None, IrType::Void, IrOp::Ret(eq)),
        );
        IrRuntimeVal::Bool(ax == bx)
    } else {
        let (last_v, last_x) = *pool.last().expect("pool non-empty");
        push(
            &mut func,
            entry,
            IrInst::new(None, IrType::Void, IrOp::Ret(last_v)),
        );
        IrRuntimeVal::I32(last_x)
    };
    (func, expected)
}

#[test]
fn differential_fuzz_200_functions_native_vs_interp() {
    let compiler = CraneliftCompiler;
    let mut rng = SplitMix64::new(0xCAFE_F00D_2026_1215);
    let mut matched = 0u32;
    let mut total_native_bytes = 0usize;
    for i in 0..200u64 {
        let (func, expected_tracked) = fuzz_func(&mut rng, i);
        // Non-zero input: every fuzz function is non-trivial.
        assert!(func.inst_count() >= 6, "fuzz_{i} non-trivial");
        let interp = eval_ir(&func).unwrap_or_else(|e| panic!("fuzz_{i} interp failed: {e}"));
        assert_eq!(interp, expected_tracked, "fuzz_{i} tracked expectation");
        let compiled = compiler
            .compile_executable(&func)
            .unwrap_or_else(|e| panic!("fuzz_{i} native compile failed: {e}"));
        assert!(compiled.machine_code_bytes > 0, "fuzz_{i} emitted code");
        total_native_bytes += compiled.machine_code_bytes;
        let native = match compiled.ret {
            IrType::I32 => IrRuntimeVal::I32(compiled.call_i32().expect("call_i32")),
            IrType::Bool => IrRuntimeVal::Bool(compiled.call_bool().expect("call_bool")),
            other => panic!("fuzz_{i} unexpected ret {other:?}"),
        };
        assert_eq!(native, interp, "fuzz_{i} native != interp (bit-identical)");
        matched += 1;
    }
    assert_eq!(matched, 200);
    println!(
        "differential fuzz: {matched}/200 functions bit-identical native-vs-interp, total_native_code_bytes={total_native_bytes}"
    );
}

#[test]
fn fail_closed_rejection() {
    let compiler = CraneliftCompiler;

    // Empty function: no blocks.
    let empty = IrFunc::new("empty", IrType::I32, ShapeHash::ZERO);
    assert!(matches!(
        compiler.compile(&CompileUnit::new(empty.clone())),
        CompileResult::Rejected { .. }
    ));
    assert!(compiler.compile_executable(&empty).is_err());
    assert!(eval_ir(&empty).is_err());

    // Undefined SSA value.
    let mut undef = IrFunc::new("undef", IrType::I32, ShapeHash::ZERO);
    let entry = undef.add_block();
    let a = const_i32(&mut undef, entry, 5);
    let sum = binop(
        &mut undef,
        entry,
        IrOp::Add,
        IrType::I32,
        a,
        IrValue::new(999),
    );
    push(
        &mut undef,
        entry,
        IrInst::new(None, IrType::Void, IrOp::Ret(sum)),
    );
    assert!(matches!(
        compiler.compile(&CompileUnit::new(undef.clone())),
        CompileResult::Rejected { .. }
    ));
    assert!(compiler.compile_executable(&undef).is_err());
    assert!(eval_ir(&undef).is_err());

    // Missing Ret.
    let mut noret = IrFunc::new("noret", IrType::I32, ShapeHash::ZERO);
    let entry = noret.add_block();
    let _value = const_i32(&mut noret, entry, 7);
    assert!(matches!(
        compiler.compile(&CompileUnit::new(noret.clone())),
        CompileResult::Rejected { .. }
    ));
    assert!(compiler.compile_executable(&noret).is_err());
    assert!(eval_ir(&noret).is_err());
}
