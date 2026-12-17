use std::collections::HashMap;
use std::path::PathBuf;

use mchyper_ir::classfile::{lift_class_method, parse_class};
use mchyper_ir::inline_pass::{
    is_inline_eligible, optimize_function, optimize_module, InlineConfig,
};
use mchyper_ir::lower::hook_id;
use mchyper_ir::{IrFunc, IrInst, IrOp, IrType, IrValue, ShapeHash};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvalVal {
    Void,
    Bool(bool),
    I32(i32),
    I64(i64),
    List(usize),
}

impl EvalVal {
    fn as_i64_scalar(self) -> Option<i64> {
        match self {
            Self::Void => None,
            Self::Bool(b) => Some(i64::from(b)),
            Self::I32(x) => Some(i64::from(x)),
            Self::I64(x) => Some(x),
            Self::List(id) => Some(id as i64),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EvalOutcome {
    ret: EvalVal,
    host_log: Vec<(u32, Option<i64>, Option<i64>)>,
    lists: Vec<Vec<i64>>,
}

fn eval_ir(
    func: &IrFunc,
    params: &[EvalVal],
    callees: &HashMap<String, IrFunc>,
) -> Result<EvalOutcome, String> {
    let mut host_log = Vec::new();
    let mut lists = Vec::new();
    let ret = eval_ir_inner(func, params, callees, &mut host_log, &mut lists, 0)?;
    Ok(EvalOutcome {
        ret,
        host_log,
        lists,
    })
}

fn find_callee_by_hook(
    hid: u32,
    callees: &HashMap<String, IrFunc>,
) -> Option<&IrFunc> {
    for (key, callee) in callees {
        if hook_id(key) == hid || hook_id(&format!("call:{key}")) == hid {
            return Some(callee);
        }
    }
    None
}

fn eval_ir_inner(
    func: &IrFunc,
    params: &[EvalVal],
    callees: &HashMap<String, IrFunc>,
    host_log: &mut Vec<(u32, Option<i64>, Option<i64>)>,
    lists: &mut Vec<Vec<i64>>,
    call_depth: usize,
) -> Result<EvalVal, String> {
    if call_depth > 16 {
        return Err("call depth limit exceeded".to_string());
    }
    if func.blocks.is_empty() {
        return Err("empty function".to_string());
    }
    let mut block_map: HashMap<u32, usize> = HashMap::new();
    for (idx, b) in func.blocks.iter().enumerate() {
        block_map.insert(b.id, idx);
    }
    let mut env: HashMap<IrValue, EvalVal> = HashMap::new();
    let mut cur_block = func.blocks[0].id;
    let mut steps = 0usize;

    loop {
        let &b_idx = block_map
            .get(&cur_block)
            .ok_or_else(|| format!("missing block {cur_block}"))?;
        let block = &func.blocks[b_idx];
        let mut next_block: Option<u32> = None;

        for inst in &block.insts {
            steps += 1;
            if steps > 10_000 {
                return Err("step limit exceeded".to_string());
            }
            match inst.op {
                IrOp::ConstBool(b) => {
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::Bool(b));
                    }
                }
                IrOp::ConstI32(n) => {
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::I32(n));
                    }
                }
                IrOp::ConstI64(n) => {
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::I64(n));
                    }
                }
                IrOp::Param(idx) => {
                    let v = params
                        .get(idx as usize)
                        .copied()
                        .ok_or_else(|| format!("missing param {idx}"))?;
                    if let Some(r) = inst.result {
                        env.insert(r, v);
                    }
                }
                IrOp::Add(a, b)
                | IrOp::Sub(a, b)
                | IrOp::Mul(a, b)
                | IrOp::Div(a, b)
                | IrOp::Rem(a, b) => {
                    let va = *env.get(&a).ok_or("missing lhs")?;
                    let vb = *env.get(&b).ok_or("missing rhs")?;
                    let res = match (va, vb) {
                        (EvalVal::I32(x), EvalVal::I32(y)) => {
                            let r = match inst.op {
                                IrOp::Add(..) => x.wrapping_add(y),
                                IrOp::Sub(..) => x.wrapping_sub(y),
                                IrOp::Mul(..) => x.wrapping_mul(y),
                                IrOp::Div(..) => {
                                    if y == 0 {
                                        0
                                    } else {
                                        x.wrapping_div(y)
                                    }
                                }
                                _ => {
                                    if y == 0 {
                                        0
                                    } else {
                                        x.wrapping_rem(y)
                                    }
                                }
                            };
                            EvalVal::I32(r)
                        }
                        (EvalVal::I64(x), EvalVal::I64(y)) => {
                            let r = match inst.op {
                                IrOp::Add(..) => x.wrapping_add(y),
                                IrOp::Sub(..) => x.wrapping_sub(y),
                                IrOp::Mul(..) => x.wrapping_mul(y),
                                IrOp::Div(..) => {
                                    if y == 0 {
                                        0
                                    } else {
                                        x.wrapping_div(y)
                                    }
                                }
                                _ => {
                                    if y == 0 {
                                        0
                                    } else {
                                        x.wrapping_rem(y)
                                    }
                                }
                            };
                            EvalVal::I64(r)
                        }
                        _ => return Err("arithmetic type mismatch".to_string()),
                    };
                    if let Some(r) = inst.result {
                        env.insert(r, res);
                    }
                }
                IrOp::Eq(a, b)
                | IrOp::Ne(a, b)
                | IrOp::Lt(a, b)
                | IrOp::Le(a, b)
                | IrOp::Gt(a, b)
                | IrOp::Ge(a, b) => {
                    let va = *env.get(&a).ok_or("missing cmp lhs")?;
                    let vb = *env.get(&b).ok_or("missing cmp rhs")?;
                    let out = match (va, vb) {
                        (EvalVal::I32(x), EvalVal::I32(y)) => match inst.op {
                            IrOp::Eq(..) => x == y,
                            IrOp::Ne(..) => x != y,
                            IrOp::Lt(..) => x < y,
                            IrOp::Le(..) => x <= y,
                            IrOp::Gt(..) => x > y,
                            _ => x >= y,
                        },
                        (EvalVal::I64(x), EvalVal::I64(y)) => match inst.op {
                            IrOp::Eq(..) => x == y,
                            IrOp::Ne(..) => x != y,
                            IrOp::Lt(..) => x < y,
                            IrOp::Le(..) => x <= y,
                            IrOp::Gt(..) => x > y,
                            _ => x >= y,
                        },
                        (EvalVal::Bool(x), EvalVal::Bool(y)) => match inst.op {
                            IrOp::Eq(..) => x == y,
                            IrOp::Ne(..) => x != y,
                            _ => return Err("invalid bool ordering".to_string()),
                        },
                        _ => return Err("comparison type mismatch".to_string()),
                    };
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::Bool(out));
                    }
                }
                IrOp::ListNew => {
                    let id = lists.len();
                    lists.push(Vec::new());
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::List(id));
                    }
                }
                IrOp::ListPush { list, elem } => {
                    let EvalVal::List(id) = *env.get(&list).ok_or("missing list")? else {
                        return Err("expected list".to_string());
                    };
                    let val = env
                        .get(&elem)
                        .and_then(|v| v.as_i64_scalar())
                        .ok_or("missing elem")?;
                    lists[id].push(val);
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::Bool(true));
                    }
                }
                IrOp::ListContains { list, elem } => {
                    let EvalVal::List(id) = *env.get(&list).ok_or("missing list")? else {
                        return Err("expected list".to_string());
                    };
                    let val = env
                        .get(&elem)
                        .and_then(|v| v.as_i64_scalar())
                        .ok_or("missing elem")?;
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::Bool(lists[id].contains(&val)));
                    }
                }
                IrOp::ListIndexOf { list, elem } => {
                    let EvalVal::List(id) = *env.get(&list).ok_or("missing list")? else {
                        return Err("expected list".to_string());
                    };
                    let val = env
                        .get(&elem)
                        .and_then(|v| v.as_i64_scalar())
                        .ok_or("missing elem")?;
                    let idx = lists[id]
                        .iter()
                        .position(|&x| x == val)
                        .map_or(-1, |i| i as i32);
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::I32(idx));
                    }
                }
                IrOp::ListLen(list) => {
                    let EvalVal::List(id) = *env.get(&list).ok_or("missing list")? else {
                        return Err("expected list".to_string());
                    };
                    if let Some(r) = inst.result {
                        env.insert(r, EvalVal::I32(lists[id].len() as i32));
                    }
                }
                IrOp::CallHost {
                    hook_id: hid,
                    arg0,
                    arg1,
                } => {
                    let v0 = arg0.and_then(|v| env.get(&v).copied());
                    let v1 = arg1.and_then(|v| env.get(&v).copied());
                    if let Some(callee) = find_callee_by_hook(hid, callees) {
                        let mut sub_params = Vec::new();
                        if let Some(a) = v0 {
                            sub_params.push(a);
                        }
                        if let Some(b) = v1 {
                            sub_params.push(b);
                        }
                        let res = eval_ir_inner(
                            callee,
                            &sub_params,
                            callees,
                            host_log,
                            lists,
                            call_depth + 1,
                        )?;
                        if let Some(r) = inst.result {
                            env.insert(r, res);
                        }
                    } else {
                        let s0 = v0.and_then(|v| v.as_i64_scalar());
                        let s1 = v1.and_then(|v| v.as_i64_scalar());
                        host_log.push((hid, s0, s1));
                        if let Some(r) = inst.result {
                            let synth = (hid as i32)
                                .wrapping_add(s0.unwrap_or(0) as i32)
                                .wrapping_add(s1.unwrap_or(0) as i32);
                            env.insert(r, EvalVal::I32(synth));
                        }
                    }
                }
                IrOp::Jump(target) => {
                    next_block = Some(target);
                    break;
                }
                IrOp::BranchIf {
                    cond,
                    then_block,
                    else_block,
                } => {
                    let EvalVal::Bool(c) = *env.get(&cond).ok_or("missing branch cond")? else {
                        return Err("branch cond must be bool".to_string());
                    };
                    next_block = Some(if c { then_block } else { else_block });
                    break;
                }
                IrOp::Ret(v) => {
                    return env
                        .get(&v)
                        .copied()
                        .ok_or_else(|| "missing return value".to_string());
                }
                IrOp::RetVoid => return Ok(EvalVal::Void),
                _ => return Err(format!("unsupported op {:?}", inst.op)),
            }
        }

        cur_block = next_block.ok_or("block fell off without jump")?;
    }
}

fn build_double_val() -> IrFunc {
    let mut f = IrFunc::new("double_val", IrType::I32, ShapeHash::new([1; 8]));
    let b = f.add_block();
    let x = f.alloc_value();
    let sum = f.alloc_value();
    assert!(f.push_inst(b, IrInst::new(Some(x), IrType::I32, IrOp::Param(0))));
    assert!(f.push_inst(b, IrInst::new(Some(sum), IrType::I32, IrOp::Add(x, x))));
    assert!(f.push_inst(b, IrInst::new(None, IrType::Void, IrOp::Ret(sum))));
    f
}

fn build_scale_plus_offset() -> IrFunc {
    let mut f = IrFunc::new("scale_plus_offset", IrType::I32, ShapeHash::new([2; 8]));
    let b = f.add_block();
    let x = f.alloc_value();
    let doubled = f.alloc_value();
    let zero = f.alloc_value();
    let aligned = f.alloc_value();
    let offset = f.alloc_value();
    let out = f.alloc_value();
    assert!(f.push_inst(b, IrInst::new(Some(x), IrType::I32, IrOp::Param(0))));
    assert!(f.push_inst(
        b,
        IrInst::new(
            Some(doubled),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("double_val"),
                arg0: Some(x),
                arg1: None,
            }
        )
    ));
    assert!(f.push_inst(b, IrInst::new(Some(zero), IrType::I32, IrOp::ConstI32(0))));
    assert!(f.push_inst(
        b,
        IrInst::new(Some(aligned), IrType::I32, IrOp::Add(doubled, zero))
    ));
    assert!(f.push_inst(b, IrInst::new(Some(offset), IrType::I32, IrOp::ConstI32(7))));
    assert!(f.push_inst(
        b,
        IrInst::new(Some(out), IrType::I32, IrOp::Add(aligned, offset))
    ));
    assert!(f.push_inst(b, IrInst::new(None, IrType::Void, IrOp::Ret(out))));
    f
}

fn build_caller_func() -> IrFunc {
    let mut f = IrFunc::new("caller", IrType::I32, ShapeHash::new([3; 8]));
    let b = f.add_block();
    let x = f.alloc_value();
    let five = f.alloc_value();
    let c_res = f.alloc_value();
    let d_res = f.alloc_value();
    let one = f.alloc_value();
    let scaled = f.alloc_value();
    let dead_k = f.alloc_value();
    let dead_mul = f.alloc_value();
    let total = f.alloc_value();

    assert!(f.push_inst(b, IrInst::new(Some(x), IrType::I32, IrOp::Param(0))));
    assert!(f.push_inst(b, IrInst::new(Some(five), IrType::I32, IrOp::ConstI32(5))));
    assert!(f.push_inst(
        b,
        IrInst::new(
            Some(c_res),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("scale_plus_offset"),
                arg0: Some(five),
                arg1: None,
            }
        )
    ));
    assert!(f.push_inst(
        b,
        IrInst::new(
            Some(d_res),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("scale_plus_offset"),
                arg0: Some(x),
                arg1: None,
            }
        )
    ));
    assert!(f.push_inst(b, IrInst::new(Some(one), IrType::I32, IrOp::ConstI32(1))));
    assert!(f.push_inst(
        b,
        IrInst::new(Some(scaled), IrType::I32, IrOp::Mul(d_res, one))
    ));
    assert!(f.push_inst(b, IrInst::new(Some(dead_k), IrType::I32, IrOp::ConstI32(42))));
    assert!(f.push_inst(
        b,
        IrInst::new(Some(dead_mul), IrType::I32, IrOp::Mul(x, dead_k))
    ));
    assert!(f.push_inst(
        b,
        IrInst::new(Some(total), IrType::I32, IrOp::Add(c_res, scaled))
    ));
    assert!(f.push_inst(b, IrInst::new(None, IrType::Void, IrOp::Ret(total))));
    f
}

#[test]
fn inlines_helper_chain_and_folds_constants_with_exact_parity() {
    let double_val = build_double_val();
    let scale_plus_offset = build_scale_plus_offset();
    let caller = build_caller_func();

    assert!(is_inline_eligible(&double_val, 16));
    assert!(is_inline_eligible(&scale_plus_offset, 16));

    let mut callees = HashMap::new();
    callees.insert("double_val".to_string(), double_val.clone());
    callees.insert("scale_plus_offset".to_string(), scale_plus_offset.clone());

    let cfg = InlineConfig::default();
    let (opt, stats) = optimize_function(&caller, &callees, &cfg);

    assert!(stats.verified_ok, "optimized function must verify");
    assert_eq!(opt.verify(), Ok(()));
    assert!(
        stats.calls_inlined >= 4,
        "expected >= 4 nested calls inlined, got {}",
        stats.calls_inlined
    );
    assert!(
        stats.consts_folded >= 1,
        "expected >= 1 const/identity folded, got {}",
        stats.consts_folded
    );
    assert!(
        stats.dead_insts_removed >= 1,
        "expected >= 1 dead inst removed, got {}",
        stats.dead_insts_removed
    );
    assert!(
        stats.insts_after < stats.insts_before,
        "expected inst count reduction: {} -> {}",
        stats.insts_before,
        stats.insts_after
    );

    // Ensure no CallHost instructions remain in `opt` after full helper-chain inlining.
    let remaining_calls = opt
        .blocks
        .iter()
        .flat_map(|b| b.insts.iter())
        .filter(|i| matches!(i.op, IrOp::CallHost { .. }))
        .count();
    assert_eq!(remaining_calls, 0);

    // Also verify `optimize_module` over the whole 3-function module.
    let (mod_funcs, mod_stats) = optimize_module(&[caller.clone(), scale_plus_offset, double_val], &cfg);
    assert!(mod_stats.verified_ok);
    assert_eq!(mod_funcs.len(), 3);
    for mf in &mod_funcs {
        assert_eq!(mf.verify(), Ok(()));
    }

    // 50 varied inputs (zero, negatives, positives, large ints, extremes).
    let mut inputs: Vec<i32> = vec![
        0,
        1,
        -1,
        2,
        -2,
        5,
        -5,
        7,
        -7,
        42,
        -42,
        127,
        -128,
        1024,
        -1024,
        65_535,
        -65_536,
        1_000_000,
        -1_000_000,
        i32::MAX / 4,
        i32::MIN / 4,
        i32::MAX / 2,
        i32::MIN / 2,
        i32::MAX - 1,
        i32::MIN + 1,
        i32::MAX,
        i32::MIN,
    ];
    let mut seed: i32 = 0x1357_2468;
    while inputs.len() < 50 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        inputs.push(seed);
    }
    assert_eq!(inputs.len(), 50);

    for x in inputs {
        let orig_out = eval_ir(&caller, &[EvalVal::I32(x)], &callees).expect("orig eval");
        let opt_out = eval_ir(&opt, &[EvalVal::I32(x)], &callees).expect("opt eval");
        let mod_out = eval_ir(&mod_funcs[0], &[EvalVal::I32(x)], &callees).expect("mod eval");
        assert_eq!(opt_out, orig_out, "parity mismatch at x={x}");
        assert_eq!(mod_out, orig_out, "module parity mismatch at x={x}");
        let expected = 17i32.wrapping_add(x.wrapping_add(x).wrapping_add(7));
        assert_eq!(opt_out.ret, EvalVal::I32(expected), "math mismatch at x={x}");
    }

    // Verify 64-bit constant folding & algebraic identities (`x * 0 -> 0`, `x + 0 -> x`, `x * 1 -> x`).
    let mut f64_fn = IrFunc::new("fold64", IrType::I64, ShapeHash::new([4; 8]));
    let b = f64_fn.add_block();
    let p0 = f64_fn.alloc_value();
    let z64 = f64_fn.alloc_value();
    let o64 = f64_fn.alloc_value();
    let c2 = f64_fn.alloc_value();
    let c3 = f64_fn.alloc_value();
    let csum = f64_fn.alloc_value();
    let mul_zero = f64_fn.alloc_value();
    let add_zero = f64_fn.alloc_value();
    let mul_one = f64_fn.alloc_value();
    let res = f64_fn.alloc_value();
    assert!(f64_fn.push_inst(b, IrInst::new(Some(p0), IrType::I64, IrOp::Param(0))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(z64), IrType::I64, IrOp::ConstI64(0))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(o64), IrType::I64, IrOp::ConstI64(1))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(c2), IrType::I64, IrOp::ConstI64(1_000_000_000_000))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(c3), IrType::I64, IrOp::ConstI64(2_500_000_000_000))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(csum), IrType::I64, IrOp::Add(c2, c3))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(mul_zero), IrType::I64, IrOp::Mul(p0, z64))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(add_zero), IrType::I64, IrOp::Add(p0, mul_zero))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(mul_one), IrType::I64, IrOp::Mul(add_zero, o64))));
    assert!(f64_fn.push_inst(b, IrInst::new(Some(res), IrType::I64, IrOp::Add(mul_one, csum))));
    assert!(f64_fn.push_inst(b, IrInst::new(None, IrType::Void, IrOp::Ret(res))));

    let (opt64, stats64) = optimize_function(&f64_fn, &HashMap::new(), &cfg);
    assert!(stats64.verified_ok);
    assert_eq!(opt64.verify(), Ok(()));
    assert!(stats64.consts_folded >= 4);
    assert!(stats64.insts_after < stats64.insts_before);
    for x in [0i64, -1, 1, -9_000_000_000, 9_000_000_000, i64::MIN, i64::MAX] {
        let orig_v = eval_ir(&f64_fn, &[EvalVal::I64(x)], &HashMap::new()).expect("orig64");
        let opt_v = eval_ir(&opt64, &[EvalVal::I64(x)], &HashMap::new()).expect("opt64");
        assert_eq!(opt_v, orig_v);
    }
}

#[test]
fn never_eliminates_side_effecting_host_calls_or_loops() {
    // Side-effecting function with unused CallHost and ListPush results + dead pure arithmetic.
    let mut f = IrFunc::new("side_effects", IrType::I32, ShapeHash::new([5; 8]));
    let b = f.add_block();
    let p0 = f.alloc_value();
    let list = f.alloc_value();
    let elem = f.alloc_value();
    let push_res = f.alloc_value();
    let host_res = f.alloc_value();
    let dead_a = f.alloc_value();
    let dead_b = f.alloc_value();
    let dead_sum = f.alloc_value();
    let three = f.alloc_value();
    let out = f.alloc_value();

    assert!(f.push_inst(b, IrInst::new(Some(p0), IrType::I32, IrOp::Param(0))));
    assert!(f.push_inst(b, IrInst::new(Some(list), IrType::Ref, IrOp::ListNew)));
    assert!(f.push_inst(b, IrInst::new(Some(elem), IrType::I32, IrOp::ConstI32(99))));
    assert!(f.push_inst(
        b,
        IrInst::new(
            Some(push_res),
            IrType::Bool,
            IrOp::ListPush { list, elem }
        )
    ));
    assert!(f.push_inst(
        b,
        IrInst::new(
            Some(host_res),
            IrType::I32,
            IrOp::CallHost {
                hook_id: 9991,
                arg0: Some(p0),
                arg1: Some(elem),
            }
        )
    ));
    assert!(f.push_inst(b, IrInst::new(Some(dead_a), IrType::I32, IrOp::ConstI32(12))));
    assert!(f.push_inst(b, IrInst::new(Some(dead_b), IrType::I32, IrOp::ConstI32(34))));
    assert!(f.push_inst(b, IrInst::new(Some(dead_sum), IrType::I32, IrOp::Add(dead_a, dead_b))));
    assert!(f.push_inst(b, IrInst::new(Some(three), IrType::I32, IrOp::ConstI32(3))));
    assert!(f.push_inst(b, IrInst::new(Some(out), IrType::I32, IrOp::Mul(p0, three))));
    assert!(f.push_inst(b, IrInst::new(None, IrType::Void, IrOp::Ret(out))));

    let cfg = InlineConfig::default();
    let (opt, stats) = optimize_function(&f, &HashMap::new(), &cfg);
    assert!(stats.verified_ok);
    assert_eq!(opt.verify(), Ok(()));
    assert!(stats.dead_insts_removed >= 3);

    let has_push = opt.blocks[0]
        .insts
        .iter()
        .any(|i| matches!(i.op, IrOp::ListPush { .. }));
    let has_host = opt.blocks[0]
        .insts
        .iter()
        .any(|i| matches!(i.op, IrOp::CallHost { hook_id: 9991, .. }));
    assert!(has_push, "DCE must preserve ListPush with unused result");
    assert!(has_host, "DCE must preserve CallHost with unused result");

    for x in [-100, -1, 0, 1, 77] {
        let orig_eval = eval_ir(&f, &[EvalVal::I32(x)], &HashMap::new()).expect("orig");
        let opt_eval = eval_ir(&opt, &[EvalVal::I32(x)], &HashMap::new()).expect("opt");
        assert_eq!(opt_eval, orig_eval, "side-effect parity at x={x}");
    }

    // Large callee (> 16 insts) MUST NOT be inline-eligible.
    let mut large = IrFunc::new("large_helper", IrType::I32, ShapeHash::new([6; 8]));
    let lb = large.add_block();
    let mut acc = large.alloc_value();
    assert!(large.push_inst(lb, IrInst::new(Some(acc), IrType::I32, IrOp::Param(0))));
    let one = large.alloc_value();
    assert!(large.push_inst(lb, IrInst::new(Some(one), IrType::I32, IrOp::ConstI32(1))));
    for _ in 0..16 {
        let next = large.alloc_value();
        assert!(large.push_inst(lb, IrInst::new(Some(next), IrType::I32, IrOp::Add(acc, one))));
        acc = next;
    }
    assert!(large.push_inst(lb, IrInst::new(None, IrType::Void, IrOp::Ret(acc))));
    assert_eq!(large.verify(), Ok(()));
    assert!(large.inst_count() > 16);
    assert!(!is_inline_eligible(&large, cfg.max_callee_insts));

    // Multi-block / loop callee MUST NOT be inline-eligible.
    let mut multi = IrFunc::new("loop_helper", IrType::I32, ShapeHash::new([7; 8]));
    let b0 = multi.add_block();
    let b1 = multi.add_block();
    let b2 = multi.add_block();
    let mp = multi.alloc_value();
    let mz = multi.alloc_value();
    let cond = multi.alloc_value();
    assert!(multi.push_inst(b0, IrInst::new(Some(mp), IrType::I32, IrOp::Param(0))));
    assert!(multi.push_inst(b0, IrInst::new(Some(mz), IrType::I32, IrOp::ConstI32(0))));
    assert!(multi.push_inst(b0, IrInst::new(Some(cond), IrType::Bool, IrOp::Gt(mp, mz))));
    assert!(multi.push_inst(
        b0,
        IrInst::new(
            None,
            IrType::Void,
            IrOp::BranchIf {
                cond,
                then_block: b1,
                else_block: b2,
            }
        )
    ));
    assert!(multi.push_inst(b1, IrInst::new(None, IrType::Void, IrOp::Ret(mp))));
    assert!(multi.push_inst(b2, IrInst::new(None, IrType::Void, IrOp::Ret(mz))));
    assert_eq!(multi.verify(), Ok(()));
    assert!(!is_inline_eligible(&multi, cfg.max_callee_insts));

    // Recursive callee MUST NOT be inline-eligible.
    let mut rec = IrFunc::new("self_rec", IrType::I32, ShapeHash::new([8; 8]));
    let rb = rec.add_block();
    let rp = rec.alloc_value();
    let rcall = rec.alloc_value();
    assert!(rec.push_inst(rb, IrInst::new(Some(rp), IrType::I32, IrOp::Param(0))));
    assert!(rec.push_inst(
        rb,
        IrInst::new(
            Some(rcall),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("self_rec"),
                arg0: Some(rp),
                arg1: None,
            }
        )
    ));
    assert!(rec.push_inst(rb, IrInst::new(None, IrType::Void, IrOp::Ret(rcall))));
    assert_eq!(rec.verify(), Ok(()));
    assert!(!is_inline_eligible(&rec, cfg.max_callee_insts));

    // Unverified empty callee MUST NOT be inline-eligible.
    let empty = IrFunc::new("empty_bad", IrType::I32, ShapeHash::new([9; 8]));
    assert!(!is_inline_eligible(&empty, cfg.max_callee_insts));

    // Calling ineligible callees must not inline any of them.
    let mut bad_caller = IrFunc::new("bad_caller", IrType::I32, ShapeHash::new([10; 8]));
    let cb = bad_caller.add_block();
    let cp = bad_caller.alloc_value();
    let c1 = bad_caller.alloc_value();
    let c2 = bad_caller.alloc_value();
    let c3 = bad_caller.alloc_value();
    let s1 = bad_caller.alloc_value();
    let s2 = bad_caller.alloc_value();
    assert!(bad_caller.push_inst(cb, IrInst::new(Some(cp), IrType::I32, IrOp::Param(0))));
    assert!(bad_caller.push_inst(
        cb,
        IrInst::new(
            Some(c1),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("large_helper"),
                arg0: Some(cp),
                arg1: None,
            }
        )
    ));
    assert!(bad_caller.push_inst(
        cb,
        IrInst::new(
            Some(c2),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("loop_helper"),
                arg0: Some(cp),
                arg1: None,
            }
        )
    ));
    assert!(bad_caller.push_inst(
        cb,
        IrInst::new(
            Some(c3),
            IrType::I32,
            IrOp::CallHost {
                hook_id: hook_id("self_rec"),
                arg0: Some(cp),
                arg1: None,
            }
        )
    ));
    assert!(bad_caller.push_inst(cb, IrInst::new(Some(s1), IrType::I32, IrOp::Add(c1, c2))));
    assert!(bad_caller.push_inst(cb, IrInst::new(Some(s2), IrType::I32, IrOp::Add(s1, c3))));
    assert!(bad_caller.push_inst(cb, IrInst::new(None, IrType::Void, IrOp::Ret(s2))));

    let mut bad_callees = HashMap::new();
    bad_callees.insert("large_helper".to_string(), large);
    bad_callees.insert("loop_helper".to_string(), multi);
    bad_callees.insert("self_rec".to_string(), rec);
    let (bad_opt, bad_stats) = optimize_function(&bad_caller, &bad_callees, &cfg);
    assert!(bad_stats.verified_ok);
    assert_eq!(bad_stats.calls_inlined, 0);
    assert_eq!(bad_opt.verify(), Ok(()));
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn real_classfile_lifted_methods_optimize_cleanly_and_verify() {
    let classes_dir = workspace_root().join("tools/map/fixtures/classes");
    let fixture_classes = [
        "mod/mod/Controller.class",
        "mod/mod/ControllerHandler.class",
        "mod/mod/Network.class",
        "mod/mod/PipeBlock.class",
        "mod/mod/Pusher.class",
        "mod/mod/Renderer.class",
        "mod/mod/Util.class",
        "other/other/Bus.class",
        "platform/plat/Block.class",
        "platform/plat/BlockEntity.class",
        "platform/plat/Pos.class",
        "platform/plat/PoseStack.class",
    ];

    let mut lifted: Vec<IrFunc> = Vec::new();
    for rel in fixture_classes {
        let path = classes_dir.join(rel);
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let parsed = parse_class(&bytes)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
        for method in &parsed.methods {
            if method.code.is_some() {
                let func = lift_class_method(&parsed, &method.name).unwrap_or_else(|e| {
                    panic!("lift {}::{}: {e}", parsed.name, method.name)
                });
                assert_eq!(
                    func.verify(),
                    Ok(()),
                    "pre-opt verify failed for {}::{}",
                    parsed.name,
                    method.name
                );
                lifted.push(func);
            }
        }
    }

    assert!(
        lifted.len() >= 20,
        "expected >= 20 lifted methods from real fixture classes, got {}",
        lifted.len()
    );

    let cfg = InlineConfig::default();
    let (optimized, stats) = optimize_module(&lifted, &cfg);
    assert!(stats.verified_ok, "all lifted fixture methods must verify after optimization");
    assert_eq!(optimized.len(), lifted.len());
    assert!(stats.insts_after <= stats.insts_before);

    for (orig, opt) in lifted.iter().zip(optimized.iter()) {
        assert_eq!(
            opt.verify(),
            Ok(()),
            "post-opt verify failed for {}",
            orig.name
        );
        assert_eq!(opt.shape, orig.shape, "shape hash preserved for {}", orig.name);
    }
}
