//! Structural real-mod `.jar` native AOT proof pipeline: concrete
//! pure-compute methods — static AND instance (`this` as param 0),
//! `Void`-returning, `Ref`-typed, and `getfield`/`putfield`/
//! `getstatic`/`putstatic` methods — are extracted from unmodified
//! JVM bytecode, lifted to SSA IR, compiled to live host machine code
//! via Cranelift JIT AND emitted as a real native `.o` object file,
//! then differentially verified bit-for-bit against the pure-Rust IR
//! interpreter on multiple inputs — zero JVM. Field methods run
//! against a deterministic fake heap on both engines, so heap and
//! static mutations are compared exactly.
//!
//! Also provides [`CraneliftClassloaderExecutor`], a native-first
//! [`NativeMethodExecutor`] that caches at most one compile/analysis
//! per `(class, method, descriptor)` and executes supported static
//! and instance methods directly as Cranelift native machine code
//! from `ModClassLoader`, with field trampolines mutating the real
//! live heap/statics through the loader's live field context.
//!
//! Fully structural: candidate selection is by classfile access flags
//! and the general method descriptor shape only, never by mod, class,
//! or method name.

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use mchyper_ir::classfile::{
    ParsedClass, extract_jar_classes, lift_class_method_with_descriptor, parse_class,
};
use mchyper_ir::{IrFunc, IrOp, IrType};
use mchyper_jvmrt_core::classloader::{
    ClassLoadError, NativeMethodExecutor, live_array_get, live_array_len, live_array_set,
    live_const_string, live_get_field, live_get_static, live_invoke_method, live_new_array,
    live_new_obj, live_put_field, live_put_static,
};
use mchyper_jvmrt_core::heap::{JValue, ObjHandle};

use crate::cranelift_jit::{CompiledNativeFn, CraneliftCompiler, FieldRuntimeCtx, JitError};
use crate::interp::{InterpError, IrRuntimeVal, eval_ir_with_values_test_timeout};
use crate::object_aot::{AotObjectCompiler, is_valid_object_magic};

/// Receipt for one real `.jar` method that was lifted, compiled to
/// native machine code via Cranelift JIT, and emitted into real `.o`
/// object bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledJarMethodReceipt {
    /// Internal class name (`a/b/C`) of the defining class.
    pub class_name: String,
    /// Method name.
    pub method_name: String,
    /// JVM method descriptor.
    pub descriptor: String,
    /// Lifted IR instruction count.
    pub ir_insts: usize,
    /// Emitted native object-file byte length (> 0).
    pub object_bytes: usize,
}

/// Aggregate report for compiling and parity-verifying one `.jar`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RealJarAotReport {
    /// `.class` entries extracted from the jar.
    pub jar_classes: usize,
    /// Concrete methods structurally inspected (capped by `max_methods`).
    pub methods_inspected: usize,
    /// Concrete numeric methods that lifted cleanly into verified IR.
    pub methods_lifted: usize,
    /// Methods compiled to both live Cranelift native code and `.o` bytes.
    pub methods_compiled_native: usize,
    /// Total emitted `.o` object bytes across compiled methods.
    pub total_object_bytes: usize,
    /// Methods whose native execution matched the IR interpreter across
    /// every test input (bit-for-bit).
    pub parity_verified: usize,
    /// Methods/input pairs where native and interpreter disagreed.
    pub parity_mismatches: usize,
    /// Per-method compilation receipts in discovery order.
    pub compiled_receipts: Vec<CompiledJarMethodReceipt>,
    /// Wall-clock elapsed milliseconds.
    pub elapsed_ms: u64,
}

/// Parses one field type at `pos`, advancing past it.
fn parse_descriptor_type(bytes: &[u8], pos: &mut usize) -> Option<IrType> {
    let ty = match *bytes.get(*pos)? {
        b'Z' => IrType::Bool,
        b'B' | b'C' | b'S' | b'I' => IrType::I32,
        b'J' => IrType::I64,
        b'F' | b'D' => IrType::F64,
        b'V' => IrType::Void,
        b'L' => {
            *pos += 1;
            while *bytes.get(*pos)? != b';' {
                *pos += 1;
            }
            IrType::Ref
        }
        b'[' => {
            while bytes.get(*pos) == Some(&b'[') {
                *pos += 1;
            }
            let _ = parse_descriptor_type(bytes, pos)?;
            return Some(IrType::Ref);
        }
        _ => return None,
    };
    *pos += 1;
    Some(ty)
}

/// Parses a general method descriptor into scalar-ABI parameter types
/// (with `Ref` prepended for `this` on instance methods) and the
/// return type (`Void` allowed). Total params must fit the 5-word
/// scalar ABI.
fn parse_abi_descriptor(descriptor: &str, is_static: bool) -> Option<(Vec<IrType>, IrType)> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut pos = 1usize;
    let mut params = Vec::new();
    if !is_static {
        params.push(IrType::Ref);
    }
    while *bytes.get(pos)? != b')' {
        let ty = parse_descriptor_type(bytes, &mut pos)?;
        if ty == IrType::Void {
            return None;
        }
        params.push(ty);
        if params.len() > 5 {
            return None;
        }
    }
    pos += 1;
    let ret = parse_descriptor_type(bytes, &mut pos)?;
    if pos != bytes.len() {
        return None;
    }
    Some((params, ret))
}

/// Operands read by one IR op (mirrors `mchyper_ir::lower::operands`).
fn ir_operands(op: &IrOp) -> Vec<mchyper_ir::IrValue> {
    match *op {
        IrOp::ConstBool(_)
        | IrOp::ConstI32(_)
        | IrOp::ConstI64(_)
        | IrOp::ConstF64(_)
        | IrOp::Param(_)
        | IrOp::Jump(_)
        | IrOp::ListNew
        | IrOp::RetVoid
        | IrOp::ConstNull
        | IrOp::ConstString { .. }
        | IrOp::NewObj { .. }
        | IrOp::GetStatic { .. } => Vec::new(),
        IrOp::Add(a, b)
        | IrOp::Sub(a, b)
        | IrOp::Mul(a, b)
        | IrOp::Div(a, b)
        | IrOp::Rem(a, b)
        | IrOp::Eq(a, b)
        | IrOp::Ne(a, b)
        | IrOp::Lt(a, b)
        | IrOp::Le(a, b)
        | IrOp::Gt(a, b)
        | IrOp::Ge(a, b)
        | IrOp::BitAnd(a, b)
        | IrOp::BitOr(a, b)
        | IrOp::BitXor(a, b)
        | IrOp::Shl(a, b)
        | IrOp::Shr(a, b)
        | IrOp::Ushr(a, b)
        | IrOp::FAdd(a, b)
        | IrOp::FSub(a, b)
        | IrOp::FMul(a, b)
        | IrOp::FDiv(a, b)
        | IrOp::CmpThreeWay(a, b, _) => vec![a, b],
        IrOp::ArrayLen(a)
        | IrOp::ListLen(a)
        | IrOp::Ret(a)
        | IrOp::Neg(a)
        | IrOp::FNeg(a)
        | IrOp::CastI32ToI64(a)
        | IrOp::CastI64ToI32(a)
        | IrOp::CastI32ToF64(a)
        | IrOp::CastI64ToF64(a)
        | IrOp::CastF64ToI32(a)
        | IrOp::CastF64ToI64(a)
        | IrOp::TruncByte(a)
        | IrOp::TruncChar(a)
        | IrOp::TruncShort(a) => vec![a],
        IrOp::GetField { obj, .. } | IrOp::PutStatic { val: obj, .. } => vec![obj],
        IrOp::PutField { obj, val, .. } => vec![obj, val],
        IrOp::ArrayGet { arr, idx } => vec![arr, idx],
        IrOp::ArraySet { arr, idx, val } => vec![arr, idx, val],
        IrOp::NewArray { len, .. } => vec![len],
        IrOp::BranchIf { cond, .. } => vec![cond],
        IrOp::ListPush { list, elem }
        | IrOp::ListContains { list, elem }
        | IrOp::ListIndexOf { list, elem } => vec![list, elem],
        IrOp::CallHost { arg0, arg1, .. } => {
            [arg0, arg1].into_iter().flatten().collect()
        }
        IrOp::InvokeMethod { arg0, arg1, arg2, .. } => {
            [arg0, arg1, arg2].into_iter().flatten().collect()
        }
    }
}

/// Fail-closed loop-carried-local guard.
///
/// The bytecode lifter is single-pass: a local updated inside a loop
/// (`iinc`, `istore` at a back-edge) gets a *fresh* SSA value, while
/// the loop header keeps reading the pre-loop SSA value. Executing
/// such IR natively would spin on the initial value forever (the
/// parity harness's test timeout stops the interpreter there, which
/// is why the parity pipeline only ever *skipped* these). Detect the
/// shape structurally — a back-edge region defines a value `w` from
/// an outside value `v` used in the region, where `w` flows back to
/// the header or out of the loop, or `v` itself is read by the
/// header — and reject the method so live execution falls back to
/// the bytecode interpreter, which handles loops exactly.
fn has_loop_carried_hazard(func: &IrFunc) -> bool {
    let n = func.blocks.len();
    if n == 0 {
        return false;
    }
    let layout: HashMap<u32, usize> = func
        .blocks
        .iter()
        .enumerate()
        .map(|(idx, block)| (block.id, idx))
        .collect();
    // Defining block index per value (first definition in layout).
    let mut def_block: HashMap<mchyper_ir::IrValue, usize> = HashMap::new();
    for (idx, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            if let Some(result) = inst.result {
                def_block.entry(result).or_insert(idx);
            }
        }
    }
    // Build CFG edges and reachability from entry block 0.
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (src_idx, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let targets: Vec<u32> = match &inst.op {
                IrOp::Jump(target) => vec![*target],
                IrOp::BranchIf { then_block, else_block, .. } => vec![*then_block, *else_block],
                _ => Vec::new(),
            };
            for target in targets {
                if let Some(&dst_idx) = layout.get(&target) {
                    if !succs[src_idx].contains(&dst_idx) {
                        succs[src_idx].push(dst_idx);
                    }
                    if !preds[dst_idx].contains(&src_idx) {
                        preds[dst_idx].push(src_idx);
                    }
                }
            }
        }
    }
    let mut reachable = vec![false; n];
    let mut worklist = vec![0usize];
    reachable[0] = true;
    while let Some(curr) = worklist.pop() {
        for &next in &succs[curr] {
            if !reachable[next] {
                reachable[next] = true;
                worklist.push(next);
            }
        }
    }
    // Iterative SSA dominator sets over reachable blocks: any use of an
    // SSA value whose defining block does NOT strictly/weakly dominate the
    // using block (forward diamonds like `if (c) { x = ...; } use(x)` or
    // loop-carried locals without block-parameter phis) MUST fall back to
    // the exact bytecode interpreter instead of compiling unsound IR.
    let all_reachable: std::collections::BTreeSet<usize> = (0..n).filter(|&i| reachable[i]).collect();
    let mut dom: Vec<std::collections::BTreeSet<usize>> = vec![std::collections::BTreeSet::new(); n];
    dom[0].insert(0);
    for idx in 1..n {
        if reachable[idx] {
            dom[idx] = all_reachable.clone();
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for idx in 1..n {
            if !reachable[idx] {
                continue;
            }
            let mut rpreds = preds[idx].iter().copied().filter(|&p| reachable[p]);
            let Some(first) = rpreds.next() else {
                continue;
            };
            let mut intersected = dom[first].clone();
            for p in rpreds {
                intersected.retain(|b| dom[p].contains(b));
            }
            intersected.insert(idx);
            if intersected != dom[idx] {
                dom[idx] = intersected;
                changed = true;
            }
        }
    }
    for (idx, block) in func.blocks.iter().enumerate() {
        if !reachable[idx] {
            continue;
        }
        for inst in &block.insts {
            for operand in ir_operands(&inst.op) {
                if let Some(&def_idx) = def_block.get(&operand)
                    && !dom[idx].contains(&def_idx)
                {
                    return true;
                }
            }
        }
    }
    for (src_idx, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let owned_targets: Vec<u32> = match &inst.op {
                IrOp::Jump(target) => vec![*target],
                IrOp::BranchIf { then_block, else_block, .. } => {
                    vec![*then_block, *else_block]
                }
                _ => Vec::new(),
            };
            for target in owned_targets {
                let Some(&header_idx) = layout.get(&target) else {
                    continue;
                };
                if header_idx > src_idx || !reachable[src_idx] {
                    continue;
                }
                // Any reachable back-edge loop containing a runtime trampoline
                // (`InvokeMethod`, field/array access, allocation, string const)
                // MUST fall back to the exact bytecode interpreter: live native
                // trampolines record errors on `LiveFieldCtx` and return `0`
                // without unwinding out of native code, which turns a failing
                // or state-driven loop (`while ((x = next()) != null)`) into an
                // unbounded native CPU spin.
                for region_block in &func.blocks[header_idx..=src_idx] {
                    for region_inst in &region_block.insts {
                        if matches!(
                            region_inst.op,
                            IrOp::InvokeMethod { .. }
                                | IrOp::CallHost { .. }
                                | IrOp::GetField { .. }
                                | IrOp::PutField { .. }
                                | IrOp::GetStatic { .. }
                                | IrOp::PutStatic { .. }
                                | IrOp::ArrayGet { .. }
                                | IrOp::ArraySet { .. }
                                | IrOp::ArrayLen(_)
                                | IrOp::NewObj { .. }
                                | IrOp::NewArray { .. }
                                | IrOp::ConstString { .. }
                        ) {
                            return true;
                        }
                    }
                }
                let in_region = |idx: usize| (header_idx..=src_idx).contains(&idx);
                let mut used_in_region: std::collections::HashSet<mchyper_ir::IrValue> =
                    Default::default();
                let mut used_in_header: std::collections::HashSet<mchyper_ir::IrValue> =
                    Default::default();
                let mut used_outside: std::collections::HashSet<mchyper_ir::IrValue> =
                    Default::default();
                for (idx, b) in func.blocks.iter().enumerate() {
                    for other in &b.insts {
                        for operand in ir_operands(&other.op) {
                            if idx == header_idx {
                                used_in_header.insert(operand);
                            }
                            if in_region(idx) {
                                used_in_region.insert(operand);
                            } else {
                                used_outside.insert(operand);
                            }
                        }
                    }
                }
                for region_block in &func.blocks[header_idx..=src_idx] {
                    for region_inst in &region_block.insts {
                        let Some(w) = region_inst.result else {
                            continue;
                        };
                        let reads_external = ir_operands(&region_inst.op)
                            .iter()
                            .any(|v| {
                                def_block.get(v).is_some_and(|d| !in_region(*d))
                                    && used_in_region.contains(v)
                            });
                        if reads_external
                            && (used_in_header.contains(&w)
                                || used_outside.contains(&w)
                                || ir_operands(&region_inst.op)
                                    .iter()
                                    .any(|v| used_in_header.contains(v)))
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Whether a lifted function is pure scalar compute using only native
/// `IrOp`s (no host hooks, list ops, or void returns).
fn is_native_supported_ir(
    func: &IrFunc,
    params: &[IrType],
    ret: IrType,
    method: &mchyper_ir::classfile::ParsedMethod,
) -> bool {
    // The scalar ABI cannot resume a Java handler, so frames with one run
    // in the bytecode executor. Scalar IR uses F64 for both floating types. Preserve Java float
    // rounding by choosing interpretation before entering these frames.
    if method.code.as_ref().is_none_or(|code| {
        !code.exception_handler_pcs.is_empty() || code.needs_float_rounding()
    }) {
        return false;
    }
    if has_loop_carried_hazard(func) {
        return false;
    }
    if func.ret != ret || func.blocks.is_empty() {
        return false;
    }
    for block in &func.blocks {
        if block.insts.is_empty() {
            return false;
        }
        for inst in &block.insts {
            match inst.op {
                IrOp::ConstBool(_) => {
                    if inst.ty != IrType::Bool {
                        return false;
                    }
                }
                IrOp::ConstI32(_) => {
                    if !matches!(inst.ty, IrType::I32 | IrType::Ref) {
                        return false;
                    }
                }
                IrOp::ConstNull => {
                    if inst.ty != IrType::Ref {
                        return false;
                    }
                }
                IrOp::ConstI64(_) => {
                    if inst.ty != IrType::I64 {
                        return false;
                    }
                }
                IrOp::ConstF64(_) => {
                    if inst.ty != IrType::F64 {
                        return false;
                    }
                }
                IrOp::Param(idx) => {
                    let Ok(idx) = usize::try_from(idx) else {
                        return false;
                    };
                    let Some(kind) = params.get(idx).copied() else {
                        return false;
                    };
                    if inst.ty != kind {
                        return false;
                    }
                }
                // JVMS 6.5 idiv/irem/ldiv/lrem throw ArithmeticException
                // only for a zero divisor. Native code reports that throw
                // (`JitError::JavaThrow`), but this executor cannot yet
                // allocate the throwable on the live heap, so only frames
                // whose divisor is a nonzero constant (which can never
                // throw) run natively; the rest are decided for the
                // bytecode executor before the frame starts.
                IrOp::Div(_, divisor) | IrOp::Rem(_, divisor) if inst.ty != IrType::F64 => {
                    if !matches!(inst.ty, IrType::I32 | IrType::I64)
                        || !is_nonzero_int_constant(func, divisor)
                    {
                        return false;
                    }
                }
                IrOp::Add(..) | IrOp::Sub(..) | IrOp::Mul(..) | IrOp::Div(..) => {
                    if !matches!(inst.ty, IrType::I32 | IrType::I64 | IrType::F64) {
                        return false;
                    }
                }
                IrOp::Rem(..) => return false,
                IrOp::BitAnd(..)
                | IrOp::BitOr(..)
                | IrOp::BitXor(..)
                | IrOp::Shl(..)
                | IrOp::Shr(..)
                | IrOp::Ushr(..)
                | IrOp::Neg(..) => {
                    if !matches!(inst.ty, IrType::I32 | IrType::I64) {
                        return false;
                    }
                }
                IrOp::FAdd(..)
                | IrOp::FSub(..)
                | IrOp::FMul(..)
                | IrOp::FDiv(..)
                | IrOp::FNeg(..) => {
                    if inst.ty != IrType::F64 {
                        return false;
                    }
                }
                IrOp::CastI32ToI64(_) => {
                    if inst.ty != IrType::I64 {
                        return false;
                    }
                }
                IrOp::CastI64ToI32(_) => {
                    if inst.ty != IrType::I32 {
                        return false;
                    }
                }
                IrOp::CastI32ToF64(_) | IrOp::CastI64ToF64(_) => {
                    if inst.ty != IrType::F64 {
                        return false;
                    }
                }
                IrOp::CastF64ToI32(_) => {
                    if inst.ty != IrType::I32 {
                        return false;
                    }
                }
                IrOp::CastF64ToI64(_) => {
                    if inst.ty != IrType::I64 {
                        return false;
                    }
                }
                IrOp::TruncByte(_) | IrOp::TruncChar(_) | IrOp::TruncShort(_) => {
                    if inst.ty != IrType::I32 {
                        return false;
                    }
                }
                IrOp::CmpThreeWay(..) => {
                    if inst.ty != IrType::I32 {
                        return false;
                    }
                }
                IrOp::Eq(..)
                | IrOp::Ne(..)
                | IrOp::Lt(..)
                | IrOp::Le(..)
                | IrOp::Gt(..)
                | IrOp::Ge(..) => {
                    if inst.ty != IrType::Bool {
                        return false;
                    }
                }
                IrOp::GetField { .. } | IrOp::GetStatic { .. } => {
                    if inst.ty == IrType::Void {
                        return false;
                    }
                }
                IrOp::PutField { .. } | IrOp::PutStatic { .. } => {
                    if inst.ty != IrType::Void || inst.result.is_some() {
                        return false;
                    }
                }
                IrOp::ConstString { .. } | IrOp::NewObj { .. } | IrOp::NewArray { .. } => {
                    if inst.ty != IrType::Ref {
                        return false;
                    }
                }
                IrOp::ArrayLen(_) => {
                    if inst.ty != IrType::I32 {
                        return false;
                    }
                }
                IrOp::ArrayGet { .. } => {
                    if inst.ty == IrType::Void {
                        return false;
                    }
                }
                IrOp::ArraySet { .. } => {
                    if inst.ty != IrType::Void || inst.result.is_some() {
                        return false;
                    }
                }
                IrOp::InvokeMethod { .. } => {
                    if inst.ty != IrType::Void && inst.result.is_none() {
                        return false;
                    }
                }
                IrOp::Jump(_) | IrOp::BranchIf { .. } | IrOp::Ret(_) => {}
                IrOp::RetVoid => {
                    if ret != IrType::Void {
                        return false;
                    }
                }
                IrOp::ListNew
                | IrOp::ListPush { .. }
                | IrOp::ListContains { .. }
                | IrOp::ListIndexOf { .. }
                | IrOp::ListLen(_)
                | IrOp::CallHost { .. } => return false,
            }
        }
    }
    true
}

/// Whether every definition of `value` is an integer constant other
/// than zero, so a division by it can never throw (JVMS 6.5 idiv).
fn is_nonzero_int_constant(func: &IrFunc, value: mchyper_ir::IrValue) -> bool {
    let mut defs = func
        .blocks
        .iter()
        .flat_map(|block| &block.insts)
        .filter(|inst| inst.result == Some(value))
        .peekable();
    defs.peek().is_some()
        && defs.all(|inst| {
            matches!(inst.op, IrOp::ConstI32(x) if x != 0)
                || matches!(inst.op, IrOp::ConstI64(x) if x != 0)
        })
}

/// Test timeout for the parity harness only: it feeds invented sample
/// inputs to arbitrary lifted methods, and a loop may never end for
/// those inputs (the JVM would also run forever). Interpreting first
/// under this timeout keeps the harness from calling native code that
/// would spin. Never applied to execution: the live executor and the
/// interpreter entry points run until return or throw.
const PARITY_TEST_TIMEOUT_STEPS: usize = 100_000;

fn sample_values(kind: IrType) -> Vec<IrRuntimeVal> {
    match kind {
        IrType::I32 => vec![
            IrRuntimeVal::I32(0),
            IrRuntimeVal::I32(1),
            IrRuntimeVal::I32(7),
            IrRuntimeVal::I32(-3),
            IrRuntimeVal::I32(42),
        ],
        IrType::I64 => vec![
            IrRuntimeVal::I64(0),
            IrRuntimeVal::I64(1),
            IrRuntimeVal::I64(5_000_000_000),
            IrRuntimeVal::I64(-5_000_000_000),
            IrRuntimeVal::I64(42),
        ],
        IrType::Bool => vec![IrRuntimeVal::Bool(false), IrRuntimeVal::Bool(true)],
        IrType::F64 => vec![
            IrRuntimeVal::F64(0.0),
            IrRuntimeVal::F64(-1.5),
            IrRuntimeVal::F64(7.25),
            IrRuntimeVal::F64(42.5),
            IrRuntimeVal::F64(1.0),
        ],
        IrType::Ref => vec![IrRuntimeVal::Ref(77), IrRuntimeVal::Ref(88)],
        IrType::Void => vec![IrRuntimeVal::Void],
    }
}

fn parity_cases(params: &[IrType]) -> Vec<Vec<IrRuntimeVal>> {
    match params.len() {
        0 => vec![Vec::new()],
        1 => sample_values(params[0])
            .into_iter()
            .map(|v| vec![v])
            .collect(),
        2 | 3 => {
            let lists: Vec<Vec<IrRuntimeVal>> =
                params.iter().copied().map(sample_values).collect();
            let mut out = Vec::new();
            let mut current = Vec::with_capacity(params.len());
            fn build(
                idx: usize,
                lists: &[Vec<IrRuntimeVal>],
                current: &mut Vec<IrRuntimeVal>,
                out: &mut Vec<Vec<IrRuntimeVal>>,
            ) {
                if idx == lists.len() {
                    out.push(current.clone());
                    return;
                }
                for &value in &lists[idx] {
                    current.push(value);
                    build(idx + 1, lists, current, out);
                    current.pop();
                }
            }
            build(0, &lists, &mut current, &mut out);
            out
        }
        _ => {
            let lists: Vec<Vec<IrRuntimeVal>> =
                params.iter().copied().map(sample_values).collect();
            let mut out = Vec::with_capacity(25);
            for i in 0..5usize {
                for j in 0..5usize {
                    let mut row = Vec::with_capacity(lists.len());
                    for (p, list) in lists.iter().enumerate() {
                        let idx = (i * (p + 1) + j * (p + 2)) % list.len();
                        row.push(list[idx]);
                    }
                    out.push(row);
                }
            }
            out
        }
    }
}

fn runtime_to_jvalue(value: IrRuntimeVal) -> JValue {
    match value {
        IrRuntimeVal::I32(x) => JValue::I32(x),
        IrRuntimeVal::Ref(0) => JValue::Null,
        IrRuntimeVal::Ref(x) => JValue::Ref(ObjHandle(x)),
        IrRuntimeVal::Bool(b) => JValue::I32(i32::from(b)),
        IrRuntimeVal::I64(x) => JValue::I64(x),
        IrRuntimeVal::F64(x) => JValue::F64(x),
        IrRuntimeVal::Void => JValue::Null,
    }
}

fn native_result_to_runtime(
    value: Option<JValue>,
    ret: IrType,
) -> Result<IrRuntimeVal, String> {
    match (ret, value) {
        (IrType::Void, None) => Ok(IrRuntimeVal::Void),
        (IrType::Bool, Some(JValue::I32(x))) => Ok(IrRuntimeVal::Bool(x != 0)),
        (IrType::Bool, Some(JValue::I64(x))) => Ok(IrRuntimeVal::Bool(x != 0)),
        (IrType::I32, Some(JValue::I32(x))) => Ok(IrRuntimeVal::I32(x)),
        (IrType::I32, Some(JValue::I64(x))) => Ok(IrRuntimeVal::I32(x as i32)),
        (IrType::Ref, Some(JValue::I32(x))) => Ok(IrRuntimeVal::Ref(x)),
        (IrType::Ref, Some(JValue::Ref(handle))) => Ok(IrRuntimeVal::Ref(handle.0)),
        (IrType::Ref, Some(JValue::Null)) => Ok(IrRuntimeVal::Ref(0)),
        (IrType::I64, Some(JValue::I64(x))) => Ok(IrRuntimeVal::I64(x)),
        (IrType::I64, Some(JValue::I32(x))) => Ok(IrRuntimeVal::I64(i64::from(x))),
        (IrType::F64, Some(JValue::F64(x))) => Ok(IrRuntimeVal::F64(x)),
        (kind, other) => Err(format!("unexpected native result {other:?} for {kind:?}")),
    }
}

/// Deterministic fake heap for parity checks: both engines run
/// against a fresh, identically-seeded instance per input case, and
/// final field/static state is compared bit-for-bit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FakeHeap {
    fields: HashMap<(i32, u16), i64>,
    statics: HashMap<u16, i64>,
    arrays: HashMap<i32, Vec<i64>>,
    next_handle: i32,
}

impl Default for FakeHeap {
    fn default() -> Self {
        Self {
            fields: HashMap::new(),
            statics: HashMap::new(),
            arrays: HashMap::new(),
            next_handle: 10_000,
        }
    }
}

fn fake_field_seed(obj: i32, field_cp: i32) -> i64 {
    i64::from(obj)
        .wrapping_mul(131)
        .wrapping_add(i64::from(field_cp).wrapping_mul(17) + 7)
}

fn fake_static_seed(field_cp: i32) -> i64 {
    i64::from(field_cp).wrapping_mul(31) + 11
}

fn fake_heap<'a>(user: *mut ()) -> &'a mut FakeHeap {
    // SAFETY: parity checks pass a live `FakeHeap` pointer as `user`.
    unsafe { &mut *user.cast::<FakeHeap>() }
}

extern "C" fn fake_get_field(user: *mut (), obj: i32, field_cp: i32, _val: i64) -> i64 {
    let heap = fake_heap(user);
    *heap
        .fields
        .entry((obj, field_cp as u16))
        .or_insert_with(|| fake_field_seed(obj, field_cp))
}

extern "C" fn fake_put_field(user: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    fake_heap(user)
        .fields
        .insert((obj, field_cp as u16), val_bits);
    0
}

extern "C" fn fake_get_static(user: *mut (), _obj: i32, field_cp: i32, _val: i64) -> i64 {
    let heap = fake_heap(user);
    *heap
        .statics
        .entry(field_cp as u16)
        .or_insert_with(|| fake_static_seed(field_cp))
}

extern "C" fn fake_put_static(user: *mut (), _obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    fake_heap(user).statics.insert(field_cp as u16, val_bits);
    0
}

fn fake_alloc(heap: &mut FakeHeap) -> i64 {
    let handle = i64::from(heap.next_handle);
    heap.next_handle += 1;
    handle
}

extern "C" fn fake_const_string(user: *mut (), _cp_idx: i32) -> i64 {
    fake_alloc(fake_heap(user))
}

extern "C" fn fake_new_obj(user: *mut (), _class_cp: i32) -> i64 {
    fake_alloc(fake_heap(user))
}

extern "C" fn fake_array_len(user: *mut (), arr: i32) -> i32 {
    fake_heap(user)
        .arrays
        .get(&arr)
        .map_or(0, |elements| elements.len() as i32)
}

extern "C" fn fake_array_get(user: *mut (), arr: i32, idx: i32, _ty_tag: i32) -> i64 {
    let heap = fake_heap(user);
    match heap.arrays.get(&arr) {
        Some(elements) => usize::try_from(idx)
            .ok()
            .and_then(|i| elements.get(i).copied())
            .unwrap_or(0),
        None => 0,
    }
}

extern "C" fn fake_array_set(user: *mut (), arr: i32, idx: i32, val_bits: i64, _ty_tag: i32) -> i32 {
    let heap = fake_heap(user);
    if let Ok(index) = usize::try_from(idx)
        && let Some(elements) = heap.arrays.get_mut(&arr)
        && let Some(slot) = elements.get_mut(index)
    {
        *slot = val_bits;
    }
    0
}

extern "C" fn fake_new_array(user: *mut (), elem_kind: i32, len: i32) -> i64 {
    let heap = fake_heap(user);
    let handle = fake_alloc(heap);
    let count = usize::try_from(len).unwrap_or(0);
    let _ = elem_kind;
    let default = 0i64;
    heap.arrays.insert(handle as i32, vec![default; count]);
    handle
}

extern "C" fn fake_invoke_method(
    _user: *mut (),
    kind: i32,
    method_cp: i32,
    argc: i32,
    a0: i64,
    a1: i64,
    a2: i64,
) -> i64 {
    // Deterministic pure function of the call bits: both engines run
    // against the identical fake, so parity is exact by construction
    // while the native call, argument marshaling, and result decoding
    // are all genuinely exercised.
    let mut hash: i64 = 0x2545_f491_4f6c_dd1d;
    for word in [i64::from(kind), i64::from(method_cp), i64::from(argc), a0, a1, a2] {
        hash ^= word.wrapping_add(0x9e37_79b9_7f4a_7c15u64 as i64);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        hash ^= hash >> 29;
    }
    hash
}

fn fake_ctx(heap: &mut FakeHeap) -> FieldRuntimeCtx {
    FieldRuntimeCtx {
        user: std::ptr::from_mut(heap).cast::<()>(),
        get_field: fake_get_field,
        put_field: fake_put_field,
        get_static: fake_get_static,
        put_static: fake_put_static,
        const_string: fake_const_string,
        new_obj: fake_new_obj,
        array_len: fake_array_len,
        array_get: fake_array_get,
        array_set: fake_array_set,
        new_array: fake_new_array,
        invoke_method: fake_invoke_method,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParityOutcome {
    Verified,
    Skipped,
    Mismatch,
}

fn verify_parity(
    func: &IrFunc,
    params: &[IrType],
    ret: IrType,
    compiled: &CompiledNativeFn,
) -> ParityOutcome {
    for case in parity_cases(params) {
        let mut interp_heap = FakeHeap::default();
        let mut interp_ctx = fake_ctx(&mut interp_heap);
        let interp_ctx_ptr: *mut () = std::ptr::from_mut(&mut interp_ctx).cast::<()>();
        let interp = match eval_ir_with_values_test_timeout(
            func,
            &case,
            interp_ctx_ptr,
            &[],
            PARITY_TEST_TIMEOUT_STEPS,
        ) {
            Ok(value) => Ok(value),
            // A Java throw is a result both engines must reproduce.
            Err(InterpError::JavaThrow(thrown)) => Err(thrown),
            // Interpreter refused (unsupported construct, or the harness
            // timeout on invented inputs): never call native code on a
            // shape the harness cannot finish.
            Err(_) => return ParityOutcome::Skipped,
        };
        let _ = interp_ctx_ptr;
        let jargs: Vec<JValue> = case.iter().map(|v| runtime_to_jvalue(*v)).collect();
        let mut native_heap = FakeHeap::default();
        let mut native_ctx = fake_ctx(&mut native_heap);
        let native_ctx_ptr: *mut () = std::ptr::from_mut(&mut native_ctx).cast::<()>();
        let native = match compiled.call_native_jvalues(native_ctx_ptr, &jargs) {
            Ok(raw) => match native_result_to_runtime(raw, ret) {
                Ok(value) => Ok(value),
                Err(_) => return ParityOutcome::Mismatch,
            },
            Err(JitError::JavaThrow(thrown)) => Err(thrown),
            Err(_) => return ParityOutcome::Mismatch,
        };
        let _ = native_ctx_ptr;
        if native != interp || native_heap != interp_heap {
            return ParityOutcome::Mismatch;
        }
    }
    ParityOutcome::Verified
}

/// One concrete method name in a class, paired with the first coded
/// overload (matching [`lift_class_method`]'s name-only lookup).
struct ConcreteMethod<'a> {
    name: &'a str,
    method: &'a mchyper_ir::classfile::ParsedMethod,
}

fn concrete_methods(class: &ParsedClass) -> Vec<ConcreteMethod<'_>> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for method in &class.methods {
        if method.code.is_none() {
            continue;
        }
        if seen.insert(method.name.as_str()) {
            out.push(ConcreteMethod {
                name: method.name.as_str(),
                method,
            });
        }
    }
    out
}

/// Compiles pure native-supported methods (static and instance,
/// `Void`/`Ref`, field ops) from an unmodified JVM `.jar` to live
/// Cranelift native code plus real `.o` object bytes and verifies
/// bit-for-bit parity against the `mchyper-ir` interpreter with zero
/// JVM. `max_methods` caps concrete methods inspected.
pub fn compile_and_verify_jar_aot(
    jar_bytes: &[u8],
    max_methods: usize,
) -> Result<RealJarAotReport, String> {
    let started = Instant::now();
    let classes = extract_jar_classes(jar_bytes).map_err(|error| error.to_string())?;
    let mut report = RealJarAotReport {
        jar_classes: classes.len(),
        ..RealJarAotReport::default()
    };
    let compiler = CraneliftCompiler::new();
    let object_compiler = AotObjectCompiler::new();
    let mut compiled_index = 0usize;

    'classes: for (entry_name, class_bytes) in &classes {
        if report.methods_inspected >= max_methods {
            break;
        }
        let Ok(class) = parse_class(class_bytes) else {
            continue;
        };
        let class_name = if class.name.is_empty() {
            entry_name
                .strip_suffix(".class")
                .unwrap_or(entry_name)
                .to_string()
        } else {
            class.name.clone()
        };
        for concrete in concrete_methods(&class) {
            if report.methods_inspected >= max_methods {
                break 'classes;
            }
            report.methods_inspected += 1;
            let is_static = concrete.method.access & 0x0008 != 0;
            if concrete.name == "<init>" || concrete.name == "<clinit>" {
                continue;
            }
            let Some((param_types, ret_ty)) =
                parse_abi_descriptor(&concrete.method.descriptor, is_static)
            else {
                continue;
            };
            let Ok(func) = lift_class_method_with_descriptor(
                &class,
                concrete.name,
                &concrete.method.descriptor,
            ) else {
                continue;
            };
            report.methods_lifted += 1;
            if !is_native_supported_ir(&func, &param_types, ret_ty, concrete.method) {
                continue;
            }
            let param_count = param_types.len();
            let Ok(compiled) = compiler.compile_scalar(&func, &param_types) else {
                continue;
            };
            if compiled.machine_code_bytes == 0
                || compiled.ret != func.ret
                || !compiled.scalar_abi
                || compiled.param_count != param_count
            {
                continue;
            }
            let symbol = format!("mchyper_real_mod_{compiled_index}");
            let module_name = format!("mchyper_real_mod_aot_{compiled_index}");
            let Ok(object_bytes) = object_compiler.compile_scalar_batch_to_object(
                &module_name,
                &[(&symbol, &func, &param_types)],
            ) else {
                continue;
            };
            if object_bytes.is_empty() || !is_valid_object_magic(&object_bytes) {
                continue;
            }
            report.methods_compiled_native += 1;
            report.total_object_bytes += object_bytes.len();
            report.compiled_receipts.push(CompiledJarMethodReceipt {
                class_name: class_name.clone(),
                method_name: concrete.name.to_string(),
                descriptor: concrete.method.descriptor.clone(),
                ir_insts: func.inst_count(),
                object_bytes: object_bytes.len(),
            });
            match verify_parity(&func, &param_types, ret_ty, &compiled) {
                ParityOutcome::Verified => report.parity_verified += 1,
                ParityOutcome::Skipped => {}
                ParityOutcome::Mismatch => report.parity_mismatches += 1,
            }
            compiled_index += 1;
        }
    }
    report.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(report)
}

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

enum CachedMethod {
    Compiled {
        compiled: Arc<CompiledNativeFn>,
        /// True when the function reads/writes fields and therefore
        /// needs a live field context to run natively.
        needs_field_ctx: bool,
    },
    Unsupported,
}

/// Converts a scalar-ABI native result into the `JValue` shape the
/// bytecode interpreter returns (`Ref` results become heap handles,
/// handle `0` becomes `Null`, `Void` becomes `None`).
fn postprocess_native_result(value: Option<JValue>, ret: IrType) -> Option<JValue> {
    match (ret, value) {
        (IrType::Void, _) => None,
        (IrType::Ref, Some(JValue::I32(0) | JValue::Null)) => Some(JValue::Null),
        (IrType::Ref, Some(JValue::I32(x))) => Some(JValue::Ref(ObjHandle(x))),
        (other, value) => {
            let _ = other;
            value
        }
    }
}

fn func_needs_field_ctx(func: &IrFunc) -> bool {
    func.blocks.iter().flat_map(|b| &b.insts).any(|inst| {
        matches!(
            inst.op,
            IrOp::GetField { .. }
                | IrOp::PutField { .. }
                | IrOp::GetStatic { .. }
                | IrOp::PutStatic { .. }
                | IrOp::ConstString { .. }
                | IrOp::NewObj { .. }
                | IrOp::ArrayLen(_)
                | IrOp::ArrayGet { .. }
                | IrOp::ArraySet { .. }
                | IrOp::NewArray { .. }
                | IrOp::InvokeMethod { .. }
        )
    })
}

/// Native-first [`NativeMethodExecutor`] backed by the Cranelift JIT.
/// Every `(class_name, method_name, descriptor)` is analyzed/compiled
/// at most once and cached as either `Compiled` or `Unsupported`.
pub struct CraneliftClassloaderExecutor {
    cache: HashMap<(String, String, String), CachedMethod>,
    compiler: CraneliftCompiler,
    compiled_methods: u64,
    native_hits: Arc<AtomicU64>,
    fallback_misses: u64,
}

impl Default for CraneliftClassloaderExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl CraneliftClassloaderExecutor {
    /// Creates an empty native executor.
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
            compiler: CraneliftCompiler::new(),
            compiled_methods: 0,
            native_hits: Arc::new(AtomicU64::new(0)),
            fallback_misses: 0,
        }
    }

    /// Number of entries currently cached (compiled or unsupported).
    pub fn cached_method_count(&self) -> usize {
        self.cache.len()
    }

    fn compile_for(
        &self,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
    ) -> Option<(CompiledNativeFn, bool)> {
        let class = parse_class(class_bytes).ok()?;
        let method = class
            .methods
            .iter()
            .find(|m| m.name == method_name && m.descriptor == descriptor)?;
        method.code.as_ref()?;
        let is_static = method.access & 0x0008 != 0;
        let (param_types, ret_ty) = parse_abi_descriptor(descriptor, is_static)?;
        let func = lift_class_method_with_descriptor(&class, method_name, descriptor).ok()?;
        if !is_native_supported_ir(&func, &param_types, ret_ty, method) {
            return None;
        }
        let needs_field_ctx = func_needs_field_ctx(&func);
        let compiled = self.compiler.compile_scalar(&func, &param_types).ok()?;
        if compiled.machine_code_bytes == 0
            || compiled.ret != func.ret
            || !compiled.scalar_abi
            || compiled.param_count != param_types.len()
        {
            return None;
        }
        Some((compiled, needs_field_ctx))
    }

    fn ensure_cached(
        &mut self,
        key: &(String, String, String),
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
    ) {
        if self.cache.contains_key(key) {
            return;
        }
        match self.compile_for(class_bytes, method_name, descriptor) {
            Some((compiled, needs_field_ctx)) => {
                self.compiled_methods += 1;
                self.cache.insert(
                    key.clone(),
                    CachedMethod::Compiled {
                        compiled: Arc::new(compiled),
                        needs_field_ctx,
                    },
                );
            }
            None => {
                self.cache.insert(key.clone(), CachedMethod::Unsupported);
            }
        }
    }

    fn execute_cached(
        &mut self,
        key: &(String, String, String),
        args: &[JValue],
        field_ctx: Option<*mut ()>,
    ) -> Option<Result<Option<JValue>, ClassLoadError>> {
        // Take the entry out of the cache while native code runs:
        // native `invoke_method` trampolines re-enter this executor
        // for callees, and holding a cache reference (or the entry
        // itself) across the call would alias the map. The entry is
        // restored afterwards (a re-entrant compile of the same key
        // wins; the outer copy is then dropped).
        let entry = self.cache.remove(key);
        let (outcome, ret_ty) = match entry {
            Some(CachedMethod::Compiled {
                compiled,
                needs_field_ctx,
            }) => {
                if needs_field_ctx && field_ctx.is_none() {
                    // Field methods must never run against a null
                    // heap: fall back to the bytecode interpreter.
                    self.cache.insert(key.clone(), CachedMethod::Compiled {
                        compiled,
                        needs_field_ctx,
                    });
                    self.fallback_misses += 1;
                    return None;
                }
                let mut runtime_ctx: Option<FieldRuntimeCtx> = field_ctx.map(|user| {
                    FieldRuntimeCtx {
                        user,
                        get_field: live_get_field,
                        put_field: live_put_field,
                        get_static: live_get_static,
                        put_static: live_put_static,
                        const_string: live_const_string,
                        new_obj: live_new_obj,
                        array_len: live_array_len,
                        array_get: live_array_get,
                        array_set: live_array_set,
                        new_array: live_new_array,
                        invoke_method: live_invoke_method,
                    }
                });
                let ctx_ptr: *mut () = runtime_ctx
                    .as_mut()
                    .map_or(std::ptr::null_mut(), |c| {
                        std::ptr::from_mut(c).cast::<()>()
                    });
                let result = compiled.call_native_jvalues(ctx_ptr, args);
                let ret_ty = compiled.ret;
                self.cache
                    .entry(key.clone())
                    .or_insert(CachedMethod::Compiled {
                        compiled,
                        needs_field_ctx,
                    });
                (Some(result), ret_ty)
            }
            Some(CachedMethod::Unsupported) => {
                self.cache.insert(key.clone(), CachedMethod::Unsupported);
                (None, IrType::Void)
            }
            None => (None, IrType::Void),
        };
        match outcome {
            Some(Ok(value)) => {
                self.native_hits.fetch_add(1, Ordering::Relaxed);
                Some(Ok(postprocess_native_result(value, ret_ty)))
            }
            Some(Err(err)) => Some(Err(ClassLoadError::NativeBridgeError(err.to_string()))),
            None => {
                self.fallback_misses += 1;
                None
            }
        }
    }
}

impl NativeMethodExecutor for CraneliftClassloaderExecutor {
    fn supports_prepared(&self) -> bool {
        true
    }

    fn prepare_method(
        &mut self,
        class_name: &str,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
        has_field_ctx: bool,
    ) -> Option<mchyper_jvmrt_core::classloader::PreparedNativeCall> {
        let key = (
            class_name.to_owned(),
            method_name.to_owned(),
            descriptor.to_owned(),
        );
        self.ensure_cached(&key, class_bytes, method_name, descriptor);
        let compiled = match self.cache.get(&key) {
            Some(CachedMethod::Compiled {
                compiled,
                needs_field_ctx,
            }) => {
                if *needs_field_ctx && !has_field_ctx {
                    self.fallback_misses += 1;
                    return None;
                }
                Arc::clone(compiled)
            }
            _ => {
                self.fallback_misses += 1;
                return None;
            }
        };
        let hits = Arc::clone(&self.native_hits);
        let debug_name = format!("{class_name}.{method_name}{descriptor}");
        Some(Box::new(move |args: &[JValue], field_ctx: Option<*mut ()>| {
            let mut runtime_ctx: Option<FieldRuntimeCtx> = field_ctx.map(|user| FieldRuntimeCtx {
                user,
                get_field: live_get_field,
                put_field: live_put_field,
                get_static: live_get_static,
                put_static: live_put_static,
                const_string: live_const_string,
                new_obj: live_new_obj,
                array_len: live_array_len,
                array_get: live_array_get,
                array_set: live_array_set,
                new_array: live_new_array,
                invoke_method: live_invoke_method,
            });
            let ctx_ptr: *mut () = runtime_ctx
                .as_mut()
                .map_or(std::ptr::null_mut(), |c| {
                    std::ptr::from_mut(c).cast::<()>()
                });
            let ret_ty = compiled.ret;
            match compiled.call_native_jvalues(ctx_ptr, args) {
                Ok(value) => {
                    hits.fetch_add(1, Ordering::Relaxed);
                    Ok(postprocess_native_result(value, ret_ty))
                }
                Err(err) => Err(ClassLoadError::NativeBridgeError(format!(
                    "{debug_name}: {err}"
                ))),
            }
        }))
    }

    fn try_execute_static(
        &mut self,
        class_name: &str,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Option<Result<Option<JValue>, ClassLoadError>> {
        let key = (
            class_name.to_owned(),
            method_name.to_owned(),
            descriptor.to_owned(),
        );
        self.ensure_cached(&key, class_bytes, method_name, descriptor);
        self.execute_cached(&key, args, None)
    }

    fn try_execute_method(
        &mut self,
        class_name: &str,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
        args: &[JValue],
        field_ctx: Option<*mut ()>,
    ) -> Option<Result<Option<JValue>, ClassLoadError>> {
        let key = (
            class_name.to_owned(),
            method_name.to_owned(),
            descriptor.to_owned(),
        );
        self.ensure_cached(&key, class_bytes, method_name, descriptor);
        self.execute_cached(&key, args, field_ctx)
    }

    fn stats(&self) -> (u64, u64, u64) {
        (
            self.compiled_methods,
            self.native_hits.load(Ordering::Relaxed),
            self.fallback_misses,
        )
    }
}
