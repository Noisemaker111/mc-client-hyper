//! Pure-Rust reference interpreter for [`IrFunc`]. This is the semantic
//! oracle the Cranelift native code is differentially proven against:
//! it fails closed on every shape it does not fully understand.

use std::collections::HashMap;
use std::fmt;

use mchyper_ir::{IrFunc, IrOp, IrType, IrValue};

use crate::cranelift_jit::{
    FieldRuntimeCtx, HOOK_LIST_CONTAINS, HOOK_LIST_INDEX_OF, HOOK_LIST_LEN, HOOK_LIST_NEW,
    HOOK_LIST_PUSH, HostHookFn, NativeThrow, ir_type_tag,
};

/// A runtime value produced while interpreting an [`IrFunc`].
#[derive(Debug, Clone, Copy)]
pub enum IrRuntimeVal {
    /// A 32-bit integer.
    I32(i32),
    /// A boolean.
    Bool(bool),
    /// No value.
    Void,
    /// A 64-bit integer.
    I64(i64),
    /// An opaque reference/handle (host-assigned i32 id).
    Ref(i32),
    /// A 64-bit IEEE-754 float.
    F64(f64),
}

impl PartialEq for IrRuntimeVal {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::I32(a), Self::I32(b)) => a == b,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Void, Self::Void) => true,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::Ref(a), Self::Ref(b)) => a == b,
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
}

impl Eq for IrRuntimeVal {}

impl IrRuntimeVal {
    /// The IR type of this runtime value.
    pub const fn ty(&self) -> IrType {
        match self {
            Self::I32(_) => IrType::I32,
            Self::Bool(_) => IrType::Bool,
            Self::Void => IrType::Void,
            Self::I64(_) => IrType::I64,
            Self::Ref(_) => IrType::Ref,
            Self::F64(_) => IrType::F64,
        }
    }

    fn as_i32_lossy(self) -> Option<i32> {
        match self {
            Self::I32(x) | Self::Ref(x) => Some(x),
            Self::I64(x) => Some(x as i32),
            Self::Bool(b) => Some(i32::from(b)),
            Self::F64(x) => Some(x as i32),
            Self::Void => None,
        }
    }
}

/// Why interpretation refused a function. Every variant is fail-closed:
/// the caller must not guess at the intended semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterpError {
    /// The function has no blocks.
    EmptyFunction(String),
    /// An operand names an SSA value that was never defined.
    UndefinedValue(IrValue),
    /// An instruction's declared result type does not match its operands
    /// or its operation.
    TypeMismatch(String),
    /// A defining instruction carries no result value.
    MissingResult,
    /// The function never returns.
    MissingRet(String),
    /// The operation (or return type) is not supported by the interpreter.
    UnsupportedOp(String),
    /// The function completed abruptly with a Java exception (JVMS 2.10),
    /// e.g. `ArithmeticException` from a zero integer divisor.
    JavaThrow(NativeThrow),
    /// A test harness stopped evaluation after the step count it chose
    /// for invented inputs ([`eval_ir_with_values_test_timeout`]). Never
    /// produced by the execution entry points.
    TestTimeout {
        /// Function that was still running.
        func: String,
        /// Steps executed before the harness stopped it.
        steps: usize,
    },
}

impl fmt::Display for InterpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFunction(name) => write!(f, "function `{name}` has no blocks"),
            Self::UndefinedValue(v) => write!(f, "undefined SSA value {}", v.get()),
            Self::TypeMismatch(msg) => write!(f, "type mismatch: {msg}"),
            Self::MissingResult => write!(f, "defining instruction has no result value"),
            Self::MissingRet(name) => write!(f, "function `{name}` has no Ret"),
            Self::UnsupportedOp(msg) => write!(f, "unsupported operation: {msg}"),
            Self::JavaThrow(thrown) => write!(f, "java exception {thrown}"),
            Self::TestTimeout { func, steps } => {
                write!(f, "test harness stopped `{func}` after {steps} steps")
            }
        }
    }
}

impl std::error::Error for InterpError {}

fn lookup(env: &HashMap<IrValue, IrRuntimeVal>, v: IrValue) -> Result<IrRuntimeVal, InterpError> {
    env.get(&v).copied().ok_or(InterpError::UndefinedValue(v))
}

fn define(
    env: &mut HashMap<IrValue, IrRuntimeVal>,
    result: Option<IrValue>,
    declared: IrType,
    value: IrRuntimeVal,
) -> Result<(), InterpError> {
    if declared != value.ty() {
        return Err(InterpError::TypeMismatch(format!(
            "declared result type {declared:?} does not match value type {:?}",
            value.ty()
        )));
    }
    let result = result.ok_or(InterpError::MissingResult)?;
    // Overwrite is correct here: a loop body re-executes its static
    // definitions once per iteration, each time producing a fresh value
    // for the same SSA name.
    env.insert(result, value);
    Ok(())
}

fn define_void_or(
    env: &mut HashMap<IrValue, IrRuntimeVal>,
    result: Option<IrValue>,
    declared: IrType,
    value: IrRuntimeVal,
) -> Result<(), InterpError> {
    match result {
        Some(r) => define(env, Some(r), declared, value),
        None => Ok(()),
    }
}

fn numeric(env: &HashMap<IrValue, IrRuntimeVal>, v: IrValue) -> Result<(IrType, i64), InterpError> {
    match lookup(env, v)? {
        IrRuntimeVal::I32(x) => Ok((IrType::I32, i64::from(x))),
        IrRuntimeVal::I64(x) => Ok((IrType::I64, x)),
        IrRuntimeVal::Ref(x) => Ok((IrType::Ref, i64::from(x))),
        other => Err(InterpError::TypeMismatch(format!(
            "expected numeric operand for value {}, found {:?}",
            v.get(),
            other.ty()
        ))),
    }
}

fn as_i64_int(env: &HashMap<IrValue, IrRuntimeVal>, v: IrValue) -> Result<(IrType, i64), InterpError> {
    match lookup(env, v)? {
        IrRuntimeVal::I32(x) => Ok((IrType::I32, i64::from(x))),
        IrRuntimeVal::I64(x) => Ok((IrType::I64, x)),
        other => Err(InterpError::TypeMismatch(format!(
            "expected integer operand for value {}, found {:?}",
            v.get(),
            other.ty()
        ))),
    }
}

fn as_f64(env: &HashMap<IrValue, IrRuntimeVal>, v: IrValue) -> Result<f64, InterpError> {
    match lookup(env, v)? {
        IrRuntimeVal::F64(x) => Ok(x),
        other => Err(InterpError::TypeMismatch(format!(
            "expected F64 operand for value {}, found {:?}",
            v.get(),
            other.ty()
        ))),
    }
}

fn as_i32(env: &HashMap<IrValue, IrRuntimeVal>, v: IrValue) -> Result<i32, InterpError> {
    lookup(env, v)?.as_i32_lossy().ok_or_else(|| {
        InterpError::TypeMismatch(format!("expected I32 operand for value {}", v.get()))
    })
}

fn as_bool(env: &HashMap<IrValue, IrRuntimeVal>, v: IrValue) -> Result<bool, InterpError> {
    match lookup(env, v)? {
        IrRuntimeVal::Bool(b) => Ok(b),
        other => Err(InterpError::TypeMismatch(format!(
            "expected Bool operand for value {}, found {:?}",
            v.get(),
            other.ty()
        ))),
    }
}

/// Merges reference-interpreter hook tables in order, keeping the
/// first registration of each hook id. Mirrors
/// [`crate::cranelift_jit::merge_host_hooks`] for the native side,
/// so the same runtime registries (`301..=334`, `402..=411`,
/// `501..=532`) drive both engines bit-identically; an id absent
/// from the merged table still fails closed at the `CallHost`.
pub fn merge_interp_hooks(groups: &[Vec<(u32, HostHookFn)>]) -> Vec<(u32, HostHookFn)> {
    let mut merged: Vec<(u32, HostHookFn)> = Vec::new();
    for group in groups {
        for &(id, func) in group {
            if !merged.iter().any(|(existing, _)| *existing == id) {
                merged.push((id, func));
            }
        }
    }
    merged
}

/// Bit-encodes a runtime value for a field trampoline.
fn val_to_bits(value: IrRuntimeVal) -> i64 {
    match value {
        IrRuntimeVal::I32(x) | IrRuntimeVal::Ref(x) => i64::from(x),
        IrRuntimeVal::Bool(b) => i64::from(b),
        IrRuntimeVal::I64(x) => x,
        IrRuntimeVal::F64(x) => x.to_bits() as i64,
        IrRuntimeVal::Void => 0,
    }
}

/// Decodes trampoline result bits into the declared result type.
fn bits_to_val(bits: i64, ty: IrType) -> IrRuntimeVal {
    match ty {
        IrType::Bool => IrRuntimeVal::Bool(bits != 0),
        IrType::I32 => IrRuntimeVal::I32(bits as i32),
        IrType::I64 => IrRuntimeVal::I64(bits),
        IrType::F64 => IrRuntimeVal::F64(f64::from_bits(bits as u64)),
        IrType::Ref => IrRuntimeVal::Ref(bits as i32),
        IrType::Void => IrRuntimeVal::Void,
    }
}

fn field_ctx<'a>(ctx: *mut ()) -> Result<&'a FieldRuntimeCtx, InterpError> {
    if ctx.is_null() {
        return Err(InterpError::UnsupportedOp(
            "field access without a FieldRuntimeCtx".into(),
        ));
    }
    // SAFETY: by contract `ctx` points at a live `FieldRuntimeCtx`
    // for the duration of the interpretation (live loader ctx or
    // parity fake heap ctx).
    Ok(unsafe { &*ctx.cast::<FieldRuntimeCtx>() })
}

fn find_hook(hooks: &[(u32, HostHookFn)], hook_id: u32) -> Result<HostHookFn, InterpError> {
    hooks
        .iter()
        .find(|(id, _)| *id == hook_id)
        .map(|(_, f)| *f)
        .ok_or_else(|| InterpError::UnsupportedOp(format!("host hook {hook_id} not registered")))
}

/// Evaluates `func` with no parameters, no host context, and no hooks,
/// returning the `Ret` operand (or `Void` for `RetVoid`).
///
/// Full multi-block semantics: loops are followed block by block until
/// the function returns or throws, as on the JVM (no step limit).
/// Integer `Div`/`Rem` follow JVMS 6.5 idiv/irem/ldiv/lrem: a zero
/// divisor throws `ArithmeticException` ([`InterpError::JavaThrow`]) and
/// `MIN / -1` yields `MIN` with remainder `0`, matching the native
/// Cranelift and object lowerings.
pub fn eval_ir(func: &IrFunc) -> Result<IrRuntimeVal, InterpError> {
    eval_ir_with_ctx(func, &[], std::ptr::null_mut(), &[])
}

/// Evaluates `func` with `i32` parameters (`Param(0..)`), a host `ctx`
/// pointer, and registered `HostHookFn`s. Runs until the function
/// returns or throws.
pub fn eval_ir_with_ctx(
    func: &IrFunc,
    params: &[i32],
    ctx: *mut (),
    hooks: &[(u32, HostHookFn)],
) -> Result<IrRuntimeVal, InterpError> {
    let values: Vec<IrRuntimeVal> = params.iter().map(|&x| IrRuntimeVal::I32(x)).collect();
    eval_ir_with_values_impl(func, &values, true, ctx, hooks, None)
}

/// Evaluates `func` with typed runtime parameter values (`Param(0..)`),
/// a host `ctx` pointer, and registered `HostHookFn`s. Supports mixed
/// `I32`/`I64`/`Bool`/`F64`/`Ref` parameters and return values. Runs
/// until the function returns or throws.
pub fn eval_ir_with_values(
    func: &IrFunc,
    params: &[IrRuntimeVal],
    ctx: *mut (),
    hooks: &[(u32, HostHookFn)],
) -> Result<IrRuntimeVal, InterpError> {
    eval_ir_with_values_impl(func, params, false, ctx, hooks, None)
}

/// Test harness entry: like [`eval_ir_with_values`], but stops with
/// [`InterpError::TestTimeout`] after `timeout_steps` instructions. Only
/// for harnesses that feed invented inputs to arbitrary lifted methods,
/// where a loop may legitimately never end for those inputs; it is a
/// test timeout, not a runtime limit (the JVM has none).
pub fn eval_ir_with_values_test_timeout(
    func: &IrFunc,
    params: &[IrRuntimeVal],
    ctx: *mut (),
    hooks: &[(u32, HostHookFn)],
    timeout_steps: usize,
) -> Result<IrRuntimeVal, InterpError> {
    eval_ir_with_values_impl(func, params, false, ctx, hooks, Some(timeout_steps))
}

fn eval_ir_with_values_impl(
    func: &IrFunc,
    params: &[IrRuntimeVal],
    legacy_i32: bool,
    ctx: *mut (),
    hooks: &[(u32, HostHookFn)],
    test_timeout_steps: Option<usize>,
) -> Result<IrRuntimeVal, InterpError> {
    if func.blocks.is_empty() {
        return Err(InterpError::EmptyFunction(func.name.clone()));
    }
    let mut block_index: HashMap<u32, usize> = HashMap::new();
    for (i, block) in func.blocks.iter().enumerate() {
        block_index.insert(block.id, i);
    }

    let mut env: HashMap<IrValue, IrRuntimeVal> = HashMap::new();
    let mut current = func.blocks[0].id;
    let mut steps: usize = 0;

    'run: loop {
        let &idx = block_index.get(&current).ok_or_else(|| {
            InterpError::UnsupportedOp(format!("unknown block {current} in `{}`", func.name))
        })?;
        let block = &func.blocks[idx];
        let mut next: Option<u32> = None;
        for inst in &block.insts {
            if let Some(timeout) = test_timeout_steps {
                steps += 1;
                if steps > timeout {
                    return Err(InterpError::TestTimeout {
                        func: func.name.clone(),
                        steps: timeout,
                    });
                }
            }
            match inst.op {
                IrOp::ConstBool(b) => {
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::Bool(b))?;
                }
                IrOp::ConstI32(x) => {
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::I32(x))?;
                }
                IrOp::ConstNull => {
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::Ref(0))?;
                }
                IrOp::ConstI64(x) => {
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::I64(x))?;
                }
                IrOp::ConstF64(bits) => {
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::F64(f64::from_bits(bits)),
                    )?;
                }
                IrOp::Param(p) => {
                    let p = usize::try_from(p).unwrap_or(usize::MAX);
                    let x = params.get(p).copied().ok_or_else(|| {
                        InterpError::UndefinedValue(inst.result.unwrap_or_default())
                    })?;
                    let value = if legacy_i32 {
                        match x {
                            IrRuntimeVal::I32(word) => {
                                if inst.ty == IrType::Ref {
                                    IrRuntimeVal::Ref(word)
                                } else {
                                    IrRuntimeVal::I32(word)
                                }
                            }
                            other => other,
                        }
                    } else {
                        x
                    };
                    define(&mut env, inst.result, inst.ty, value)?;
                }
                IrOp::Add(a, b) | IrOp::Sub(a, b) | IrOp::Mul(a, b) => {
                    let (ta, av) = numeric(&env, a)?;
                    let (tb, bv) = numeric(&env, b)?;
                    if ta != tb || ta == IrType::Ref {
                        return Err(InterpError::TypeMismatch(format!(
                            "arithmetic operands {ta:?} and {tb:?}"
                        )));
                    }
                    let value = match inst.op {
                        IrOp::Add(..) => {
                            if ta == IrType::I64 {
                                IrRuntimeVal::I64(av.wrapping_add(bv))
                            } else {
                                IrRuntimeVal::I32((av as i32).wrapping_add(bv as i32))
                            }
                        }
                        IrOp::Sub(..) => {
                            if ta == IrType::I64 {
                                IrRuntimeVal::I64(av.wrapping_sub(bv))
                            } else {
                                IrRuntimeVal::I32((av as i32).wrapping_sub(bv as i32))
                            }
                        }
                        _ => {
                            if ta == IrType::I64 {
                                IrRuntimeVal::I64(av.wrapping_mul(bv))
                            } else {
                                IrRuntimeVal::I32((av as i32).wrapping_mul(bv as i32))
                            }
                        }
                    };
                    define(&mut env, inst.result, inst.ty, value)?;
                }
                IrOp::Div(a, b) | IrOp::Rem(a, b) => {
                    let is_div = matches!(inst.op, IrOp::Div(..));
                    let (ta, av) = numeric(&env, a)?;
                    let (tb, bv) = numeric(&env, b)?;
                    if ta != tb || (ta != IrType::I32 && ta != IrType::I64) {
                        return Err(InterpError::TypeMismatch(format!(
                            "div/rem operands {ta:?} and {tb:?}"
                        )));
                    }
                    // JVMS 6.5 idiv/irem/ldiv/lrem: a zero divisor throws
                    // ArithmeticException; MIN / -1 overflows to MIN and
                    // MIN % -1 is 0, with no exception (wrapping_* gives
                    // exactly these).
                    let divisor_is_zero = if ta == IrType::I64 {
                        bv == 0
                    } else {
                        bv as i32 == 0
                    };
                    if divisor_is_zero {
                        return Err(InterpError::JavaThrow(NativeThrow::ARITHMETIC_DIV_ZERO));
                    }
                    let value = if ta == IrType::I64 {
                        IrRuntimeVal::I64(if is_div {
                            av.wrapping_div(bv)
                        } else {
                            av.wrapping_rem(bv)
                        })
                    } else {
                        let (x, y) = (av as i32, bv as i32);
                        IrRuntimeVal::I32(if is_div {
                            x.wrapping_div(y)
                        } else {
                            x.wrapping_rem(y)
                        })
                    };
                    define(&mut env, inst.result, inst.ty, value)?;
                }
                IrOp::Eq(a, b)
                | IrOp::Ne(a, b)
                | IrOp::Lt(a, b)
                | IrOp::Le(a, b)
                | IrOp::Gt(a, b)
                | IrOp::Ge(a, b) => {
                    let ord = match (lookup(&env, a)?, lookup(&env, b)?) {
                        (IrRuntimeVal::I32(x), IrRuntimeVal::I32(y)) => {
                            Some((i64::from(x), i64::from(y)))
                        }
                        (IrRuntimeVal::I64(x), IrRuntimeVal::I64(y)) => Some((x, y)),
                        (IrRuntimeVal::Ref(x), IrRuntimeVal::Ref(y)) => {
                            Some((i64::from(x), i64::from(y)))
                        }
                        (IrRuntimeVal::Bool(x), IrRuntimeVal::Bool(y)) => {
                            if matches!(inst.op, IrOp::Eq(..) | IrOp::Ne(..)) {
                                Some((i64::from(x), i64::from(y)))
                            } else {
                                None
                            }
                        }
                        (x, y) => {
                            return Err(InterpError::TypeMismatch(format!(
                                "comparison operands {:?} and {:?} have different types",
                                x.ty(),
                                y.ty()
                            )));
                        }
                    };
                    let Some((x, y)) = ord else {
                        return Err(InterpError::TypeMismatch(format!(
                            "ordered comparison on non-numeric operands in `{}`",
                            func.name
                        )));
                    };
                    let result = match inst.op {
                        IrOp::Eq(..) => x == y,
                        IrOp::Ne(..) => x != y,
                        IrOp::Lt(..) => x < y,
                        IrOp::Le(..) => x <= y,
                        IrOp::Gt(..) => x > y,
                        _ => x >= y,
                    };
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::Bool(result))?;
                }
                IrOp::BitAnd(a, b)
                | IrOp::BitOr(a, b)
                | IrOp::BitXor(a, b)
                | IrOp::Shl(a, b)
                | IrOp::Shr(a, b)
                | IrOp::Ushr(a, b) => {
                    let (ta, av) = as_i64_int(&env, a)?;
                    let (tb, bv) = as_i64_int(&env, b)?;
                    if ta != inst.ty || !matches!(inst.ty, IrType::I32 | IrType::I64) {
                        return Err(InterpError::TypeMismatch(format!(
                            "bitwise/shift result type {:?} with value operand {ta:?}",
                            inst.ty
                        )));
                    }
                    let value = match inst.op {
                        IrOp::BitAnd(..) => {
                            if ta != tb {
                                return Err(InterpError::TypeMismatch(format!(
                                    "bitwise operands {ta:?} and {tb:?}"
                                )));
                            }
                            if ta == IrType::I64 {
                                IrRuntimeVal::I64(av & bv)
                            } else {
                                IrRuntimeVal::I32((av as i32) & (bv as i32))
                            }
                        }
                        IrOp::BitOr(..) => {
                            if ta != tb {
                                return Err(InterpError::TypeMismatch(format!(
                                    "bitwise operands {ta:?} and {tb:?}"
                                )));
                            }
                            if ta == IrType::I64 {
                                IrRuntimeVal::I64(av | bv)
                            } else {
                                IrRuntimeVal::I32((av as i32) | (bv as i32))
                            }
                        }
                        IrOp::BitXor(..) => {
                            if ta != tb {
                                return Err(InterpError::TypeMismatch(format!(
                                    "bitwise operands {ta:?} and {tb:?}"
                                )));
                            }
                            if ta == IrType::I64 {
                                IrRuntimeVal::I64(av ^ bv)
                            } else {
                                IrRuntimeVal::I32((av as i32) ^ (bv as i32))
                            }
                        }
                        IrOp::Shl(..) => {
                            if ta == IrType::I64 {
                                let amt = (bv as u32) & 0x3f;
                                IrRuntimeVal::I64(av.wrapping_shl(amt))
                            } else {
                                let amt = (bv as u32) & 0x1f;
                                IrRuntimeVal::I32((av as i32).wrapping_shl(amt))
                            }
                        }
                        IrOp::Shr(..) => {
                            if ta == IrType::I64 {
                                let amt = (bv as u32) & 0x3f;
                                IrRuntimeVal::I64(av >> amt)
                            } else {
                                let amt = (bv as u32) & 0x1f;
                                IrRuntimeVal::I32((av as i32) >> amt)
                            }
                        }
                        _ => {
                            if ta == IrType::I64 {
                                let amt = (bv as u32) & 0x3f;
                                IrRuntimeVal::I64(((av as u64) >> amt) as i64)
                            } else {
                                let amt = (bv as u32) & 0x1f;
                                IrRuntimeVal::I32(((av as u32) >> amt) as i32)
                            }
                        }
                    };
                    define(&mut env, inst.result, inst.ty, value)?;
                }
                IrOp::Neg(a) => {
                    let (ta, av) = as_i64_int(&env, a)?;
                    if ta != inst.ty {
                        return Err(InterpError::TypeMismatch(format!(
                            "negate operand {ta:?} result {:?}",
                            inst.ty
                        )));
                    }
                    let value = match ta {
                        IrType::I64 => IrRuntimeVal::I64(av.wrapping_neg()),
                        IrType::I32 => IrRuntimeVal::I32((av as i32).wrapping_neg()),
                        _ => {
                            return Err(InterpError::TypeMismatch(format!(
                                "negate operand type {ta:?}"
                            )));
                        }
                    };
                    define(&mut env, inst.result, inst.ty, value)?;
                }
                IrOp::FAdd(a, b)
                | IrOp::FSub(a, b)
                | IrOp::FMul(a, b)
                | IrOp::FDiv(a, b) => {
                    let av = as_f64(&env, a)?;
                    let bv = as_f64(&env, b)?;
                    let result = match inst.op {
                        IrOp::FAdd(..) => av + bv,
                        IrOp::FSub(..) => av - bv,
                        IrOp::FMul(..) => av * bv,
                        _ => av / bv,
                    };
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::F64(result))?;
                }
                IrOp::FNeg(a) => {
                    let av = as_f64(&env, a)?;
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::F64(-av))?;
                }
                IrOp::CastI32ToI64(a) => {
                    let x = as_i32(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I64(i64::from(x)),
                    )?;
                }
                IrOp::CastI64ToI32(a) => {
                    let (ta, x) = as_i64_int(&env, a)?;
                    if ta != IrType::I64 {
                        return Err(InterpError::TypeMismatch(format!(
                            "l2i operand {ta:?}"
                        )));
                    }
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I32(x as i32),
                    )?;
                }
                IrOp::CastI32ToF64(a) => {
                    let x = as_i32(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::F64(f64::from(x)),
                    )?;
                }
                IrOp::CastI64ToF64(a) => {
                    let (ta, x) = as_i64_int(&env, a)?;
                    if ta != IrType::I64 {
                        return Err(InterpError::TypeMismatch(format!(
                            "l2f/l2d operand {ta:?}"
                        )));
                    }
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::F64(x as f64),
                    )?;
                }
                IrOp::CastF64ToI32(a) => {
                    let x = as_f64(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I32(x as i32),
                    )?;
                }
                IrOp::CastF64ToI64(a) => {
                    let x = as_f64(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I64(x as i64),
                    )?;
                }
                IrOp::TruncByte(a) => {
                    let x = as_i32(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I32(i32::from(x as i8)),
                    )?;
                }
                IrOp::TruncChar(a) => {
                    let x = as_i32(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I32(i32::from(x as u16)),
                    )?;
                }
                IrOp::TruncShort(a) => {
                    let x = as_i32(&env, a)?;
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I32(i32::from(x as i16)),
                    )?;
                }
                IrOp::CmpThreeWay(a, b, nan_greater) => {
                    let result = match (lookup(&env, a)?, lookup(&env, b)?) {
                        (IrRuntimeVal::I32(x), IrRuntimeVal::I32(y)) => {
                            if x < y { -1 } else if x > y { 1 } else { 0 }
                        }
                        (IrRuntimeVal::I64(x), IrRuntimeVal::I64(y)) => {
                            if x < y { -1 } else if x > y { 1 } else { 0 }
                        }
                        (IrRuntimeVal::F64(x), IrRuntimeVal::F64(y)) => {
                            if x.is_nan() || y.is_nan() {
                                if nan_greater { 1 } else { -1 }
                            } else if x < y {
                                -1
                            } else if x > y {
                                1
                            } else {
                                0
                            }
                        }
                        (x, y) => {
                            return Err(InterpError::TypeMismatch(format!(
                                "CmpThreeWay operands {:?} and {:?}",
                                x.ty(),
                                y.ty()
                            )));
                        }
                    };
                    define(
                        &mut env,
                        inst.result,
                        inst.ty,
                        IrRuntimeVal::I32(result),
                    )?;
                }
                IrOp::Jump(target) => {
                    next = Some(target);
                }
                IrOp::BranchIf {
                    cond,
                    then_block,
                    else_block,
                } => {
                    next = Some(if as_bool(&env, cond)? {
                        then_block
                    } else {
                        else_block
                    });
                }
                IrOp::Ret(v) => {
                    let value = lookup(&env, v)?;
                    if value.ty() != func.ret {
                        return Err(InterpError::TypeMismatch(format!(
                            "Ret operand type {:?} does not match declared return type {:?}",
                            value.ty(),
                            func.ret
                        )));
                    }
                    return Ok(value);
                }
                IrOp::RetVoid => {
                    if func.ret != IrType::Void {
                        return Err(InterpError::TypeMismatch(format!(
                            "RetVoid in function returning {:?}",
                            func.ret
                        )));
                    }
                    return Ok(IrRuntimeVal::Void);
                }
                IrOp::GetField { obj, field_cp } => {
                    let runtime = field_ctx(ctx)?;
                    let handle = as_i32(&env, obj)?;
                    let bits = (runtime.get_field)(runtime.user, handle, i32::from(field_cp), 0);
                    define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                }
                IrOp::PutField { obj, val, field_cp } => {
                    let runtime = field_ctx(ctx)?;
                    let handle = as_i32(&env, obj)?;
                    let bits = val_to_bits(lookup(&env, val)?);
                    (runtime.put_field)(runtime.user, handle, i32::from(field_cp), bits);
                }
                IrOp::GetStatic { field_cp } => {
                    let runtime = field_ctx(ctx)?;
                    let bits = (runtime.get_static)(runtime.user, 0, i32::from(field_cp), 0);
                    define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                }
                IrOp::PutStatic { val, field_cp } => {
                    let runtime = field_ctx(ctx)?;
                    let bits = val_to_bits(lookup(&env, val)?);
                    (runtime.put_static)(runtime.user, 0, i32::from(field_cp), bits);
                }
                IrOp::ConstString { cp_idx } => {
                    let runtime = field_ctx(ctx)?;
                    let bits = (runtime.const_string)(runtime.user, i32::from(cp_idx));
                    define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                }
                IrOp::NewObj { class_cp } => {
                    let runtime = field_ctx(ctx)?;
                    let bits = (runtime.new_obj)(runtime.user, i32::from(class_cp));
                    define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                }
                IrOp::ArrayLen(arr) => {
                    let runtime = field_ctx(ctx)?;
                    let handle = as_i32(&env, arr)?;
                    let len = (runtime.array_len)(runtime.user, handle);
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::I32(len))?;
                }
                IrOp::ArrayGet { arr, idx } => {
                    let runtime = field_ctx(ctx)?;
                    let arr_h = as_i32(&env, arr)?;
                    let index = as_i32(&env, idx)?;
                    let bits = (runtime.array_get)(runtime.user, arr_h, index, ir_type_tag(inst.ty));
                    define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                }
                IrOp::ArraySet { arr, idx, val } => {
                    let runtime = field_ctx(ctx)?;
                    let arr_h = as_i32(&env, arr)?;
                    let index = as_i32(&env, idx)?;
                    let stored = lookup(&env, val)?;
                    let tag = ir_type_tag(stored.ty());
                    let bits = val_to_bits(stored);
                    let _ret = (runtime.array_set)(runtime.user, arr_h, index, bits, tag);
                }
                IrOp::NewArray { elem_kind, len } => {
                    let runtime = field_ctx(ctx)?;
                    let count = as_i32(&env, len)?;
                    let bits = (runtime.new_array)(runtime.user, i32::from(elem_kind), count);
                    define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                }
                IrOp::InvokeMethod { kind, method_cp, arg0, arg1, arg2 } => {
                    let runtime = field_ctx(ctx)?;
                    let mut argc: i32 = 0;
                    let mut arg_bits = [0i64; 3];
                    for (slot, arg) in arg_bits.iter_mut().zip([arg0, arg1, arg2]) {
                        if let Some(v) = arg {
                            argc += 1;
                            *slot = val_to_bits(lookup(&env, v)?);
                        }
                    }
                    let bits = (runtime.invoke_method)(
                        runtime.user,
                        i32::from(kind),
                        i32::from(method_cp),
                        argc,
                        arg_bits[0],
                        arg_bits[1],
                        arg_bits[2],
                    );
                    if inst.ty != IrType::Void {
                        define(&mut env, inst.result, inst.ty, bits_to_val(bits, inst.ty))?;
                    }
                }
                IrOp::ListNew => {
                    let hook = find_hook(hooks, HOOK_LIST_NEW)?;
                    let handle = hook(ctx, 0, 0);
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::Ref(handle))?;
                }
                IrOp::ListPush { list, elem } => {
                    let hook = find_hook(hooks, HOOK_LIST_PUSH)?;
                    let r = hook(ctx, as_i32(&env, list)?, as_i32(&env, elem)?);
                    if inst.result.is_some() && inst.ty != IrType::Void {
                        let value = if inst.ty == IrType::Ref {
                            IrRuntimeVal::Ref(r)
                        } else {
                            IrRuntimeVal::I32(r)
                        };
                        define_void_or(&mut env, inst.result, inst.ty, value)?;
                    }
                }
                IrOp::ListContains { list, elem } => {
                    let hook = find_hook(hooks, HOOK_LIST_CONTAINS)?;
                    let r = hook(ctx, as_i32(&env, list)?, as_i32(&env, elem)?);
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::Bool(r != 0))?;
                }
                IrOp::ListIndexOf { list, elem } => {
                    let hook = find_hook(hooks, HOOK_LIST_INDEX_OF)?;
                    let r = hook(ctx, as_i32(&env, list)?, as_i32(&env, elem)?);
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::I32(r))?;
                }
                IrOp::ListLen(list) => {
                    let hook = find_hook(hooks, HOOK_LIST_LEN)?;
                    let r = hook(ctx, as_i32(&env, list)?, 0);
                    define(&mut env, inst.result, inst.ty, IrRuntimeVal::I32(r))?;
                }
                IrOp::CallHost {
                    hook_id,
                    arg0,
                    arg1,
                } => {
                    let hook = find_hook(hooks, hook_id)?;
                    let a0 = match arg0 {
                        Some(v) => as_i32(&env, v)?,
                        None => 0,
                    };
                    let a1 = match arg1 {
                        Some(v) => as_i32(&env, v)?,
                        None => 0,
                    };
                    let r = hook(ctx, a0, a1);
                    if inst.result.is_some() {
                        let value = match inst.ty {
                            IrType::Bool => IrRuntimeVal::Bool(r != 0),
                            IrType::I64 => IrRuntimeVal::I64(i64::from(r)),
                            IrType::Ref => IrRuntimeVal::Ref(r),
                            IrType::I32 => IrRuntimeVal::I32(r),
                            other => {
                                return Err(InterpError::UnsupportedOp(format!(
                                    "CallHost result type {other:?}"
                                )));
                            }
                        };
                        define_void_or(&mut env, inst.result, inst.ty, value)?;
                    }
                }
            }
            if next.is_some() {
                break;
            }
        }
        match next {
            Some(target) => current = target,
            None => {
                return Err(InterpError::MissingRet(func.name.clone()));
            }
        }
        continue 'run;
    }
}
