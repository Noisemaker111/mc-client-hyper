//! Real Cranelift native JIT compilation: an [`IrFunc`] is lowered to
//! Cranelift IR, compiled to host machine code (x86-64 / ARM64) in
//! process, and executed directly — zero JVM. Fail-closed: anything
//! outside the proven subset is rejected, never compiled "anyway".
//!
//! Lowering is multi-block: one Cranelift block per IR block, one
//! Cranelift SSA `Variable` per IR value, so loop-carried values get
//! phi nodes from the Cranelift frontend with no manual phi plumbing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, UserFuncName, Value, types,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
use mchyper_ir::{IrFunc, IrOp, IrType, IrValue};
use mchyper_jvmrt_core::heap::JValue;

use crate::{CompileResult, CompileUnit, Compiler};

/// Canonical hook id: create a linear list (`Vec`-backed).
pub const HOOK_LIST_NEW: u32 = 1;
/// Canonical hook id: append to a linear list.
pub const HOOK_LIST_PUSH: u32 = 2;
/// Canonical hook id: linear membership test.
pub const HOOK_LIST_CONTAINS: u32 = 3;
/// Canonical hook id: linear index-of search.
pub const HOOK_LIST_INDEX_OF: u32 = 4;
/// Canonical hook id: linear list length.
pub const HOOK_LIST_LEN: u32 = 5;
/// Canonical hook id: create an F1-indexed list (hash-backed).
pub const HOOK_INDEXED_LIST_NEW: u32 = 101;
/// Canonical hook id: append to an F1-indexed list.
pub const HOOK_INDEXED_LIST_PUSH: u32 = 102;
/// Canonical hook id: indexed membership test.
pub const HOOK_INDEXED_LIST_CONTAINS: u32 = 103;
/// Canonical hook id: indexed index-of search.
pub const HOOK_INDEXED_LIST_INDEX_OF: u32 = 104;
/// Canonical hook id: indexed list length.
pub const HOOK_INDEXED_LIST_LEN: u32 = 105;
/// Canonical hook id: read a world block.
pub const HOOK_WORLD_GET_BLOCK: u32 = 201;
/// Canonical hook id: write a world block.
pub const HOOK_WORLD_SET_BLOCK: u32 = 202;
/// Canonical hook id: current tick count.
pub const HOOK_TICK_COUNT: u32 = 203;
/// Extended stdlib hook id: `String.length()` (`arg0` -> byte len).
pub const HOOK_STR_LEN: u32 = 501;
/// Extended stdlib hook id: `String.equals()` (`arg0`, `arg1` -> 1/0).
pub const HOOK_STR_EQUALS: u32 = 502;
/// Extended stdlib hook id: `String.hashCode()` (`arg0` -> Java hash).
pub const HOOK_STR_HASH: u32 = 503;
/// Extended stdlib hook id: `String.concat()` (`arg0`, `arg1` -> handle).
pub const HOOK_STR_CONCAT: u32 = 504;
/// Extended stdlib hook id: `String.contains()` (`arg0`, `arg1` -> 1/0).
pub const HOOK_STR_CONTAINS: u32 = 505;
/// Extended stdlib hook id: `HashSet` creation (`-> handle`).
pub const HOOK_HASHSET_NEW: u32 = 510;
/// Extended stdlib hook id: `HashSet.add` (`arg0` set, `arg1` key).
pub const HOOK_HASHSET_ADD: u32 = 511;
/// Extended stdlib hook id: `HashSet.contains` (`arg0` set, `arg1` key).
pub const HOOK_HASHSET_CONTAINS: u32 = 512;
/// Extended stdlib hook id: `HashSet.remove` (`arg0` set, `arg1` key).
pub const HOOK_HASHSET_REMOVE: u32 = 513;
/// Extended stdlib hook id: `HashSet.size` (`arg0` set -> count).
pub const HOOK_HASHSET_LEN: u32 = 514;
/// Extended stdlib hook id: `HashSet.clear` (`arg0` set -> 0).
pub const HOOK_HASHSET_CLEAR: u32 = 515;
/// Extended capability hook id: world block read at a `BlockPos`
/// handle (`arg0` -> state id; distinct from legacy `201`).
pub const HOOK_CAP_WORLD_GET_BLOCK: u32 = 520;
/// Extended capability hook id: world block write (`arg0` pos
/// handle, `arg1` state id -> previous state id).
pub const HOOK_CAP_WORLD_SET_BLOCK: u32 = 521;
/// Extended capability hook id: attach an `IItemHandler`
/// (`arg0` pos handle, `arg1` slot count -> handler handle).
pub const HOOK_CAP_ATTACH_HANDLER: u32 = 525;
/// Extended capability hook id: handler lookup at a `BlockPos`
/// handle (`arg0` -> handler handle or 0).
pub const HOOK_CAP_GET_HANDLER: u32 = 526;
/// Extended capability hook id: handler slot count (`arg0`).
pub const HOOK_CAP_GET_SLOTS: u32 = 527;
/// Extended capability hook id: slot item id (`arg0` handler,
/// `arg1` slot).
pub const HOOK_CAP_GET_SLOT_ITEM: u32 = 528;
/// Extended capability hook id: slot count (`arg0` handler,
/// `arg1` slot).
pub const HOOK_CAP_GET_SLOT_COUNT: u32 = 529;
/// Extended capability hook id: `IItemHandler.insertItem` (pending
/// words carry item/count/simulate; `arg0` handler, `arg1` slot).
pub const HOOK_CAP_INSERT_ITEM: u32 = 530;
/// Extended capability hook id: `IItemHandler.extractItem` (pending
/// words carry amount/simulate; `arg0` handler, `arg1` slot).
pub const HOOK_CAP_EXTRACT_ITEM: u32 = 531;
/// Extended capability hook id: handler total items (`arg0`).
pub const HOOK_CAP_TOTAL_ITEMS: u32 = 532;
/// Extended FE/RF energy hook id: attach an `IEnergyStorage`
/// (`arg0` pos handle, `arg1` capacity; optional `max_transfer`
/// from `pending_value`).
pub const HOOK_ENERGY_ATTACH: u32 = 540;
/// Extended FE/RF energy hook id: handler lookup at a `BlockPos`
/// handle (`arg0` -> `energy_handle >= 1`, `0` if none).
pub const HOOK_ENERGY_GET_HANDLER: u32 = 541;
/// Extended FE/RF energy hook id: stored FE (`arg0` energy handle).
pub const HOOK_ENERGY_GET_STORED: u32 = 542;
/// Extended FE/RF energy hook id: capacity FE (`arg0` energy handle).
pub const HOOK_ENERGY_GET_CAPACITY: u32 = 543;
/// Extended FE/RF energy hook id: `IEnergyStorage.receiveEnergy`
/// (`arg0` energy handle, `arg1` amount; `simulate` from
/// `pending_slot != 0`).
pub const HOOK_ENERGY_RECEIVE: u32 = 544;
/// Extended FE/RF energy hook id: `IEnergyStorage.extractEnergy`
/// (`arg0` energy handle, `arg1` amount; `simulate` from
/// `pending_slot != 0`).
pub const HOOK_ENERGY_EXTRACT: u32 = 545;
/// Extended fluid tank hook id: attach a `FluidTank` (`arg0` pos
/// handle, `arg1` capacity mB -> `fluid_handle >= 1`).
pub const HOOK_FLUID_ATTACH: u32 = 550;
/// Extended fluid tank hook id: tank lookup at a `BlockPos` handle
/// (`arg0` -> `fluid_handle >= 1`, `0` if none).
pub const HOOK_FLUID_GET_HANDLER: u32 = 551;
/// Extended fluid tank hook id: current fluid id (`arg0` fluid handle).
pub const HOOK_FLUID_GET_ID: u32 = 552;
/// Extended fluid tank hook id: current mB (`arg0` fluid handle).
pub const HOOK_FLUID_GET_AMOUNT: u32 = 553;
/// Extended fluid tank hook id: `IFluidHandler.fill` (`arg0` fluid
/// handle, `arg1` amount mB; `fluid_id` from `pending_key`,
/// `simulate` from `pending_slot != 0`).
pub const HOOK_FLUID_FILL: u32 = 554;
/// Extended fluid tank hook id: `IFluidHandler.drain` (`arg0` fluid
/// handle, `arg1` amount mB; `simulate` from `pending_slot != 0`,
/// writes drained `fluid_id` to `pending_key`).
pub const HOOK_FLUID_DRAIN: u32 = 555;
/// Extended redstone hook id: signal level `0..=15` at `BlockPos`
/// handle `arg0`.
pub const HOOK_REDSTONE_GET: u32 = 560;
/// Extended redstone hook id: write clamped level `arg1` at `BlockPos`
/// handle `arg0` -> previous level (wakes orthogonal neighbors on change).
pub const HOOK_REDSTONE_SET: u32 = 561;
/// Extended BlockEntity hook id: bump monotonic dirty version at
/// `BlockPos` handle `arg0` -> new version.
pub const HOOK_BE_MARK_DIRTY: u32 = 562;
/// Extended BlockEntity hook id: read current dirty version at
/// `BlockPos` handle `arg0` (default `0`).
pub const HOOK_BE_GET_VERSION: u32 = 563;

/// Uniform cross-OS C-ABI every registered host hook uses.
pub type HostHookFn = extern "C" fn(ctx: *mut (), arg0: i32, arg1: i32) -> i32;

/// Symbol name of the `getfield` runtime trampoline import.
pub const RT_GET_FIELD: &str = "mchyper_rt_get_field";
/// Symbol name of the `putfield` runtime trampoline import.
pub const RT_PUT_FIELD: &str = "mchyper_rt_put_field";
/// Symbol name of the `getstatic` runtime trampoline import.
pub const RT_GET_STATIC: &str = "mchyper_rt_get_static";
/// Symbol name of the `putstatic` runtime trampoline import.
pub const RT_PUT_STATIC: &str = "mchyper_rt_put_static";
/// Symbol name of the `const_string` runtime trampoline import.
pub const RT_CONST_STRING: &str = "mchyper_rt_const_string";
/// Symbol name of the `new_obj` runtime trampoline import.
pub const RT_NEW_OBJ: &str = "mchyper_rt_new_obj";
/// Symbol name of the `array_len` runtime trampoline import.
pub const RT_ARRAY_LEN: &str = "mchyper_rt_array_len";
/// Symbol name of the `array_get` runtime trampoline import.
pub const RT_ARRAY_GET: &str = "mchyper_rt_array_get";
/// Symbol name of the `array_set` runtime trampoline import.
pub const RT_ARRAY_SET: &str = "mchyper_rt_array_set";
/// Symbol name of the `new_array` runtime trampoline import.
pub const RT_NEW_ARRAY: &str = "mchyper_rt_new_array";
/// Symbol name of the `invoke_method` runtime trampoline import.
pub const RT_INVOKE_METHOD: &str = "mchyper_rt_invoke_method";
/// Symbol name of the implicit-exception trampoline import
/// ([`rt_throw`]): `(ctx, kind) -> 0`. Native code calls it and then
/// returns at once, so nothing after the throwing instruction runs.
pub const RT_THROW: &str = "mchyper_rt_throw";

/// [`rt_throw`] kind for `java/lang/ArithmeticException` raised by
/// `idiv`/`irem`/`ldiv`/`lrem` with a zero divisor (JVMS 6.5 idiv).
pub const THROW_ARITHMETIC: i32 = 1;

/// A Java exception raised by native code at a JVM-defined implicit
/// throw point (JVMS 2.10). Native code cannot allocate the throwable,
/// so it reports the exact class and the caller raises it through the
/// same path the bytecode interpreter uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeThrow {
    /// JVM internal class name of the throwable.
    pub class: &'static str,
    /// HotSpot's detail message for this throw point.
    pub message: &'static str,
}

impl NativeThrow {
    /// `java/lang/ArithmeticException: / by zero` (JVMS 6.5 idiv,
    /// irem, ldiv, lrem).
    pub const ARITHMETIC_DIV_ZERO: Self = Self {
        class: "java/lang/ArithmeticException",
        message: "/ by zero",
    };

    const fn from_kind(kind: i32) -> Option<Self> {
        match kind {
            THROW_ARITHMETIC => Some(Self::ARITHMETIC_DIV_ZERO),
            _ => None,
        }
    }
}

impl fmt::Display for NativeThrow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.class, self.message)
    }
}

thread_local! {
    /// Implicit exception raised by the native frame running on this
    /// thread (0 = none). Set by [`rt_throw`], consumed by
    /// [`run_native`]. Re-entrant native calls are safe: a frame that
    /// throws returns immediately, so an outer frame can never have a
    /// pending throw while an inner call starts.
    static PENDING_THROW: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Implicit-exception trampoline linked into native code (JIT and
/// object AOT). Records the throw for [`run_native`]; the emitted code
/// returns right after this call (JVMS 2.10: the throw completes the
/// method abruptly).
pub extern "C" fn rt_throw(_ctx: *mut (), kind: i32) -> i32 {
    PENDING_THROW.with(|cell| cell.set(kind));
    0
}

/// Runs one native call and reports an implicit exception the native
/// frame raised through [`rt_throw`] instead of its sentinel return.
pub fn run_native<R>(call: impl FnOnce() -> R) -> Result<R, NativeThrow> {
    PENDING_THROW.with(|cell| cell.set(0));
    let out = call();
    let kind = PENDING_THROW.with(|cell| cell.replace(0));
    if kind == 0 {
        return Ok(out);
    }
    Err(NativeThrow::from_kind(kind)
        .expect("rt_throw kinds come only from this crate's lowerings (NativeThrow::from_kind)"))
}

/// Built-in runtime symbols every native object resolves without a
/// caller-provided table entry (currently [`RT_THROW`]).
pub fn builtin_runtime_symbol(name: &str) -> Option<*const u8> {
    (name == RT_THROW).then(|| {
        let f: extern "C" fn(*mut (), i32) -> i32 = rt_throw;
        f as usize as *const u8
    })
}

/// Whether `inst` is an integer `idiv`/`irem`/`ldiv`/`lrem`, which can
/// raise `ArithmeticException` (JVMS 6.5 idiv) and so needs [`RT_THROW`].
pub(crate) fn needs_throw_exit(inst: &mchyper_ir::IrInst) -> bool {
    matches!(inst.op, IrOp::Div(..) | IrOp::Rem(..)) && inst.ty != IrType::F64
}

/// `const_string` callback: `(user, cp_idx) -> handle_bits`.
pub type ConstStringHookFn = extern "C" fn(user: *mut (), cp_idx: i32) -> i64;
/// `new_obj` callback: `(user, class_cp) -> handle_bits`.
pub type NewObjHookFn = extern "C" fn(user: *mut (), class_cp: i32) -> i64;
/// `array_len` callback: `(user, arr_handle) -> len`.
pub type ArrayLenHookFn = extern "C" fn(user: *mut (), arr: i32) -> i32;
/// `array_get` callback: `(user, arr, idx, ty_tag) -> value_bits`.
pub type ArrayGetHookFn = extern "C" fn(user: *mut (), arr: i32, idx: i32, ty_tag: i32) -> i64;
/// `array_set` callback: `(user, arr, idx, val_bits, ty_tag) -> 0`.
pub type ArraySetHookFn =
    extern "C" fn(user: *mut (), arr: i32, idx: i32, val_bits: i64, ty_tag: i32) -> i32;
/// `new_array` callback: `(user, elem_kind, len) -> handle_bits`.
pub type NewArrayHookFn = extern "C" fn(user: *mut (), elem_kind: i32, len: i32) -> i64;
/// `invoke_method` callback:
/// `(user, kind, method_cp, argc, a0, a1, a2) -> result_bits`.
pub type InvokeMethodHookFn =
    extern "C" fn(user: *mut (), kind: i32, method_cp: i32, argc: i32, a0: i64, a1: i64, a2: i64) -> i64;

/// Numeric `ty_tag` for an IR type, shared by array trampolines.
pub const fn ir_type_tag(ty: IrType) -> i32 {
    match ty {
        IrType::Void => 0,
        IrType::Bool => 1,
        IrType::I32 => 2,
        IrType::I64 => 3,
        IrType::F64 => 4,
        IrType::Ref => 5,
    }
}

/// Uniform C-ABI of one heap-field trampoline callback:
/// `(user_ctx, obj_handle, field_cp, val_bits) -> result_bits`, where
/// `val_bits` bit-encodes the written value (`I32`/`Bool`/`Ref` as
/// sign/zero-extended `i32`, `I64` raw, `F64` via `to_bits`, null `0`)
/// and the return bit-encodes the read value the same way.
pub type FieldHookFn = extern "C" fn(user: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64;

/// Runtime context native field code dispatches through. The native
/// `ctx` pointer passed to a compiled function points at one of these;
/// its callbacks mutate the real live heap/statics.
#[derive(Debug, Clone, Copy)]
pub struct FieldRuntimeCtx {
    /// Opaque user pointer handed verbatim to each callback.
    pub user: *mut (),
    /// `getfield` callback.
    pub get_field: FieldHookFn,
    /// `putfield` callback.
    pub put_field: FieldHookFn,
    /// `getstatic` callback.
    pub get_static: FieldHookFn,
    /// `putstatic` callback.
    pub put_static: FieldHookFn,
    /// `const_string` callback.
    pub const_string: ConstStringHookFn,
    /// `new_obj` callback.
    pub new_obj: NewObjHookFn,
    /// `array_len` callback.
    pub array_len: ArrayLenHookFn,
    /// `array_get` callback.
    pub array_get: ArrayGetHookFn,
    /// `array_set` callback.
    pub array_set: ArraySetHookFn,
    /// `new_array` callback.
    pub new_array: NewArrayHookFn,
    /// `invoke_method` callback.
    pub invoke_method: InvokeMethodHookFn,
}

/// Alias reflecting the full native runtime context (fields + strings,
/// allocation, arrays, and method-call trampolines).
pub type NativeRuntimeCtx = FieldRuntimeCtx;

/// `getfield` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_get_field(ctx: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    dispatch_field(ctx, obj, field_cp, val_bits, |c| c.get_field)
}

/// `putfield` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_put_field(ctx: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    dispatch_field(ctx, obj, field_cp, val_bits, |c| c.put_field)
}

/// `getstatic` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_get_static(ctx: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    dispatch_field(ctx, obj, field_cp, val_bits, |c| c.get_static)
}

/// `putstatic` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_put_static(ctx: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    dispatch_field(ctx, obj, field_cp, val_bits, |c| c.put_static)
}

/// `const_string` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_const_string(ctx: *mut (), cp_idx: i32) -> i64 {
    dispatch_ctx(ctx, |c| (c.const_string)(c.user, cp_idx))
}

/// `new_obj` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_new_obj(ctx: *mut (), class_cp: i32) -> i64 {
    dispatch_ctx(ctx, |c| (c.new_obj)(c.user, class_cp))
}

/// `array_len` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_array_len(ctx: *mut (), arr: i32) -> i32 {
    dispatch_ctx(ctx, |c| (c.array_len)(c.user, arr))
}

/// `array_get` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_array_get(ctx: *mut (), arr: i32, idx: i32, ty_tag: i32) -> i64 {
    dispatch_ctx(ctx, |c| (c.array_get)(c.user, arr, idx, ty_tag))
}

/// `array_set` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_array_set(ctx: *mut (), arr: i32, idx: i32, val_bits: i64, ty_tag: i32) -> i32 {
    dispatch_ctx(ctx, |c| (c.array_set)(c.user, arr, idx, val_bits, ty_tag))
}

/// `new_array` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_new_array(ctx: *mut (), elem_kind: i32, len: i32) -> i64 {
    dispatch_ctx(ctx, |c| (c.new_array)(c.user, elem_kind, len))
}

/// `invoke_method` trampoline linked into JIT-compiled native code.
pub extern "C" fn rt_invoke_method(
    ctx: *mut (),
    kind: i32,
    method_cp: i32,
    argc: i32,
    a0: i64,
    a1: i64,
    a2: i64,
) -> i64 {
    dispatch_ctx(ctx, |c| (c.invoke_method)(c.user, kind, method_cp, argc, a0, a1, a2))
}

fn dispatch_ctx<R: Copy + Default>(ctx: *mut (), f: impl FnOnce(&FieldRuntimeCtx) -> R) -> R {
    if ctx.is_null() {
        return R::default();
    }
    // SAFETY: by contract `ctx` points at a live `FieldRuntimeCtx`
    // for the duration of the native call.
    let runtime = unsafe { &*ctx.cast::<FieldRuntimeCtx>() };
    f(runtime)
}

fn field_trampoline_ptr(name: &str) -> *const u8 {
    if let Some(ptr) = builtin_runtime_symbol(name) {
        return ptr;
    }
    match name {
        RT_CONST_STRING => {
            let f: ConstStringHookFn = rt_const_string;
            f as usize as *const u8
        }
        RT_NEW_OBJ => {
            let f: NewObjHookFn = rt_new_obj;
            f as usize as *const u8
        }
        RT_ARRAY_LEN => {
            let f: ArrayLenHookFn = rt_array_len;
            f as usize as *const u8
        }
        RT_ARRAY_GET => {
            let f: ArrayGetHookFn = rt_array_get;
            f as usize as *const u8
        }
        RT_ARRAY_SET => {
            let f: ArraySetHookFn = rt_array_set;
            f as usize as *const u8
        }
        RT_NEW_ARRAY => {
            let f: NewArrayHookFn = rt_new_array;
            f as usize as *const u8
        }
        RT_INVOKE_METHOD => {
            let f: InvokeMethodHookFn = rt_invoke_method;
            f as usize as *const u8
        }
        _ => {
            let func: FieldHookFn = match name {
                RT_GET_FIELD => rt_get_field,
                RT_PUT_FIELD => rt_put_field,
                RT_GET_STATIC => rt_get_static,
                _ => rt_put_static,
            };
            func as usize as *const u8
        }
    }
}

/// Cranelift signature parts (params after `ctx`, return) for one
/// runtime trampoline symbol.
pub(crate) fn rt_signature(
    name: &str,
) -> (Vec<cranelift_codegen::ir::Type>, Option<cranelift_codegen::ir::Type>) {
    use cranelift_codegen::ir::types as ct;
    match name {
        RT_CONST_STRING | RT_NEW_OBJ => (vec![ct::I32], Some(ct::I64)),
        RT_ARRAY_LEN | RT_THROW => (vec![ct::I32], Some(ct::I32)),
        RT_ARRAY_GET => (vec![ct::I32, ct::I32, ct::I32], Some(ct::I64)),
        RT_ARRAY_SET => (vec![ct::I32, ct::I32, ct::I64, ct::I32], Some(ct::I32)),
        RT_NEW_ARRAY => (vec![ct::I32, ct::I32], Some(ct::I64)),
        RT_INVOKE_METHOD => (
            vec![ct::I32, ct::I32, ct::I32, ct::I64, ct::I64, ct::I64],
            Some(ct::I64),
        ),
        _ => (vec![ct::I32, ct::I32, ct::I64], Some(ct::I64)),
    }
}

fn dispatch_field(
    ctx: *mut (),
    obj: i32,
    field_cp: i32,
    val_bits: i64,
    pick: impl FnOnce(&FieldRuntimeCtx) -> FieldHookFn,
) -> i64 {
    if ctx.is_null() {
        return 0;
    }
    // SAFETY: by contract `ctx` points at a live `FieldRuntimeCtx`
    // for the duration of the native call (live loader ctx, parity
    // fake heap, or interpreter ctx).
    let runtime = unsafe { &*ctx.cast::<FieldRuntimeCtx>() };
    pick(runtime)(runtime.user, obj, field_cp, val_bits)
}

/// Converts typed `(id, HostHookFn)` pairs to the raw pointer table
/// [`CraneliftCompiler::with_host_hooks`] consumes.
pub fn fn_hooks_to_ptr_hooks(hooks: &[(u32, HostHookFn)]) -> Vec<(u32, *const u8)> {
    hooks
        .iter()
        .map(|(id, func)| (*id, *func as usize as *const u8))
        .collect()
}

/// Converts a raw pointer hook table back to typed
/// `(id, HostHookFn)` pairs for [`crate::interp::eval_ir_with_ctx`].
/// Every registered hook shares the uniform C-ABI above, so the
/// cast is sound for any table built by [`fn_hooks_to_ptr_hooks`]
/// or a runtime registry using the same signature.
pub fn ptr_hooks_to_fn_hooks(hooks: &[(u32, *const u8)]) -> Vec<(u32, HostHookFn)> {
    hooks
        .iter()
        .map(|(id, ptr)| {
            (
                *id,
                // SAFETY: same uniform C-ABI as above; the pointer
                // came from a `HostHookFn` value in a hook table.
                unsafe { std::mem::transmute::<*const u8, HostHookFn>(*ptr) },
            )
        })
        .collect()
}

/// Merges hook tables in order, keeping the first registration of
/// each hook id and dropping later duplicates (fail-closed callers
/// still reject ids absent from the merged table).
pub fn merge_host_hooks(groups: &[Vec<(u32, *const u8)>]) -> Vec<(u32, *const u8)> {
    let mut merged: Vec<(u32, *const u8)> = Vec::new();
    for group in groups {
        for &(id, ptr) in group {
            if !merged.iter().any(|(existing, _)| *existing == id) {
                merged.push((id, ptr));
            }
        }
    }
    merged
}

/// Registers host/MC runtime thunks (`1..=203`, `301..=334`), the
/// Server Map opt hooks (`402..=411`), and the extended stdlib +
/// capability + energy/fluid/redstone thunks (`501..=515`,
/// `520..=532`, `540..=563`) into one clean hook table covering
/// `1..=563`. Registration is table completeness only: each hook
/// still resolves its own `ctx` type (the MC/extended hooks take a
/// live `*mut McRuntime`; the host/opt hooks take their own context),
/// so compiled code must only invoke hooks whose context it was handed.
pub fn register_mc_and_extended_hooks(
    mc_hooks: Vec<(u32, *const u8)>,
    opt_hooks: Vec<(u32, *const u8)>,
    extended_hooks: Vec<(u32, HostHookFn)>,
) -> Vec<(u32, *const u8)> {
    merge_host_hooks(&[
        mc_hooks,
        opt_hooks,
        fn_hooks_to_ptr_hooks(&extended_hooks),
    ])
}

thread_local! {
    /// Hooks registered on this thread by the most recent
    /// [`CraneliftCompiler::with_host_hooks`] (or cleared by
    /// [`CraneliftCompiler::new`]). Thread-local because
    /// `CraneliftCompiler` is a preserved zero-sized public API:
    /// existing callers construct it as a unit value, so hook state
    /// cannot live in a field. Compilation snapshots this list.
    static HOST_HOOKS: RefCell<Vec<(u32, *const u8)>> = const { RefCell::new(Vec::new()) };
    /// Optional fallback dispatcher for unmapped hook ids, set only
    /// by [`CraneliftCompiler::with_host_hooks_and_fallback`]; the
    /// default [`CraneliftCompiler::with_host_hooks`] mode stays
    /// fail-closed (no fallback).
    static HOST_FALLBACK: RefCell<Option<*const u8>> = const { RefCell::new(None) };
}

fn set_host_hooks(hooks: Vec<(u32, *const u8)>) {
    HOST_HOOKS.with(|cell| *cell.borrow_mut() = hooks);
}

fn snapshot_host_hooks() -> Vec<(u32, *const u8)> {
    HOST_HOOKS.with(|cell| cell.borrow().clone())
}

fn set_host_fallback(fallback: Option<*const u8>) {
    HOST_FALLBACK.with(|cell| *cell.borrow_mut() = fallback.filter(|p| !p.is_null()));
}

fn snapshot_host_fallback() -> Option<*const u8> {
    HOST_FALLBACK.with(|cell| *cell.borrow())
}

/// Why native compilation (or a native call) refused. Fail-closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitError {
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
    /// The requested call does not match the compiled return type.
    WrongReturnType {
        /// Return type the caller asked for.
        expected: IrType,
        /// Return type the function was compiled with.
        actual: IrType,
    },
    /// The native call completed abruptly with a Java exception
    /// (JVMS 2.10); no return value exists.
    JavaThrow(NativeThrow),
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFunction(name) => write!(f, "function `{name}` has no blocks"),
            Self::UndefinedValue(v) => write!(f, "undefined SSA value {}", v.get()),
            Self::TypeMismatch(msg) => write!(f, "type mismatch: {msg}"),
            Self::MissingResult => write!(f, "defining instruction has no result value"),
            Self::MissingRet(name) => write!(f, "function `{name}` has no Ret"),
            Self::UnsupportedOp(msg) => write!(f, "unsupported operation: {msg}"),
            Self::Cranelift(msg) => write!(f, "cranelift: {msg}"),
            Self::WrongReturnType { expected, actual } => {
                write!(f, "expected {expected:?} return, compiled as {actual:?}")
            }
            Self::JavaThrow(thrown) => write!(f, "java exception {thrown}"),
        }
    }
}

impl std::error::Error for JitError {}

fn module_err<E: fmt::Display>(e: E) -> JitError {
    JitError::Cranelift(e.to_string())
}

fn cranelift_type(ty: IrType) -> Result<types::Type, JitError> {
    match ty {
        IrType::I32 => Ok(types::I32),
        IrType::I64 => Ok(types::I64),
        IrType::F64 => Ok(types::F64),
        // Booleans cross the ABI as i8 (0/1); Cranelift's b1 is not an ABI type.
        IrType::Bool => Ok(types::I8),
        // Reference handles cross the host ABI as opaque i32 ids.
        IrType::Ref => Ok(types::I32),
        other => Err(JitError::UnsupportedOp(format!("native type {other:?}"))),
    }
}

/// Width rank for integer-like IR types (`Bool` < `I32`/`Ref` < `I64`);
/// `F64`/`Void` are not integer-like.
fn int_rank(ty: IrType) -> Option<u8> {
    match ty {
        IrType::Bool => Some(0),
        IrType::I32 | IrType::Ref => Some(1),
        IrType::I64 => Some(2),
        IrType::F64 | IrType::Void => None,
    }
}

/// The wider of two integer-like types, as a concrete compute type
/// (both-`Bool` computes in `I32`).
fn wider_int_type(a: IrType, b: IrType) -> Option<IrType> {
    let (ra, rb) = (int_rank(a)?, int_rank(b)?);
    Some(match ra.max(rb) {
        2 => IrType::I64,
        _ => IrType::I32,
    })
}

fn ret_type(ty: IrType) -> Result<Option<types::Type>, JitError> {
    match ty {
        IrType::Void => Ok(None),
        IrType::Bool | IrType::I32 | IrType::I64 | IrType::F64 | IrType::Ref => {
            Ok(Some(cranelift_type(ty)?))
        }
    }
}

/// A live, callable native function. Owning the [`JITModule`] keeps the
/// executable memory alive for exactly this struct's lifetime; dropping
/// it frees the code. `code_ptr` is only valid while `self` lives.
pub struct CompiledNativeFn {
    module: JITModule,
    /// Pointer to the finalized native machine code.
    pub code_ptr: *const u8,
    /// The function's declared return type.
    pub ret: IrType,
    /// Emitted native machine-code length in bytes (> 0 on success).
    pub machine_code_bytes: usize,
    /// Whether the native signature starts with a host `ctx` pointer
    /// (compiled via `compile_with_ctx`, or inferred for param/host
    /// functions through `compile_executable`).
    pub has_ctx: bool,
    /// Number of `i32` parameters after `ctx` (0 for legacy signatures).
    pub param_count: usize,
    /// True when a `Void` function was compiled via `compile_with_ctx`:
    /// its native signature returns `i32` and `RetVoid` yields `0`, so
    /// `call_ctx_*` deterministically returns `Ok(0)`.
    ret_void_zero: bool,
    /// True for the uniform scalar ABI emitted by
    /// [`CraneliftCompiler::compile_scalar`]: all parameters and the
    /// return value are marshaled through `u64` words via
    /// [`CompiledNativeFn::call_native_jvalues`].
    pub scalar_abi: bool,
    /// Declared IR types of the parameters, in `Param(idx)` order.
    pub param_types: Vec<IrType>,
}

// SAFETY: a `CompiledNativeFn` owns finalized, immutable JIT code and
// its `JITModule` (whose executable memory provider is itself `Send`).
// Moving the value between threads is sound; calls only read the code.
// SAFETY: JITModule's finalized code buffer is immutable RX memory and
// contains no thread-local mutable state during execution.
unsafe impl Send for CompiledNativeFn {}
unsafe impl Sync for CompiledNativeFn {}

impl fmt::Debug for CompiledNativeFn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledNativeFn")
            .field("code_ptr", &self.code_ptr)
            .field("ret", &self.ret)
            .field("machine_code_bytes", &self.machine_code_bytes)
            .field("has_ctx", &self.has_ctx)
            .field("param_count", &self.param_count)
            .field("ret_void_zero", &self.ret_void_zero)
            .field("scalar_abi", &self.scalar_abi)
            .field("param_types", &self.param_types)
            .finish_non_exhaustive()
    }
}

/// Runs a native call, turning an implicit exception it raised into
/// [`JitError::JavaThrow`].
fn native_result<R>(call: impl FnOnce() -> R) -> Result<R, JitError> {
    run_native(call).map_err(JitError::JavaThrow)
}

impl CompiledNativeFn {
    /// The owning JIT module; it keeps the executable memory behind
    /// `code_ptr` alive for exactly this value's lifetime.
    pub const fn module(&self) -> &JITModule {
        &self.module
    }

    fn require_legacy(&self) -> Result<(), JitError> {
        if self.scalar_abi {
            return Err(JitError::UnsupportedOp(
                "function uses the scalar ABI; use call_native_jvalues".into(),
            ));
        }
        if self.has_ctx {
            return Err(JitError::UnsupportedOp(
                "function takes a ctx/parameter signature; use call_ctx_*".into(),
            ));
        }
        Ok(())
    }

    /// Calls the native function, which must return `I32`.
    pub fn call_i32(&self) -> Result<i32, JitError> {
        self.require_legacy()?;
        if self.ret != IrType::I32 {
            return Err(JitError::WrongReturnType {
                expected: IrType::I32,
                actual: self.ret,
            });
        }
        // SAFETY: module is alive (owned by self), code is finalized native
        // code with a SystemV i32() -> i32 signature matching the ABI.
        let f: extern "C" fn() -> i32 = unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f())
    }

    /// Calls the native function, which must return `Bool` (ABI i8 != 0).
    pub fn call_bool(&self) -> Result<bool, JitError> {
        self.require_legacy()?;
        if self.ret != IrType::Bool {
            return Err(JitError::WrongReturnType {
                expected: IrType::Bool,
                actual: self.ret,
            });
        }
        // SAFETY: as call_i32; bool functions are emitted returning i8 0/1.
        let f: extern "C" fn() -> i8 = unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f() != 0)
    }

    fn require_ctx(&self, params: usize) -> Result<(), JitError> {
        if self.scalar_abi {
            return Err(JitError::UnsupportedOp(
                "function uses the scalar ABI; use call_native_jvalues".into(),
            ));
        }
        if !self.has_ctx || self.param_count != params {
            return Err(JitError::UnsupportedOp(format!(
                "function compiled with {} i32 params (ctx={}); call_ctx_{params} does not match",
                self.param_count, self.has_ctx
            )));
        }
        // `Void` functions compiled with ctx return a synthetic i32 `0`
        // on RetVoid (see `ret_void_zero`), so call_ctx_* yields Ok(0).
        if self.ret != IrType::I32 && !(self.ret == IrType::Void && self.ret_void_zero) {
            return Err(JitError::WrongReturnType {
                expected: IrType::I32,
                actual: self.ret,
            });
        }
        Ok(())
    }

    /// Calls a `ctx`-signature native function with no `i32` parameters.
    pub fn call_ctx_0(&self, ctx: *mut ()) -> Result<i32, JitError> {
        self.require_ctx(0)?;
        // SAFETY: module alive; signature is extern "C" fn(*mut ()) -> i32.
        let f: extern "C" fn(*mut ()) -> i32 = unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f(ctx))
    }

    /// Calls a `ctx`-signature native function with one `i32` parameter.
    pub fn call_ctx_1(&self, ctx: *mut (), p0: i32) -> Result<i32, JitError> {
        self.require_ctx(1)?;
        // SAFETY: module alive; signature is fn(*mut (), i32) -> i32.
        let f: extern "C" fn(*mut (), i32) -> i32 = unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f(ctx, p0))
    }

    /// Calls a `ctx`-signature native function with two `i32` parameters.
    pub fn call_ctx_2(&self, ctx: *mut (), p0: i32, p1: i32) -> Result<i32, JitError> {
        self.require_ctx(2)?;
        // SAFETY: module alive; signature is fn(*mut (), i32, i32) -> i32.
        let f: extern "C" fn(*mut (), i32, i32) -> i32 =
            unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f(ctx, p0, p1))
    }

    /// Calls a `ctx`-signature native function with three `i32` parameters.
    pub fn call_ctx_3(&self, ctx: *mut (), p0: i32, p1: i32, p2: i32) -> Result<i32, JitError> {
        self.require_ctx(3)?;
        // SAFETY: module alive; signature is fn(*mut (), i32, i32, i32) -> i32.
        let f: extern "C" fn(*mut (), i32, i32, i32) -> i32 =
            unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f(ctx, p0, p1, p2))
    }

    /// Calls a `ctx`-signature native function with five `i32` parameters.
    pub fn call_ctx_5(
        &self,
        ctx: *mut (),
        p0: i32,
        p1: i32,
        p2: i32,
        p3: i32,
        p4: i32,
    ) -> Result<i32, JitError> {
        self.require_ctx(5)?;
        // SAFETY: module alive; signature is fn(*mut (), i32 x5) -> i32.
        let f: extern "C" fn(*mut (), i32, i32, i32, i32, i32) -> i32 =
            unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f(ctx, p0, p1, p2, p3, p4))
    }

    /// Calls a `ctx`-signature native function with four `i32` parameters.
    pub fn call_ctx_4(
        &self,
        ctx: *mut (),
        p0: i32,
        p1: i32,
        p2: i32,
        p3: i32,
    ) -> Result<i32, JitError> {
        self.require_ctx(4)?;
        // SAFETY: module alive; signature is fn(*mut (), i32, i32, i32, i32) -> i32.
        let f: extern "C" fn(*mut (), i32, i32, i32, i32) -> i32 =
            unsafe { std::mem::transmute(self.code_ptr) };
        native_result(|| f(ctx, p0, p1, p2, p3))
    }

    /// Calls a scalar-ABI native function with mixed `JValue` arguments
    /// (`I32`/`I64`/`F64`/`Bool`/`Ref` up to 5 params) and returns the typed
    /// `JValue` result (`None` for `Void`).
    pub fn call_native_jvalues(
        &self,
        ctx: *mut (),
        args: &[JValue],
    ) -> Result<Option<JValue>, JitError> {
        if !self.scalar_abi {
            return Err(JitError::UnsupportedOp(
                "call_native_jvalues requires a scalar-ABI compiled function".into(),
            ));
        }
        if args.len() != self.param_types.len() {
            return Err(JitError::TypeMismatch(format!(
                "native call expects {} args, got {}",
                self.param_types.len(),
                args.len()
            )));
        }
        let mut words = [0u64; 5];
        for (i, (ty, arg)) in self.param_types.iter().zip(args).enumerate() {
            words[i] = match (ty, arg) {
                (IrType::Bool, JValue::I32(x)) => u64::from(*x != 0),
                (IrType::Bool, JValue::I64(x)) => u64::from(*x != 0),
                (IrType::Bool, JValue::Null) => 0,
                (IrType::I32, JValue::I32(x)) => u64::from(*x as u32),
                (IrType::Ref, JValue::I32(x)) => u64::from(*x as u32),
                (IrType::Ref, JValue::Ref(handle)) => u64::from(handle.0 as u32),
                (IrType::Ref, JValue::Null) => 0,
                (IrType::I64, JValue::I64(x)) => *x as u64,
                (IrType::I64, JValue::I32(x)) => i64::from(*x) as u64,
                (IrType::F64, JValue::F64(x)) => x.to_bits(),
                (expected, actual) => {
                    return Err(JitError::TypeMismatch(format!(
                        "arg {i}: expected {expected:?}, got {actual:?}"
                    )));
                }
            };
        }
        // SAFETY: module is alive (owned by self); scalar-ABI functions
        // have the fixed extern "C" signature below and finalized code.
        let f: extern "C" fn(*mut (), u64, u64, u64, u64, u64) -> u64 =
            unsafe { std::mem::transmute(self.code_ptr) };
        let raw = native_result(|| f(ctx, words[0], words[1], words[2], words[3], words[4]))?;
        let result = match self.ret {
            IrType::Void => None,
            IrType::Bool => Some(JValue::I32(i32::from(raw != 0))),
            IrType::I32 | IrType::Ref => Some(JValue::I32(raw as u32 as i32)),
            IrType::I64 => Some(JValue::I64(raw as i64)),
            IrType::F64 => Some(JValue::F64(f64::from_bits(raw))),
        };
        Ok(result)
    }
}

/// How the native signature is chosen for one compilation.
#[derive(Debug, Clone)]
enum SigMode {
    /// Infer from the function: legacy `()` signature when it takes no
    /// parameters and calls no host hooks, `ctx` signature otherwise.
    Inferred,
    /// Always `extern "C" fn(ctx, p0, ...) -> ret` with this many params.
    WithCtx(usize),
    /// Uniform scalar ABI: `extern "C" fn(ctx, u64 x5) -> u64` where
    /// each `u64` carries the raw bits of one declared IR parameter.
    Scalar(Vec<IrType>),
}

struct Analysis {
    /// Declared type of every statically defined SSA value.
    value_types: HashMap<IrValue, IrType>,
    /// Highest `Param(idx)` seen, if any.
    max_param: Option<usize>,
    /// Whether any list/host op occurs.
    uses_host: bool,
    /// Hook ids required, in first-use order.
    needed_hooks: Vec<u32>,
    /// Runtime field-trampoline symbols required, in first-use order.
    needed_field_hooks: Vec<&'static str>,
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

fn operands_of(op: &IrOp) -> Vec<IrValue> {
    match op {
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
        | IrOp::CmpThreeWay(a, b, _) => vec![*a, *b],
        IrOp::ArrayLen(v)
        | IrOp::Ret(v)
        | IrOp::ListLen(v)
        | IrOp::Neg(v)
        | IrOp::FNeg(v)
        | IrOp::CastI32ToI64(v)
        | IrOp::CastI64ToI32(v)
        | IrOp::CastI32ToF64(v)
        | IrOp::CastI64ToF64(v)
        | IrOp::CastF64ToI32(v)
        | IrOp::CastF64ToI64(v)
        | IrOp::TruncByte(v)
        | IrOp::TruncChar(v)
        | IrOp::TruncShort(v) => vec![*v],
        IrOp::ListPush { list, elem }
        | IrOp::ListContains { list, elem }
        | IrOp::ListIndexOf { list, elem } => vec![*list, *elem],
        IrOp::GetField { obj, .. } | IrOp::PutStatic { val: obj, .. } => vec![*obj],
        IrOp::PutField { obj, val, .. } => vec![*obj, *val],
        IrOp::ArrayGet { arr, idx } => vec![*arr, *idx],
        IrOp::ArraySet { arr, idx, val } => vec![*arr, *idx, *val],
        IrOp::NewArray { len, .. } => vec![*len],
        IrOp::InvokeMethod { arg0, arg1, arg2, .. } => {
            [*arg0, *arg1, *arg2].into_iter().flatten().collect()
        }
        IrOp::BranchIf { cond, .. } => vec![*cond],
        IrOp::CallHost { arg0, arg1, .. } => [*arg0, *arg1].into_iter().flatten().collect(),
        _ => Vec::new(),
    }
}

fn analyze(func: &IrFunc) -> Result<Analysis, JitError> {
    if func.blocks.is_empty() {
        return Err(JitError::EmptyFunction(func.name.clone()));
    }
    let mut block_ids = std::collections::HashSet::new();
    for block in &func.blocks {
        if !block_ids.insert(block.id) {
            return Err(JitError::TypeMismatch(format!(
                "duplicate block id {} in `{}`",
                block.id, func.name
            )));
        }
    }
    // Return type must be ABI-representable before anything else emits.
    ret_type(func.ret).map_err(|_| {
        JitError::UnsupportedOp(format!(
            "return type {:?} for function `{}`",
            func.ret, func.name
        ))
    })?;

    let mut analysis = Analysis {
        value_types: HashMap::new(),
        max_param: None,
        uses_host: false,
        needed_hooks: Vec::new(),
        needed_field_hooks: Vec::new(),
    };
    let mut saw_ret = false;
    for block in &func.blocks {
        if block.insts.is_empty() {
            return Err(JitError::MissingRet(func.name.clone()));
        }
        for (idx, inst) in block.insts.iter().enumerate() {
            let is_terminator = matches!(
                inst.op,
                IrOp::Jump(_) | IrOp::BranchIf { .. } | IrOp::Ret(_) | IrOp::RetVoid
            );
            if is_terminator && idx + 1 != block.insts.len() {
                return Err(JitError::UnsupportedOp(format!(
                    "instructions after terminator in block {} of `{}`",
                    block.id, func.name
                )));
            }
            if is_terminator && idx + 1 == block.insts.len() {
                match inst.op {
                    IrOp::Ret(_) | IrOp::RetVoid => saw_ret = true,
                    IrOp::Jump(target) => {
                        if !block_ids.contains(&target) {
                            return Err(JitError::UnsupportedOp(format!(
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
                            if !block_ids.contains(&target) {
                                return Err(JitError::UnsupportedOp(format!(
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
                    return Err(JitError::UnsupportedOp(format!(
                        "value type {:?} in `{}`",
                        inst.ty, func.name
                    )));
                }
                // The same IrValue may be defined again at a loop back-edge
                // (loop-carried variable) provided the type agrees: one
                // Cranelift Variable per IrValue turns redefinitions into
                // phi nodes. A type-changing redefinition is rejected.
                if let Some(prev) = analysis.value_types.insert(result, inst.ty)
                    && prev != inst.ty
                {
                    return Err(JitError::TypeMismatch(format!(
                        "SSA value {} redefined with type {prev:?} then {:?}",
                        result.get(),
                        inst.ty
                    )));
                }
            }
        }
        // Every block must end in a terminator (checked above per inst);
        // a final non-terminator means control would fall off the block.
        let last = block.insts.last().expect("non-empty block checked");
        if !matches!(
            last.op,
            IrOp::Jump(_) | IrOp::BranchIf { .. } | IrOp::Ret(_) | IrOp::RetVoid
        ) {
            return Err(JitError::MissingRet(func.name.clone()));
        }
    }
    if !saw_ret {
        return Err(JitError::MissingRet(func.name.clone()));
    }
    // Every operand must be defined somewhere in the function.
    for block in &func.blocks {
        for inst in &block.insts {
            for operand in operands_of(&inst.op) {
                if !analysis.value_types.contains_key(&operand) {
                    return Err(JitError::UndefinedValue(operand));
                }
            }
        }
    }
    Ok(analysis)
}

/// Compiles [`IrFunc`]s to real native machine code via Cranelift JIT.
///
/// Zero-sized by preserved API design; host hooks are registered
/// thread-locally by [`CraneliftCompiler::with_host_hooks`] and
/// snapshotted at compile time on the calling thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CraneliftCompiler;

impl CraneliftCompiler {
    /// A compiler with no registered host hooks.
    pub fn new() -> Self {
        set_host_hooks(Vec::new());
        set_host_fallback(None);
        Self
    }

    /// A compiler whose compilations may call the given host hooks.
    /// Each hook is `extern "C" fn(ctx: *mut (), arg0: i32, arg1: i32) -> i32`
    /// addressed by its canonical hook id (see the `HOOK_*` constants).
    /// Replaces any hooks previously registered on this thread.
    /// Fail-closed: a required hook that is not registered rejects the
    /// compilation (no fallback dispatcher is installed).
    pub fn with_host_hooks(hooks: Vec<(u32, *const u8)>) -> Self {
        set_host_hooks(hooks);
        set_host_fallback(None);
        Self
    }

    /// Like [`Self::with_host_hooks`], but any required hook id without
    /// an explicit registration is routed to `fallback`, a pure-Rust
    /// dispatcher thunk with the same
    /// `extern "C" fn(*mut (), i32, i32) -> i32` signature. This lets
    /// arbitrary real mod methods containing unmapped `CallHost` ids
    /// compile natively instead of failing compilation, while the
    /// default `with_host_hooks` mode stays fail-closed. A null
    /// fallback is treated as no fallback.
    pub fn with_host_hooks_and_fallback(
        hooks: Vec<(u32, *const u8)>,
        fallback: *const u8,
    ) -> Self {
        set_host_hooks(hooks);
        set_host_fallback(Some(fallback));
        Self
    }

    /// A compiler with the full MC runtime + Server Map opt +
    /// extended stdlib/capability/energy/fluid/redstone hook ranges
    /// (`1..=563`, including `301..=334`, `402..=411`, `501..=563`)
    /// registered; see [`register_mc_and_extended_hooks`]. Fail-closed
    /// as [`Self::with_host_hooks`]: a required hook absent from the
    /// merged table rejects compilation.
    pub fn with_mc_and_extended_hooks(
        mc_hooks: Vec<(u32, *const u8)>,
        opt_hooks: Vec<(u32, *const u8)>,
        extended_hooks: Vec<(u32, HostHookFn)>,
    ) -> Self {
        Self::with_host_hooks(register_mc_and_extended_hooks(
            mc_hooks,
            opt_hooks,
            extended_hooks,
        ))
    }

    /// Lowers `func` to Cranelift IR, compiles it to native host code,
    /// and returns the live callable function (zero JVM).
    ///
    /// Zero-parameter, zero-host functions keep the legacy
    /// `extern "C" fn() -> ret` signature ([`CompiledNativeFn::call_i32`] /
    /// [`CompiledNativeFn::call_bool`]). Functions using `Param` or host
    /// calls get the `ctx` signature inferred from their largest
    /// `Param(idx)` and are called via `call_ctx_*`.
    pub fn compile_executable(&self, func: &IrFunc) -> Result<CompiledNativeFn, JitError> {
        self.compile_impl(func, SigMode::Inferred)
    }

    /// Compiles `func` with signature
    /// `extern "C" fn(ctx: *mut (), p0: i32, ...) -> ret` supporting
    /// `0..=5` `i32` parameters. Call via `call_ctx_*`.
    pub fn compile_with_ctx(
        &self,
        func: &IrFunc,
        param_count: usize,
    ) -> Result<CompiledNativeFn, JitError> {
        if param_count > 5 {
            return Err(JitError::UnsupportedOp(format!(
                "param_count {param_count} exceeds supported maximum 5"
            )));
        }
        self.compile_impl(func, SigMode::WithCtx(param_count))
    }

    /// Compiles `func` with the uniform scalar ABI
    /// `extern "C" fn(ctx: *mut (), u64 x5) -> u64`, where each `u64`
    /// carries the raw bits of one declared parameter type
    /// (`Bool`/`I32`/`I64`/`F64`/`Ref`, up to 5 params so instance
    /// methods carry `this` plus four declared params). Call via
    /// [`CompiledNativeFn::call_native_jvalues`].
    pub fn compile_scalar(
        &self,
        func: &IrFunc,
        param_types: &[IrType],
    ) -> Result<CompiledNativeFn, JitError> {
        if param_types.len() > 5 {
            return Err(JitError::UnsupportedOp(format!(
                "param count {} exceeds supported maximum 5",
                param_types.len()
            )));
        }
        self.compile_impl(func, SigMode::Scalar(param_types.to_vec()))
    }

    fn compile_impl(&self, func: &IrFunc, mode: SigMode) -> Result<CompiledNativeFn, JitError> {
        let analysis = analyze(func)?;
        let (has_ctx, param_count, scalar_abi, param_types, synthetic_void_ret) = match mode {
            SigMode::WithCtx(n) => (true, n, false, vec![IrType::I32; n], true),
            SigMode::Inferred if analysis.max_param.is_some() || analysis.uses_host => {
                let n = analysis.max_param.map_or(0, |m| m + 1);
                (true, n, false, vec![IrType::I32; n], false)
            }
            SigMode::Inferred => (false, 0, false, Vec::new(), false),
            SigMode::Scalar(params) => {
                let n = params.len();
                (true, n, true, params, false)
            }
        };
        if let Some(max) = analysis.max_param
            && max >= param_count
        {
            return Err(JitError::UnsupportedOp(format!(
                "Param({max}) used but signature carries {param_count} params in `{}`",
                func.name
            )));
        }
        if scalar_abi {
            for block in &func.blocks {
                for inst in &block.insts {
                    if let IrOp::Param(idx) = inst.op {
                        let idx = usize::try_from(idx).unwrap_or(usize::MAX);
                        let Some(expected) = param_types.get(idx).copied() else {
                            return Err(JitError::UnsupportedOp(format!(
                                "Param({idx}) has no scalar signature parameter in `{}`",
                                func.name
                            )));
                        };
                        if inst.ty != expected {
                            return Err(JitError::TypeMismatch(format!(
                                "Param({idx}) declared {:?}, scalar signature has {:?}",
                                inst.ty, expected
                            )));
                        }
                    }
                }
            }
        }
        let hooks = snapshot_host_hooks();
        let fallback = snapshot_host_fallback();
        for hook in &analysis.needed_hooks {
            if !hooks.iter().any(|(id, _)| id == hook) && fallback.is_none() {
                return Err(JitError::UnsupportedOp(format!(
                    "host hook {hook} required by `{}` is not registered",
                    func.name
                )));
            }
        }
        // Void functions under an explicit ctx signature return a
        // synthetic i32 0 on RetVoid so call_ctx_* yields Ok(0).
        let ret_void_zero = synthetic_void_ret && func.ret == IrType::Void;
        let effective_ret = if ret_void_zero {
            IrType::I32
        } else {
            func.ret
        };

        let mut flag_builder = settings::builder();
        flag_builder
            .set("use_colocated_libcalls", "false")
            .map_err(module_err)?;
        let is_pic = if cfg!(target_arch = "x86_64") {
            "true"
        } else {
            "false"
        };
        flag_builder.set("is_pic", is_pic).map_err(module_err)?;
        let isa_builder = cranelift_native::builder().map_err(module_err)?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(module_err)?;
        let pointer_ty = isa.pointer_type();

        let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
        for hook in &analysis.needed_hooks {
            let ptr = hooks
                .iter()
                .find(|(id, _)| id == hook)
                .map(|(_, p)| *p)
                .or(fallback)
                .expect("needed hook registered or fallback installed above");
            builder.symbol(format!("mchyper_host_{hook}"), ptr);
        }
        for field_hook in &analysis.needed_field_hooks {
            let ptr = field_trampoline_ptr(field_hook);
            builder.symbol((*field_hook).to_owned(), ptr);
        }
        let mut module = JITModule::new(builder);

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let sym = format!("mchyper_{n}");
        let mut sig = module.make_signature();
        if scalar_abi {
            sig.params.push(AbiParam::new(pointer_ty));
            for _ in 0..5 {
                sig.params.push(AbiParam::new(types::I64));
            }
            sig.returns.push(AbiParam::new(types::I64));
        } else {
            if has_ctx {
                sig.params.push(AbiParam::new(pointer_ty));
                for _ in 0..param_count {
                    sig.params.push(AbiParam::new(types::I32));
                }
            }
            if let Some(ret_ty) = ret_type(effective_ret)? {
                sig.returns.push(AbiParam::new(ret_ty));
            }
        }
        let func_id = module
            .declare_function(&sym, Linkage::Local, &sig)
            .map_err(module_err)?;

        // Declare every needed host hook as an import in this module.
        let mut hook_func_ids: HashMap<u32, cranelift_module::FuncId> = HashMap::new();
        for hook in &analysis.needed_hooks {
            let mut hook_sig = module.make_signature();
            hook_sig.params.push(AbiParam::new(pointer_ty));
            hook_sig.params.push(AbiParam::new(types::I32));
            hook_sig.params.push(AbiParam::new(types::I32));
            hook_sig.returns.push(AbiParam::new(types::I32));
            let hook_id = module
                .declare_function(&format!("mchyper_host_{hook}"), Linkage::Import, &hook_sig)
                .map_err(module_err)?;
            hook_func_ids.insert(*hook, hook_id);
        }
        // Declare every needed runtime trampoline as an import with its
        // uniform C-ABI signature (see `rt_signature`).
        let mut field_func_ids: HashMap<&'static str, cranelift_module::FuncId> = HashMap::new();
        for field_hook in &analysis.needed_field_hooks {
            let mut hook_sig = module.make_signature();
            hook_sig.params.push(AbiParam::new(pointer_ty));
            let (params, ret) = rt_signature(field_hook);
            for param in params {
                hook_sig.params.push(AbiParam::new(param));
            }
            if let Some(ret) = ret {
                hook_sig.returns.push(AbiParam::new(ret));
            }
            let hook_id = module
                .declare_function(field_hook, Linkage::Import, &hook_sig)
                .map_err(module_err)?;
            field_func_ids.insert(field_hook, hook_id);
        }

        let mut ctx = module.make_context();
        ctx.func.signature = sig;
        ctx.func.name = UserFuncName::user(0, func_id.as_u32());
        let mut hook_refs: HashMap<u32, FuncRef> = HashMap::new();
        for (hook, module_id) in &hook_func_ids {
            let fref = module.declare_func_in_func(*module_id, &mut ctx.func);
            hook_refs.insert(*hook, fref);
        }
        let mut field_refs: HashMap<&'static str, FuncRef> = HashMap::new();
        for (name, module_id) in &field_func_ids {
            let fref = module.declare_func_in_func(*module_id, &mut ctx.func);
            field_refs.insert(name, fref);
        }

        let mut func_ctx = FunctionBuilderContext::new();
        {
            let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut func_ctx);
            // One Cranelift block per IR block, up front.
            let mut blocks: HashMap<u32, Block> = HashMap::new();
            let mut ordered_blocks: Vec<Block> = Vec::with_capacity(func.blocks.len());
            for block in &func.blocks {
                let cb = bcx.create_block();
                blocks.insert(block.id, cb);
                ordered_blocks.push(cb);
            }
            // One Cranelift SSA variable per IR value: loop-carried and
            // cross-block values become phi nodes automatically.
            let mut vars: HashMap<IrValue, Variable> = HashMap::new();
            for (value, ty) in &analysis.value_types {
                let var = bcx.declare_var(cranelift_type(*ty)?);
                vars.insert(*value, var);
            }
            // Function parameters are the entry block's parameters.
            let entry_block = ordered_blocks[0];
            let mut ctx_val: Option<Value> = None;
            let mut param_vals: Vec<Value> = Vec::new();
            if has_ctx {
                ctx_val = Some(bcx.append_block_param(entry_block, pointer_ty));
                if scalar_abi {
                    for _ in 0..5 {
                        param_vals.push(bcx.append_block_param(entry_block, types::I64));
                    }
                } else {
                    for _ in 0..param_count {
                        param_vals.push(bcx.append_block_param(entry_block, types::I32));
                    }
                }
            }

            {
                let mut lowerer = Lowerer {
                    bcx: &mut bcx,
                    types: &analysis.value_types,
                    vars: &vars,
                    blocks: &blocks,
                    hook_refs: &hook_refs,
                    field_refs: &field_refs,
                    ctx_val,
                    param_vals: &param_vals,
                    func_ret: func.ret,
                    ret_void_zero,
                    scalar_abi,
                    param_count,
                    pointer_ty,
                };
                for (block, cblock) in func.blocks.iter().zip(&ordered_blocks) {
                    lowerer.bcx.switch_to_block(*cblock);
                    for inst in &block.insts {
                        lowerer.lower(inst)?;
                    }
                }
            }
            bcx.seal_all_blocks();
            bcx.finalize(module.target_config());
        }
        module
            .define_function(func_id, &mut ctx)
            .map_err(module_err)?;
        let machine_code_bytes = ctx
            .compiled_code()
            .map(|c| c.code_buffer().len())
            .filter(|n| *n > 0)
            .ok_or_else(|| JitError::Cranelift("no compiled code buffer".into()))?;
        module.clear_context(&mut ctx);
        module.finalize_definitions().map_err(module_err)?;
        let code_ptr = module.get_finalized_function(func_id);
        if code_ptr.is_null() {
            return Err(JitError::Cranelift("null finalized code pointer".into()));
        }
        Ok(CompiledNativeFn {
            module,
            code_ptr,
            ret: func.ret,
            machine_code_bytes,
            has_ctx,
            param_count,
            ret_void_zero,
            scalar_abi,
            param_types,
        })
    }
}

impl Compiler for CraneliftCompiler {
    fn compile(&self, unit: &CompileUnit) -> CompileResult {
        match self.compile_executable(&unit.func) {
            Ok(compiled) => CompileResult::Compiled {
                instruction_count: compiled.machine_code_bytes,
            },
            Err(e) => CompileResult::Rejected {
                reason: e.to_string(),
            },
        }
    }
}

struct Lowerer<'a, 'b> {
    bcx: &'b mut FunctionBuilder<'a>,
    types: &'b HashMap<IrValue, IrType>,
    vars: &'b HashMap<IrValue, Variable>,
    blocks: &'b HashMap<u32, Block>,
    hook_refs: &'b HashMap<u32, FuncRef>,
    field_refs: &'b HashMap<&'static str, FuncRef>,
    ctx_val: Option<Value>,
    param_vals: &'b [Value],
    func_ret: IrType,
    ret_void_zero: bool,
    scalar_abi: bool,
    param_count: usize,
    pointer_ty: types::Type,
}

impl Lowerer<'_, '_> {
    fn operand(&mut self, v: IrValue) -> Result<(IrType, Value), JitError> {
        let ty = self
            .types
            .get(&v)
            .copied()
            .ok_or(JitError::UndefinedValue(v))?;
        let var = self
            .vars
            .get(&v)
            .copied()
            .ok_or(JitError::UndefinedValue(v))?;
        Ok((ty, self.bcx.use_var(var)))
    }

    fn operand_i32(&mut self, v: IrValue) -> Result<Value, JitError> {
        let (ty, value) = self.operand(v)?;
        Ok(match ty {
            IrType::I32 | IrType::Ref => value,
            IrType::Bool => self.bcx.ins().uextend(types::I32, value),
            IrType::I64 => self.bcx.ins().ireduce(types::I32, value),
            IrType::F64 => self.bcx.ins().fcvt_to_sint(types::I32, value),
            other => {
                return Err(JitError::TypeMismatch(format!(
                    "expected integer operand for host arg, found {other:?}"
                )));
            }
        })
    }

    fn define(&mut self, result: Option<IrValue>, value: Value) -> Result<(), JitError> {
        let result = result.ok_or(JitError::MissingResult)?;
        let var = self
            .vars
            .get(&result)
            .copied()
            .ok_or(JitError::UndefinedValue(result))?;
        self.bcx.def_var(var, value);
        Ok(())
    }

    fn require_ty(&self, declared: IrType, expected: IrType, what: &str) -> Result<(), JitError> {
        if declared != expected {
            return Err(JitError::TypeMismatch(format!(
                "{what} declared {declared:?}, expected {expected:?}"
            )));
        }
        Ok(())
    }

    /// Converts an `i32` host-hook result to the declared result type
    /// (Bool as i8 0/1, I64 sign-extended, F64 as 0.0 — the i32 host
    /// ABI carries no f64 bits; I32/Ref pass through).
    fn convert_host_result(&mut self, ty: IrType, raw: Value) -> Value {
        match ty {
            IrType::Bool => self.bool_from_i32(raw),
            IrType::I64 => self.bcx.ins().sextend(types::I64, raw),
            IrType::F64 => self.bcx.ins().f64const(0.0),
            _ => raw,
        }
    }

    /// Widens an integer-like operand (`Bool`/`I32`/`I64`/`Ref`, JVM
    /// locals are untyped words) to `target` width. Same-width values
    /// pass through unchanged.
    fn widen_int(&mut self, ty: IrType, value: Value, target: IrType) -> Value {
        if ty == target || cranelift_type(ty) == cranelift_type(target) {
            return value;
        }
        match (ty, target) {
            (_, IrType::I64) if ty == IrType::Bool => {
                self.bcx.ins().uextend(types::I64, value)
            }
            (_, IrType::I64) => self.bcx.ins().sextend(types::I64, value),
            (_, IrType::I32) => self.bcx.ins().uextend(types::I32, value),
            _ => value,
        }
    }

    /// Converts a computed integer value to the declared result type,
    /// widening or narrowing as needed.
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
        // Narrowing (e.g. computed i32 -> Bool i8).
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

    fn host_call(&mut self, hook_id: u32, arg0: Value, arg1: Value) -> Result<Value, JitError> {
        let fref = self.hook_refs.get(&hook_id).copied().ok_or_else(|| {
            JitError::UnsupportedOp(format!("host hook {hook_id} not registered"))
        })?;
        let ctx = self.ctx_val.ok_or_else(|| {
            JitError::UnsupportedOp("host call in a function without a ctx signature".into())
        })?;
        let call = self.bcx.ins().call(fref, &[ctx, arg0, arg1]);
        Ok(self.bcx.func.dfg.first_result(call))
    }

    /// Bit-encodes a typed operand for a field trampoline: `I32`/
    /// `Ref` sign-extended, `Bool` zero-extended, `I64` raw, `F64`
    /// via bitcast to its `u64` pattern.
    fn operand_bits_i64(&mut self, v: IrValue) -> Result<Value, JitError> {
        let (ty, value) = self.operand(v)?;
        Ok(match ty {
            IrType::I64 => value,
            IrType::F64 => self.bcx.ins().bitcast(types::I64, MemFlagsData::new(), value),
            IrType::Bool => self.bcx.ins().uextend(types::I64, value),
            IrType::I32 | IrType::Ref => self.bcx.ins().sextend(types::I64, value),
            other => {
                return Err(JitError::TypeMismatch(format!(
                    "field value operand type {other:?}"
                )));
            }
        })
    }

    /// Decodes trampoline `i64` result bits into the declared type.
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
    ) -> Result<Value, JitError> {
        let fref = self.field_refs.get(name).copied().ok_or_else(|| {
            JitError::UnsupportedOp(format!("field trampoline {name} not declared"))
        })?;
        let ctx = self.ctx_val.ok_or_else(|| {
            JitError::UnsupportedOp("field access in a function without a ctx signature".into())
        })?;
        let cp = self.bcx.ins().iconst(types::I32, i64::from(field_cp));
        let call = self.bcx.ins().call(fref, &[ctx, obj, cp, val_bits]);
        Ok(self.bcx.func.dfg.first_result(call))
    }

    fn rt_call(&mut self, name: &'static str, args: &[Value]) -> Result<Value, JitError> {
        let fref = self.field_refs.get(name).copied().ok_or_else(|| {
            JitError::UnsupportedOp(format!("runtime trampoline {name} not declared"))
        })?;
        let ctx = self.ctx_val.ok_or_else(|| {
            JitError::UnsupportedOp("runtime op in a function without a ctx signature".into())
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

    fn block_of(&self, id: u32) -> Result<Block, JitError> {
        self.blocks
            .get(&id)
            .copied()
            .ok_or_else(|| JitError::UnsupportedOp(format!("unknown block {id}")))
    }

    /// JVMS 6.5 idiv/irem/ldiv/lrem: a zero divisor throws
    /// `ArithmeticException`, and `MIN / -1` overflows to `MIN` with
    /// remainder `0` (no exception). Zero branches to a cold block that
    /// raises the throw through [`rt_throw`] and returns; otherwise a
    /// `MIN / -1` divisor is replaced by `1`, which yields exactly
    /// `MIN` and `0` without the native overflow trap.
    fn div_rem(&mut self, is_div: bool, ty: IrType, a: Value, b: Value) -> Result<Value, JitError> {
        let cty = cranelift_type(ty)?;
        let min = match cty {
            types::I64 => i64::MIN,
            types::I32 => i64::from(i32::MIN),
            other => {
                return Err(JitError::TypeMismatch(format!("integer div/rem on {other}")));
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
    /// from the function at once (JVMS 2.10 abrupt completion). The
    /// returned word is never observed: [`run_native`] reports the throw.
    fn throw_exit(&mut self, kind: i32) -> Result<(), JitError> {
        let fref = self.field_refs.get(RT_THROW).copied().ok_or_else(|| {
            JitError::UnsupportedOp(format!("runtime trampoline {RT_THROW} not declared"))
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
        } else if self.ret_void_zero {
            let zero = self.bcx.ins().iconst(types::I32, 0);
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

    /// Coerces an integer-like operand to `target` width (`Bool`/`I32`/
    /// `I64`/`Ref`), preserving low bits for narrowing and extending
    /// signed values when widening.
    fn coerce_int_width(
        &mut self,
        from: IrType,
        value: Value,
        target: IrType,
    ) -> Result<Value, JitError> {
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
                return Err(JitError::TypeMismatch(format!(
                    "cannot coerce {other_from:?} to {other_target:?}"
                )));
            }
        };
        Ok(out)
    }

    fn lower(&mut self, inst: &mchyper_ir::IrInst) -> Result<(), JitError> {
        match inst.op {
            IrOp::ConstBool(b) => {
                self.require_ty(inst.ty, IrType::Bool, "ConstBool")?;
                let v = self.bcx.ins().iconst(types::I8, i64::from(b));
                self.define(inst.result, v)?;
            }
            IrOp::ConstI32(x) => {
                // `Ref` accepts ConstI32 too: lifted `aconst_null` is
                // the i32 handle 0.
                if !matches!(inst.ty, IrType::I32 | IrType::Ref) {
                    return Err(JitError::TypeMismatch(format!(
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
                        return Err(JitError::UnsupportedOp(format!(
                            "Param({idx}) has no scalar signature parameter"
                        )));
                    }
                    let raw = self.param_vals.get(idx).copied().ok_or_else(|| {
                        JitError::UnsupportedOp(format!(
                            "Param({idx}) has no signature parameter"
                        ))
                    })?;
                    let v = match inst.ty {
                        IrType::I32 | IrType::Ref => self.bcx.ins().ireduce(types::I32, raw),
                        IrType::Bool => self.bcx.ins().ireduce(types::I8, raw),
                        IrType::I64 => raw,
                        IrType::F64 => self.bcx.ins().bitcast(types::F64, MemFlagsData::new(), raw),
                        other => {
                            return Err(JitError::TypeMismatch(format!(
                                "Param declared unsupported scalar type {other:?}"
                            )));
                        }
                    };
                    self.define(inst.result, v)?;
                    return Ok(());
                }
                let value = self.param_vals.get(idx).copied().ok_or_else(|| {
                    JitError::UnsupportedOp(format!("Param({idx}) has no signature parameter"))
                })?;
                // Legacy ctx signature params are i32 words; Bool
                // narrows to i8, I64 sign-extends from the i32 word,
                // Ref/I32 pass through. F64 params cannot cross this ABI.
                let v = match inst.ty {
                    IrType::I32 | IrType::Ref => value,
                    IrType::Bool => self.bcx.ins().ireduce(types::I8, value),
                    IrType::I64 => self.bcx.ins().sextend(types::I64, value),
                    other => {
                        return Err(JitError::TypeMismatch(format!(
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
                        return Err(JitError::TypeMismatch(format!(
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
                        return Err(JitError::TypeMismatch(format!(
                            "arithmetic operands {ta:?} and {tb:?}"
                        )));
                    };
                    if int_rank(inst.ty).is_none() {
                        return Err(JitError::TypeMismatch(format!(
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
                        return Err(JitError::TypeMismatch(format!(
                            "div/rem operands {ta:?} and {tb:?}"
                        )));
                    }
                    self.require_ty(inst.ty, IrType::F64, "div/rem result")?;
                    if !is_div {
                        // Cranelift has no frem opcode; f64 remainder
                        // from lifted bytecode arrives via CallHost.
                        return Err(JitError::UnsupportedOp("Rem on F64 operands".into()));
                    }
                    let v = self.bcx.ins().fdiv(av, bv);
                    self.define(inst.result, v)?;
                } else {
                    let Some(compute_ty) = wider_int_type(ta, tb) else {
                        return Err(JitError::TypeMismatch(format!(
                            "div/rem operands {ta:?} and {tb:?}"
                        )));
                    };
                    if int_rank(inst.ty).is_none() {
                        return Err(JitError::TypeMismatch(format!(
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
                        return Err(JitError::TypeMismatch(format!(
                            "comparison operands {ta:?} and {tb:?}"
                        )));
                    }
                } else if let Some(compute_ty) = wider_int_type(ta, tb) {
                    // Mixed integer widths (e.g. Ref null-check against
                    // ConstI32(0), Bool against I32): widen both to the
                    // widest width, matching JVM word semantics.
                    av = self.widen_int(ta, av, compute_ty);
                    bv = self.widen_int(tb, bv, compute_ty);
                } else {
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
                        "bitwise/shift result type {:?}",
                        inst.ty
                    )));
                }
                let (ta, av) = self.operand(a)?;
                let (tb, bv) = self.operand(b)?;
                if !matches!(ta, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool)
                    || !matches!(tb, IrType::I32 | IrType::I64 | IrType::Ref | IrType::Bool)
                {
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                        return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    return Err(JitError::TypeMismatch(format!(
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
                    // Lifted JVM booleans travel as ints: an I32/I64/Ref
                    // operand returned as Bool normalizes (!= 0), and
                    // other integer widths convert safely.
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
                    return Err(JitError::TypeMismatch(format!(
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
                            return Err(JitError::TypeMismatch(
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
                    return Err(JitError::TypeMismatch(format!(
                        "RetVoid in function returning {:?}",
                        self.func_ret
                    )));
                }
                if self.scalar_abi {
                    let zero = self.bcx.ins().iconst(types::I64, 0);
                    self.bcx.ins().return_(&[zero]);
                } else if self.ret_void_zero {
                    // Void under compile_with_ctx: native signature
                    // returns i32, and RetVoid yields 0 so call_ctx_*
                    // returns Ok(0) cleanly.
                    let zero = self.bcx.ins().iconst(types::I32, 0);
                    self.bcx.ins().return_(&[zero]);
                } else {
                    self.bcx.ins().return_(&[]);
                }
            }
            IrOp::GetField { obj, field_cp } => {
                if inst.ty == IrType::Void {
                    return Err(JitError::TypeMismatch("GetField result Void".into()));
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
                    return Err(JitError::TypeMismatch("GetStatic result Void".into()));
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
                    return Err(JitError::TypeMismatch("ArrayGet result Void".into()));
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
                    // Lifted pushes may carry a Bool/I64/F64 result
                    // type; convert the i32 host result to match the
                    // declared variable type instead of defining a
                    // mistyped value.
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
