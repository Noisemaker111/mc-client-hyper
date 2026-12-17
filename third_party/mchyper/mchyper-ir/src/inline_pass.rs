//! Intra-module small-helper inliner, constant propagation/folding,
//! algebraic simplification, and pure dead-code elimination over
//! [`IrFunc`]. Purely structural — zero mod or game names are inspected.

use std::collections::{HashMap, HashSet};

use crate::lower::{hook_id, operands};
use crate::{IrFunc, IrInst, IrOp, IrType, IrValue};

/// Configuration controlling helper inlining and local IR simplification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineConfig {
    /// Maximum number of instructions allowed in an inlineable callee.
    pub max_callee_insts: usize,
    /// Maximum nested inline expansion depth from an original call site.
    pub max_inline_depth: usize,
    /// Whether to run constant folding and algebraic simplification.
    pub enable_const_fold: bool,
    /// Whether to eliminate unused pure instructions.
    pub enable_dce: bool,
}

impl Default for InlineConfig {
    fn default() -> Self {
        Self {
            max_callee_insts: 16,
            max_inline_depth: 3,
            enable_const_fold: true,
            enable_dce: true,
        }
    }
}

/// Summary counters produced by [`optimize_function`] and [`optimize_module`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InlineStats {
    /// Number of call sites expanded inline.
    pub calls_inlined: usize,
    /// Number of constant-folding and algebraic simplifications applied.
    pub consts_folded: usize,
    /// Number of dead pure instructions removed.
    pub dead_insts_removed: usize,
    /// Instruction count before optimization.
    pub insts_before: usize,
    /// Instruction count after optimization.
    pub insts_after: usize,
    /// `true` iff every transformed function passed [`IrFunc::verify`].
    pub verified_ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstVal {
    Bool(bool),
    I32(i32),
    I64(i64),
}

enum SimplifyAction {
    ReplaceOp(IrOp, ConstVal),
    Alias(IrValue),
    Unchanged,
}

/// Returns `true` iff `func` is a verified, non-recursive, single-block
/// helper with `<= max_insts` instructions ending in `Ret`/`RetVoid`.
pub fn is_inline_eligible(func: &IrFunc, max_insts: usize) -> bool {
    if func.blocks.len() != 1 {
        return false;
    }
    let block = &func.blocks[0];
    if block.insts.is_empty() || block.insts.len() > max_insts {
        return false;
    }
    if func.verify().is_err() {
        return false;
    }
    let Some(last) = block.insts.last() else {
        return false;
    };
    if !matches!(last.op, IrOp::Ret(_) | IrOp::RetVoid) {
        return false;
    }
    let self_hooks = candidate_self_hook_ids(&func.name);
    for inst in &block.insts {
        if matches!(inst.op, IrOp::Jump(_) | IrOp::BranchIf { .. }) {
            return false;
        }
        if let IrOp::CallHost { hook_id: hid, .. } = inst.op
            && self_hooks.contains(&hid)
        {
            return false;
        }
    }
    true
}

/// Optimizes `func` by inlining eligible callees from `callees`, folding
/// constants and algebraic identities, and removing dead pure code.
/// Fail-closed: if verification fails at any point, reverts to `func.clone()`
/// with `verified_ok: false`.
pub fn optimize_function(
    func: &IrFunc,
    callees: &HashMap<String, IrFunc>,
    config: &InlineConfig,
) -> (IrFunc, InlineStats) {
    let insts_before = func.inst_count();
    if func.verify().is_err() {
        return (
            func.clone(),
            InlineStats {
                insts_before,
                insts_after: insts_before,
                verified_ok: false,
                ..InlineStats::default()
            },
        );
    }

    let mut out = func.clone();
    let hook_map = build_hook_map(callees);
    let calls_inlined = if config.max_inline_depth > 0 && !hook_map.is_empty() {
        inline_calls(&mut out, &hook_map, config)
    } else {
        0
    };
    let (consts_folded, dead_insts_removed) = simplify_func(&mut out, config);

    if out.verify().is_err() {
        return (
            func.clone(),
            InlineStats {
                calls_inlined: 0,
                consts_folded: 0,
                dead_insts_removed: 0,
                insts_before,
                insts_after: insts_before,
                verified_ok: false,
            },
        );
    }

    let insts_after = out.inst_count();
    (
        out,
        InlineStats {
            calls_inlined,
            consts_folded,
            dead_insts_removed,
            insts_before,
            insts_after,
            verified_ok: true,
        },
    )
}

/// Optimizes every function in `funcs` against the module's unambiguous
/// function map and returns the transformed functions plus aggregated stats.
pub fn optimize_module(funcs: &[IrFunc], config: &InlineConfig) -> (Vec<IrFunc>, InlineStats) {
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for func in funcs {
        if !func.name.is_empty() {
            *name_counts.entry(func.name.as_str()).or_insert(0) += 1;
        }
    }

    let mut callees: HashMap<String, IrFunc> = HashMap::new();
    for func in funcs {
        if !func.name.is_empty() && name_counts.get(func.name.as_str()).copied() == Some(1) {
            callees.insert(func.name.clone(), func.clone());
        }
    }

    let mut out_funcs = Vec::with_capacity(funcs.len());
    let mut total = InlineStats {
        verified_ok: true,
        ..InlineStats::default()
    };

    for func in funcs {
        let (opt, stats) = optimize_function(func, &callees, config);
        out_funcs.push(opt);
        total.calls_inlined += stats.calls_inlined;
        total.consts_folded += stats.consts_folded;
        total.dead_insts_removed += stats.dead_insts_removed;
        total.insts_before += stats.insts_before;
        total.insts_after += stats.insts_after;
        total.verified_ok = total.verified_ok && stats.verified_ok;
    }

    (out_funcs, total)
}

fn candidate_self_hook_ids(name: &str) -> Vec<u32> {
    if name.is_empty() {
        return Vec::new();
    }
    let mut ids = vec![hook_id(name)];
    if !name.starts_with("call:") {
        ids.push(hook_id(&format!("call:{name}")));
    }
    if name.contains("::") {
        let dotted = name.replace("::", ".");
        ids.push(hook_id(&dotted));
        if !dotted.starts_with("call:") {
            ids.push(hook_id(&format!("call:{dotted}")));
        }
    }
    ids
}

fn build_hook_map<'a>(
    callees: &'a HashMap<String, IrFunc>,
) -> HashMap<u32, (&'a str, &'a IrFunc)> {
    let mut candidates: HashMap<u32, Vec<(&'a str, &'a IrFunc)>> = HashMap::new();
    for (key, func) in callees {
        if key.is_empty() {
            continue;
        }
        let mut hids = vec![hook_id(key)];
        if !key.starts_with("call:") {
            hids.push(hook_id(&format!("call:{key}")));
        }
        if key.contains("::") {
            let dotted = key.replace("::", ".");
            hids.push(hook_id(&dotted));
            if !dotted.starts_with("call:") {
                hids.push(hook_id(&format!("call:{dotted}")));
            }
        }
        hids.sort_unstable();
        hids.dedup();
        for hid in hids {
            candidates
                .entry(hid)
                .or_default()
                .push((key.as_str(), func));
        }
    }

    let mut unique = HashMap::new();
    for (hid, list) in candidates {
        if list.len() == 1 {
            unique.insert(hid, list[0]);
        }
    }
    unique
}

fn resolve_value(mut v: IrValue, subst: &HashMap<IrValue, IrValue>) -> IrValue {
    let mut hops = 0usize;
    while let Some(&next) = subst.get(&v) {
        if next == v || hops >= subst.len() {
            break;
        }
        v = next;
        hops += 1;
    }
    v
}

fn map_op_values(op: IrOp, mut f: impl FnMut(IrValue) -> IrValue) -> IrOp {
    match op {
        IrOp::ConstBool(_)
        | IrOp::ConstI32(_)
        | IrOp::ConstI64(_)
        | IrOp::ConstF64(_)
        | IrOp::Param(_)
        | IrOp::Jump(_)
        | IrOp::ListNew
        | IrOp::ConstNull
        | IrOp::ConstString { .. }
        | IrOp::NewObj { .. }
        | IrOp::GetStatic { .. }
        | IrOp::RetVoid => op,
        IrOp::Add(a, b) => IrOp::Add(f(a), f(b)),
        IrOp::Sub(a, b) => IrOp::Sub(f(a), f(b)),
        IrOp::Mul(a, b) => IrOp::Mul(f(a), f(b)),
        IrOp::Div(a, b) => IrOp::Div(f(a), f(b)),
        IrOp::Rem(a, b) => IrOp::Rem(f(a), f(b)),
        IrOp::Eq(a, b) => IrOp::Eq(f(a), f(b)),
        IrOp::Ne(a, b) => IrOp::Ne(f(a), f(b)),
        IrOp::Lt(a, b) => IrOp::Lt(f(a), f(b)),
        IrOp::Le(a, b) => IrOp::Le(f(a), f(b)),
        IrOp::Gt(a, b) => IrOp::Gt(f(a), f(b)),
        IrOp::Ge(a, b) => IrOp::Ge(f(a), f(b)),
        IrOp::BitAnd(a, b) => IrOp::BitAnd(f(a), f(b)),
        IrOp::BitOr(a, b) => IrOp::BitOr(f(a), f(b)),
        IrOp::BitXor(a, b) => IrOp::BitXor(f(a), f(b)),
        IrOp::Shl(a, b) => IrOp::Shl(f(a), f(b)),
        IrOp::Shr(a, b) => IrOp::Shr(f(a), f(b)),
        IrOp::Ushr(a, b) => IrOp::Ushr(f(a), f(b)),
        IrOp::FAdd(a, b) => IrOp::FAdd(f(a), f(b)),
        IrOp::FSub(a, b) => IrOp::FSub(f(a), f(b)),
        IrOp::FMul(a, b) => IrOp::FMul(f(a), f(b)),
        IrOp::FDiv(a, b) => IrOp::FDiv(f(a), f(b)),
        IrOp::CmpThreeWay(a, b, nan_greater) => {
            IrOp::CmpThreeWay(f(a), f(b), nan_greater)
        }
        IrOp::Neg(a) => IrOp::Neg(f(a)),
        IrOp::FNeg(a) => IrOp::FNeg(f(a)),
        IrOp::CastI32ToI64(a) => IrOp::CastI32ToI64(f(a)),
        IrOp::CastI64ToI32(a) => IrOp::CastI64ToI32(f(a)),
        IrOp::CastI32ToF64(a) => IrOp::CastI32ToF64(f(a)),
        IrOp::CastI64ToF64(a) => IrOp::CastI64ToF64(f(a)),
        IrOp::CastF64ToI32(a) => IrOp::CastF64ToI32(f(a)),
        IrOp::CastF64ToI64(a) => IrOp::CastF64ToI64(f(a)),
        IrOp::TruncByte(a) => IrOp::TruncByte(f(a)),
        IrOp::TruncChar(a) => IrOp::TruncChar(f(a)),
        IrOp::TruncShort(a) => IrOp::TruncShort(f(a)),
        IrOp::Ret(a) => IrOp::Ret(f(a)),
        IrOp::BranchIf {
            cond,
            then_block,
            else_block,
        } => IrOp::BranchIf {
            cond: f(cond),
            then_block,
            else_block,
        },
        IrOp::ListPush { list, elem } => IrOp::ListPush {
            list: f(list),
            elem: f(elem),
        },
        IrOp::ListContains { list, elem } => IrOp::ListContains {
            list: f(list),
            elem: f(elem),
        },
        IrOp::ListIndexOf { list, elem } => IrOp::ListIndexOf {
            list: f(list),
            elem: f(elem),
        },
        IrOp::GetField { obj, field_cp } => IrOp::GetField { obj: f(obj), field_cp },
        IrOp::PutField { obj, val, field_cp } => IrOp::PutField { obj: f(obj), val: f(val), field_cp },
        IrOp::PutStatic { val, field_cp } => IrOp::PutStatic { val: f(val), field_cp },
        IrOp::ArrayLen(a) => IrOp::ArrayLen(f(a)),
        IrOp::ArrayGet { arr, idx } => IrOp::ArrayGet { arr: f(arr), idx: f(idx) },
        IrOp::ArraySet { arr, idx, val } => {
            IrOp::ArraySet { arr: f(arr), idx: f(idx), val: f(val) }
        }
        IrOp::NewArray { elem_kind, len } => IrOp::NewArray { elem_kind, len: f(len) },
        IrOp::InvokeMethod { kind, method_cp, arg0, arg1, arg2 } => IrOp::InvokeMethod {
            kind,
            method_cp,
            arg0: arg0.map(&mut f),
            arg1: arg1.map(&mut f),
            arg2: arg2.map(&mut f),
        },
        IrOp::ListLen(a) => IrOp::ListLen(f(a)),
        IrOp::CallHost {
            hook_id,
            arg0,
            arg1,
        } => IrOp::CallHost {
            hook_id,
            arg0: arg0.map(&mut f),
            arg1: arg1.map(&mut f),
        },
    }
}

fn inline_calls(
    func: &mut IrFunc,
    hook_map: &HashMap<u32, (&str, &IrFunc)>,
    config: &InlineConfig,
) -> usize {
    let mut calls_inlined = 0usize;
    let mut subst: HashMap<IrValue, IrValue> = HashMap::new();
    let mut active_stack = Vec::new();
    if !func.name.is_empty() {
        active_stack.push(func.name.clone());
    }

    let block_count = func.blocks.len();
    for b_idx in 0..block_count {
        let orig_insts = std::mem::take(&mut func.blocks[b_idx].insts);
        let mut new_insts = Vec::with_capacity(orig_insts.len());

        for mut inst in orig_insts {
            inst.op = map_op_values(inst.op, |v| resolve_value(v, &subst));

            if let IrOp::CallHost {
                hook_id: hid,
                arg0,
                arg1,
            } = inst.op
                && let Some(&(callee_key, callee)) = hook_map.get(&hid)
            {
                let mut expanded = Vec::new();
                if let Some(ret_val_opt) = expand_call(
                    func,
                    callee_key,
                    callee,
                    [arg0, arg1],
                    inst.result.is_some(),
                    0,
                    &mut active_stack,
                    hook_map,
                    config,
                    &mut expanded,
                    &mut calls_inlined,
                ) {
                    new_insts.extend(expanded);
                    if let (Some(old_res), Some(new_res)) = (inst.result, ret_val_opt) {
                        subst.insert(old_res, new_res);
                    }
                    continue;
                }
            }

            new_insts.push(inst);
        }

        func.blocks[b_idx].insts = new_insts;
    }

    calls_inlined
}

#[allow(clippy::too_many_arguments)]
fn expand_call(
    out: &mut IrFunc,
    callee_key: &str,
    callee: &IrFunc,
    args: [Option<IrValue>; 2],
    needs_ret_val: bool,
    depth: usize,
    active_stack: &mut Vec<String>,
    hook_map: &HashMap<u32, (&str, &IrFunc)>,
    config: &InlineConfig,
    emitted: &mut Vec<IrInst>,
    calls_inlined: &mut usize,
) -> Option<Option<IrValue>> {
    if depth >= config.max_inline_depth {
        return None;
    }
    if active_stack
        .iter()
        .any(|name| name == callee_key || (!callee.name.is_empty() && name == &callee.name))
    {
        return None;
    }
    if !is_inline_eligible(callee, config.max_callee_insts) {
        return None;
    }

    let body = &callee.blocks[0].insts;
    let last = body.last()?;
    if needs_ret_val && !matches!(last.op, IrOp::Ret(_)) {
        return None;
    }
    for c_inst in body {
        if let IrOp::Param(idx) = c_inst.op {
            let idx = usize::try_from(idx).ok()?;
            if idx >= args.len() || args[idx].is_none() {
                return None;
            }
        }
    }

    let saved_len = emitted.len();
    let saved_calls = *calls_inlined;
    *calls_inlined += 1;
    active_stack.push(callee_key.to_string());

    let mut value_map: HashMap<IrValue, IrValue> = HashMap::new();
    let mut ret_val: Option<Option<IrValue>> = None;

    for c_inst in body {
        match c_inst.op {
            IrOp::Param(idx) => {
                let Some(arg_val) = usize::try_from(idx).ok().and_then(|i| args[i]) else {
                    emitted.truncate(saved_len);
                    *calls_inlined = saved_calls;
                    active_stack.pop();
                    return None;
                };
                if let Some(r) = c_inst.result {
                    value_map.insert(r, arg_val);
                }
            }
            IrOp::Ret(v) => {
                let Some(&mapped) = value_map.get(&v) else {
                    emitted.truncate(saved_len);
                    *calls_inlined = saved_calls;
                    active_stack.pop();
                    return None;
                };
                ret_val = Some(Some(mapped));
                break;
            }
            IrOp::RetVoid => {
                ret_val = Some(None);
                break;
            }
            IrOp::CallHost {
                hook_id: sub_hid,
                arg0,
                arg1,
            } => {
                let m_arg0 = match arg0 {
                    Some(v) => match value_map.get(&v).copied() {
                        Some(mv) => Some(mv),
                        None => {
                            emitted.truncate(saved_len);
                            *calls_inlined = saved_calls;
                            active_stack.pop();
                            return None;
                        }
                    },
                    None => None,
                };
                let m_arg1 = match arg1 {
                    Some(v) => match value_map.get(&v).copied() {
                        Some(mv) => Some(mv),
                        None => {
                            emitted.truncate(saved_len);
                            *calls_inlined = saved_calls;
                            active_stack.pop();
                            return None;
                        }
                    },
                    None => None,
                };

                if let Some(&(sub_key, sub_callee)) = hook_map.get(&sub_hid)
                    && let Some(sub_ret) = expand_call(
                        out,
                        sub_key,
                        sub_callee,
                        [m_arg0, m_arg1],
                        c_inst.result.is_some(),
                        depth + 1,
                        active_stack,
                        hook_map,
                        config,
                        emitted,
                        calls_inlined,
                    )
                {
                    if let (Some(c_res), Some(mapped_sub_ret)) = (c_inst.result, sub_ret) {
                        value_map.insert(c_res, mapped_sub_ret);
                    }
                    continue;
                }

                let fresh = c_inst.result.map(|c_res| {
                    let nv = out.alloc_value();
                    value_map.insert(c_res, nv);
                    nv
                });
                emitted.push(IrInst::new(
                    fresh,
                    c_inst.ty,
                    IrOp::CallHost {
                        hook_id: sub_hid,
                        arg0: m_arg0,
                        arg1: m_arg1,
                    },
                ));
            }
            other => {
                let mut missing = false;
                let mapped_op = map_op_values(other, |v| match value_map.get(&v).copied() {
                    Some(mv) => mv,
                    None => {
                        missing = true;
                        v
                    }
                });
                if missing {
                    emitted.truncate(saved_len);
                    *calls_inlined = saved_calls;
                    active_stack.pop();
                    return None;
                }
                let fresh = c_inst.result.map(|c_res| {
                    let nv = out.alloc_value();
                    value_map.insert(c_res, nv);
                    nv
                });
                emitted.push(IrInst::new(fresh, c_inst.ty, mapped_op));
            }
        }
    }

    active_stack.pop();
    if ret_val.is_none() {
        emitted.truncate(saved_len);
        *calls_inlined = saved_calls;
    }
    ret_val
}

fn simplify_func(func: &mut IrFunc, config: &InlineConfig) -> (usize, usize) {
    let mut total_folded = 0usize;
    let mut total_removed = 0usize;
    let mut subst: HashMap<IrValue, IrValue> = HashMap::new();

    for _ in 0..64 {
        let mut changed = false;
        if config.enable_const_fold {
            let (folded, rewrote) = fold_and_simplify_pass(func, &mut subst);
            if folded > 0 || rewrote {
                total_folded += folded;
                changed = true;
            }
        }
        if config.enable_dce {
            let removed = eliminate_dead_pure(func);
            if removed > 0 {
                total_removed += removed;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    (total_folded, total_removed)
}

fn is_zero(cv: ConstVal) -> bool {
    matches!(cv, ConstVal::I32(0) | ConstVal::I64(0))
}

fn is_one(cv: ConstVal) -> bool {
    matches!(cv, ConstVal::I32(1) | ConstVal::I64(1))
}

fn matches_int_ty(cv: ConstVal, ty: IrType) -> bool {
    matches!(
        (cv, ty),
        (ConstVal::I32(_), IrType::I32) | (ConstVal::I64(_), IrType::I64)
    )
}

fn zero_for_type(ty: IrType) -> Option<(IrOp, ConstVal)> {
    match ty {
        IrType::I32 => Some((IrOp::ConstI32(0), ConstVal::I32(0))),
        IrType::I64 => Some((IrOp::ConstI64(0), ConstVal::I64(0))),
        _ => None,
    }
}

fn simplify_arith(
    op: IrOp,
    ty: IrType,
    a: IrValue,
    b: IrValue,
    ca: Option<ConstVal>,
    cb: Option<ConstVal>,
) -> SimplifyAction {
    if let (Some(va), Some(vb)) = (ca, cb) {
        match (va, vb) {
            (ConstVal::I32(x), ConstVal::I32(y)) => {
                let val = match op {
                    IrOp::Add(..) => Some(x.wrapping_add(y)),
                    IrOp::Sub(..) => Some(x.wrapping_sub(y)),
                    IrOp::Mul(..) => Some(x.wrapping_mul(y)),
                    IrOp::Div(..) => (y != 0).then(|| x.wrapping_div(y)),
                    IrOp::Rem(..) => (y != 0).then(|| x.wrapping_rem(y)),
                    _ => None,
                };
                if let Some(v) = val {
                    return SimplifyAction::ReplaceOp(IrOp::ConstI32(v), ConstVal::I32(v));
                }
            }
            (ConstVal::I64(x), ConstVal::I64(y)) => {
                let val = match op {
                    IrOp::Add(..) => Some(x.wrapping_add(y)),
                    IrOp::Sub(..) => Some(x.wrapping_sub(y)),
                    IrOp::Mul(..) => Some(x.wrapping_mul(y)),
                    IrOp::Div(..) => (y != 0).then(|| x.wrapping_div(y)),
                    IrOp::Rem(..) => (y != 0).then(|| x.wrapping_rem(y)),
                    _ => None,
                };
                if let Some(v) = val {
                    return SimplifyAction::ReplaceOp(IrOp::ConstI64(v), ConstVal::I64(v));
                }
            }
            _ => {}
        }
    }

    match op {
        IrOp::Add(..) => {
            if let Some(v) = cb
                && is_zero(v)
                && matches_int_ty(v, ty)
            {
                return SimplifyAction::Alias(a);
            }
            if let Some(v) = ca
                && is_zero(v)
                && matches_int_ty(v, ty)
            {
                return SimplifyAction::Alias(b);
            }
        }
        IrOp::Sub(..) => {
            if let Some(v) = cb
                && is_zero(v)
                && matches_int_ty(v, ty)
            {
                return SimplifyAction::Alias(a);
            }
            if a == b
                && let Some((zero_op, zero_cv)) = zero_for_type(ty)
            {
                return SimplifyAction::ReplaceOp(zero_op, zero_cv);
            }
        }
        IrOp::Mul(..) => {
            if (ca.is_some_and(|v| is_zero(v) && matches_int_ty(v, ty))
                || cb.is_some_and(|v| is_zero(v) && matches_int_ty(v, ty)))
                && let Some((zero_op, zero_cv)) = zero_for_type(ty)
            {
                return SimplifyAction::ReplaceOp(zero_op, zero_cv);
            }
            if let Some(v) = cb
                && is_one(v)
                && matches_int_ty(v, ty)
            {
                return SimplifyAction::Alias(a);
            }
            if let Some(v) = ca
                && is_one(v)
                && matches_int_ty(v, ty)
            {
                return SimplifyAction::Alias(b);
            }
        }
        IrOp::Div(..) => {
            if let Some(v) = cb
                && is_one(v)
                && matches_int_ty(v, ty)
            {
                return SimplifyAction::Alias(a);
            }
        }
        IrOp::Rem(..) => {
            if let Some(v) = cb
                && is_one(v)
                && matches_int_ty(v, ty)
                && let Some((zero_op, zero_cv)) = zero_for_type(ty)
            {
                return SimplifyAction::ReplaceOp(zero_op, zero_cv);
            }
        }
        _ => {}
    }

    SimplifyAction::Unchanged
}

fn simplify_cmp(
    op: IrOp,
    ty: IrType,
    a: IrValue,
    b: IrValue,
    ca: Option<ConstVal>,
    cb: Option<ConstVal>,
) -> SimplifyAction {
    if let (Some(va), Some(vb)) = (ca, cb) {
        let folded = match (va, vb) {
            (ConstVal::I32(x), ConstVal::I32(y)) => Some(match op {
                IrOp::Eq(..) => x == y,
                IrOp::Ne(..) => x != y,
                IrOp::Lt(..) => x < y,
                IrOp::Le(..) => x <= y,
                IrOp::Gt(..) => x > y,
                IrOp::Ge(..) => x >= y,
                _ => return SimplifyAction::Unchanged,
            }),
            (ConstVal::I64(x), ConstVal::I64(y)) => Some(match op {
                IrOp::Eq(..) => x == y,
                IrOp::Ne(..) => x != y,
                IrOp::Lt(..) => x < y,
                IrOp::Le(..) => x <= y,
                IrOp::Gt(..) => x > y,
                IrOp::Ge(..) => x >= y,
                _ => return SimplifyAction::Unchanged,
            }),
            (ConstVal::Bool(x), ConstVal::Bool(y)) => match op {
                IrOp::Eq(..) => Some(x == y),
                IrOp::Ne(..) => Some(x != y),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = folded {
            return SimplifyAction::ReplaceOp(IrOp::ConstBool(v), ConstVal::Bool(v));
        }
    }

    if a == b && ty == IrType::Bool {
        let v = match op {
            IrOp::Eq(..) | IrOp::Le(..) | IrOp::Ge(..) => Some(true),
            IrOp::Ne(..) | IrOp::Lt(..) | IrOp::Gt(..) => Some(false),
            _ => None,
        };
        if let Some(bval) = v {
            return SimplifyAction::ReplaceOp(IrOp::ConstBool(bval), ConstVal::Bool(bval));
        }
    }

    SimplifyAction::Unchanged
}

fn fold_and_simplify_pass(
    func: &mut IrFunc,
    subst: &mut HashMap<IrValue, IrValue>,
) -> (usize, bool) {
    let mut const_env: HashMap<IrValue, ConstVal> = HashMap::new();
    let mut folded = 0usize;
    let mut rewrote_any = false;

    for block in &mut func.blocks {
        for inst in &mut block.insts {
            let mapped_op = map_op_values(inst.op, |v| {
                let rv = resolve_value(v, subst);
                if rv != v {
                    rewrote_any = true;
                }
                rv
            });
            inst.op = mapped_op;

            if inst.result.is_some_and(|r| subst.contains_key(&r)) {
                continue;
            }

            match inst.op {
                IrOp::ConstBool(b) => {
                    if let Some(r) = inst.result {
                        const_env.insert(r, ConstVal::Bool(b));
                    }
                }
                IrOp::ConstI32(n) => {
                    if let Some(r) = inst.result {
                        const_env.insert(r, ConstVal::I32(n));
                    }
                }
                IrOp::ConstI64(n) => {
                    if let Some(r) = inst.result {
                        const_env.insert(r, ConstVal::I64(n));
                    }
                }
                IrOp::Add(a, b)
                | IrOp::Sub(a, b)
                | IrOp::Mul(a, b)
                | IrOp::Div(a, b)
                | IrOp::Rem(a, b) => {
                    let ca = const_env.get(&a).copied();
                    let cb = const_env.get(&b).copied();
                    match simplify_arith(inst.op, inst.ty, a, b, ca, cb) {
                        SimplifyAction::ReplaceOp(new_op, cv) => {
                            inst.op = new_op;
                            if let Some(r) = inst.result {
                                const_env.insert(r, cv);
                            }
                            folded += 1;
                        }
                        SimplifyAction::Alias(target) => {
                            if let Some(r) = inst.result {
                                subst.insert(r, target);
                                folded += 1;
                            }
                        }
                        SimplifyAction::Unchanged => {
                            if let Some(r) = inst.result {
                                const_env.remove(&r);
                            }
                        }
                    }
                }
                IrOp::Eq(a, b)
                | IrOp::Ne(a, b)
                | IrOp::Lt(a, b)
                | IrOp::Le(a, b)
                | IrOp::Gt(a, b)
                | IrOp::Ge(a, b) => {
                    let ca = const_env.get(&a).copied();
                    let cb = const_env.get(&b).copied();
                    match simplify_cmp(inst.op, inst.ty, a, b, ca, cb) {
                        SimplifyAction::ReplaceOp(new_op, cv) => {
                            inst.op = new_op;
                            if let Some(r) = inst.result {
                                const_env.insert(r, cv);
                            }
                            folded += 1;
                        }
                        SimplifyAction::Alias(target) => {
                            if let Some(r) = inst.result {
                                subst.insert(r, target);
                                folded += 1;
                            }
                        }
                        SimplifyAction::Unchanged => {
                            if let Some(r) = inst.result {
                                const_env.remove(&r);
                            }
                        }
                    }
                }
                _ => {
                    if let Some(r) = inst.result {
                        const_env.remove(&r);
                    }
                }
            }
        }
    }

    (folded, rewrote_any)
}

/// Pure instructions that may be dropped when their SSA result is unused.
/// `Param` is excluded so function arity stays intact; `CallHost`, `ListNew`,
/// `ListPush`, and all terminators are never removable.
fn is_pure_removable(op: &IrOp) -> bool {
    matches!(
        op,
        IrOp::ConstBool(_)
            | IrOp::ConstI32(_)
            | IrOp::ConstI64(_)
            | IrOp::ConstF64(_)
            | IrOp::Add(..)
            | IrOp::Sub(..)
            | IrOp::Mul(..)
            | IrOp::Div(..)
            | IrOp::Rem(..)
            | IrOp::Eq(..)
            | IrOp::Ne(..)
            | IrOp::Lt(..)
            | IrOp::Le(..)
            | IrOp::Gt(..)
            | IrOp::Ge(..)
            | IrOp::BitAnd(..)
            | IrOp::BitOr(..)
            | IrOp::BitXor(..)
            | IrOp::Shl(..)
            | IrOp::Shr(..)
            | IrOp::Ushr(..)
            | IrOp::Neg(_)
            | IrOp::FAdd(..)
            | IrOp::FSub(..)
            | IrOp::FMul(..)
            | IrOp::FDiv(..)
            | IrOp::FNeg(_)
            | IrOp::CastI32ToI64(_)
            | IrOp::CastI64ToI32(_)
            | IrOp::CastI32ToF64(_)
            | IrOp::CastI64ToF64(_)
            | IrOp::CastF64ToI32(_)
            | IrOp::CastF64ToI64(_)
            | IrOp::TruncByte(_)
            | IrOp::TruncChar(_)
            | IrOp::TruncShort(_)
            | IrOp::CmpThreeWay(..)
            | IrOp::ListContains { .. }
            | IrOp::ListIndexOf { .. }
            | IrOp::ListLen(_)
    )
}

fn eliminate_dead_pure(func: &mut IrFunc) -> usize {
    let mut used: HashSet<IrValue> = HashSet::new();
    for block in &func.blocks {
        for inst in &block.insts {
            if !is_pure_removable(&inst.op) {
                used.extend(operands(&inst.op));
            }
        }
    }

    loop {
        let mut grew = false;
        for block in &func.blocks {
            for inst in &block.insts {
                if is_pure_removable(&inst.op)
                    && let Some(r) = inst.result
                    && used.contains(&r)
                {
                    for opnd in operands(&inst.op) {
                        if used.insert(opnd) {
                            grew = true;
                        }
                    }
                }
            }
        }
        if !grew {
            break;
        }
    }

    let mut removed = 0usize;
    for block in &mut func.blocks {
        let before = block.insts.len();
        block.insts.retain(|inst| {
            !is_pure_removable(&inst.op) || inst.result.is_some_and(|r| used.contains(&r))
        });
        removed += before - block.insts.len();
    }
    removed
}
