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
    RT_INVOKE_METHOD, RT_NEW_ARRAY, RT_NEW_OBJ, RT_PUT_FIELD, RT_PUT_STATIC, ir_type_tag,
    rt_signature,
};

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

    fn div_rem(&mut self, is_div: bool, ty: IrType, a: Value, b: Value) -> Value {
        let (zero, one, minus_one, min) = match ty {
            IrType::I32 => (
                self.bcx.ins().iconst(types::I32, 0),
                self.bcx.ins().iconst(types::I32, 1),
                self.bcx.ins().iconst(types::I32, -1),
                self.bcx.ins().iconst(types::I32, i64::from(i32::MIN)),
            ),
            _ => (
                self.bcx.ins().iconst(types::I64, 0),
                self.bcx.ins().iconst(types::I64, 1),
                self.bcx.ins().iconst(types::I64, -1),
                self.bcx.ins().iconst(types::I64, i64::MIN),
            ),
        };
        let b_is_zero = self.bcx.ins().icmp(IntCC::Equal, b, zero);
        let safe_b = self.bcx.ins().select(b_is_zero, one, b);
        let raw = if is_div {
            self.bcx.ins().sdiv(a, safe_b)
        } else {
            self.bcx.ins().srem(a, safe_b)
        };
        let a_is_min = self.bcx.ins().icmp(IntCC::Equal, a, min);
        let b_is_minus_one = self.bcx.ins().icmp(IntCC::Equal, b, minus_one);
        let overflow_value = if is_div { min } else { zero };
        let on_overflow = self.bcx.ins().select(b_is_minus_one, overflow_value, raw);
        let guarded = self.bcx.ins().select(a_is_min, on_overflow, raw);
        self.bcx.ins().select(b_is_zero, zero, guarded)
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
                    let raw = self.div_rem(is_div, compute_ty, av, bv);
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

/// Content-addressed disk cache for native object files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AotDiskCache;

impl AotDiskCache {
    /// Creates a cache handle (stateless; the directory is per-call).
    pub const fn new() -> Self {
        Self
    }

    /// Deterministic path `<hex16>-<map16>.o` inside `cache_dir`:
    /// the first 8 bytes of each SHA-256, hex-encoded.
    pub fn cache_path(
        cache_dir: &Path,
        artifact_sha256: &[u8; 32],
        map_sha256: &[u8; 32],
    ) -> PathBuf {
        cache_dir.join(format!(
            "{}-{}.o",
            hex16(artifact_sha256),
            hex16(map_sha256)
        ))
    }

    /// Loads the cached `.o` for `(artifact_sha256, map_sha256)` when a
    /// valid-magic file already exists on disk (instant, zero
    /// recompilation); otherwise compiles via
    /// [`AotObjectCompiler::compile_batch_counted`], stores the object
    /// atomically (temp file + rename), and returns it.
    pub fn compile_or_load(
        cache_dir: &Path,
        artifact_sha256: &[u8; 32],
        map_sha256: &[u8; 32],
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
    ) -> Result<(Vec<u8>, AotModuleSummary), AotObjectError> {
        let started = Instant::now();
        let path = Self::cache_path(cache_dir, artifact_sha256, map_sha256);
        let artifact_key = path.file_stem().map_or_else(
            || format!("{}-{}", hex16(artifact_sha256), hex16(map_sha256)),
            |s| s.to_string_lossy().into_owned(),
        );

        if let Ok(bytes) = std::fs::read(&path)
            && is_valid_object_magic(&bytes)
        {
            // Instant hit: no re-analysis. The emitted count comes from
            // the sidecar written beside the `.o` at compile time; a
            // hand-placed cache file without one falls back to the
            // batch size the caller handed in.
            let meta_path = path.with_extension("meta");
            let emitted = std::fs::read_to_string(&meta_path)
                .ok()
                .and_then(|text| text.trim().parse::<usize>().ok())
                .unwrap_or(funcs.len());
            return Ok((
                bytes.clone(),
                AotModuleSummary {
                    artifact_key,
                    functions_emitted: emitted,
                    object_bytes: bytes.len(),
                    cache_hit: true,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                },
            ));
        }

        let compiler = AotObjectCompiler::new();
        let (bytes, emitted) = compiler.compile_batch_counted(module_name, funcs)?;
        if !is_valid_object_magic(&bytes) {
            return Err(AotObjectError::InvalidObject(format!(
                "compiled object for module `{module_name}` lacks host magic"
            )));
        }
        std::fs::create_dir_all(cache_dir)?;
        write_atomically(&path, &bytes)?;
        // Best-effort sidecar so a later hit reports the true emitted
        // count without recompiling or re-analysing anything.
        let meta_path = path.with_extension("meta");
        let _meta_result = write_atomically(&meta_path, format!("{emitted}\n").as_bytes());
        Ok((
            bytes.clone(),
            AotModuleSummary {
                artifact_key,
                functions_emitted: emitted,
                object_bytes: bytes.len(),
                cache_hit: false,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            },
        ))
    }
}

/// Free-function form of [`AotDiskCache::compile_or_load`].
pub fn compile_or_load(
    cache_dir: &Path,
    artifact_sha256: &[u8; 32],
    map_sha256: &[u8; 32],
    module_name: &str,
    funcs: &[(&str, &IrFunc, usize)],
) -> Result<(Vec<u8>, AotModuleSummary), AotObjectError> {
    AotDiskCache::compile_or_load(cache_dir, artifact_sha256, map_sha256, module_name, funcs)
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), AotObjectError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}-{}",
        path.file_name().map_or_else(
            || "object".to_string(),
            |s| s.to_string_lossy().into_owned()
        ),
        std::process::id(),
        n
    );
    let tmp = path
        .parent()
        .map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // e.g. Windows refuses to rename over an existing (invalid)
            // target: remove it and retry once.
            let _cleanup = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _cleanup = std::fs::remove_file(&tmp);
                    Err(AotObjectError::Io(e))
                }
            }
        }
    }
}

// ------------------------------------------------- parallel pack AOT

/// Policy governing cold pack AOT compilation: giant-method budget
/// guards and Cranelift optimization tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColdCompilePolicy {
    /// Maximum IR instructions allowed per method before guarding out
    /// of Cranelift `regalloc2` lowering.
    pub max_insts_per_method: usize,
    /// Maximum basic blocks allowed per method before guarding out.
    pub max_blocks_per_method: usize,
    /// Use Cranelift `opt_level = "none"` for fast bulk cold compiles;
    /// when `false`, uses `opt_level = "speed"`.
    pub fast_opt_level: bool,
}

impl Default for ColdCompilePolicy {
    fn default() -> Self {
        Self {
            max_insts_per_method: 2_500,
            max_blocks_per_method: 256,
            fast_opt_level: true,
        }
    }
}

/// Request for [`compile_pack_jars_parallel`]: compile a whole pack of
/// mod jars to native `.o` files, in parallel, through the disk cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackAotRequest {
    /// Jar paths to compile (processed in deterministic filename order).
    pub jar_paths: Vec<PathBuf>,
    /// Directory holding the content-addressed `.o` cache.
    pub cache_dir: PathBuf,
    /// Server Map hash gating the cache, like [`AotDiskCache`].
    pub map_hash: [u8; 32],
    /// Class names/suffixes suppressed by MC Hyper Trumps. Matching
    /// classes are skipped before lifting/codegen, so suppressed
    /// external performance patches never reach native code, and the
    /// set is folded into the cache key so changing it invalidates.
    pub suppressed_classes: BTreeSet<String>,
    /// Worker threads; `0` means auto (`available_parallelism`).
    pub threads: usize,
}

impl PackAotRequest {
    /// Creates a request from its parts.
    pub fn new(
        jar_paths: Vec<PathBuf>,
        cache_dir: PathBuf,
        map_hash: [u8; 32],
        suppressed_classes: BTreeSet<String>,
        threads: usize,
    ) -> Self {
        Self {
            jar_paths,
            cache_dir,
            map_hash,
            suppressed_classes,
            threads,
        }
    }
}

/// Per-jar receipt inside a [`PackAotSummary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarAotReceipt {
    /// Jar file name (the sort key for `per_jar`).
    pub jar_name: String,
    /// Full jar path as requested.
    pub jar_path: PathBuf,
    /// True when the `.o` was loaded straight from the disk cache.
    pub cache_hit: bool,
    /// Methods actually emitted into the `.o` (from the cache sidecar
    /// on a hit, so warm runs report the true count uncompiled).
    pub methods_compiled: usize,
    /// Methods skipped by the oversize budget guard for this jar.
    pub methods_guarded_oversize: usize,
    /// Classes skipped by the suppression filter for this jar.
    pub classes_suppressed: usize,
    /// Emitted `.o` size in bytes.
    pub object_bytes: usize,
    /// Cache path of the `.o` file.
    pub object_path: PathBuf,
    /// Wall-clock milliseconds spent on this jar.
    pub elapsed_ms: u64,
}

/// Summary of one [`compile_pack_jars_parallel`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackAotSummary {
    /// Jars in the request (all of them are processed).
    pub jars_processed: usize,
    /// Jars compiled cold (cache miss) in this run.
    pub jars_compiled_cold: usize,
    /// Jars served from the warm disk cache in this run.
    pub jars_cache_hit: usize,
    /// Sum of emitted methods across all jars.
    pub methods_compiled: usize,
    /// Sum of oversize methods guarded out across all jars.
    pub methods_guarded_oversize: usize,
    /// Sum of classes skipped by the suppression filter.
    pub classes_suppressed: usize,
    /// Sum of `.o` sizes across all jars, in bytes.
    pub total_object_bytes: usize,
    /// Wall-clock milliseconds for the whole pack run.
    pub elapsed_ms: u64,
    /// One receipt per jar, sorted deterministically by jar filename.
    pub per_jar: Vec<JarAotReceipt>,
}

fn millis_since(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Hash of the suppression set (length-prefixed, BTreeSet order), so
/// any change to the rules produces a different cache key.
fn suppressed_hash(suppressed: &BTreeSet<String>) -> [u8; 32] {
    let mut buf = Vec::new();
    for name in suppressed {
        let len = u64::try_from(name.len()).unwrap_or(u64::MAX);
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
    }
    sha256(&buf)
}

fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x
}

/// Fast content hash over every jar byte, expanded to the 32-byte
/// cache-key shape [`AotDiskCache::cache_path`] expects. Non-
/// cryptographic by design: warm runs must stay in milliseconds even
/// in debug builds, where SHA-256 over a whole pack costs ~50x more
/// than reading the jars. Both lanes fold every 8-byte word (in
/// order, with avalanching) plus the tail and total length, so any
/// changed byte produces a different key with overwhelming
/// probability; the Server Map and suppression hashes are still
/// SHA-256 below.
fn content_hash(bytes: &[u8]) -> [u8; 32] {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let mut lane_a = 0x9e37_79b9_7f4a_7c15u64 ^ len;
    let mut lane_b = 0xc2b2_ae3d_27d4_eb4fu64 ^ len.rotate_left(32);
    let (chunks, tail) = bytes.as_chunks::<8>();
    for word in chunks {
        let v = u64::from_le_bytes(*word);
        lane_a = mix64(lane_a ^ v).rotate_left(27) ^ v.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        lane_b = mix64(lane_b.wrapping_add(v.rotate_left(31)))
            .wrapping_mul(0xbf58_476d_1ce4_e5b9);
    }
    let mut tail_word = 0u64;
    for (i, byte) in tail.iter().enumerate() {
        tail_word |= u64::from(*byte) << (8 * i);
    }
    lane_a = mix64(lane_a ^ tail_word);
    lane_b = mix64(lane_b.wrapping_add(tail_word.rotate_left(17)));
    let mut out = [0u8; 32];
    let mut state = lane_a ^ lane_b.rotate_left(32);
    for i in 0..4 {
        state = mix64(state ^ 0x9e37_79b9_7f4a_7c15);
        out[i * 8..i * 8 + 8].copy_from_slice(&state.to_le_bytes());
    }
    out
}

fn combined_map_hash_with_policy(
    map_hash: &[u8; 32],
    suppressed: &BTreeSet<String>,
    policy: &ColdCompilePolicy,
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(64 + 17);
    buf.extend_from_slice(map_hash);
    buf.extend_from_slice(&suppressed_hash(suppressed));
    buf.extend_from_slice(
        &u64::try_from(policy.max_insts_per_method)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    buf.extend_from_slice(
        &u64::try_from(policy.max_blocks_per_method)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    buf.push(u8::from(policy.fast_opt_level));
    sha256(&buf)
}

struct SuppressedMatcher {
    patterns: HashSet<String>,
    path_suffixes: Vec<String>,
}

impl SuppressedMatcher {
    fn new(suppressed: &BTreeSet<String>) -> Self {
        let mut patterns = HashSet::with_capacity(suppressed.len());
        let mut path_suffixes = Vec::new();
        for raw in suppressed {
            let pat = raw.trim().trim_start_matches(['/', '.']).replace('.', "/");
            if pat.contains('/') {
                path_suffixes.push(format!("/{pat}"));
            }
            patterns.insert(pat);
        }
        Self {
            patterns,
            path_suffixes,
        }
    }

    fn matches(&self, class: &str) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let trimmed = class.trim().trim_start_matches('/');
        let class_norm: Cow<'_, str> = if trimmed.contains('.') {
            Cow::Owned(trimmed.replace('.', "/"))
        } else {
            Cow::Borrowed(trimmed)
        };
        let simple = class_norm.rsplit('/').next().unwrap_or(&class_norm);
        self.patterns.contains(class_norm.as_ref())
            || self.patterns.contains(simple)
            || self
                .path_suffixes
                .iter()
                .any(|suffix| class_norm.ends_with(suffix.as_str()))
    }
}

fn pack_module_name(path: &Path) -> String {
    let stem = path.file_stem().map_or_else(
        || "jar".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "jar".to_string()
    } else {
        sanitized
    }
}

fn read_object_header(path: &Path) -> Option<[u8; 4]> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 4];
    file.read_exact(&mut header).ok()?;
    Some(header)
}

/// `(methods, classes_suppressed, methods_guarded_oversize)` sidecar written
/// beside each pack `.o`; falls back to the single-count `.meta` of [`AotDiskCache`].
fn read_pack_meta(object_path: &Path) -> (usize, usize, usize) {
    let packmeta_path = object_path.with_extension("packmeta");
    if let Ok(text) = std::fs::read_to_string(&packmeta_path) {
        let mut parts = text.split_whitespace();
        if let (Some(methods), Some(suppressed)) = (parts.next(), parts.next())
            && let (Ok(methods), Ok(suppressed)) =
                (methods.parse::<usize>(), suppressed.parse::<usize>())
        {
            let guarded = parts
                .next()
                .and_then(|g| g.parse::<usize>().ok())
                .unwrap_or(0);
            return (methods, suppressed, guarded);
        }
    }
    let meta_path = object_path.with_extension("meta");
    let methods = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .unwrap_or(0);
    (methods, 0, 0)
}

/// A genuine empty native object (valid host magic, zero functions)
/// for jars with no eligible unsuppressed methods, so warm runs hit
/// the cache instead of recompiling an empty batch forever.
fn empty_object_bytes(
    module_name: &str,
    fast_opt_level: bool,
) -> Result<Vec<u8>, AotObjectError> {
    let (module, _) = build_object_module(module_name, fast_opt_level)?;
    let bytes = module.finish().emit().map_err(module_err)?;
    if !is_valid_object_magic(&bytes) {
        return Err(AotObjectError::InvalidObject(format!(
            "empty object for module `{module_name}` lacks host magic"
        )));
    }
    Ok(bytes)
}

struct CandidateSymbol {
    class_name: String,
    method_name: String,
    shape_hash: [u8; 8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidecarSymbol {
    class_name: String,
    method_name: String,
    symbol_name: String,
    shape_hash: [u8; 8],
}

fn compile_one_jar(
    path: &Path,
    cache_dir: &Path,
    combined_map: &[u8; 32],
    suppressed: &SuppressedMatcher,
    policy: &ColdCompilePolicy,
) -> Result<(JarAotReceipt, JarTimingBreakdown), AotObjectError> {
    compile_one_jar_inner(path, cache_dir, combined_map, suppressed, policy, false)
}

fn compile_one_jar_inner(
    path: &Path,
    cache_dir: &Path,
    combined_map: &[u8; 32],
    suppressed: &SuppressedMatcher,
    policy: &ColdCompilePolicy,
    force_cold: bool,
) -> Result<(JarAotReceipt, JarTimingBreakdown), AotObjectError> {
    let started = Instant::now();
    let jar_name = path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let module_name = pack_module_name(path);
    let jar_bytes = std::fs::read(path)?;
    let artifact_hash = content_hash(&jar_bytes);
    let object_path = AotDiskCache::cache_path(cache_dir, &artifact_hash, combined_map);

    // Warm path: validate magic from the header only, never re-lift.
    if !force_cold
        && let Ok(metadata) = std::fs::metadata(&object_path)
        && metadata.is_file()
        && let Some(header) = read_object_header(&object_path)
        && is_valid_object_magic(&header)
    {
        let (methods, classes_suppressed, methods_guarded_oversize) = read_pack_meta(&object_path);
        return Ok((
            JarAotReceipt {
                jar_name,
                jar_path: path.to_path_buf(),
                cache_hit: true,
                methods_compiled: methods,
                methods_guarded_oversize,
                classes_suppressed,
                object_bytes: usize::try_from(metadata.len()).unwrap_or(usize::MAX),
                object_path,
                elapsed_ms: millis_since(started),
            },
            JarTimingBreakdown::default(),
        ));
    }

    // Cold path: lift every coded method, skipping suppressed classes
    // and oversize methods before any Cranelift regalloc2 touches them.
    let lift_started = Instant::now();
    let mut names: Vec<String> = Vec::new();
    let mut lifted: Vec<IrFunc> = Vec::new();
    let mut candidates: Vec<CandidateSymbol> = Vec::new();
    let mut classes_suppressed = 0usize;
    let mut methods_guarded_oversize = 0usize;
    let classes = extract_jar_classes(&jar_bytes).unwrap_or_default();
    for (entry_name, class_bytes) in &classes {
        let entry_class = entry_name.strip_suffix(".class").unwrap_or(entry_name.as_str());
        if suppressed.matches(entry_class) {
            classes_suppressed += 1;
            continue;
        }
        let Ok(parsed) = parse_class(class_bytes) else {
            continue;
        };
        if suppressed.matches(&parsed.name) {
            classes_suppressed += 1;
            continue;
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for method in &parsed.methods {
            if method.code.is_none() || !seen.insert(method.name.as_str()) {
                continue;
            }
            if let Ok(func) = lift_class_method(&parsed, &method.name) {
                if is_oversize(&func, policy) {
                    methods_guarded_oversize += 1;
                    continue;
                }
                let shape_hash = func.shape.0;
                candidates.push(CandidateSymbol {
                    class_name: parsed.name.clone(),
                    method_name: method.name.clone(),
                    shape_hash,
                });
                names.push(format!("{}.{}", parsed.name, method.name));
                lifted.push(func);
            }
        }
    }
    let lift_ms = millis_since(lift_started);

    let funcs: Vec<(&str, &IrFunc, usize)> = names
        .iter()
        .zip(&lifted)
        .map(|(name, func)| (name.as_str(), func, 0usize))
        .collect();
    let compiler = AotObjectCompiler::new();
    let (bytes, emitted_syms, mut timing) =
        match compiler.compile_batch_with_emitted_policy(&module_name, &funcs, policy) {
            Ok(batch) => {
                methods_guarded_oversize += batch.guarded_oversize;
                (batch.bytes, batch.symbols, batch.timing)
            }
            Err(_compile_err) => {
                // No eligible unsuppressed method (or every candidate was
                // skipped/guarded): still cache a valid empty object so
                // the pack run stays deterministic.
                let emit_started = Instant::now();
                let empty_bytes = empty_object_bytes(&module_name, policy.fast_opt_level)?;
                let emit_ms = millis_since(emit_started);
                (
                    empty_bytes,
                    Vec::new(),
                    JarTimingBreakdown {
                        lift_ms: 0,
                        codegen_ms: 0,
                        emit_ms,
                        max_method_us: 0,
                        restarts: 0,
                    },
                )
            }
        };
    timing.lift_ms = lift_ms;
    let emitted = emitted_syms.len();
    if !is_valid_object_magic(&bytes) {
        return Err(AotObjectError::InvalidObject(format!(
            "compiled object for jar `{}` lacks host magic",
            path.display()
        )));
    }
    let mut sidecar_syms: Vec<SidecarSymbol> = Vec::with_capacity(emitted_syms.len());
    for (idx, symbol_name) in emitted_syms {
        if let Some(cand) = candidates.get(idx) {
            sidecar_syms.push(SidecarSymbol {
                class_name: cand.class_name.clone(),
                method_name: cand.method_name.clone(),
                symbol_name,
                shape_hash: cand.shape_hash,
            });
        }
    }
    std::fs::create_dir_all(cache_dir)?;
    write_atomically(&object_path, &bytes)?;
    let meta_path = object_path.with_extension("meta");
    write_atomically(&meta_path, format!("{emitted}\n").as_bytes())?;
    let packmeta_path = object_path.with_extension("packmeta");
    write_atomically(
        &packmeta_path,
        format!("{emitted} {classes_suppressed} {methods_guarded_oversize}\n").as_bytes(),
    )?;
    let syms_path = object_path.with_extension("syms");
    save_jar_sidecar(&syms_path, &sidecar_syms)?;
    Ok((
        JarAotReceipt {
            jar_name,
            jar_path: path.to_path_buf(),
            cache_hit: false,
            methods_compiled: emitted,
            methods_guarded_oversize,
            classes_suppressed,
            object_bytes: bytes.len(),
            object_path,
            elapsed_ms: millis_since(started),
        },
        timing,
    ))
}

/// Orders `sorted_paths` indices by jar file size descending (tie-broken
/// by the already filename-sorted index) so huge jars start on tick 0.
fn largest_jar_first_order(sorted_paths: &[&PathBuf]) -> Vec<usize> {
    let mut sized: Vec<(usize, u64)> = sorted_paths
        .iter()
        .enumerate()
        .map(|(idx, path)| {
            let len = std::fs::metadata(path.as_path()).map_or(0, |m| m.len());
            (idx, len)
        })
        .collect();
    sized.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sized.into_iter().map(|(idx, _)| idx).collect()
}

/// Compiles a whole pack of jars to cached native `.o` files in
/// parallel (`std::thread::scope`, no external crates), using
/// [`ColdCompilePolicy::default`]. See [`compile_pack_jars_parallel_with_policy`].
pub fn compile_pack_jars_parallel(
    req: &PackAotRequest,
) -> Result<PackAotSummary, AotObjectError> {
    compile_pack_jars_parallel_with_policy(req, &ColdCompilePolicy::default())
}

/// Compiles a whole pack of jars to cached native `.o` files in
/// parallel (`std::thread::scope`, no external crates) under `policy`.
/// Workers steal jars in largest-jar-first order (tie-broken by filename)
/// while `PackAotSummary.per_jar` is always returned deterministically
/// sorted by jar filename.
pub fn compile_pack_jars_parallel_with_policy(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<PackAotSummary, AotObjectError> {
    let (summary, _timings) = compile_pack_jars_parallel_with_policy_timed(req, policy)?;
    Ok(summary)
}

fn compile_pack_jars_parallel_with_policy_timed(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<(PackAotSummary, Vec<JarTimingEntry>), AotObjectError> {
    let started = Instant::now();
    // Build the TargetIsa once per policy tier before worker threads fan out.
    drop(shared_target_isa(policy.fast_opt_level)?);
    let suppressed_matcher = SuppressedMatcher::new(&req.suppressed_classes);

    let mut sorted_paths: Vec<&PathBuf> = req.jar_paths.iter().collect();
    sorted_paths.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });
    let schedule_order = largest_jar_first_order(&sorted_paths);
    const MAX_WORKERS: usize = 32;
    let requested = if req.threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    } else {
        req.threads
    };
    let threads = requested.clamp(1, MAX_WORKERS).min(sorted_paths.len().max(1));
    std::fs::create_dir_all(&req.cache_dir)?;
    let combined_map =
        combined_map_hash_with_policy(&req.map_hash, &req.suppressed_classes, policy);

    type JarJobResult = Result<(JarAotReceipt, JarTimingBreakdown), AotObjectError>;
    let mut slots: Vec<Option<JarJobResult>> = Vec::new();
    slots.resize_with(sorted_paths.len(), || None);

    if threads <= 1 {
        for orig_idx in schedule_order {
            let result = compile_one_jar(
                sorted_paths[orig_idx].as_path(),
                &req.cache_dir,
                &combined_map,
                &suppressed_matcher,
                policy,
            );
            slots[orig_idx] = Some(result);
        }
    } else {
        // Atomic work-stealing in largest-jar-first order: giant jars
        // start on tick 0 across cores instead of straggling at the tail.
        let next = AtomicUsize::new(0);
        let worker_results = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..threads {
                let items_ref = &sorted_paths;
                let schedule_ref = &schedule_order;
                let next_ref = &next;
                let cache_ref = &req.cache_dir;
                let combined_ref = &combined_map;
                let suppressed_ref = &suppressed_matcher;
                handles.push(scope.spawn(move || {
                    let mut mine: Vec<(usize, JarJobResult)> = Vec::new();
                    loop {
                        let pos = next_ref.fetch_add(1, Ordering::Relaxed);
                        let Some(&orig_idx) = schedule_ref.get(pos) else {
                            break;
                        };
                        let item = items_ref[orig_idx];
                        mine.push((
                            orig_idx,
                            compile_one_jar(
                                item.as_path(),
                                cache_ref,
                                combined_ref,
                                suppressed_ref,
                                policy,
                            ),
                        ));
                    }
                    mine
                }));
            }
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|_| AotObjectError::Cranelift("pack AOT worker panicked".into()))
                })
                .collect::<Vec<_>>()
        });
        for worker in worker_results {
            for (idx, result) in worker? {
                match slots.get_mut(idx) {
                    Some(slot) => *slot = Some(result),
                    None => {
                        return Err(AotObjectError::Cranelift(
                            "pack AOT worker index out of range".into(),
                        ));
                    }
                }
            }
        }
    }

    let mut receipts: Vec<JarAotReceipt> = Vec::with_capacity(sorted_paths.len());
    let mut timings: Vec<JarTimingEntry> = Vec::with_capacity(sorted_paths.len());
    for slot in slots {
        match slot {
            Some(result) => {
                let (receipt, timing) = result?;
                timings.push(JarTimingEntry {
                    jar_name: receipt.jar_name.clone(),
                    timing,
                });
                receipts.push(receipt);
            }
            None => {
                return Err(AotObjectError::Cranelift(
                    "pack AOT worker result missing".into(),
                ));
            }
        }
    }

    let mut summary = PackAotSummary {
        jars_processed: receipts.len(),
        jars_compiled_cold: 0,
        jars_cache_hit: 0,
        methods_compiled: 0,
        methods_guarded_oversize: 0,
        classes_suppressed: 0,
        total_object_bytes: 0,
        elapsed_ms: 0,
        per_jar: receipts,
    };
    for receipt in &summary.per_jar {
        if receipt.cache_hit {
            summary.jars_cache_hit += 1;
        } else {
            summary.jars_compiled_cold += 1;
        }
        summary.methods_compiled += receipt.methods_compiled;
        summary.methods_guarded_oversize += receipt.methods_guarded_oversize;
        summary.classes_suppressed += receipt.classes_suppressed;
        summary.total_object_bytes += receipt.object_bytes;
    }
    summary.elapsed_ms = millis_since(started);
    Ok((summary, timings))
}

// ------------------------------------------------- O(1) AOT symbol manifest

const MANIFEST_MAGIC: [u8; 8] = *b"MCHAOT01";
const MANIFEST_VERSION: u32 = 1;
const MANIFEST_HEADER_LEN: usize = 8 + 4 + 32 + 4 + 4;
const MANIFEST_MIN_ENTRY_BYTES: usize = 5 * 4 + 8;

const SIDECAR_MAGIC: [u8; 8] = *b"MCHSYM01";
const SIDECAR_VERSION: u32 = 1;
const SIDECAR_HEADER_LEN: usize = 8 + 4 + 4;
const SIDECAR_MIN_ENTRY_BYTES: usize = 3 * 4 + 8;

const INTEGRITY_TRAILER_LEN: usize = 32;

/// One compiled native symbol indexed in [`AotSymbolManifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AotSymbolEntry {
    /// Jar file name that defined this method.
    pub jar_name: String,
    /// JVM internal class name (e.g. `synthetic/GameplayA`).
    pub class_name: String,
    /// JVM method name (e.g. `val`).
    pub method_name: String,
    /// Emitted native ELF/COFF symbol name in `object_file`.
    pub symbol_name: String,
    /// Structural shape hash of the lifted IR function.
    pub shape_hash: [u8; 8],
    /// Path to the cached native `.o` file defining `symbol_name`.
    pub object_file: String,
}

/// O(1) `(class_name, method_name)` -> [`AotSymbolEntry`] manifest
/// persisted inside `cache_dir` so warm reboots resolve thousands of
/// native mod symbols without scanning `.o` symbol tables or re-lifting
/// jars.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AotSymbolManifest {
    entries: Vec<AotSymbolEntry>,
    index: HashMap<(String, String), usize>,
    jars_indexed: usize,
    pack_hash: [u8; 32],
}

impl AotSymbolManifest {
    /// Creates an empty manifest.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a manifest and its O(1) lookup index from `entries`.
    pub fn from_entries(entries: Vec<AotSymbolEntry>) -> Self {
        let mut distinct_jars: HashSet<&str> = HashSet::new();
        for entry in &entries {
            distinct_jars.insert(entry.jar_name.as_str());
        }
        let jars_indexed = distinct_jars.len();
        Self::from_entries_with_meta(entries, jars_indexed, [0u8; 32])
    }

    fn from_entries_with_meta(
        entries: Vec<AotSymbolEntry>,
        jars_indexed: usize,
        pack_hash: [u8; 32],
    ) -> Self {
        let mut index = HashMap::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            index
                .entry((entry.class_name.clone(), entry.method_name.clone()))
                .or_insert(idx);
        }
        Self {
            entries,
            index,
            jars_indexed,
            pack_hash,
        }
    }

    /// O(1) lookup by `(class_name, method_name)`. Accepts both JVM
    /// internal (`pkg/Class`) and dotted (`pkg.Class`) class names.
    pub fn lookup(&self, class_name: &str, method_name: &str) -> Option<&AotSymbolEntry> {
        let key = (class_name.to_owned(), method_name.to_owned());
        if let Some(&idx) = self.index.get(&key) {
            return self.entries.get(idx);
        }
        if class_name.contains('.') {
            let normalized = class_name.replace('.', "/");
            if let Some(&idx) = self.index.get(&(normalized, method_name.to_owned())) {
                return self.entries.get(idx);
            }
        }
        None
    }

    /// Number of native symbols in this manifest.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the manifest contains zero symbols.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All indexed symbol entries in deterministic pack order.
    pub fn entries(&self) -> &[AotSymbolEntry] {
        &self.entries
    }

    /// Number of jars covered by this manifest.
    pub fn jars_indexed(&self) -> usize {
        self.jars_indexed
    }

    /// Serializes the manifest deterministically with `MCHAOT01` magic,
    /// version, integrity trailer, and atomic temp-file rename.
    pub fn save_to_file(&self, path: &Path) -> Result<(), AotObjectError> {
        let bytes = self.encode_binary()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        write_atomically(path, &bytes)
    }

    /// Loads and validates a manifest from disk, failing closed on any
    /// magic, version, checksum, UTF-8, or bounds violation.
    pub fn load_from_file(path: &Path) -> Result<Self, AotObjectError> {
        let bytes = std::fs::read(path)?;
        Self::decode_binary(&bytes)
    }

    fn encode_binary(&self) -> Result<Vec<u8>, AotObjectError> {
        let entry_count = u32::try_from(self.entries.len()).map_err(|_| {
            AotObjectError::InvalidObject("manifest entry count exceeds u32".into())
        })?;
        let jars_indexed = u32::try_from(self.jars_indexed).map_err(|_| {
            AotObjectError::InvalidObject("manifest jars_indexed exceeds u32".into())
        })?;
        let mut buf = Vec::with_capacity(
            MANIFEST_HEADER_LEN + self.entries.len() * 96 + INTEGRITY_TRAILER_LEN,
        );
        buf.extend_from_slice(&MANIFEST_MAGIC);
        buf.extend_from_slice(&MANIFEST_VERSION.to_le_bytes());
        buf.extend_from_slice(&self.pack_hash);
        buf.extend_from_slice(&jars_indexed.to_le_bytes());
        buf.extend_from_slice(&entry_count.to_le_bytes());
        for entry in &self.entries {
            write_str(&mut buf, &entry.jar_name)?;
            write_str(&mut buf, &entry.class_name)?;
            write_str(&mut buf, &entry.method_name)?;
            write_str(&mut buf, &entry.symbol_name)?;
            buf.extend_from_slice(&entry.shape_hash);
            write_str(&mut buf, &entry.object_file)?;
        }
        append_integrity_trailer(&mut buf);
        Ok(buf)
    }

    fn decode_binary(bytes: &[u8]) -> Result<Self, AotObjectError> {
        let payload = verify_and_strip_trailer(
            bytes,
            &MANIFEST_MAGIC,
            MANIFEST_VERSION,
            MANIFEST_HEADER_LEN,
            "manifest",
        )?;
        let mut cursor = 12usize;
        let pack_hash: [u8; 32] = read_fixed(payload, &mut cursor, "manifest pack_hash")?;
        let jars_indexed = read_u32(payload, &mut cursor, "manifest jars_indexed")? as usize;
        let entry_count = read_u32(payload, &mut cursor, "manifest entry_count")? as usize;

        let remaining = payload.len().saturating_sub(cursor);
        let min_needed = entry_count.checked_mul(MANIFEST_MIN_ENTRY_BYTES);
        if min_needed.is_none_or(|n| n > remaining) {
            return Err(AotObjectError::InvalidObject(format!(
                "manifest entry_count {entry_count} exceeds remaining {remaining} bytes"
            )));
        }

        let mut entries = Vec::with_capacity(entry_count);
        for _ in 0..entry_count {
            let jar_name = read_str(payload, &mut cursor, "manifest jar_name")?;
            let class_name = read_str(payload, &mut cursor, "manifest class_name")?;
            let method_name = read_str(payload, &mut cursor, "manifest method_name")?;
            let symbol_name = read_str(payload, &mut cursor, "manifest symbol_name")?;
            let shape_hash: [u8; 8] = read_fixed(payload, &mut cursor, "manifest shape_hash")?;
            let object_file = read_str(payload, &mut cursor, "manifest object_file")?;
            entries.push(AotSymbolEntry {
                jar_name,
                class_name,
                method_name,
                symbol_name,
                shape_hash,
                object_file,
            });
        }
        if cursor != payload.len() {
            return Err(AotObjectError::InvalidObject(format!(
                "manifest has {} trailing bytes",
                payload.len() - cursor
            )));
        }
        Ok(Self::from_entries_with_meta(entries, jars_indexed, pack_hash))
    }
}

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), AotObjectError> {
    let len = u32::try_from(s.len())
        .map_err(|_| AotObjectError::InvalidObject("string length exceeds u32".into()))?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn read_u32(bytes: &[u8], cursor: &mut usize, what: &str) -> Result<u32, AotObjectError> {
    let raw: [u8; 4] = read_fixed(bytes, cursor, what)?;
    Ok(u32::from_le_bytes(raw))
}

fn read_fixed<const N: usize>(
    bytes: &[u8],
    cursor: &mut usize,
    what: &str,
) -> Result<[u8; N], AotObjectError> {
    let end = cursor
        .checked_add(N)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("offset overflow reading {what}")))?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("truncated reading {what}")))?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    *cursor = end;
    Ok(out)
}

fn read_str(bytes: &[u8], cursor: &mut usize, what: &str) -> Result<String, AotObjectError> {
    let len = read_u32(bytes, cursor, what)? as usize;
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("length overflow reading {what}")))?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("truncated reading {what}")))?;
    let text = std::str::from_utf8(slice)
        .map_err(|_| AotObjectError::InvalidObject(format!("invalid utf-8 in {what}")))?;
    *cursor = end;
    Ok(text.to_owned())
}

fn append_integrity_trailer(buf: &mut Vec<u8>) {
    let digest = content_hash(buf);
    buf.extend_from_slice(&digest);
}

fn verify_and_strip_trailer<'a>(
    bytes: &'a [u8],
    magic: &[u8; 8],
    version: u32,
    min_header_len: usize,
    what: &str,
) -> Result<&'a [u8], AotObjectError> {
    if bytes.len() < min_header_len + INTEGRITY_TRAILER_LEN {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} truncated ({} bytes)",
            bytes.len()
        )));
    }
    let payload_end = bytes.len() - INTEGRITY_TRAILER_LEN;
    let (payload, trailer) = bytes.split_at(payload_end);
    if payload[..8] != *magic {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} bad magic"
        )));
    }
    let got_version = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    if got_version != version {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} unsupported version {got_version}"
        )));
    }
    let expected = content_hash(payload);
    if trailer != expected {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} integrity checksum mismatch"
        )));
    }
    Ok(payload)
}

fn save_jar_sidecar(path: &Path, symbols: &[SidecarSymbol]) -> Result<(), AotObjectError> {
    let count = u32::try_from(symbols.len())
        .map_err(|_| AotObjectError::InvalidObject("jar sidecar count exceeds u32".into()))?;
    let mut buf =
        Vec::with_capacity(SIDECAR_HEADER_LEN + symbols.len() * 64 + INTEGRITY_TRAILER_LEN);
    buf.extend_from_slice(&SIDECAR_MAGIC);
    buf.extend_from_slice(&SIDECAR_VERSION.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    for sym in symbols {
        write_str(&mut buf, &sym.class_name)?;
        write_str(&mut buf, &sym.method_name)?;
        write_str(&mut buf, &sym.symbol_name)?;
        buf.extend_from_slice(&sym.shape_hash);
    }
    append_integrity_trailer(&mut buf);
    write_atomically(path, &buf)
}

fn load_jar_sidecar(path: &Path) -> Result<Vec<SidecarSymbol>, AotObjectError> {
    let bytes = std::fs::read(path)?;
    let payload = verify_and_strip_trailer(
        &bytes,
        &SIDECAR_MAGIC,
        SIDECAR_VERSION,
        SIDECAR_HEADER_LEN,
        "jar symbol sidecar",
    )?;
    let mut cursor = 12usize;
    let count = read_u32(payload, &mut cursor, "sidecar count")? as usize;
    let remaining = payload.len().saturating_sub(cursor);
    let min_needed = count.checked_mul(SIDECAR_MIN_ENTRY_BYTES);
    if min_needed.is_none_or(|n| n > remaining) {
        return Err(AotObjectError::InvalidObject(format!(
            "sidecar count {count} exceeds remaining {remaining} bytes"
        )));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let class_name = read_str(payload, &mut cursor, "sidecar class_name")?;
        let method_name = read_str(payload, &mut cursor, "sidecar method_name")?;
        let symbol_name = read_str(payload, &mut cursor, "sidecar symbol_name")?;
        let shape_hash: [u8; 8] = read_fixed(payload, &mut cursor, "sidecar shape_hash")?;
        out.push(SidecarSymbol {
            class_name,
            method_name,
            symbol_name,
            shape_hash,
        });
    }
    if cursor != payload.len() {
        return Err(AotObjectError::InvalidObject(format!(
            "sidecar has {} trailing bytes",
            payload.len() - cursor
        )));
    }
    Ok(out)
}

fn compute_pack_hash(combined_map: &[u8; 32], per_jar: &[JarAotReceipt]) -> [u8; 32] {
    let mut buf = Vec::with_capacity(32 + per_jar.len() * 64);
    buf.extend_from_slice(combined_map);
    let count = u64::try_from(per_jar.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&count.to_le_bytes());
    for receipt in per_jar {
        let name_bytes = receipt.jar_name.as_bytes();
        let path_str = receipt.object_path.to_string_lossy();
        let path_bytes = path_str.as_bytes();
        buf.extend_from_slice(
            &u64::try_from(name_bytes.len())
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(
            &u64::try_from(path_bytes.len())
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        buf.extend_from_slice(path_bytes);
    }
    sha256(&buf)
}

/// Runs [`compile_pack_jars_parallel`] with [`ColdCompilePolicy::default`]
/// and builds or loads the O(1) [`AotSymbolManifest`] (`manifest.mchaot`).
pub fn compile_pack_with_manifest(
    req: &PackAotRequest,
) -> Result<(PackAotSummary, AotSymbolManifest), AotObjectError> {
    compile_pack_with_manifest_policy(req, &ColdCompilePolicy::default())
}

/// Runs [`compile_pack_jars_parallel_with_policy`] and builds or loads the
/// O(1) [`AotSymbolManifest`] (`manifest.mchaot`) inside `req.cache_dir`.
///
/// Policy fields (`max_insts_per_method`, `max_blocks_per_method`,
/// `fast_opt_level`) are folded into the cache key so switching policy
/// invalidates cleanly. Warm boots load `manifest.mchaot` directly when
/// valid and matching the pack hash; corrupt or invalidated manifests
/// fail closed and rebuild cleanly from the per-jar `.syms` sidecars
/// without re-lifting warm `.o` jars.
pub fn compile_pack_with_manifest_policy(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<(PackAotSummary, AotSymbolManifest), AotObjectError> {
    let (summary, manifest, _timings) = compile_pack_with_manifest_policy_timed(req, policy)?;
    Ok((summary, manifest))
}

/// Like [`compile_pack_with_manifest_policy`], also returning per-jar
/// [`JarTimingEntry`] telemetry (`lift_ms`, `codegen_ms`, `emit_ms`, `max_method_us`).
pub fn compile_pack_with_manifest_policy_timed(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<(PackAotSummary, AotSymbolManifest, Vec<JarTimingEntry>), AotObjectError> {
    let started = Instant::now();
    let (mut summary, timings) = compile_pack_jars_parallel_with_policy_timed(req, policy)?;
    let combined_map =
        combined_map_hash_with_policy(&req.map_hash, &req.suppressed_classes, policy);
    let pack_hash = compute_pack_hash(&combined_map, &summary.per_jar);
    let manifest_path = req.cache_dir.join("manifest.mchaot");

    if summary.jars_compiled_cold == 0
        && let Ok(loaded) = AotSymbolManifest::load_from_file(&manifest_path)
        && loaded.pack_hash == pack_hash
        && loaded.jars_indexed == summary.jars_processed
    {
        summary.elapsed_ms = millis_since(started);
        return Ok((summary, loaded, timings));
    }

    let suppressed_matcher = SuppressedMatcher::new(&req.suppressed_classes);
    let mut entries = Vec::with_capacity(summary.methods_compiled);
    for receipt in &summary.per_jar {
        let syms_path = receipt.object_path.with_extension("syms");
        let sidecar = match load_jar_sidecar(&syms_path) {
            Ok(syms) if syms.len() == receipt.methods_compiled => syms,
            _ => {
                // Pre-sidecar or corrupt `.syms`: rebuild this single jar
                // cleanly so the manifest stays complete and fail-closed.
                let (rebuilt, _) = compile_one_jar_inner(
                    &receipt.jar_path,
                    &req.cache_dir,
                    &combined_map,
                    &suppressed_matcher,
                    policy,
                    true,
                )?;
                let rebuilt_syms_path = rebuilt.object_path.with_extension("syms");
                load_jar_sidecar(&rebuilt_syms_path)?
            }
        };
        let object_file = receipt.object_path.to_string_lossy().into_owned();
        for sym in sidecar {
            entries.push(AotSymbolEntry {
                jar_name: receipt.jar_name.clone(),
                class_name: sym.class_name,
                method_name: sym.method_name,
                symbol_name: sym.symbol_name,
                shape_hash: sym.shape_hash,
                object_file: object_file.clone(),
            });
        }
    }

    let manifest =
        AotSymbolManifest::from_entries_with_meta(entries, summary.jars_processed, pack_hash);
    manifest.save_to_file(&manifest_path)?;
    summary.elapsed_ms = millis_since(started);
    Ok((summary, manifest, timings))
}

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
