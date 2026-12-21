//! Persistent ahead-of-time object-file compilation: [`IrFunc`]s are
//! lowered to Cranelift IR and emitted as one real native object file
//! (ELF on Linux, COFF on Windows) via `cranelift-object`, zero JVM.
//! A content-addressed disk cache keyed by `(artifact_sha256,
//! map_sha256)` makes reboots instant cache hits; flipping either hash
//! (a new mod jar or an updated Server Map) invalidates automatically.
//!
//! Host calls (`List*` / `CallHost`) are declared as `Linkage::Import`
//! external C-ABI symbols named `mchyper_hook_<id>` in the object file,
//! to be resolved by the runtime at link time. Empty/invalid functions
//! are skipped cleanly; emitted symbols are uniquely named
//! `mchyper_mod_<idx>_<sanitized>` so two methods never collide.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, Signature, UserFuncName, Value, types,
};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{FuncId, Linkage, Module, ModuleReloc, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use mchyper_ir::classfile::{extract_jar_classes, lift_class_method, parse_class};
use mchyper_ir::inline_pass::{InlineConfig, InlineStats, optimize_module};
use mchyper_ir::sha256::sha256;
use mchyper_ir::{IrFunc, IrOp, IrType, IrValue};

use crate::cranelift_jit::{
    HOOK_LIST_CONTAINS, HOOK_LIST_INDEX_OF, HOOK_LIST_LEN, HOOK_LIST_NEW, HOOK_LIST_PUSH,
    RT_ARRAY_GET, RT_ARRAY_LEN, RT_ARRAY_SET, RT_CONST_STRING, RT_GET_FIELD, RT_GET_STATIC,
    RT_INVOKE_METHOD, RT_NEW_ARRAY, RT_NEW_OBJ, RT_PUT_FIELD, RT_PUT_STATIC, RT_THROW,
    THROW_ARITHMETIC, ir_type_tag, needs_throw_exit, rt_signature,
};

/// Version of the emitted object semantics, mixed into every disk-cache
/// key. Bump it whenever a lowering changes observable behavior so a
/// cached `.o` from older code is recompiled, never executed.
/// 2: integer div/rem by zero throws `ArithmeticException` and
/// `MIN / -1` no longer traps (JVMS 6.5 idiv).
pub const OBJECT_CODEGEN_VERSION: u32 = 2;

/// Why native object compilation (or the disk cache) refused.
#[derive(Debug)]
pub enum AotObjectError {
    /// The function has no blocks.
    EmptyFunction(String),
    /// An operand names an SSA value that was never defined.
    UndefinedValue(IrValue),
    /// A declared result type does not match its operands / operation.
    TypeMismatch(String),
    /// A defining instruction carries no result value.
    MissingResult,
    /// The function never returns.
    MissingRet(String),
    /// The operation (or return type) is not supported natively.
    UnsupportedOp(String),
    /// The host ISA or Cranelift itself reported an error.
    Cranelift(String),
    /// No function in the batch could be emitted.
    NoFunctionsEmitted(String),
    /// Cached bytes do not start with a valid object magic.
    InvalidObject(String),
    /// A filesystem operation failed.
    Io(std::io::Error),
}

impl fmt::Display for AotObjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFunction(name) => write!(f, "function `{name}` has no blocks"),
            Self::UndefinedValue(v) => write!(f, "undefined SSA value {}", v.get()),
            Self::TypeMismatch(msg) => write!(f, "type mismatch: {msg}"),
            Self::MissingResult => write!(f, "defining instruction has no result value"),
            Self::MissingRet(name) => write!(f, "function `{name}` has no Ret"),
            Self::UnsupportedOp(msg) => write!(f, "unsupported operation: {msg}"),
            Self::Cranelift(msg) => write!(f, "cranelift: {msg}"),
            Self::NoFunctionsEmitted(msg) => write!(f, "no functions emitted: {msg}"),
            Self::InvalidObject(msg) => write!(f, "invalid object file: {msg}"),
            Self::Io(e) => write!(f, "io: {e}"),
        }
    }
}

impl std::error::Error for AotObjectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AotObjectError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Alias for [`AotObjectError`].
pub type ObjectAotError = AotObjectError;

fn module_err<E: fmt::Display>(e: E) -> AotObjectError {
    AotObjectError::Cranelift(e.to_string())
}

fn cranelift_type(ty: IrType) -> Result<types::Type, AotObjectError> {
    match ty {
        IrType::I32 => Ok(types::I32),
        IrType::I64 => Ok(types::I64),
        IrType::F64 => Ok(types::F64),
        // Booleans cross the ABI as i8 (0/1); Cranelift's b1 is not an ABI type.
        IrType::Bool => Ok(types::I8),
        // Reference handles cross the host ABI as opaque i32 ids.
        IrType::Ref => Ok(types::I32),
        other => Err(AotObjectError::UnsupportedOp(format!(
            "native type {other:?}"
        ))),
    }
}

fn int_rank(ty: IrType) -> Option<u8> {
    match ty {
        IrType::Bool => Some(0),
        IrType::I32 | IrType::Ref => Some(1),
        IrType::I64 => Some(2),
        IrType::F64 | IrType::Void => None,
    }
}

fn wider_int_type(a: IrType, b: IrType) -> Option<IrType> {
    let (ra, rb) = (int_rank(a)?, int_rank(b)?);
    Some(match ra.max(rb) {
        2 => IrType::I64,
        _ => IrType::I32,
    })
}

fn ret_type(ty: IrType) -> Result<Option<types::Type>, AotObjectError> {
    match ty {
        IrType::Void => Ok(None),
        IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 | IrType::Ref => {
            Ok(Some(cranelift_type(ty)?))
        }
    }
}

/// Summary of one [`AotDiskCache::compile_or_load`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AotModuleSummary {
    /// Cache key `<artifact16>-<map16>` (hex prefixes of both hashes).
    pub artifact_key: String,
    /// Functions actually emitted into the object file.
    pub functions_emitted: usize,
    /// Emitted `.o` size in bytes.
    pub object_bytes: usize,
    /// True when the bytes were loaded straight from disk, uncompiled.
    pub cache_hit: bool,
    /// Wall-clock milliseconds spent (load or compile+store).
    pub elapsed_ms: u64,
}

/// Per-stage timing breakdown for compiling one jar or batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JarTimingBreakdown {
    /// Milliseconds spent extracting, parsing, and lifting `.class` methods.
    pub lift_ms: u64,
    /// Milliseconds spent analyzing and lowering/compiling IR functions.
    pub codegen_ms: u64,
    /// Milliseconds spent serializing final `.o` bytes (`ObjectModule::finish().emit()`).
    pub emit_ms: u64,
    /// Slowest single-method codegen time in microseconds.
    pub max_method_us: u64,
    /// Number of whole-module batch restarts due to post-declare failures (must be 0).
    pub restarts: usize,
}

/// Per-jar timing entry paired with its jar filename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarTimingEntry {
    /// Jar file name (matching [`JarAotReceipt::jar_name`]).
    pub jar_name: String,
    /// Per-stage timing breakdown for this jar.
    pub timing: JarTimingBreakdown,
}

const DENSE_ID_LIMIT: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ValueMeta {
    ty: IrType,
    def_block: u32,
    def_inst: u32,
    def_count: u8,
    needs_var: bool,
}

struct AnalysisScratch {
    dense_block_seen: Vec<bool>,
    sparse_block_ids: HashSet<u32>,
    dense_vals: Vec<Option<ValueMeta>>,
    sparse_vals: HashMap<IrValue, ValueMeta>,
    defined_ids: Vec<IrValue>,
    use_dense_blocks: bool,
    use_dense_vals: bool,
    max_param: Option<usize>,
    uses_host: bool,
    needed_hooks: Vec<u32>,
    needed_field_hooks: Vec<&'static str>,
}

impl AnalysisScratch {
    fn new() -> Self {
        Self {
            dense_block_seen: Vec::new(),
            sparse_block_ids: HashSet::new(),
            dense_vals: Vec::new(),
            sparse_vals: HashMap::new(),
            defined_ids: Vec::new(),
            use_dense_blocks: true,
            use_dense_vals: true,
            max_param: None,
            uses_host: false,
            needed_hooks: Vec::new(),
            needed_field_hooks: Vec::new(),
        }
    }

    fn reset(&mut self, block_cap: usize, val_cap: usize, use_dense_blocks: bool, use_dense_vals: bool) {
        for &id in &self.defined_ids {
            let idx = id.get() as usize;
            if idx < self.dense_vals.len() {
                self.dense_vals[idx] = None;
            }
        }
        self.defined_ids.clear();
        self.sparse_vals.clear();
        self.sparse_block_ids.clear();
        self.use_dense_blocks = use_dense_blocks;
        self.use_dense_vals = use_dense_vals;
        if use_dense_blocks {
            if self.dense_block_seen.len() < block_cap {
                self.dense_block_seen.resize(block_cap, false);
            }
            self.dense_block_seen[..block_cap].fill(false);
        }
        if use_dense_vals && self.dense_vals.len() < val_cap {
            self.dense_vals.resize(val_cap, None);
        }
        self.max_param = None;
        self.uses_host = false;
        self.needed_hooks.clear();
        self.needed_field_hooks.clear();
    }

    #[inline]
    fn has_block(&self, id: u32) -> bool {
        if self.use_dense_blocks {
            self.dense_block_seen.get(id as usize).copied().unwrap_or(false)
        } else {
            self.sparse_block_ids.contains(&id)
        }
    }

    #[inline]
    fn get_val(&self, v: IrValue) -> Option<&ValueMeta> {
        if self.use_dense_vals {
            self.dense_vals.get(v.get() as usize).and_then(Option::as_ref)
        } else {
            self.sparse_vals.get(&v)
        }
    }

    #[inline]
    fn get_val_mut(&mut self, v: IrValue) -> Option<&mut ValueMeta> {
        if self.use_dense_vals {
            self.dense_vals.get_mut(v.get() as usize).and_then(Option::as_mut)
        } else {
            self.sparse_vals.get_mut(&v)
        }
    }
}

fn field_hook_for_op(op: &IrOp) -> Option<&'static str> {
    match op {
        IrOp::GetField { .. } => Some(RT_GET_FIELD),
        IrOp::PutField { .. } => Some(RT_PUT_FIELD),
        IrOp::GetStatic { .. } => Some(RT_GET_STATIC),
        IrOp::PutStatic { .. } => Some(RT_PUT_STATIC),
        IrOp::ConstString { .. } => Some(RT_CONST_STRING),
        IrOp::NewObj { .. } => Some(RT_NEW_OBJ),
        IrOp::ArrayLen(_) => Some(RT_ARRAY_LEN),
        IrOp::ArrayGet { .. } => Some(RT_ARRAY_GET),
        IrOp::ArraySet { .. } => Some(RT_ARRAY_SET),
        IrOp::NewArray { .. } => Some(RT_NEW_ARRAY),
        IrOp::InvokeMethod { .. } => Some(RT_INVOKE_METHOD),
        _ => None,
    }
}

fn hook_for_op(op: &IrOp) -> Option<u32> {
    match op {
        IrOp::ListNew => Some(HOOK_LIST_NEW),
        IrOp::ListPush { .. } => Some(HOOK_LIST_PUSH),
        IrOp::ListContains { .. } => Some(HOOK_LIST_CONTAINS),
        IrOp::ListIndexOf { .. } => Some(HOOK_LIST_INDEX_OF),
        IrOp::ListLen(_) => Some(HOOK_LIST_LEN),
        IrOp::CallHost { hook_id, .. } => Some(*hook_id),
        _ => None,
    }
}

/// Validates IR structure, types, and SSA def/use locality into `analysis`.
/// Any value defined once and used strictly later within its defining block
/// is marked `!needs_var` so lowering uses direct Cranelift SSA `Value`s
/// without `declare_var`/`seal_all_blocks` O(values * blocks) work.
fn analyze_and_precheck(func: &IrFunc, analysis: &mut AnalysisScratch) -> Result<(), AotObjectError> {
    if func.blocks.is_empty() {
        return Err(AotObjectError::EmptyFunction(func.name.clone()));
    }
    ret_type(func.ret).map_err(|_| {
        AotObjectError::UnsupportedOp(format!(
            "return type {:?} for function `{}`",
            func.ret, func.name
        ))
    })?;

    let mut max_block_id = 0u32;
    for block in &func.blocks {
        max_block_id = max_block_id.max(block.id);
    }
    let mut max_val_id = func.value_count().saturating_sub(1);
    for block in &func.blocks {
        for inst in &block.insts {
            if let Some(r) = inst.result {
                max_val_id = max_val_id.max(r.get());
            }
        }
    }
    let use_dense_blocks = (max_block_id as usize) < DENSE_ID_LIMIT;
    let use_dense_vals = (max_val_id as usize) < DENSE_ID_LIMIT;
    analysis.reset(
        max_block_id as usize + 1,
        max_val_id as usize + 1,
        use_dense_blocks,
        use_dense_vals,
    );

    if use_dense_blocks {
        for block in &func.blocks {
            let slot = &mut analysis.dense_block_seen[block.id as usize];
            if *slot {
                return Err(AotObjectError::TypeMismatch(format!(
                    "duplicate block id {} in `{}`",
                    block.id, func.name
                )));
            }
            *slot = true;
        }
    } else {
        for block in &func.blocks {
            if !analysis.sparse_block_ids.insert(block.id) {
                return Err(AotObjectError::TypeMismatch(format!(
                    "duplicate block id {} in `{}`",
                    block.id, func.name
                )));
            }
        }
    }

    let mut saw_ret = false;
    for (b_idx, block) in func.blocks.iter().enumerate() {
        if block.insts.is_empty() {
            return Err(AotObjectError::MissingRet(func.name.clone()));
        }
        let b_idx_u32 = b_idx as u32;
        for (i_idx, inst) in block.insts.iter().enumerate() {
            let is_terminator = matches!(
                inst.op,
                IrOp::Jump(_) | IrOp::BranchIf { .. } | IrOp::Ret(_) | IrOp::RetVoid
            );
            if is_terminator && i_idx + 1 != block.insts.len() {
                return Err(AotObjectError::UnsupportedOp(format!(
                    "instructions after terminator in block {} of `{}`",
                    block.id, func.name
                )));
            }
            if is_terminator && i_idx + 1 == block.insts.len() {
                match inst.op {
                    IrOp::Ret(_) | IrOp::RetVoid => saw_ret = true,
                    IrOp::Jump(target) => {
                        if !analysis.has_block(target) {
                            return Err(AotObjectError::UnsupportedOp(format!(
                                "jump to unknown block {target} in `{}`",
                                func.name
                            )));
                        }
                    }
                    IrOp::BranchIf {
                        then_block,
                        else_block,
                        ..
                    } => {
                        for target in [then_block, else_block] {
                            if !analysis.has_block(target) {
                                return Err(AotObjectError::UnsupportedOp(format!(
                                    "branch to unknown block {target} in `{}`",
                                    func.name
                                )));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let IrOp::Param(p) = inst.op {
                let p = usize::try_from(p).unwrap_or(usize::MAX);
                analysis.max_param = Some(analysis.max_param.map_or(p, |m: usize| m.max(p)));
            }
            if let Some(hook) = hook_for_op(&inst.op) {
                analysis.uses_host = true;
                if !analysis.needed_hooks.contains(&hook) {
                    analysis.needed_hooks.push(hook);
                }
            }
            if let Some(field_hook) = field_hook_for_op(&inst.op) {
                analysis.uses_host = true;
                if !analysis.needed_field_hooks.contains(&field_hook) {
                    analysis.needed_field_hooks.push(field_hook);
                }
            }
            // The throw exit takes a null ctx in ctx-less signatures, so
            // it must not switch the function to a ctx signature.
            if needs_throw_exit(inst) && !analysis.needed_field_hooks.contains(&RT_THROW) {
                analysis.needed_field_hooks.push(RT_THROW);
            }
            if let Some(result) = inst.result {
                if matches!(inst.ty, IrType::Void) {
                    return Err(AotObjectError::UnsupportedOp(format!(
                        "value type {:?} in `{}`",
                        inst.ty, func.name
                    )));
                }
                if let Some(prev) = analysis.get_val_mut(result) {
                    if prev.ty != inst.ty {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "SSA value {} redefined with type {:?} then {:?}",
                            result.get(),
                            prev.ty,
                            inst.ty
                        )));
                    }
                    prev.def_count = prev.def_count.saturating_add(1);
                    prev.needs_var = true;
                } else {
                    let meta = ValueMeta {
                        ty: inst.ty,
                        def_block: b_idx_u32,
                        def_inst: i_idx as u32,
                        def_count: 1,
                        needs_var: false,
                    };
                    if analysis.use_dense_vals {
                        analysis.dense_vals[result.get() as usize] = Some(meta);
                    } else {
                        analysis.sparse_vals.insert(result, meta);
                    }
                    analysis.defined_ids.push(result);
                }
            }
        }
        let last = block.insts.last().expect("non-empty block checked");
        if !matches!(
            last.op,
            IrOp::Jump(_) | IrOp::BranchIf { .. } | IrOp::Ret(_) | IrOp::RetVoid
        ) {
            return Err(AotObjectError::MissingRet(func.name.clone()));
        }
    }
    if !saw_ret {
        return Err(AotObjectError::MissingRet(func.name.clone()));
    }

    // Combined pass: check operand types (matching Lowerer) AND mark any
    // cross-block, loop-carried, or non-forward use as `needs_var = true`.
    let need_result = |inst: &mchyper_ir::IrInst| -> Result<(), AotObjectError> {
        if inst.result.is_none() {
            return Err(AotObjectError::MissingResult);
        }
        Ok(())
    };
    for (b_idx, block) in func.blocks.iter().enumerate() {
        let b_idx_u32 = b_idx as u32;
        for (i_idx, inst) in block.insts.iter().enumerate() {
            let i_idx_u32 = i_idx as u32;
            let mut use_op = |v: IrValue| -> Result<IrType, AotObjectError> {
                let meta = analysis
                    .get_val_mut(v)
                    .ok_or(AotObjectError::UndefinedValue(v))?;
                if meta.def_block != b_idx_u32 || i_idx_u32 <= meta.def_inst {
                    meta.needs_var = true;
                }
                Ok(meta.ty)
            };
            match inst.op {
                IrOp::ConstBool(_) => {
                    need_result(inst)?;
                    if inst.ty != IrType::Bool {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ConstBool declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::ConstI32(_) => {
                    need_result(inst)?;
                    if !matches!(inst.ty, IrType::I32 | IrType::Ref) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ConstI32 declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::ConstI64(_) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ConstI64 declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::Param(_) => {
                    need_result(inst)?;
                    if !matches!(
                        inst.ty,
                        IrType::I32 | IrType::Ref | IrType::Bool | IrType::I64 | IrType::F64
                    ) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Param declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::Add(a, b)
                | IrOp::Sub(a, b)
                | IrOp::Mul(a, b)
                | IrOp::Div(a, b)
                | IrOp::Rem(a, b) => {
                    need_result(inst)?;
                    let (ta, tb) = (use_op(a)?, use_op(b)?);
                    if ta == IrType::F64 || tb == IrType::F64 {
                        if ta != IrType::F64 || tb != IrType::F64 || inst.ty != IrType::F64 {
                            return Err(AotObjectError::TypeMismatch(format!(
                                "float arithmetic operands {ta:?}/{tb:?} result {:?}",
                                inst.ty
                            )));
                        }
                        if matches!(inst.op, IrOp::Rem(..)) {
                            return Err(AotObjectError::UnsupportedOp(
                                "Rem on F64 operands".into(),
                            ));
                        }
                    } else if wider_int_type(ta, tb).is_none() || int_rank(inst.ty).is_none() {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "arithmetic operands {ta:?}/{tb:?} result {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::Eq(a, b)
                | IrOp::Ne(a, b)
                | IrOp::Lt(a, b)
                | IrOp::Le(a, b)
                | IrOp::Gt(a, b)
                | IrOp::Ge(a, b) => {
                    need_result(inst)?;
                    if inst.ty != IrType::Bool {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "comparison result {:?}",
                            inst.ty
                        )));
                    }
                    let (ta, tb) = (use_op(a)?, use_op(b)?);
                    let ok = (ta == IrType::F64 && tb == IrType::F64)
                        || wider_int_type(ta, tb).is_some();
                    if !ok {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "comparison operands {ta:?}/{tb:?}"
                        )));
                    }
                }
                IrOp::Jump(_) => {}
                IrOp::BranchIf { cond, .. } => {
                    let ct = use_op(cond)?;
                    if ct != IrType::Bool {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "BranchIf condition {ct:?}"
                        )));
                    }
                }
                IrOp::Ret(v) => {
                    let ty = use_op(v)?;
                    let ok =
                        ty == func.ret || (int_rank(ty).is_some() && int_rank(func.ret).is_some());
                    if !ok {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Ret operand {ty:?} != declared return {:?}",
                            func.ret
                        )));
                    }
                }
                IrOp::RetVoid => {
                    if func.ret != IrType::Void {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "RetVoid in function returning {:?}",
                            func.ret
                        )));
                    }
                }
                IrOp::ConstNull => {
                    need_result(inst)?;
                    if inst.ty != IrType::Ref {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ConstNull declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::GetField { obj, .. } => {
                    need_result(inst)?;
                    if inst.ty == IrType::Void {
                        return Err(AotObjectError::TypeMismatch("GetField result Void".into()));
                    }
                    let _operand = use_op(obj)?;
                }
                IrOp::PutField { obj, val, .. } => {
                    if inst.ty != IrType::Void || inst.result.is_some() {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "PutField declared {:?} result {:?}",
                            inst.ty, inst.result
                        )));
                    }
                    let _operands = (use_op(obj)?, use_op(val)?);
                }
                IrOp::GetStatic { .. } => {
                    need_result(inst)?;
                    if inst.ty == IrType::Void {
                        return Err(AotObjectError::TypeMismatch("GetStatic result Void".into()));
                    }
                }
                IrOp::PutStatic { val, .. } => {
                    if inst.ty != IrType::Void || inst.result.is_some() {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "PutStatic declared {:?} result {:?}",
                            inst.ty, inst.result
                        )));
                    }
                    let _operand = use_op(val)?;
                }
                IrOp::ConstString { .. } | IrOp::NewObj { .. } => {
                    need_result(inst)?;
                    if inst.ty != IrType::Ref {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "string/new declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::ArrayLen(arr) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ArrayLen declared {:?}",
                            inst.ty
                        )));
                    }
                    let _operand = use_op(arr)?;
                }
                IrOp::ArrayGet { arr, idx } => {
                    need_result(inst)?;
                    if inst.ty == IrType::Void {
                        return Err(AotObjectError::TypeMismatch("ArrayGet result Void".into()));
                    }
                    let _operands = (use_op(arr)?, use_op(idx)?);
                }
                IrOp::ArraySet { arr, idx, val } => {
                    if inst.ty != IrType::Void || inst.result.is_some() {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ArraySet declared {:?} result {:?}",
                            inst.ty, inst.result
                        )));
                    }
                    let _operands = (use_op(arr)?, use_op(idx)?, use_op(val)?);
                }
                IrOp::NewArray { len, .. } => {
                    need_result(inst)?;
                    if inst.ty != IrType::Ref {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "NewArray declared {:?}",
                            inst.ty
                        )));
                    }
                    let _operand = use_op(len)?;
                }
                IrOp::InvokeMethod { arg0, arg1, arg2, .. } => {
                    for v in [arg0, arg1, arg2].into_iter().flatten() {
                        let _operand = use_op(v)?;
                    }
                    if inst.ty != IrType::Void {
                        need_result(inst)?;
                    }
                }
                IrOp::ListNew => {
                    need_result(inst)?;
                    if inst.ty != IrType::Ref {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ListNew declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::ListPush { list, elem } => {
                    let _operands = (use_op(list)?, use_op(elem)?);
                }
                IrOp::ListContains { list, elem } => {
                    need_result(inst)?;
                    if inst.ty != IrType::Bool {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ListContains declared {:?}",
                            inst.ty
                        )));
                    }
                    let _operands = (use_op(list)?, use_op(elem)?);
                }
                IrOp::ListIndexOf { list, elem } => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ListIndexOf declared {:?}",
                            inst.ty
                        )));
                    }
                    let _operands = (use_op(list)?, use_op(elem)?);
                }
                IrOp::ListLen(list) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ListLen declared {:?}",
                            inst.ty
                        )));
                    }
                    let _operand = use_op(list)?;
                }
                IrOp::CallHost { arg0, arg1, .. } => {
                    if let Some(v) = arg0 {
                        let _operand = use_op(v)?;
                    }
                    if let Some(v) = arg1 {
                        let _operand = use_op(v)?;
                    }
                    if inst.ty != IrType::Void {
                        need_result(inst)?;
                    }
                }
                IrOp::ConstF64(_) => {
                    need_result(inst)?;
                    if inst.ty != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "ConstF64 declared {:?}",
                            inst.ty
                        )));
                    }
                }
                IrOp::BitAnd(a, b)
                | IrOp::BitOr(a, b)
                | IrOp::BitXor(a, b)
                | IrOp::Shl(a, b)
                | IrOp::Shr(a, b)
                | IrOp::Ushr(a, b) => {
                    need_result(inst)?;
                    if !matches!(inst.ty, IrType::I32 | IrType::I64) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "bitwise/shift result {:?}",
                            inst.ty
                        )));
                    }
                    let (ta, tb) = (use_op(a)?, use_op(b)?);
                    if !matches!(ta, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool)
                        || !matches!(tb, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool)
                    {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "bitwise/shift operands {ta:?}/{tb:?}"
                        )));
                    }
                }
                IrOp::Neg(a) => {
                    need_result(inst)?;
                    if !matches!(inst.ty, IrType::I32 | IrType::I64) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Neg result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if !matches!(ta, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Neg operand {ta:?}"
                        )));
                    }
                }
                IrOp::FAdd(a, b)
                | IrOp::FSub(a, b)
                | IrOp::FMul(a, b)
                | IrOp::FDiv(a, b) => {
                    need_result(inst)?;
                    if inst.ty != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "float arithmetic result {:?}",
                            inst.ty
                        )));
                    }
                    let (ta, tb) = (use_op(a)?, use_op(b)?);
                    if ta != IrType::F64 || tb != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "float arithmetic operands {ta:?}/{tb:?}"
                        )));
                    }
                }
                IrOp::FNeg(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "FNeg result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if ta != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "FNeg operand {ta:?}"
                        )));
                    }
                }
                IrOp::CastI32ToI64(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI32ToI64 result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if !matches!(ta, IrType::I32 | IrType::Ref | IrType::Bool) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI32ToI64 operand {ta:?}"
                        )));
                    }
                }
                IrOp::CastI64ToI32(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI64ToI32 result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if ta != IrType::I64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI64ToI32 operand {ta:?}"
                        )));
                    }
                }
                IrOp::CastI32ToF64(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI32ToF64 result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if !matches!(ta, IrType::I32 | IrType::Ref | IrType::Bool) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI32ToF64 operand {ta:?}"
                        )));
                    }
                }
                IrOp::CastI64ToF64(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI64ToF64 result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if ta != IrType::I64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastI64ToF64 operand {ta:?}"
                        )));
                    }
                }
                IrOp::CastF64ToI32(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastF64ToI32 result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if ta != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastF64ToI32 operand {ta:?}"
                        )));
                    }
                }
                IrOp::CastF64ToI64(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastF64ToI64 result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if ta != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CastF64ToI64 operand {ta:?}"
                        )));
                    }
                }
                IrOp::TruncByte(a) | IrOp::TruncChar(a) | IrOp::TruncShort(a) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Trunc* result {:?}",
                            inst.ty
                        )));
                    }
                    let ta = use_op(a)?;
                    if !matches!(ta, IrType::I32 | IrType::Ref | IrType::Bool) {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Trunc* operand {ta:?}"
                        )));
                    }
                }
                IrOp::CmpThreeWay(a, b, _) => {
                    need_result(inst)?;
                    if inst.ty != IrType::I32 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CmpThreeWay result {:?}",
                            inst.ty
                        )));
                    }
                    let (ta, tb) = (use_op(a)?, use_op(b)?);
                    let ok = (ta == IrType::F64 && tb == IrType::F64)
                        || wider_int_type(ta, tb).is_some();
                    if !ok {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CmpThreeWay operands {ta:?}/{tb:?}"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn is_oversize(func: &IrFunc, policy: &ColdCompilePolicy) -> bool {
    func.inst_count() > policy.max_insts_per_method || func.blocks.len() > policy.max_blocks_per_method
}

fn sanitize_symbol(idx: usize, raw: &str) -> String {
    let mut sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if sanitized.is_empty() {
        sanitized.push_str("func");
    }
    format!("mchyper_mod_{idx}_{sanitized}")
}

fn hex16(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(16);
    for b in &bytes[..8] {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Whether `bytes` starts with a valid host object magic: ELF
/// (`0x7F 'E' 'L' 'F'`) or COFF (`0x64 0x86` x86-64 / `0x64 0xAA` ARM64).
pub fn is_valid_object_magic(bytes: &[u8]) -> bool {
    if bytes.len() >= 4 && bytes[..4] == [0x7f, b'E', b'L', b'F'] {
        return true;
    }
    bytes.len() >= 2 && bytes[0] == 0x64 && matches!(bytes[1], 0x86 | 0xAA)
}

/// Persistent native object-file compiler. Zero-sized value type like
/// [`crate::cranelift_jit::CraneliftCompiler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AotObjectCompiler;

impl AotObjectCompiler {
    /// Creates a compiler.
    pub const fn new() -> Self {
        Self
    }

    /// Lowers every function in `funcs` — `(name, func, param_count)`
    /// triples, where `param_count` is a lower bound on the `i32`
    /// parameter count (the inferred `Param` maximum wins when larger)
    /// — into ONE real native ELF/COFF `.o` object file. Empty or
    /// invalid functions are skipped cleanly. Errors only when no
    /// function at all could be emitted.
    pub fn compile_batch_to_object(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
    ) -> Result<Vec<u8>, AotObjectError> {
        Ok(self.compile_batch_counted(module_name, funcs)?.0)
    }

    /// Like [`Self::compile_batch_to_object`], plus the emitted count.
    pub fn compile_batch_counted(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
    ) -> Result<(Vec<u8>, usize), AotObjectError> {
        let batch = self.compile_batch_with_emitted(module_name, funcs)?;
        Ok((batch.bytes, batch.symbols.len()))
    }

    /// Like [`Self::compile_batch_counted`], applying `policy` to guard
    /// oversize methods and select Cranelift `opt_level` (`"none"` vs `"speed"`).
    /// Returns `(object_bytes, functions_emitted, methods_guarded_oversize)`.
    pub fn compile_batch_with_policy(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
        policy: &ColdCompilePolicy,
    ) -> Result<(Vec<u8>, usize, usize), AotObjectError> {
        let batch = self.compile_batch_with_emitted_policy(module_name, funcs, policy)?;
        Ok((batch.bytes, batch.symbols.len(), batch.guarded_oversize))
    }

    /// Like [`Self::compile_batch_with_policy`], also returning per-stage
    /// `codegen_ms` / `emit_ms` / `max_method_us` timing telemetry.
    pub fn compile_batch_with_policy_timed(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
        policy: &ColdCompilePolicy,
    ) -> Result<(Vec<u8>, usize, usize, JarTimingBreakdown), AotObjectError> {
        let batch = self.compile_batch_with_emitted_policy(module_name, funcs, policy)?;
        Ok((
            batch.bytes,
            batch.symbols.len(),
            batch.guarded_oversize,
            batch.timing,
        ))
    }

    /// Runs [`optimize_module`] (helper inlining, fixed-point constant
    /// folding, algebraic simplification, and pure DCE) across `funcs`
    /// while preserving function order and exported names
    /// `mchyper_mod_<idx>_<sanitized>`, then compiles via
    /// [`Self::compile_batch_to_object`].
    pub fn compile_batch_optimized_to_object(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
        inline_cfg: &InlineConfig,
    ) -> Result<(Vec<u8>, InlineStats), AotObjectError> {
        optimize_and_compile(funcs, inline_cfg, |opt_refs| {
            self.compile_batch_to_object(module_name, opt_refs)
        })
    }

    /// Policy-aware counterpart to [`Self::compile_batch_optimized_to_object`]:
    /// runs [`optimize_module`] and delegates to [`Self::compile_batch_with_policy`].
    pub fn compile_batch_optimized_with_policy(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
        policy: &ColdCompilePolicy,
        inline_cfg: &InlineConfig,
    ) -> Result<(Vec<u8>, usize, usize, InlineStats), AotObjectError> {
        let ((bytes, emitted, guarded), stats) = optimize_and_compile(funcs, inline_cfg, |opt_refs| {
            self.compile_batch_with_policy(module_name, opt_refs, policy)
        })?;
        Ok((bytes, emitted, guarded, stats))
    }

    /// Like [`Self::compile_batch_counted`], also returning `(batch_idx, symbol_name)`
    /// for every function emitted into the object file.
    fn compile_batch_with_emitted(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
    ) -> Result<EmittedBatch, AotObjectError> {
        let unguarded = ColdCompilePolicy {
            max_insts_per_method: usize::MAX,
            max_blocks_per_method: usize::MAX,
            fast_opt_level: true,
        };
        self.compile_batch_with_emitted_policy(module_name, funcs, &unguarded)
    }

    /// Policy-aware batch compilation: guards oversize methods out before
    /// Cranelift lowering/`regalloc2` and applies `policy.fast_opt_level`.
    fn compile_batch_with_emitted_policy(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
        policy: &ColdCompilePolicy,
    ) -> Result<EmittedBatch, AotObjectError> {
        if funcs.is_empty() {
            return Err(AotObjectError::NoFunctionsEmitted(format!(
                "module `{module_name}` batch is empty"
            )));
        }
        let mut excluded: HashSet<usize> = HashSet::new();
        let mut restarts = 0usize;
        loop {
            match compile_prepared(module_name, funcs, &excluded, policy) {
                Ok(mut batch) => {
                    batch.timing.restarts = restarts;
                    return Ok(batch);
                }
                Err((idx, err)) => {
                    if idx == usize::MAX || !excluded.insert(idx) {
                        return Err(err);
                    }
                    if excluded.len() >= funcs.len() {
                        return Err(err);
                    }
                    restarts += 1;
                }
            }
        }
    }

    /// Lowers scalar-ABI functions — `(name, func, param_types)` triples —
    /// into ONE real native `.o` object file. Each function uses the
    /// uniform scalar ABI `fn(ctx: *mut (), u64 x5) -> u64` matching
    /// [`crate::cranelift_jit::CraneliftCompiler::compile_scalar`].
    pub fn compile_scalar_batch_to_object(
        &self,
        module_name: &str,
        funcs: &[(&str, &IrFunc, &[IrType])],
    ) -> Result<Vec<u8>, AotObjectError> {
        if funcs.is_empty() {
            return Err(AotObjectError::NoFunctionsEmitted(format!(
                "module `{module_name}` batch is empty"
            )));
        }
        let (mut module, pointer_ty) = build_object_module(module_name, true)?;
        let mut analysis = AnalysisScratch::new();
        let mut scratch = CompileScratch::new(&module);
        let mut hook_func_ids: HashMap<u32, FuncId> = HashMap::new();
        let mut field_func_ids: HashMap<&'static str, FuncId> = HashMap::new();
        let mut emitted = Vec::with_capacity(funcs.len());
        for (idx, &(raw_name, func, param_types)) in funcs.iter().enumerate() {
            if param_types.len() > 5 {
                return Err(AotObjectError::UnsupportedOp(format!(
                    "param count {} exceeds supported maximum 5",
                    param_types.len()
                )));
            }
            analyze_and_precheck(func, &mut analysis)?;
            for block in &func.blocks {
                for inst in &block.insts {
                    if let IrOp::Param(p) = inst.op {
                        let p = usize::try_from(p).unwrap_or(usize::MAX);
                        let Some(expected) = param_types.get(p).copied() else {
                            return Err(AotObjectError::UnsupportedOp(format!(
                                "Param({p}) has no scalar signature parameter in `{}`",
                                func.name
                            )));
                        };
                        if inst.ty != expected {
                            return Err(AotObjectError::TypeMismatch(format!(
                                "Param({p}) declared {:?}, scalar signature has {:?}",
                                inst.ty, expected
                            )));
                        }
                    }
                }
            }
            match compile_one_reused(
                &mut module,
                idx,
                raw_name,
                func,
                0,
                Some(param_types),
                &analysis,
                &mut hook_func_ids,
                &mut field_func_ids,
                &mut scratch,
                pointer_ty,
            ) {
                Ok(Some(sym)) => emitted.push(sym),
                Ok(None) => {}
                Err(CompileOneErr::PreDeclare(err)) => {
                    scratch.func_ctx = FunctionBuilderContext::new();
                    module.clear_context(&mut scratch.ctx);
                    return Err(err);
                }
                Err(CompileOneErr::DefineFailed(err)) => {
                    scratch.func_ctx = FunctionBuilderContext::new();
                    module.clear_context(&mut scratch.ctx);
                    return Err(err);
                }
            }
        }
        if emitted.is_empty() {
            return Err(AotObjectError::NoFunctionsEmitted(format!(
                "module `{module_name}` batch is empty"
            )));
        }
        let bytes = module.finish().emit().map_err(module_err)?;
        if !is_valid_object_magic(&bytes) {
            return Err(AotObjectError::InvalidObject(format!(
                "emitted object for module `{module_name}` lacks host magic"
            )));
        }
        Ok(bytes)
    }

    /// Compiles into (or loads from) the content-addressed disk cache;
    /// see [`AotDiskCache::compile_or_load`].
    pub fn compile_or_load(
        &self,
        cache_dir: &Path,
        artifact_sha256: &[u8; 32],
        map_sha256: &[u8; 32],
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
    ) -> Result<(Vec<u8>, AotModuleSummary), AotObjectError> {
        AotDiskCache::compile_or_load(cache_dir, artifact_sha256, map_sha256, module_name, funcs)
    }
}

struct EmittedBatch {
    bytes: Vec<u8>,
    symbols: Vec<(usize, String)>,
    guarded_oversize: usize,
    timing: JarTimingBreakdown,
}

fn optimize_and_compile<T>(
    funcs: &[(&str, &IrFunc, usize)],
    inline_cfg: &InlineConfig,
    compile: impl FnOnce(&[(&str, &IrFunc, usize)]) -> Result<T, AotObjectError>,
) -> Result<(T, InlineStats), AotObjectError> {
    let owned: Vec<IrFunc> = funcs.iter().map(|&(_, func, _)| func.clone()).collect();
    let (opt_funcs, stats) = optimize_module(&owned, inline_cfg);
    let opt_refs: Vec<(&str, &IrFunc, usize)> = funcs
        .iter()
        .zip(opt_funcs.iter())
        .map(|(&(name, _, param_hint), opt_func)| (name, opt_func, param_hint))
        .collect();
    let compiled = compile(&opt_refs)?;
    Ok((compiled, stats))
}

fn build_target_isa(fast_opt_level: bool) -> Result<Arc<dyn TargetIsa>, AotObjectError> {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(module_err)?;
    flag_builder
        .set("opt_level", if fast_opt_level { "none" } else { "speed" })
        .map_err(module_err)?;
    let is_pic = if cfg!(target_arch = "x86_64") {
        "true"
    } else {
        "false"
    };
    flag_builder.set("is_pic", is_pic).map_err(module_err)?;
    let isa_builder = cranelift_native::builder().map_err(module_err)?;
    isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(module_err)
}

fn shared_target_isa(fast_opt_level: bool) -> Result<Arc<dyn TargetIsa>, AotObjectError> {
    static ISA_FAST: OnceLock<Result<Arc<dyn TargetIsa>, String>> = OnceLock::new();
    static ISA_SPEED: OnceLock<Result<Arc<dyn TargetIsa>, String>> = OnceLock::new();
    let slot = if fast_opt_level {
        &ISA_FAST
    } else {
        &ISA_SPEED
    };
    let res = slot.get_or_init(|| build_target_isa(fast_opt_level).map_err(|e| e.to_string()));
    match res {
        Ok(isa) => Ok(Arc::clone(isa)),
        Err(msg) => Err(AotObjectError::Cranelift(msg.clone())),
    }
}

fn build_object_module(
    module_name: &str,
    fast_opt_level: bool,
) -> Result<(ObjectModule, types::Type), AotObjectError> {
    let isa = shared_target_isa(fast_opt_level)?;
    let pointer_ty = isa.pointer_type();
    let builder = ObjectBuilder::new(isa, module_name.to_string(), default_libcall_names())
        .map_err(module_err)?;
    Ok((ObjectModule::new(builder), pointer_ty))
}

struct CompileScratch {
    ctx: Context,
    func_ctx: FunctionBuilderContext,
    sig: Signature,
    ordered_blocks: Vec<Block>,
    dense_blocks: Vec<Option<Block>>,
    sparse_blocks: HashMap<u32, Block>,
    dense_direct_vals: Vec<Option<Value>>,
    sparse_direct_vals: HashMap<IrValue, Value>,
    dense_vars: Vec<Option<Variable>>,
    sparse_vars: HashMap<IrValue, Variable>,
    hook_refs: Vec<(u32, FuncRef)>,
    param_vals: Vec<Value>,
    relocs: Vec<ModuleReloc>,
}

impl CompileScratch {
    fn new(module: &ObjectModule) -> Self {
        Self {
            ctx: module.make_context(),
            func_ctx: FunctionBuilderContext::new(),
            sig: module.make_signature(),
            ordered_blocks: Vec::new(),
            dense_blocks: Vec::new(),
            sparse_blocks: HashMap::new(),
            dense_direct_vals: Vec::new(),
            sparse_direct_vals: HashMap::new(),
            dense_vars: Vec::new(),
            sparse_vars: HashMap::new(),
            hook_refs: Vec::new(),
            param_vals: Vec::new(),
            relocs: Vec::new(),
        }
    }

    fn reset_for_func(&mut self, analysis: &AnalysisScratch, func: &IrFunc) {
        self.sig.params.clear();
        self.sig.returns.clear();
        self.ordered_blocks.clear();
        if analysis.use_dense_blocks {
            let cap = analysis.dense_block_seen.len();
            if self.dense_blocks.len() < cap {
                self.dense_blocks.resize(cap, None);
            }
            for block in &func.blocks {
                self.dense_blocks[block.id as usize] = None;
            }
        }
        self.sparse_blocks.clear();
        if analysis.use_dense_vals {
            let needed = func.value_count() as usize;
            let cap = needed.max(analysis.dense_vals.len());
            if self.dense_direct_vals.len() < cap {
                self.dense_direct_vals.resize(cap, None);
            }
            if self.dense_vars.len() < cap {
                self.dense_vars.resize(cap, None);
            }
            for &v in &analysis.defined_ids {
                let idx = v.get() as usize;
                if idx < self.dense_direct_vals.len() {
                    self.dense_direct_vals[idx] = None;
                }
                if idx < self.dense_vars.len() {
                    self.dense_vars[idx] = None;
                }
            }
        }
        self.sparse_direct_vals.clear();
        self.sparse_vars.clear();
        self.hook_refs.clear();
        self.param_vals.clear();
        self.relocs.clear();
    }
}

fn ensure_hook_declared(
    module: &mut ObjectModule,
    hook_func_ids: &mut HashMap<u32, FuncId>,
    hook: u32,
    pointer_ty: types::Type,
) -> Result<FuncId, AotObjectError> {
    if let Some(&id) = hook_func_ids.get(&hook) {
        return Ok(id);
    }
    let mut hook_sig = module.make_signature();
    hook_sig.params.push(AbiParam::new(pointer_ty));
    hook_sig.params.push(AbiParam::new(types::I32));
    hook_sig.params.push(AbiParam::new(types::I32));
    hook_sig.returns.push(AbiParam::new(types::I32));
    let hook_id = module
        .declare_function(&format!("mchyper_hook_{hook}"), Linkage::Import, &hook_sig)
        .map_err(module_err)?;
    hook_func_ids.insert(hook, hook_id);
    Ok(hook_id)
}

fn ensure_field_declared(
    module: &mut ObjectModule,
    field_func_ids: &mut HashMap<&'static str, FuncId>,
    name: &'static str,
    pointer_ty: types::Type,
) -> Result<FuncId, AotObjectError> {
    if let Some(&id) = field_func_ids.get(name) {
        return Ok(id);
    }
    let mut hook_sig = module.make_signature();
    hook_sig.params.push(AbiParam::new(pointer_ty));
    let (params, ret) = rt_signature(name);
    for param in params {
        hook_sig.params.push(AbiParam::new(param));
    }
    if let Some(ret) = ret {
        hook_sig.returns.push(AbiParam::new(ret));
    }
    let hook_id = module
        .declare_function(name, Linkage::Import, &hook_sig)
        .map_err(module_err)?;
    field_func_ids.insert(name, hook_id);
    Ok(hook_id)
}

/// Compiles `funcs` in one module, skipping `excluded` batch indices.
/// Analysis, precheck, Cranelift lowering, and `Context::compile` all run
/// with reused per-batch scratch buffers BEFORE touching
/// `ObjectModule::declare_function` / `define_function_bytes`, so any
/// verifier/regalloc/encoding failure leaves `module` 100% untainted with
/// zero restarts. On a post-declare `define_function_bytes` failure
/// returns that function's batch index so the caller can exclude it.
fn compile_prepared(
    module_name: &str,
    funcs: &[(&str, &IrFunc, usize)],
    excluded: &HashSet<usize>,
    policy: &ColdCompilePolicy,
) -> Result<EmittedBatch, (usize, AotObjectError)> {
    let codegen_started = Instant::now();
    let (mut module, pointer_ty) =
        build_object_module(module_name, policy.fast_opt_level).map_err(|e| (usize::MAX, e))?;

    let mut analysis = AnalysisScratch::new();
    let mut scratch = CompileScratch::new(&module);
    let mut hook_func_ids: HashMap<u32, FuncId> = HashMap::new();
    let mut field_func_ids: HashMap<&'static str, FuncId> = HashMap::new();
    let mut emitted_syms: Vec<(usize, String)> = Vec::with_capacity(funcs.len());
    let mut guarded_oversize = 0usize;
    let mut first_err: Option<AotObjectError> = None;
    let mut max_method_us = 0u64;

    for (idx, &(raw_name, func, param_hint)) in funcs.iter().enumerate() {
        if excluded.contains(&idx) {
            continue;
        }
        if is_oversize(func, policy) {
            guarded_oversize += 1;
            continue;
        }
        let method_started = Instant::now();
        if let Err(err) = analyze_and_precheck(func, &mut analysis) {
            if first_err.is_none() {
                first_err = Some(err);
            }
            continue;
        }
        match compile_one_reused(
            &mut module,
            idx,
            raw_name,
            func,
            param_hint,
            None,
            &analysis,
            &mut hook_func_ids,
            &mut field_func_ids,
            &mut scratch,
            pointer_ty,
        ) {
            Ok(Some(sym)) => {
                emitted_syms.push((idx, sym));
                let us = u64::try_from(method_started.elapsed().as_micros()).unwrap_or(u64::MAX);
                max_method_us = max_method_us.max(us);
            }
            Ok(None) => {}
            Err(CompileOneErr::PreDeclare(err)) => {
                // Lowering or pre-declare ctx.compile failed cleanly before
                // `declare_function`; module is untainted and restarts stay 0.
                scratch.func_ctx = FunctionBuilderContext::new();
                module.clear_context(&mut scratch.ctx);
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
            Err(CompileOneErr::DefineFailed(err)) => {
                scratch.func_ctx = FunctionBuilderContext::new();
                module.clear_context(&mut scratch.ctx);
                return Err((idx, err));
            }
        }
    }

    if emitted_syms.is_empty() {
        return Err((
            usize::MAX,
            first_err.unwrap_or_else(|| {
                AotObjectError::NoFunctionsEmitted(format!("module `{module_name}` batch is empty"))
            }),
        ));
    }
    let codegen_ms = millis_since(codegen_started);

    let emit_started = Instant::now();
    let bytes = module
        .finish()
        .emit()
        .map_err(|e| (usize::MAX, module_err(e)))?;
    let emit_ms = millis_since(emit_started);
    if !is_valid_object_magic(&bytes) {
        return Err((
            usize::MAX,
            AotObjectError::InvalidObject(format!(
                "emitted object for module `{module_name}` lacks host magic"
            )),
        ));
    }
    Ok(EmittedBatch {
        bytes,
        symbols: emitted_syms,
        guarded_oversize,
        timing: JarTimingBreakdown {
            lift_ms: 0,
            codegen_ms,
            emit_ms,
            max_method_us,
            restarts: 0,
        },
    })
}

enum CompileOneErr {
    PreDeclare(AotObjectError),
    DefineFailed(AotObjectError),
}

#[allow(clippy::too_many_arguments)]
fn compile_one_reused(
    module: &mut ObjectModule,
    idx: usize,
    raw_name: &str,
    func: &IrFunc,
    param_hint: usize,
    scalar_params: Option<&[IrType]>,
    analysis: &AnalysisScratch,
    hook_func_ids: &mut HashMap<u32, FuncId>,
    field_func_ids: &mut HashMap<&'static str, FuncId>,
    scratch: &mut CompileScratch,
    pointer_ty: types::Type,
) -> Result<Option<String>, CompileOneErr> {
    let scalar_abi = scalar_params.is_some();
    let inferred = analysis.max_param.map_or(0, |m| m + 1);
    let param_count = if let Some(params) = scalar_params {
        let n = params.len();
        if inferred > n {
            return Err(CompileOneErr::PreDeclare(AotObjectError::UnsupportedOp(format!(
                "Param used but scalar signature carries {n} params in `{}`",
                func.name
            ))));
        }
        n
    } else {
        param_hint.max(inferred)
    };
    let has_ctx = scalar_abi || analysis.uses_host || analysis.max_param.is_some() || param_hint > 0;

    let symbol = sanitize_symbol(idx, if raw_name.is_empty() { &func.name } else { raw_name });
    scratch.reset_for_func(analysis, func);

    if scalar_abi {
        scratch.sig.params.push(AbiParam::new(pointer_ty));
        for _ in 0..5 {
            scratch.sig.params.push(AbiParam::new(types::I64));
        }
        scratch.sig.returns.push(AbiParam::new(types::I64));
    } else {
        if has_ctx {
            scratch.sig.params.push(AbiParam::new(pointer_ty));
            for _ in 0..param_count {
                scratch.sig.params.push(AbiParam::new(types::I32));
            }
        }
        if let Some(ret_ty) = ret_type(func.ret).map_err(CompileOneErr::PreDeclare)? {
            scratch.sig.returns.push(AbiParam::new(ret_ty));
        }
    }

    scratch.ctx.func.signature.call_conv = scratch.sig.call_conv;
    scratch.ctx.func.signature.params.clear();
    scratch
        .ctx
        .func
        .signature
        .params
        .extend_from_slice(&scratch.sig.params);
    scratch.ctx.func.signature.returns.clear();
    scratch
        .ctx
        .func
        .signature
        .returns
        .extend_from_slice(&scratch.sig.returns);
    scratch.ctx.func.name = UserFuncName::user(0, u32::try_from(idx).unwrap_or(u32::MAX));

    for &hook in &analysis.needed_hooks {
        let module_id = ensure_hook_declared(module, hook_func_ids, hook, pointer_ty)
            .map_err(CompileOneErr::PreDeclare)?;
        let fref = module.declare_func_in_func(module_id, &mut scratch.ctx.func);
        scratch.hook_refs.push((hook, fref));
    }
    let mut field_refs: Vec<(&'static str, FuncRef)> = Vec::new();
    for &name in &analysis.needed_field_hooks {
        let module_id = ensure_field_declared(module, field_func_ids, name, pointer_ty)
            .map_err(CompileOneErr::PreDeclare)?;
        let fref = module.declare_func_in_func(module_id, &mut scratch.ctx.func);
        field_refs.push((name, fref));
    }

    {
        let mut bcx = FunctionBuilder::new(&mut scratch.ctx.func, &mut scratch.func_ctx);
        scratch.ordered_blocks.reserve(func.blocks.len());
        for block in &func.blocks {
            let cb = bcx.create_block();
            if analysis.use_dense_blocks {
                scratch.dense_blocks[block.id as usize] = Some(cb);
            } else {
                scratch.sparse_blocks.insert(block.id, cb);
            }
            scratch.ordered_blocks.push(cb);
        }
        for &val_id in &analysis.defined_ids {
            if let Some(meta) = analysis.get_val(val_id)
                && meta.needs_var
            {
                let cty = cranelift_type(meta.ty).map_err(CompileOneErr::PreDeclare)?;
                let var = bcx.declare_var(cty);
                if analysis.use_dense_vals {
                    scratch.dense_vars[val_id.get() as usize] = Some(var);
                } else {
                    scratch.sparse_vars.insert(val_id, var);
                }
            }
        }
        let entry_block = scratch.ordered_blocks[0];
        let mut ctx_val: Option<Value> = None;
        if has_ctx {
            ctx_val = Some(bcx.append_block_param(entry_block, pointer_ty));
            if scalar_abi {
                for _ in 0..5 {
                    scratch
                        .param_vals
                        .push(bcx.append_block_param(entry_block, types::I64));
                }
            } else {
                for _ in 0..param_count {
                    scratch
                        .param_vals
                        .push(bcx.append_block_param(entry_block, types::I32));
                }
            }
        }

        {
            let mut lowerer = Lowerer {
                bcx: &mut bcx,
                analysis,
                dense_direct_vals: &mut scratch.dense_direct_vals,
                sparse_direct_vals: &mut scratch.sparse_direct_vals,
                dense_vars: &scratch.dense_vars,
                sparse_vars: &scratch.sparse_vars,
                dense_blocks: &scratch.dense_blocks,
                sparse_blocks: &scratch.sparse_blocks,
                hook_refs: &scratch.hook_refs,
                field_refs: &field_refs,
                ctx_val,
                param_vals: &scratch.param_vals,
                func_ret: func.ret,
                scalar_abi,
                param_count,
                pointer_ty,
            };
            for (block, &cblock) in func.blocks.iter().zip(&scratch.ordered_blocks) {
                lowerer.bcx.switch_to_block(cblock);
                for inst in &block.insts {
                    lowerer.lower(inst).map_err(CompileOneErr::PreDeclare)?;
                }
            }
        }
        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    // Compile BEFORE declaring the exported symbol in `module`: any
    // Cranelift verifier, regalloc2, or encoding error returns
    // `PreDeclare` and leaves `module` 100% untainted (zero restarts).
    let mut ctrl_plane = ControlPlane::default();
    scratch
        .ctx
        .compile(module.isa(), &mut ctrl_plane)
        .map(|_| ())
        .map_err(|e| CompileOneErr::PreDeclare(AotObjectError::Cranelift(e.inner.to_string())))?;

    let func_id = module
        .declare_function(&symbol, Linkage::Export, &scratch.sig)
        .map_err(|e| CompileOneErr::PreDeclare(module_err(e)))?;
    scratch.ctx.func.name = UserFuncName::user(0, func_id.as_u32());
    let compiled = scratch.ctx.compiled_code().ok_or_else(|| {
        CompileOneErr::DefineFailed(AotObjectError::Cranelift(
            "missing compiled code after Context::compile".into(),
        ))
    })?;
    let alignment = u64::from(compiled.buffer.min_alignment);
    scratch.relocs.clear();
    for reloc in compiled.buffer.relocs() {
        scratch.relocs.push(ModuleReloc::from_mach_reloc(
            reloc,
            &scratch.ctx.func,
            func_id,
        ));
    }
    module
        .define_function_bytes(func_id, alignment, compiled.buffer.data(), &scratch.relocs)
        .map_err(|e| CompileOneErr::DefineFailed(module_err(e)))?;
    module.clear_context(&mut scratch.ctx);
    Ok(Some(symbol))
}

struct Lowerer<'a, 'b> {
    bcx: &'b mut FunctionBuilder<'a>,
    analysis: &'b AnalysisScratch,
    dense_direct_vals: &'b mut Vec<Option<Value>>,
    sparse_direct_vals: &'b mut HashMap<IrValue, Value>,
    dense_vars: &'b [Option<Variable>],
    sparse_vars: &'b HashMap<IrValue, Variable>,
    dense_blocks: &'b [Option<Block>],
    sparse_blocks: &'b HashMap<u32, Block>,
    hook_refs: &'b [(u32, FuncRef)],
    field_refs: &'b [(&'static str, FuncRef)],
    ctx_val: Option<Value>,
    param_vals: &'b [Value],
    func_ret: IrType,
    scalar_abi: bool,
    param_count: usize,
    pointer_ty: types::Type,
}

impl Lowerer<'_, '_> {
    fn operand(&mut self, v: IrValue) -> Result<(IrType, Value), AotObjectError> {
        let meta = self
            .analysis
            .get_val(v)
            .ok_or(AotObjectError::UndefinedValue(v))?;
        let val = if meta.needs_var {
            let var = if self.analysis.use_dense_vals {
                self.dense_vars.get(v.get() as usize).and_then(|o| *o)
            } else {
                self.sparse_vars.get(&v).copied()
            }
            .ok_or(AotObjectError::UndefinedValue(v))?;
            self.bcx.use_var(var)
        } else if self.analysis.use_dense_vals {
            self.dense_direct_vals
                .get(v.get() as usize)
                .and_then(|o| *o)
                .ok_or(AotObjectError::UndefinedValue(v))?
        } else {
            self.sparse_direct_vals
                .get(&v)
                .copied()
                .ok_or(AotObjectError::UndefinedValue(v))?
        };
        Ok((meta.ty, val))
    }

    fn operand_i32(&mut self, v: IrValue) -> Result<Value, AotObjectError> {
        let (ty, value) = self.operand(v)?;
        Ok(match ty {
            IrType::I32 | IrType::Ref => value,
            IrType::Bool => self.bcx.ins().uextend(types::I32, value),
            IrType::I64 => self.bcx.ins().ireduce(types::I32, value),
            IrType::F64 => self.bcx.ins().fcvt_to_sint(types::I32, value),
            other => {
                return Err(AotObjectError::TypeMismatch(format!(
                    "expected integer operand for host arg, found {other:?}"
                )));
            }
        })
    }

    fn define(&mut self, result: Option<IrValue>, value: Value) -> Result<(), AotObjectError> {
        let result = result.ok_or(AotObjectError::MissingResult)?;
        let meta = self
            .analysis
            .get_val(result)
            .ok_or(AotObjectError::UndefinedValue(result))?;
        if meta.needs_var {
            let var = if self.analysis.use_dense_vals {
                self.dense_vars.get(result.get() as usize).and_then(|o| *o)
            } else {
                self.sparse_vars.get(&result).copied()
            }
            .ok_or(AotObjectError::UndefinedValue(result))?;
            self.bcx.def_var(var, value);
        } else if self.analysis.use_dense_vals {
            self.dense_direct_vals[result.get() as usize] = Some(value);
        } else {
            self.sparse_direct_vals.insert(result, value);
        }
        Ok(())
    }

    fn require_ty(
        &self,
        declared: IrType,
        expected: IrType,
        what: &str,
    ) -> Result<(), AotObjectError> {
        if declared != expected {
            return Err(AotObjectError::TypeMismatch(format!(
                "{what} declared {declared:?}, expected {expected:?}"
            )));
        }
        Ok(())
    }

    fn convert_host_result(&mut self, ty: IrType, raw: Value) -> Value {
        match ty {
            IrType::Bool => self.bool_from_i32(raw),
            IrType::I64 => self.bcx.ins().sextend(types::I64, raw),
            IrType::F64 => self.bcx.ins().f64const(0.0),
            _ => raw,
        }
    }

    fn widen_int(&mut self, ty: IrType, value: Value, target: IrType) -> Value {
        if ty == target || cranelift_type(ty).ok() == cranelift_type(target).ok() {
            return value;
        }
        match (ty, target) {
            (_, IrType::I64) if ty == IrType::Bool => self.bcx.ins().uextend(types::I64, value),
            (_, IrType::I64) => self.bcx.ins().sextend(types::I64, value),
            (_, IrType::I32) => self.bcx.ins().uextend(types::I32, value),
            _ => value,
        }
    }

    fn convert_int_result(&mut self, ty: IrType, value: Value, target: IrType) -> Value {
        let (Ok(from_c), Ok(to_c)) = (cranelift_type(ty), cranelift_type(target)) else {
            return value;
        };
        if from_c == to_c {
            return value;
        }
        if to_c == types::I64 {
            return self.widen_int(ty, value, target);
        }
        if to_c == types::I32 {
            return self.widen_int(ty, value, target);
        }
        self.bcx.ins().ireduce(to_c, value)
    }

    fn bool_from_i32(&mut self, value: Value) -> Value {
        let zero = self.bcx.ins().iconst(types::I32, 0);
        let cond = self.bcx.ins().icmp(IntCC::NotEqual, value, zero);
        let one = self.bcx.ins().iconst(types::I8, 1);
        let zero8 = self.bcx.ins().iconst(types::I8, 0);
        self.bcx.ins().select(cond, one, zero8)
    }

    fn cmp_to_bool(&mut self, cc: IntCC, a: Value, b: Value) -> Value {
        let cond = self.bcx.ins().icmp(cc, a, b);
        let one = self.bcx.ins().iconst(types::I8, 1);
        let zero = self.bcx.ins().iconst(types::I8, 0);
        self.bcx.ins().select(cond, one, zero)
    }

    fn coerce_int_width(
        &mut self,
        from: IrType,
        value: Value,
        target: IrType,
    ) -> Result<Value, AotObjectError> {
        if from == target || cranelift_type(from)? == cranelift_type(target)? {
            return Ok(value);
        }
        let out = match (from, target) {
            (IrType::Bool, IrType::I32) => self.bcx.ins().uextend(types::I32, value),
            (IrType::Bool, IrType::I64) => self.bcx.ins().uextend(types::I64, value),
            (IrType::I32, IrType::I64) | (IrType::Ref, IrType::I64) => {
                self.bcx.ins().sextend(types::I64, value)
            }
            (IrType::I64, IrType::I32) | (IrType::I64, IrType::Ref) => {
                self.bcx.ins().ireduce(types::I32, value)
            }
            (IrType::Bool, IrType::Ref) => self.bcx.ins().uextend(types::I32, value),
            (IrType::I64, IrType::Bool) => self.bcx.ins().ireduce(types::I8, value),
            (IrType::I32, IrType::Bool) | (IrType::Ref, IrType::Bool) => {
                self.bcx.ins().ireduce(types::I8, value)
            }
            (other_from, other_target) => {
                return Err(AotObjectError::TypeMismatch(format!(
                    "cannot coerce {other_from:?} to {other_target:?}"
                )));
            }
        };
        Ok(out)
    }

    fn host_call(
        &mut self,
        hook_id: u32,
        arg0: Value,
        arg1: Value,
    ) -> Result<Value, AotObjectError> {
        let fref = self
            .hook_refs
            .iter()
            .find_map(|&(id, fref)| (id == hook_id).then_some(fref))
            .ok_or_else(|| {
                AotObjectError::UnsupportedOp(format!("host hook {hook_id} not declared"))
            })?;
        let ctx = self.ctx_val.ok_or_else(|| {
            AotObjectError::UnsupportedOp("host call in a function without a ctx signature".into())
        })?;
        let call = self.bcx.ins().call(fref, &[ctx, arg0, arg1]);
        Ok(self.bcx.func.dfg.first_result(call))
    }

    fn operand_bits_i64(&mut self, v: IrValue) -> Result<Value, AotObjectError> {
        let (ty, value) = self.operand(v)?;
        Ok(match ty {
            IrType::I64 => value,
            IrType::F64 => self.bcx.ins().bitcast(types::I64, MemFlagsData::new(), value),
            IrType::Bool => self.bcx.ins().uextend(types::I64, value),
            IrType::I32 | IrType::Ref => self.bcx.ins().sextend(types::I64, value),
            other => {
                return Err(AotObjectError::TypeMismatch(format!(
                    "field value operand type {other:?}"
                )));
            }
        })
    }

    fn field_result(&mut self, ty: IrType, raw: Value) -> Value {
        match ty {
            IrType::I64 => raw,
            IrType::F64 => self.bcx.ins().bitcast(types::F64, MemFlagsData::new(), raw),
            IrType::Bool => {
                let zero = self.bcx.ins().iconst(types::I64, 0);
                let cond = self.bcx.ins().icmp(IntCC::NotEqual, raw, zero);
                let one = self.bcx.ins().iconst(types::I8, 1);
                let zero8 = self.bcx.ins().iconst(types::I8, 0);
                self.bcx.ins().select(cond, one, zero8)
            }
            _ => self.bcx.ins().ireduce(types::I32, raw),
        }
    }

    fn field_call(
        &mut self,
        name: &'static str,
        obj: Value,
        field_cp: u16,
        val_bits: Value,
    ) -> Result<Value, AotObjectError> {
        let fref = self
            .field_refs
            .iter()
            .find_map(|&(n, fref)| (n == name).then_some(fref))
            .ok_or_else(|| {
                AotObjectError::UnsupportedOp(format!("field trampoline {name} not declared"))
            })?;
        let ctx = self.ctx_val.ok_or_else(|| {
            AotObjectError::UnsupportedOp(
                "field access in a function without a ctx signature".into(),
            )
        })?;
        let cp = self.bcx.ins().iconst(types::I32, i64::from(field_cp));
        let call = self.bcx.ins().call(fref, &[ctx, obj, cp, val_bits]);
        Ok(self.bcx.func.dfg.first_result(call))
    }

    fn rt_call(&mut self, name: &'static str, args: &[Value]) -> Result<Value, AotObjectError> {
        let fref = self
            .field_refs
            .iter()
            .find_map(|&(n, fref)| (n == name).then_some(fref))
            .ok_or_else(|| {
                AotObjectError::UnsupportedOp(format!("runtime trampoline {name} not declared"))
            })?;
        let ctx = self.ctx_val.ok_or_else(|| {
            AotObjectError::UnsupportedOp(
                "runtime op in a function without a ctx signature".into(),
            )
        })?;
        let mut full: Vec<Value> = Vec::with_capacity(args.len() + 1);
        full.push(ctx);
        full.extend_from_slice(args);
        let call = self.bcx.ins().call(fref, &full);
        Ok(self.bcx.func.dfg.first_result(call))
    }

    fn rt_const_i32(&mut self, value: i32) -> Value {
        self.bcx.ins().iconst(types::I32, i64::from(value))
    }

    fn rt_const_i64(&mut self, value: i64) -> Value {
        self.bcx.ins().iconst(types::I64, value)
    }

    fn block_of(&self, id: u32) -> Result<Block, AotObjectError> {
        let found = if self.analysis.use_dense_blocks {
            self.dense_blocks.get(id as usize).and_then(|o| *o)
        } else {
            self.sparse_blocks.get(&id).copied()
        };
        found.ok_or_else(|| AotObjectError::UnsupportedOp(format!("unknown block {id}")))
    }

    /// JVMS 6.5 idiv/irem/ldiv/lrem: a zero divisor throws
    /// `ArithmeticException`, and `MIN / -1` overflows to `MIN` with
    /// remainder `0` (no exception). Mirrors the JIT lowering exactly:
    /// zero branches to a cold [`RT_THROW`] exit; a `MIN / -1` divisor
    /// is replaced by `1`, which yields `MIN` and `0` without a trap.
    fn div_rem(
        &mut self,
        is_div: bool,
        ty: IrType,
        a: Value,
        b: Value,
    ) -> Result<Value, AotObjectError> {
        let cty = cranelift_type(ty)?;
        let min = match cty {
            types::I64 => i64::MIN,
            types::I32 => i64::from(i32::MIN),
            other => {
                return Err(AotObjectError::TypeMismatch(format!(
                    "integer div/rem on {other}"
                )));
            }
        };
        let zero = self.bcx.ins().iconst(cty, 0);
        let b_is_zero = self.bcx.ins().icmp(IntCC::Equal, b, zero);
        let throw_block = self.bcx.create_block();
        let cont_block = self.bcx.create_block();
        self.bcx.set_cold_block(throw_block);
        self.bcx.ins().brif(b_is_zero, throw_block, &[], cont_block, &[]);
        self.bcx.switch_to_block(throw_block);
        self.throw_exit(THROW_ARITHMETIC)?;
        self.bcx.switch_to_block(cont_block);
        let one = self.bcx.ins().iconst(cty, 1);
        let minus_one = self.bcx.ins().iconst(cty, -1);
        let min = self.bcx.ins().iconst(cty, min);
        let a_is_min = self.bcx.ins().icmp(IntCC::Equal, a, min);
        let b_is_minus_one = self.bcx.ins().icmp(IntCC::Equal, b, minus_one);
        let b_or_one = self.bcx.ins().select(b_is_minus_one, one, b);
        let safe_b = self.bcx.ins().select(a_is_min, b_or_one, b);
        Ok(if is_div {
            self.bcx.ins().sdiv(a, safe_b)
        } else {
            self.bcx.ins().srem(a, safe_b)
        })
    }

    /// Raises implicit exception `kind` through [`RT_THROW`] and returns
    /// at once (JVMS 2.10 abrupt completion); the caller's
    /// [`crate::cranelift_jit::run_native`] reports the throw.
    fn throw_exit(&mut self, kind: i32) -> Result<(), AotObjectError> {
        let fref = self
            .field_refs
            .iter()
            .find_map(|&(n, fref)| (n == RT_THROW).then_some(fref))
            .ok_or_else(|| {
                AotObjectError::UnsupportedOp(format!("runtime trampoline {RT_THROW} not declared"))
            })?;
        let ctx = match self.ctx_val {
            Some(ctx) => ctx,
            None => self.bcx.ins().iconst(self.pointer_ty, 0),
        };
        let kind = self.bcx.ins().iconst(types::I32, i64::from(kind));
        self.bcx.ins().call(fref, &[ctx, kind]);
        if self.scalar_abi {
            let zero = self.bcx.ins().iconst(types::I64, 0);
            self.bcx.ins().return_(&[zero]);
        } else {
            match ret_type(self.func_ret)? {
                None => {
                    self.bcx.ins().return_(&[]);
                }
                Some(types::F64) => {
                    let zero = self.bcx.ins().f64const(0.0);
                    self.bcx.ins().return_(&[zero]);
                }
                Some(ty) => {
                    let zero = self.bcx.ins().iconst(ty, 0);
                    self.bcx.ins().return_(&[zero]);
                }
            }
        }
        Ok(())
    }

    fn lower(&mut self, inst: &mchyper_ir::IrInst) -> Result<(), AotObjectError> {
        match inst.op {
            IrOp::ConstBool(b) => {
                self.require_ty(inst.ty, IrType::Bool, "ConstBool")?;
                let v = self.bcx.ins().iconst(types::I8, i64::from(b));
                self.define(inst.result, v)?;
            }
            IrOp::ConstI32(x) => {
                if !matches!(inst.ty, IrType::I32 | IrType::Ref) {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "ConstI32 declared {:?}, expected I32 or Ref",
                        inst.ty
                    )));
                }
                let v = self.bcx.ins().iconst(types::I32, i64::from(x));
                self.define(inst.result, v)?;
            }
            IrOp::ConstNull => {
                self.require_ty(inst.ty, IrType::Ref, "ConstNull")?;
                let v = self.bcx.ins().iconst(types::I32, 0);
                self.define(inst.result, v)?;
            }
            IrOp::ConstI64(x) => {
                self.require_ty(inst.ty, IrType::I64, "ConstI64")?;
                let v = self.bcx.ins().iconst(types::I64, x);
                self.define(inst.result, v)?;
            }
            IrOp::ConstF64(bits) => {
                self.require_ty(inst.ty, IrType::F64, "ConstF64")?;
                let raw = self.bcx.ins().iconst(types::I64, bits as i64);
                let v = self.bcx.ins().bitcast(types::F64, MemFlagsData::new(), raw);
                self.define(inst.result, v)?;
            }
            IrOp::Param(idx) => {
                let idx = usize::try_from(idx).unwrap_or(usize::MAX);
                if self.scalar_abi {
                    if idx >= self.param_count {
                        return Err(AotObjectError::UnsupportedOp(format!(
                            "Param({idx}) has no scalar signature parameter"
                        )));
                    }
                    let raw = self.param_vals.get(idx).copied().ok_or_else(|| {
                        AotObjectError::UnsupportedOp(format!(
                            "Param({idx}) has no signature parameter"
                        ))
                    })?;
                    let v = match inst.ty {
                        IrType::I32 | IrType::Ref => self.bcx.ins().ireduce(types::I32, raw),
                        IrType::Bool => self.bcx.ins().ireduce(types::I8, raw),
                        IrType::I64 => raw,
                        IrType::F64 => self.bcx.ins().bitcast(types::F64, MemFlagsData::new(), raw),
                        other => {
                            return Err(AotObjectError::TypeMismatch(format!(
                                "Param declared unsupported scalar type {other:?}"
                            )));
                        }
                    };
                    self.define(inst.result, v)?;
                    return Ok(());
                }
                let value = self.param_vals.get(idx).copied().ok_or_else(|| {
                    AotObjectError::UnsupportedOp(format!(
                        "Param({idx}) has no signature parameter"
                    ))
                })?;
                let v = match inst.ty {
                    IrType::I32 | IrType::Ref => value,
                    IrType::Bool => self.bcx.ins().ireduce(types::I8, value),
                    IrType::I64 => self.bcx.ins().sextend(types::I64, value),
                    other => {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "Param declared {other:?}, expected I32-compatible"
                        )));
                    }
                };
                self.define(inst.result, v)?;
            }
            IrOp::Add(a, b) | IrOp::Sub(a, b) | IrOp::Mul(a, b) => {
                let (ta, av) = self.operand(a)?;
                let (tb, bv) = self.operand(b)?;
                if ta == IrType::F64 || tb == IrType::F64 {
                    if ta != IrType::F64 || tb != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "arithmetic operands {ta:?} and {tb:?}"
                        )));
                    }
                    self.require_ty(inst.ty, IrType::F64, "arithmetic result")?;
                    let v = match inst.op {
                        IrOp::Add(..) => self.bcx.ins().fadd(av, bv),
                        IrOp::Sub(..) => self.bcx.ins().fsub(av, bv),
                        _ => self.bcx.ins().fmul(av, bv),
                    };
                    self.define(inst.result, v)?;
                } else {
                    let Some(compute_ty) = wider_int_type(ta, tb) else {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "arithmetic operands {ta:?} and {tb:?}"
                        )));
                    };
                    if int_rank(inst.ty).is_none() {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "arithmetic result type {:?}",
                            inst.ty
                        )));
                    }
                    let av = self.widen_int(ta, av, compute_ty);
                    let bv = self.widen_int(tb, bv, compute_ty);
                    let raw = match inst.op {
                        IrOp::Add(..) => self.bcx.ins().iadd(av, bv),
                        IrOp::Sub(..) => self.bcx.ins().isub(av, bv),
                        _ => self.bcx.ins().imul(av, bv),
                    };
                    let v = self.convert_int_result(compute_ty, raw, inst.ty);
                    self.define(inst.result, v)?;
                }
            }
            IrOp::Div(a, b) | IrOp::Rem(a, b) => {
                let is_div = matches!(inst.op, IrOp::Div(..));
                let (ta, av) = self.operand(a)?;
                let (tb, bv) = self.operand(b)?;
                if ta == IrType::F64 || tb == IrType::F64 {
                    if ta != IrType::F64 || tb != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "div/rem operands {ta:?} and {tb:?}"
                        )));
                    }
                    self.require_ty(inst.ty, IrType::F64, "div/rem result")?;
                    if !is_div {
                        return Err(AotObjectError::UnsupportedOp("Rem on F64 operands".into()));
                    }
                    let v = self.bcx.ins().fdiv(av, bv);
                    self.define(inst.result, v)?;
                } else {
                    let Some(compute_ty) = wider_int_type(ta, tb) else {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "div/rem operands {ta:?} and {tb:?}"
                        )));
                    };
                    if int_rank(inst.ty).is_none() {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "div/rem result type {:?}",
                            inst.ty
                        )));
                    }
                    let av = self.widen_int(ta, av, compute_ty);
                    let bv = self.widen_int(tb, bv, compute_ty);
                    let raw = self.div_rem(is_div, compute_ty, av, bv)?;
                    let v = self.convert_int_result(compute_ty, raw, inst.ty);
                    self.define(inst.result, v)?;
                }
            }
            IrOp::Eq(a, b)
            | IrOp::Ne(a, b)
            | IrOp::Lt(a, b)
            | IrOp::Le(a, b)
            | IrOp::Gt(a, b)
            | IrOp::Ge(a, b) => {
                self.require_ty(inst.ty, IrType::Bool, "comparison result")?;
                let (ta, mut av) = self.operand(a)?;
                let (tb, mut bv) = self.operand(b)?;
                if ta == IrType::F64 || tb == IrType::F64 {
                    if ta != IrType::F64 || tb != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "comparison operands {ta:?} and {tb:?}"
                        )));
                    }
                } else if let Some(compute_ty) = wider_int_type(ta, tb) {
                    av = self.widen_int(ta, av, compute_ty);
                    bv = self.widen_int(tb, bv, compute_ty);
                } else {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "comparison operands {ta:?} and {tb:?}"
                    )));
                }
                let v = if ta == IrType::F64 {
                    let fcc = match inst.op {
                        IrOp::Eq(..) => FloatCC::Equal,
                        IrOp::Ne(..) => FloatCC::NotEqual,
                        IrOp::Lt(..) => FloatCC::LessThan,
                        IrOp::Le(..) => FloatCC::LessThanOrEqual,
                        IrOp::Gt(..) => FloatCC::GreaterThan,
                        _ => FloatCC::GreaterThanOrEqual,
                    };
                    let cond = self.bcx.ins().fcmp(fcc, av, bv);
                    let one = self.bcx.ins().iconst(types::I8, 1);
                    let zero = self.bcx.ins().iconst(types::I8, 0);
                    self.bcx.ins().select(cond, one, zero)
                } else {
                    let cc = match inst.op {
                        IrOp::Eq(..) => IntCC::Equal,
                        IrOp::Ne(..) => IntCC::NotEqual,
                        IrOp::Lt(..) => IntCC::SignedLessThan,
                        IrOp::Le(..) => IntCC::SignedLessThanOrEqual,
                        IrOp::Gt(..) => IntCC::SignedGreaterThan,
                        _ => IntCC::SignedGreaterThanOrEqual,
                    };
                    self.cmp_to_bool(cc, av, bv)
                };
                self.define(inst.result, v)?;
            }
            IrOp::BitAnd(a, b)
            | IrOp::BitOr(a, b)
            | IrOp::BitXor(a, b)
            | IrOp::Shl(a, b)
            | IrOp::Shr(a, b)
            | IrOp::Ushr(a, b) => {
                if !matches!(inst.ty, IrType::I32 | IrType::I64) {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "bitwise/shift result type {:?}",
                        inst.ty
                    )));
                }
                let (ta, av) = self.operand(a)?;
                let (tb, bv) = self.operand(b)?;
                if !matches!(ta, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool)
                    || !matches!(tb, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool)
                {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "bitwise/shift operands {ta:?} and {tb:?}"
                    )));
                }
                let av = self.coerce_int_width(ta, av, inst.ty)?;
                let v = match inst.op {
                    IrOp::BitAnd(..) | IrOp::BitOr(..) | IrOp::BitXor(..) => {
                        let b_ty = if inst.ty == IrType::I64 {
                            IrType::I64
                        } else {
                            IrType::I32
                        };
                        let bv = self.coerce_int_width(tb, bv, b_ty)?;
                        match inst.op {
                            IrOp::BitAnd(..) => self.bcx.ins().band(av, bv),
                            IrOp::BitOr(..) => self.bcx.ins().bor(av, bv),
                            _ => self.bcx.ins().bxor(av, bv),
                        }
                    }
                    _ => {
                        let bv = self.coerce_int_width(tb, bv, inst.ty)?;
                        let (mask, cl_ty) = if inst.ty == IrType::I64 {
                            (0x3f_i64, types::I64)
                        } else {
                            (0x1f_i64, types::I32)
                        };
                        let mask = self.bcx.ins().iconst(cl_ty, mask);
                        let amt = self.bcx.ins().band(bv, mask);
                        match inst.op {
                            IrOp::Shl(..) => self.bcx.ins().ishl(av, amt),
                            IrOp::Shr(..) => self.bcx.ins().sshr(av, amt),
                            _ => self.bcx.ins().ushr(av, amt),
                        }
                    }
                };
                self.define(inst.result, v)?;
            }
            IrOp::Neg(a) => {
                if !matches!(inst.ty, IrType::I32 | IrType::I64) {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "Neg result type {:?}",
                        inst.ty
                    )));
                }
                let (ta, av) = self.operand(a)?;
                let av = self.coerce_int_width(ta, av, inst.ty)?;
                let v = self.bcx.ins().ineg(av);
                self.define(inst.result, v)?;
            }
            IrOp::FAdd(a, b) | IrOp::FSub(a, b) | IrOp::FMul(a, b) | IrOp::FDiv(a, b) => {
                self.require_ty(inst.ty, IrType::F64, "float arithmetic result")?;
                let (ta, av) = self.operand(a)?;
                let (tb, bv) = self.operand(b)?;
                if ta != IrType::F64 || tb != IrType::F64 {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "float arithmetic operands {ta:?} and {tb:?}"
                    )));
                }
                let v = match inst.op {
                    IrOp::FAdd(..) => self.bcx.ins().fadd(av, bv),
                    IrOp::FSub(..) => self.bcx.ins().fsub(av, bv),
                    IrOp::FMul(..) => self.bcx.ins().fmul(av, bv),
                    _ => self.bcx.ins().fdiv(av, bv),
                };
                self.define(inst.result, v)?;
            }
            IrOp::FNeg(a) => {
                self.require_ty(inst.ty, IrType::F64, "FNeg result")?;
                let (ta, av) = self.operand(a)?;
                if ta != IrType::F64 {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "FNeg operand {ta:?}"
                    )));
                }
                let v = self.bcx.ins().fneg(av);
                self.define(inst.result, v)?;
            }
            IrOp::CastI32ToI64(a) => {
                self.require_ty(inst.ty, IrType::I64, "CastI32ToI64")?;
                let (ta, av) = self.operand(a)?;
                if !matches!(ta, IrType::I32 | IrType::Ref | IrType::Bool) {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CastI32ToI64 operand {ta:?}"
                    )));
                }
                let av = if ta == IrType::Bool {
                    self.bcx.ins().uextend(types::I32, av)
                } else {
                    av
                };
                let v = self.bcx.ins().sextend(types::I64, av);
                self.define(inst.result, v)?;
            }
            IrOp::CastI64ToI32(a) => {
                self.require_ty(inst.ty, IrType::I32, "CastI64ToI32")?;
                let (ta, av) = self.operand(a)?;
                if ta != IrType::I64 {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CastI64ToI32 operand {ta:?}"
                    )));
                }
                let v = self.bcx.ins().ireduce(types::I32, av);
                self.define(inst.result, v)?;
            }
            IrOp::CastI32ToF64(a) => {
                self.require_ty(inst.ty, IrType::F64, "CastI32ToF64")?;
                let (ta, av) = self.operand(a)?;
                let av = if ta == IrType::I32 || ta == IrType::Ref {
                    av
                } else if ta == IrType::Bool {
                    self.bcx.ins().uextend(types::I32, av)
                } else {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CastI32ToF64 operand {ta:?}"
                    )));
                };
                let v = self.bcx.ins().fcvt_from_sint(types::F64, av);
                self.define(inst.result, v)?;
            }
            IrOp::CastI64ToF64(a) => {
                self.require_ty(inst.ty, IrType::F64, "CastI64ToF64")?;
                let (ta, av) = self.operand(a)?;
                if ta != IrType::I64 {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CastI64ToF64 operand {ta:?}"
                    )));
                }
                let v = self.bcx.ins().fcvt_from_sint(types::F64, av);
                self.define(inst.result, v)?;
            }
            IrOp::CastF64ToI32(a) => {
                self.require_ty(inst.ty, IrType::I32, "CastF64ToI32")?;
                let (ta, av) = self.operand(a)?;
                if ta != IrType::F64 {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CastF64ToI32 operand {ta:?}"
                    )));
                }
                let v = self.bcx.ins().fcvt_to_sint_sat(types::I32, av);
                self.define(inst.result, v)?;
            }
            IrOp::CastF64ToI64(a) => {
                self.require_ty(inst.ty, IrType::I64, "CastF64ToI64")?;
                let (ta, av) = self.operand(a)?;
                if ta != IrType::F64 {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CastF64ToI64 operand {ta:?}"
                    )));
                }
                let v = self.bcx.ins().fcvt_to_sint_sat(types::I64, av);
                self.define(inst.result, v)?;
            }
            IrOp::TruncByte(a) | IrOp::TruncChar(a) | IrOp::TruncShort(a) => {
                self.require_ty(inst.ty, IrType::I32, "Trunc*")?;
                let (ta, av) = self.operand(a)?;
                let av = if ta == IrType::I32 || ta == IrType::Ref {
                    av
                } else if ta == IrType::Bool {
                    self.bcx.ins().uextend(types::I32, av)
                } else {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "Trunc* operand {ta:?}"
                    )));
                };
                let v = match inst.op {
                    IrOp::TruncByte(..) => {
                        let narrow = self.bcx.ins().ireduce(types::I8, av);
                        self.bcx.ins().sextend(types::I32, narrow)
                    }
                    IrOp::TruncChar(..) => {
                        let narrow = self.bcx.ins().ireduce(types::I16, av);
                        self.bcx.ins().uextend(types::I32, narrow)
                    }
                    _ => {
                        let narrow = self.bcx.ins().ireduce(types::I16, av);
                        self.bcx.ins().sextend(types::I32, narrow)
                    }
                };
                self.define(inst.result, v)?;
            }
            IrOp::CmpThreeWay(a, b, nan_greater) => {
                self.require_ty(inst.ty, IrType::I32, "CmpThreeWay result")?;
                let (ta, mut av) = self.operand(a)?;
                let (tb, mut bv) = self.operand(b)?;
                let one = self.bcx.ins().iconst(types::I32, 1);
                let minus_one = self.bcx.ins().iconst(types::I32, -1);
                let zero = self.bcx.ins().iconst(types::I32, 0);
                let v = if ta == IrType::F64 || tb == IrType::F64 {
                    if ta != IrType::F64 || tb != IrType::F64 {
                        return Err(AotObjectError::TypeMismatch(format!(
                            "CmpThreeWay operands {ta:?} and {tb:?}"
                        )));
                    }
                    let unord = self.bcx.ins().fcmp(FloatCC::Unordered, av, bv);
                    let lt = self.bcx.ins().fcmp(FloatCC::LessThan, av, bv);
                    let gt = self.bcx.ins().fcmp(FloatCC::GreaterThan, av, bv);
                    let nan_val =
                        self.bcx
                            .ins()
                            .iconst(types::I32, i64::from(if nan_greater { 1 } else { -1 }));
                    let inner = self.bcx.ins().select(gt, one, zero);
                    let ordered = self.bcx.ins().select(lt, minus_one, inner);
                    self.bcx.ins().select(unord, nan_val, ordered)
                } else if let Some(compute_ty) = wider_int_type(ta, tb) {
                    av = self.widen_int(ta, av, compute_ty);
                    bv = self.widen_int(tb, bv, compute_ty);
                    let lt = self.bcx.ins().icmp(IntCC::SignedLessThan, av, bv);
                    let gt = self.bcx.ins().icmp(IntCC::SignedGreaterThan, av, bv);
                    let inner = self.bcx.ins().select(gt, one, zero);
                    self.bcx.ins().select(lt, minus_one, inner)
                } else {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "CmpThreeWay operands {ta:?} and {tb:?}"
                    )));
                };
                self.define(inst.result, v)?;
            }
            IrOp::Jump(target) => {
                let block = self.block_of(target)?;
                self.bcx.ins().jump(block, &[]);
            }
            IrOp::BranchIf {
                cond,
                then_block,
                else_block,
            } => {
                let (ct, cv) = self.operand(cond)?;
                if ct != IrType::Bool {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "BranchIf condition type {ct:?}"
                    )));
                }
                let zero = self.bcx.ins().iconst(types::I8, 0);
                let cond_b1 = self.bcx.ins().icmp(IntCC::NotEqual, cv, zero);
                let then_b = self.block_of(then_block)?;
                let else_b = self.block_of(else_block)?;
                self.bcx.ins().brif(cond_b1, then_b, &[], else_b, &[]);
            }
            IrOp::Ret(v) => {
                let (ty, value) = self.operand(v)?;
                let out = if ty == self.func_ret {
                    value
                } else if int_rank(ty).is_some() && int_rank(self.func_ret).is_some() {
                    if self.func_ret == IrType::Bool {
                        let zero_ty = cranelift_type(ty)?;
                        let zero = self.bcx.ins().iconst(zero_ty, 0);
                        let cond = self.bcx.ins().icmp(IntCC::NotEqual, value, zero);
                        let one = self.bcx.ins().iconst(types::I8, 1);
                        let zero8 = self.bcx.ins().iconst(types::I8, 0);
                        self.bcx.ins().select(cond, one, zero8)
                    } else {
                        self.convert_int_result(ty, value, self.func_ret)
                    }
                } else {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "Ret operand {ty:?} != declared return {:?}",
                        self.func_ret
                    )));
                };
                if self.scalar_abi {
                    let packed = match self.func_ret {
                        IrType::Bool => self.bcx.ins().uextend(types::I64, out),
                        IrType::I32 | IrType::Ref => self.bcx.ins().sextend(types::I64, out),
                        IrType::I64 => out,
                        IrType::F64 => self.bcx.ins().bitcast(types::I64, MemFlagsData::new(), out),
                        IrType::Void => {
                            return Err(AotObjectError::TypeMismatch(
                                "Ret value in Void scalar function".into(),
                            ));
                        }
                    };
                    self.bcx.ins().return_(&[packed]);
                } else {
                    self.bcx.ins().return_(&[out]);
                }
            }
            IrOp::RetVoid => {
                if self.func_ret != IrType::Void {
                    return Err(AotObjectError::TypeMismatch(format!(
                        "RetVoid in function returning {:?}",
                        self.func_ret
                    )));
                }
                if self.scalar_abi {
                    let zero = self.bcx.ins().iconst(types::I64, 0);
                    self.bcx.ins().return_(&[zero]);
                } else {
                    self.bcx.ins().return_(&[]);
                }
            }
            IrOp::GetField { obj, field_cp } => {
                if inst.ty == IrType::Void {
                    return Err(AotObjectError::TypeMismatch("GetField result Void".into()));
                }
                let obj_v = self.operand_i32(obj)?;
                let zero = self.bcx.ins().iconst(types::I64, 0);
                let raw = self.field_call(RT_GET_FIELD, obj_v, field_cp, zero)?;
                let v = self.field_result(inst.ty, raw);
                self.define(inst.result, v)?;
            }
            IrOp::PutField { obj, val, field_cp } => {
                self.require_ty(inst.ty, IrType::Void, "PutField")?;
                let obj_v = self.operand_i32(obj)?;
                let bits = self.operand_bits_i64(val)?;
                let _raw = self.field_call(RT_PUT_FIELD, obj_v, field_cp, bits)?;
            }
            IrOp::GetStatic { field_cp } => {
                if inst.ty == IrType::Void {
                    return Err(AotObjectError::TypeMismatch("GetStatic result Void".into()));
                }
                let zero32 = self.bcx.ins().iconst(types::I32, 0);
                let zero = self.bcx.ins().iconst(types::I64, 0);
                let raw = self.field_call(RT_GET_STATIC, zero32, field_cp, zero)?;
                let v = self.field_result(inst.ty, raw);
                self.define(inst.result, v)?;
            }
            IrOp::PutStatic { val, field_cp } => {
                self.require_ty(inst.ty, IrType::Void, "PutStatic")?;
                let zero32 = self.bcx.ins().iconst(types::I32, 0);
                let bits = self.operand_bits_i64(val)?;
                let _raw = self.field_call(RT_PUT_STATIC, zero32, field_cp, bits)?;
            }
            IrOp::ConstString { cp_idx } => {
                self.require_ty(inst.ty, IrType::Ref, "ConstString")?;
                let cp = self.rt_const_i32(i32::from(cp_idx));
                let raw = self.rt_call(RT_CONST_STRING, &[cp])?;
                let v = self.field_result(inst.ty, raw);
                self.define(inst.result, v)?;
            }
            IrOp::NewObj { class_cp } => {
                self.require_ty(inst.ty, IrType::Ref, "NewObj")?;
                let cp = self.rt_const_i32(i32::from(class_cp));
                let raw = self.rt_call(RT_NEW_OBJ, &[cp])?;
                let v = self.field_result(inst.ty, raw);
                self.define(inst.result, v)?;
            }
            IrOp::ArrayLen(arr) => {
                self.require_ty(inst.ty, IrType::I32, "ArrayLen")?;
                let arr_v = self.operand_i32(arr)?;
                let v = self.rt_call(RT_ARRAY_LEN, &[arr_v])?;
                self.define(inst.result, v)?;
            }
            IrOp::ArrayGet { arr, idx } => {
                if inst.ty == IrType::Void {
                    return Err(AotObjectError::TypeMismatch("ArrayGet result Void".into()));
                }
                let arr_v = self.operand_i32(arr)?;
                let idx_v = self.operand_i32(idx)?;
                let tag = self.rt_const_i32(ir_type_tag(inst.ty));
                let raw = self.rt_call(RT_ARRAY_GET, &[arr_v, idx_v, tag])?;
                let v = self.field_result(inst.ty, raw);
                self.define(inst.result, v)?;
            }
            IrOp::ArraySet { arr, idx, val } => {
                self.require_ty(inst.ty, IrType::Void, "ArraySet")?;
                let arr_v = self.operand_i32(arr)?;
                let idx_v = self.operand_i32(idx)?;
                let bits = self.operand_bits_i64(val)?;
                let (vty, _) = self.operand(val)?;
                let tag = self.rt_const_i32(ir_type_tag(vty));
                let _raw = self.rt_call(RT_ARRAY_SET, &[arr_v, idx_v, bits, tag])?;
            }
            IrOp::NewArray { elem_kind, len } => {
                self.require_ty(inst.ty, IrType::Ref, "NewArray")?;
                let kind_v = self.rt_const_i32(i32::from(elem_kind));
                let len_v = self.operand_i32(len)?;
                let raw = self.rt_call(RT_NEW_ARRAY, &[kind_v, len_v])?;
                let v = self.field_result(inst.ty, raw);
                self.define(inst.result, v)?;
            }
            IrOp::InvokeMethod { kind, method_cp, arg0, arg1, arg2 } => {
                let kind_v = self.rt_const_i32(i32::from(kind));
                let cp_v = self.rt_const_i32(i32::from(method_cp));
                let mut argc: i32 = 0;
                let mut bits: Vec<Value> = Vec::with_capacity(3);
                for arg in [arg0, arg1, arg2] {
                    match arg {
                        Some(v) => {
                            argc += 1;
                            bits.push(self.operand_bits_i64(v)?);
                        }
                        None => bits.push(self.rt_const_i64(0)),
                    }
                }
                let argc_v = self.rt_const_i32(argc);
                let raw =
                    self.rt_call(RT_INVOKE_METHOD, &[kind_v, cp_v, argc_v, bits[0], bits[1], bits[2]])?;
                if inst.ty != IrType::Void {
                    let v = self.field_result(inst.ty, raw);
                    self.define(inst.result, v)?;
                }
            }
            IrOp::ListNew => {
                self.require_ty(inst.ty, IrType::Ref, "ListNew")?;
                let zero = self.bcx.ins().iconst(types::I32, 0);
                let v = self.host_call(HOOK_LIST_NEW, zero, zero)?;
                self.define(inst.result, v)?;
            }
            IrOp::ListPush { list, elem } => {
                let list_v = self.operand_i32(list)?;
                let elem_v = self.operand_i32(elem)?;
                let raw = self.host_call(HOOK_LIST_PUSH, list_v, elem_v)?;
                if let Some(result) = inst.result {
                    let v = self.convert_host_result(inst.ty, raw);
                    self.define(Some(result), v)?;
                }
            }
            IrOp::ListContains { list, elem } => {
                self.require_ty(inst.ty, IrType::Bool, "ListContains")?;
                let list_v = self.operand_i32(list)?;
                let elem_v = self.operand_i32(elem)?;
                let raw = self.host_call(HOOK_LIST_CONTAINS, list_v, elem_v)?;
                let v = self.bool_from_i32(raw);
                self.define(inst.result, v)?;
            }
            IrOp::ListIndexOf { list, elem } => {
                self.require_ty(inst.ty, IrType::I32, "ListIndexOf")?;
                let list_v = self.operand_i32(list)?;
                let elem_v = self.operand_i32(elem)?;
                let v = self.host_call(HOOK_LIST_INDEX_OF, list_v, elem_v)?;
                self.define(inst.result, v)?;
            }
            IrOp::ListLen(list) => {
                self.require_ty(inst.ty, IrType::I32, "ListLen")?;
                let list_v = self.operand_i32(list)?;
                let zero = self.bcx.ins().iconst(types::I32, 0);
                let v = self.host_call(HOOK_LIST_LEN, list_v, zero)?;
                self.define(inst.result, v)?;
            }
            IrOp::CallHost {
                hook_id,
                arg0,
                arg1,
            } => {
                let zero = self.bcx.ins().iconst(types::I32, 0);
                let a0 = match arg0 {
                    Some(v) => self.operand_i32(v)?,
                    None => zero,
                };
                let a1 = match arg1 {
                    Some(v) => self.operand_i32(v)?,
                    None => zero,
                };
                let raw = self.host_call(hook_id, a0, a1)?;
                match inst.ty {
                    IrType::Void => {}
                    _ => {
                        let v = self.convert_host_result(inst.ty, raw);
                        self.define(inst.result, v)?;
                    }
                }
            }
        }
        Ok(())
    }
}

mod cache;
use cache::millis_since;
#[cfg(test)]
use cache::{MANIFEST_HEADER_LEN, largest_jar_first_order};
pub use cache::{
    AotDiskCache, AotSymbolEntry, AotSymbolManifest, ColdCompilePolicy, JarAotReceipt,
    PackAotRequest, PackAotSummary, compile_or_load, compile_pack_jars_parallel,
    compile_pack_jars_parallel_with_policy, compile_pack_with_manifest,
    compile_pack_with_manifest_policy, compile_pack_with_manifest_policy_timed,
};

#[cfg(test)]
mod manifest_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_manifest_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "mchyper-aot-manifest-unit-{tag}-{}-{nanos}.mchaot",
            std::process::id()
        ))
    }

    #[test]
    fn manifest_binary_roundtrip_and_fail_closed_corruption() {
        let path = temp_manifest_path("roundtrip");
        let entries = vec![
            AotSymbolEntry {
                jar_name: "a.jar".into(),
                class_name: "pkg/Alpha".into(),
                method_name: "tick".into(),
                symbol_name: "mchyper_mod_0_pkg_Alpha_tick".into(),
                shape_hash: [1, 2, 3, 4, 5, 6, 7, 8],
                object_file: "abcd-1234.o".into(),
            },
            AotSymbolEntry {
                jar_name: "b.jar".into(),
                class_name: "pkg/Beta".into(),
                method_name: "calc".into(),
                symbol_name: "mchyper_mod_0_pkg_Beta_calc".into(),
                shape_hash: [9, 8, 7, 6, 5, 4, 3, 2],
                object_file: "ef01-1234.o".into(),
            },
        ];
        let manifest = AotSymbolManifest::from_entries(entries);
        assert_eq!(manifest.len(), 2);
        assert!(!manifest.is_empty());
        assert_eq!(manifest.jars_indexed(), 2);
        assert_eq!(
            manifest.lookup("pkg/Alpha", "tick").map(|e| e.symbol_name.as_str()),
            Some("mchyper_mod_0_pkg_Alpha_tick")
        );
        assert_eq!(
            manifest.lookup("pkg.Beta", "calc").map(|e| e.jar_name.as_str()),
            Some("b.jar")
        );
        assert!(manifest.lookup("pkg/Missing", "tick").is_none());

        manifest.save_to_file(&path).expect("save manifest");
        let loaded = AotSymbolManifest::load_from_file(&path).expect("load manifest");
        assert_eq!(loaded, manifest);

        // Truncated bytes fail closed.
        let raw = std::fs::read(&path).expect("read raw manifest");
        std::fs::write(&path, &raw[..16]).expect("write truncated");
        assert!(AotSymbolManifest::load_from_file(&path).is_err());

        // Flipped payload byte fails checksum cleanly.
        let mut flipped = raw.clone();
        flipped[MANIFEST_HEADER_LEN + 2] ^= 0xff;
        std::fs::write(&path, &flipped).expect("write flipped");
        assert!(AotSymbolManifest::load_from_file(&path).is_err());

        // Forged huge entry_count fails bounds validation cleanly.
        let mut forged = raw;
        forged[48..52].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&path, &forged).expect("write forged");
        assert!(AotSymbolManifest::load_from_file(&path).is_err());

        let _cleanup = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod fast_cold_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn largest_jar_first_orders_by_size_desc_then_filename_asc() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "mchyper-ljf-unit-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let specs = [
            ("a_small.jar", 16usize),
            ("b_tie.jar", 1024usize),
            ("c_tie.jar", 1024usize),
            ("d_giant.jar", 8192usize),
        ];
        let mut paths: Vec<PathBuf> = Vec::new();
        for (name, len) in specs {
            let p = dir.join(name);
            std::fs::write(&p, vec![0x50u8; len]).expect("write stub file");
            paths.push(p);
        }
        let refs: Vec<&PathBuf> = paths.iter().collect();
        let order = largest_jar_first_order(&refs);
        let ordered_names: Vec<&str> = order
            .iter()
            .map(|&idx| refs[idx].file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            ordered_names,
            ["d_giant.jar", "b_tie.jar", "c_tie.jar", "a_small.jar"]
        );

        let _cleanup = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn block_local_ssa_skips_variable_and_cross_block_uses_variable() {
        use mchyper_ir::{IrInst, ShapeHash};

        let mut func = IrFunc::new("ssa_locality", IrType::I32, ShapeHash::new([4; 8]));
        let b0 = func.add_block();
        let b1 = func.add_block();
        let b2 = func.add_block();

        let local_a = func.alloc_value();
        let local_b = func.alloc_value();
        let local_sum = func.alloc_value();
        let cross_acc = func.alloc_value();
        let one = func.alloc_value();
        let cond = func.alloc_value();

        // b0: local_a, local_b, local_sum strictly block-local; cross_acc & one used across blocks
        assert!(func.push_inst(b0, IrInst::new(Some(local_a), IrType::I32, IrOp::ConstI32(10))));
        assert!(func.push_inst(b0, IrInst::new(Some(local_b), IrType::I32, IrOp::ConstI32(20))));
        assert!(func.push_inst(
            b0,
            IrInst::new(Some(local_sum), IrType::I32, IrOp::Add(local_a, local_b))
        ));
        assert!(func.push_inst(
            b0,
            IrInst::new(Some(cross_acc), IrType::I32, IrOp::Add(local_sum, local_a))
        ));
        assert!(func.push_inst(b0, IrInst::new(Some(one), IrType::I32, IrOp::ConstI32(1))));
        assert!(func.push_inst(b0, IrInst::new(None, IrType::Void, IrOp::Jump(b1))));

        // b1: updates cross_acc (def_count > 1 and cross-block), self-loop or exit
        assert!(func.push_inst(
            b1,
            IrInst::new(Some(cross_acc), IrType::I32, IrOp::Add(cross_acc, one))
        ));
        assert!(func.push_inst(b1, IrInst::new(Some(cond), IrType::Bool, IrOp::Lt(cross_acc, one))));
        assert!(func.push_inst(
            b1,
            IrInst::new(
                None,
                IrType::Void,
                IrOp::BranchIf {
                    cond,
                    then_block: b1,
                    else_block: b2,
                },
            )
        ));

        // b2: returns cross_acc
        assert!(func.push_inst(b2, IrInst::new(None, IrType::Void, IrOp::Ret(cross_acc))));

        let mut scratch = AnalysisScratch::new();
        analyze_and_precheck(&func, &mut scratch).expect("analyze_and_precheck succeeds");
        assert!(!scratch.get_val(local_a).unwrap().needs_var);
        assert!(!scratch.get_val(local_b).unwrap().needs_var);
        assert!(!scratch.get_val(local_sum).unwrap().needs_var);
        assert!(!scratch.get_val(cond).unwrap().needs_var);
        assert!(scratch.get_val(cross_acc).unwrap().needs_var);
        assert!(scratch.get_val(one).unwrap().needs_var);

        let bytes = AotObjectCompiler::new()
            .compile_batch_to_object("ssa_locality_test", &[("ssa_locality", &func, 0)])
            .expect("compile_batch_to_object succeeds");
        assert!(is_valid_object_magic(&bytes));
    }
}
