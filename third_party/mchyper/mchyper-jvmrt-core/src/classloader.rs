//! Pure-Rust JVM mod class loader: loads raw `.class` bytecode
//! directly, builds inherited instance-field layouts and virtual
//! dispatch tables, maintains a `(class, field)` static store, runs
//! each class's `<clinit>` exactly once (superclass first), and
//! executes JVM bytecode with a stack interpreter. Calls to classes
//! that are not loaded (Minecraft / JDK APIs) fail over to native
//! shims registered per `(owner, name, descriptor)`; a shim runs in
//! Rust against the live [`McRuntime`] and may mutate it.

#[path = "intermediary.rs"]
pub mod intermediary;
mod exec;
mod parse;
pub use parse::parse_jvm_class;
use crate::mod_shims::shim_classes::{shim_class_name, shim_class_supertypes};
pub use crate::mod_shims::shim_classes::*;
use parse::{
    AnnVal, Cursor, bind_locals, cp_name_and_type, cp_utf8, default_value, invalid,
    method_param_count, method_return_type, parse_descriptor_param_types, parse_element_value,
};
pub(crate) use parse::{cp_class_name, cp_member_ref, descriptor_param_types};

use crate::heap::{
    ClassId, JValue, ObjHandle, CLASS_ARRAY_LIST, CLASS_BLOCK_POS, CLASS_HASH_MAP, CLASS_ITEM_STACK,
    CLASS_LEVEL, CLASS_OBJECT, CLASS_STRING,
};
use crate::mc_thunks::McRuntime;
use crate::platform_loader::PlatformClassIndex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// A native bridge into [`McRuntime`]: receives the argument values
/// (with the receiver prepended for instance methods) and returns the
/// method result (`None` for `void`).
pub type NativeShimFn =
    Arc<dyn Fn(&mut McRuntime, &[JValue]) -> Result<Option<JValue>, String> + Send + Sync>;

/// Context-aware native bridge: like [`NativeShimFn`], but also gets
/// the live [`ModClassLoader`] so it can re-enter captured lambdas,
/// run class lookups, or dispatch interface calls (streams, holders).
pub type ContextShimFn = Arc<
    dyn Fn(&mut ModClassLoader, &mut McRuntime, &[JValue]) -> Result<Option<JValue>, ClassLoadError>
        + Send
        + Sync,
>;

/// Why loading, linking, or executing a class failed. Mutations before a
/// Java throw remain observable by the handler, even in a different frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassLoadError {
    /// The named class is not loaded.
    ClassNotFound(String),
    /// The named method does not exist (and no shim is registered).
    MethodNotFound(String),
    /// The named field does not exist on the class.
    FieldNotFound(String),
    /// Malformed classfile or unsupported/illegal bytecode.
    InvalidBytecode(String),
    /// Re-entrant `<clinit>` or a cyclic class hierarchy.
    ClinitCycle(String),
    /// A registered native shim returned an error.
    NativeBridgeError(String),
    /// An uncaught Java exception reached the frame boundary.
    JavaException {
        /// Original reference, including fields and identity, for catch/rethrow.
        object: ObjHandle,
        /// JVM internal class name without message text.
        class: String,
        /// Diagnostic detail for the host.
        description: String,
    },
    /// The operand stack was empty when a value was required.
    StackUnderflow,
    /// Execution exceeded the per-frame step budget.
    StepLimitExceeded,
}

impl From<String> for ClassLoadError {
    fn from(error: String) -> Self {
        Self::NativeBridgeError(error)
    }
}

impl std::fmt::Display for ClassLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClassNotFound(name) => write!(f, "class not found: {name}"),
            Self::MethodNotFound(name) => write!(f, "method not found: {name}"),
            Self::FieldNotFound(name) => write!(f, "field not found: {name}"),
            Self::InvalidBytecode(msg) => write!(f, "invalid bytecode: {msg}"),
            Self::ClinitCycle(name) => write!(f, "class initialization cycle: {name}"),
            Self::NativeBridgeError(msg) => write!(f, "native bridge error: {msg}"),
            Self::JavaException { description, .. } => write!(f, "java exception: {description}"),
            Self::StackUnderflow => write!(f, "operand stack underflow"),
            Self::StepLimitExceeded => write!(f, "step limit exceeded"),
        }
    }
}

impl std::error::Error for ClassLoadError {}

/// One constant-pool entry. Index 0 of [`LoadedClass::const_pool`] is
/// a dummy `Unused` slot, and wide entries (`Long`/`Double`) are
/// followed by an `Unused` slot, so pool indices match the file.
#[derive(Debug, Clone, PartialEq)]
pub enum CpEntry {
    /// Padding slot (index 0 and the tail of wide entries).
    Unused,
    /// `CONSTANT_Utf8`.
    Utf8(String),
    /// `CONSTANT_Integer`.
    Integer(i32),
    /// `CONSTANT_Float`.
    Float(f32),
    /// `CONSTANT_Long` (occupies two indices).
    Long(i64),
    /// `CONSTANT_Double` (occupies two indices).
    Double(f64),
    /// `CONSTANT_Class`.
    Class {
        /// Index of the `Utf8` internal class name.
        name_index: u16,
    },
    /// `CONSTANT_String`.
    String {
        /// Index of the `Utf8` string payload.
        string_index: u16,
    },
    /// `CONSTANT_Fieldref`.
    Fieldref {
        /// Index of the `Class` entry.
        class_index: u16,
        /// Index of the `NameAndType` entry.
        name_and_type_index: u16,
    },
    /// `CONSTANT_Methodref`.
    Methodref {
        /// Index of the `Class` entry.
        class_index: u16,
        /// Index of the `NameAndType` entry.
        name_and_type_index: u16,
    },
    /// `CONSTANT_InterfaceMethodref`.
    InterfaceMethodref {
        /// Index of the `Class` entry.
        class_index: u16,
        /// Index of the `NameAndType` entry.
        name_and_type_index: u16,
    },
    /// `CONSTANT_NameAndType`.
    NameAndType {
        /// Index of the `Utf8` member name.
        name_index: u16,
        /// Index of the `Utf8` descriptor.
        descriptor_index: u16,
    },
    /// `CONSTANT_MethodHandle`.
    MethodHandle {
        /// Reference kind byte.
        kind: u8,
        /// Index of the referenced pool entry.
        index: u16,
    },
    /// `CONSTANT_MethodType`.
    MethodType {
        /// Index of the `Utf8` descriptor.
        descriptor_index: u16,
    },
    /// `CONSTANT_Dynamic`.
    Dynamic {
        /// Bootstrap method attribute index.
        bootstrap: u16,
        /// Index of the `NameAndType` entry.
        index: u16,
    },
    /// `CONSTANT_InvokeDynamic`.
    InvokeDynamic {
        /// Bootstrap method attribute index.
        bootstrap: u16,
        /// Index of the `NameAndType` entry.
        index: u16,
    },
    /// `CONSTANT_Module`.
    Module {
        /// Index of the `Utf8` module name.
        index: u16,
    },
    /// `CONSTANT_Package`.
    Package {
        /// Index of the `Utf8` package name.
        index: u16,
    },
}

/// One declared field of a loaded class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldMeta {
    /// Raw RuntimeVisibleAnnotations, interpreted only on reflection.
    pub(crate) visible_annotations: Vec<u8>,
    /// Raw JVM access bits used by java.lang.reflect.Field.
    pub access_flags: u16,
    /// Field name.
    pub name: String,
    /// Field descriptor (e.g. `I`, `Ljava/lang/String;`).
    pub descriptor: String,
    /// Whether the field is `static`.
    pub is_static: bool,
}

/// One `exception_table` entry from a method's `Code` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionHandler {
    /// First covered instruction index (inclusive).
    pub start_pc: u16,
    /// End covered instruction index (exclusive).
    pub end_pc: u16,
    /// Handler instruction index.
    pub handler_pc: u16,
    /// Caught exception class internal name; `None` for `finally`.
    pub catch_type: Option<String>,
}

/// A captured `LambdaMetafactory` target plus its captured arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedLambda {
    /// Target method owner internal name.
    pub owner: String,
    /// Target method name.
    pub name: String,
    /// Target method descriptor.
    pub descriptor: String,
    /// Single-abstract-method name declared by the `invokedynamic` call site.
    pub sam_name: String,
    /// Single-abstract-method descriptor from `LambdaMetafactory` bootstrap arg 0
    /// (e.g. `()Ljava/lang/Object;`), used for spec-compliant primitive boxing/unboxing.
    pub sam_descriptor: String,
    /// Functional interface internal name returned by the `invokedynamic` call site.
    pub interface_name: String,
    /// Method-handle reference kind byte.
    pub ref_kind: u8,
    /// Arguments captured by the `invokedynamic` site.
    pub captured: Vec<JValue>,
}

/// One declared method's bytecode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodCode {
    /// Original method_info flags, including constructor access and varargs.
    pub access_flags: u16,
    /// JVM ACC_PUBLIC bit for reflective access checks.
    pub is_public: bool,
    /// Method name (`<init>` / `<clinit>` for constructors).
    pub name: String,
    /// Method descriptor (e.g. `(II)I`).
    pub descriptor: String,
    /// Whether the method is `static`.
    pub is_static: bool,
    /// `max_locals` from the `Code` attribute (0 when abstract).
    pub max_locals: u16,
    /// Raw bytecode bytes (empty when the method has no `Code`).
    pub code: Arc<[u8]>,
    /// `exception_table` entries from the `Code` attribute.
    pub exception_table: Arc<[ExceptionHandler]>,
}

/// One `BootstrapMethods` attribute entry: a method-handle pool
/// index plus the bootstrap argument pool indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapMethod {
    /// Index of the `MethodHandle` constant-pool entry.
    pub method_handle_index: u16,
    /// Constant-pool indices of the bootstrap arguments.
    pub arguments: Vec<u16>,
}

/// One parsed `.class` file plus its computed layout/dispatch data.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedClass {
    /// JVMS 4.1 preview classes can only execute on their own release.
    preview_major: Option<u16>,
    /// JVMS class access flags, independent of field flags.
    pub access_flags: u16,
    pub(crate) inner_access_flags: Option<u16>,
    /// Class-level attributes retain their original constant-pool indices.
    pub(crate) visible_annotations: Vec<u8>,
    pub(crate) visible_type_annotations: Vec<u8>,
    pub(crate) module_providers: Vec<(String, String)>,
    annotation_defaults: BTreeMap<String, AnnVal>,
    /// Internal name (e.g. `mod/FastMachine`).
    pub name: String,
    /// Superclass internal name, if any.
    pub super_name: Option<String>,
    /// Direct interface internal names.
    pub interfaces: Vec<String>,
    /// Constant pool; entry `i` is at index `i` (index 0 is padding).
    pub const_pool: Arc<Vec<CpEntry>>,
    /// Declared fields in file order.
    pub fields: Vec<FieldMeta>,
    /// Declared methods in file order.
    pub methods: Vec<MethodCode>,
    /// Inherited instance layout: field name -> slot, superclass
    /// fields occupy the lowest slots, subclass fields follow.
    pub instance_field_slots: BTreeMap<String, usize>,
    /// Virtual dispatch: `(name, descriptor)` -> defining class.
    pub vtable: BTreeMap<(String, String), String>,
    /// Parsed `BootstrapMethods` class attribute (empty when absent).
    pub bootstrap_methods: Arc<Vec<BootstrapMethod>>,
    /// Raw `.class` bytes this class was loaded from, preserved for
    /// native/AOT executors that re-lift methods on demand.
    pub raw_bytes: Option<Arc<[u8]>>,
    /// `@Mod("...")` mod id parsed structurally from `RuntimeVisibleAnnotations`
    /// (`Lnet/neoforged/fml/common/Mod;` or `Lnet/minecraftforge/fml/common/Mod;`).
    pub mod_annotation_id: Option<String>,
}

/// Per-frame bytecode step budget; exceeding it fails closed.
const STEP_LIMIT: u64 = 2_000_000;

// A guest slot is a full JValue, even in a byte array. Bound one allocation
// instruction before touching the arena, including every nested array header.
// This is a host resource failure, not a catchable exception or a JIT retry.
fn check_array_size(dims: &[i32], owner: &str) -> Result<(), ClassLoadError> {
    const MAX_BYTES: usize = 256 * 1024 * 1024;
    let mut bytes = 0usize;
    let mut arrays = 1usize;
    for &dim in dims {
        let len = usize::try_from(dim).map_err(|_| invalid(format!("negative array length {dim}")))?;
        let slots = arrays.saturating_mul(len);
        bytes = bytes.saturating_add(arrays.saturating_mul(size_of::<Option<crate::heap::HeapObject>>()))
            .saturating_add(slots.saturating_mul(size_of::<JValue>()));
        if bytes > MAX_BYTES {
            return Err(format!("array allocation exceeds {MAX_BYTES} bytes in {owner}: {dims:?}").into());
        }
        arrays = slots;
    }
    Ok(())
}

#[test]
fn guest_array_budget_rejects_oversized_shapes_before_writing_the_heap() {
    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    let array = loader.native_new_array(10, 3, &mut rt).unwrap() as i32;
    loader.native_array_set(array, 1, 71, 2, &mut rt).unwrap();
    let live = rt.heap.live_count();
    for kind in [0, 8] {
        let error = loader.native_new_array(kind, 1 << 30, &mut rt).unwrap_err();
        assert!(matches!(error, ClassLoadError::NativeBridgeError(_)));
    }
    assert!(check_array_size(&[8192, 8192], "test").is_err());
    assert!(check_array_size(&[1 << 24, 0], "test").is_err());
    assert!(check_array_size(&[3, 0, i32::MAX], "test").is_ok());
    assert_eq!(rt.heap.live_count(), live);
    assert_eq!(loader.native_array_get(array, 1, 2, &rt).unwrap(), 71);
}

#[test]
fn float_instructions_round_each_result_without_narrowing_double_operations() {
    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    let mut run = |op, left, right| {
        let mut stack = vec![JValue::F64(left), JValue::F64(right)];
        loader.exec_arith(op, &mut stack, &mut rt).unwrap();
        assert_eq!(stack.len(), 1);
        let JValue::F64(result) = stack[0] else { panic!("expected a floating result") };
        result
    };
    assert_eq!(run(0x62, 16777216.0, 1.0), 16777216.0);
    assert_eq!(run(0x63, 16777216.0, 1.0), 16777217.0);
    assert_eq!(run(0x66, -16777216.0, 1.0), -16777216.0);
    assert_eq!(run(0x67, -16777216.0, 1.0), -16777217.0);
    let max = f64::from(f32::MAX);
    assert!(run(0x6A, max, 2.0).is_infinite());
    assert_eq!(run(0x6B, max, 2.0), max * 2.0);
    assert_eq!(run(0x6E, 1.0, 10.0), f64::from(0.1f32));
    assert_eq!(run(0x6F, 1.0, 10.0), 0.1);
    assert_eq!(run(0x72, -2.0, 1.0).to_bits(), (-0.0f64).to_bits());
    assert!(run(0x72, 1.0, 0.0).is_nan());
}

#[test]
fn mixed_constructor_overloads_never_treat_capacity_as_a_map() {
    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    let owner = "example/Container";
    loader.register_native_shim(owner, "<init>", "(I)V", Arc::new(|_, _| Ok(None)));
    loader.register_context_shim(owner, "<init>", "(Ljava/util/Map;)V", Arc::new(|_, _, _| {
        panic!("wrong constructor")
    }));
    let receiver = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
    let args = [receiver, JValue::I32(17), JValue::F64(0.75)];
    assert!(loader.call_shim(owner, "<init>", "(IF)V", &args, &mut rt).is_none());
    assert!(loader.call_shim(owner, "<init>", "(I)V", &args[..2], &mut rt).unwrap().is_ok());
}

/// Primitive-array `ClassId`s so JVM `instanceof [B` / `[S` / `[I` / `[J`
/// (e.g. Guava `CompactHashing`, JDK `Arrays`) distinguish array element types.
const CLASS_ARRAY_BOOL: ClassId = ClassId(801);
pub(crate) const CLASS_ARRAY_BYTE: ClassId = ClassId(802);
const CLASS_ARRAY_CHAR: ClassId = ClassId(803);
const CLASS_ARRAY_SHORT: ClassId = ClassId(804);
const CLASS_ARRAY_INT: ClassId = ClassId(805);
const CLASS_ARRAY_LONG: ClassId = ClassId(806);
const CLASS_ARRAY_FLOAT: ClassId = ClassId(807);
const CLASS_ARRAY_DOUBLE: ClassId = ClassId(808);

const fn is_heap_array_class(id: ClassId) -> bool {
    matches!(
        id,
        ClassId(8)
            | SHIM_CLASS_OBJECT_ARRAY
            | CLASS_ARRAY_BOOL
            | CLASS_ARRAY_BYTE
            | CLASS_ARRAY_CHAR
            | CLASS_ARRAY_SHORT
            | CLASS_ARRAY_INT
            | CLASS_ARRAY_LONG
            | CLASS_ARRAY_FLOAT
            | CLASS_ARRAY_DOUBLE
    )
}

/// First `ClassId` allocated for user/platform bytecode classes. Must sit
/// well above all `SHIM_CLASS_*` constants (`910..=1015`) so loading 800+
/// platform classes can never collide with shim object `ClassId`s.
const FIRST_CUSTOM_CLASS_ID: u32 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum InvokeKind {
    Virtual,
    Special,
    Static,
    Interface,
}

struct LayoutEntry {
    name: String,
    descriptor: String,
    slot: usize,
}

/// Lazy resolver for an external static field (e.g. `Direction.NORTH`).
pub type StaticFieldShimFn = Arc<dyn Fn(&mut McRuntime) -> JValue + Send + Sync>;
type ContextFieldShimFn = Arc<dyn Fn(&mut ModClassLoader, &mut McRuntime) -> JValue + Send + Sync>;

/// Owned, re-entrancy-safe native callable returned by
/// [`NativeMethodExecutor::prepare_method`] so `&mut NativeMethodExecutor`
/// is released BEFORE native machine code executes.
pub type PreparedNativeCall = Box<
    dyn FnOnce(&[JValue], Option<*mut ()>) -> Result<Option<JValue>, ClassLoadError>,
>;

/// Native-first executor attached to [`ModClassLoader`]. Called at the
/// top of method frames; returning `Some` bypasses the bytecode
/// interpreter entirely (returning `None` falls back to bytecode).
pub trait NativeMethodExecutor: Send {
    /// Attempts to execute a static method natively from raw class
    /// bytes. `Some(Ok(result))` is the native result, `Some(Err(_))`
    /// a hard native error, and `None` a clean fallback to the bytecode
    /// interpreter.
    fn try_execute_static(
        &mut self,
        class_name: &str,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Option<Result<Option<JValue>, ClassLoadError>>;

    /// Attempts to execute any method (static or instance; instance
    /// args carry the receiver as `args[0]`) natively. `field_ctx`
    /// points at a live [`LiveFieldCtx`] (as `*mut ()`) while native
    /// code runs, so `getfield`/`putfield`/`getstatic`/`putstatic`
    /// trampolines mutate the real heap/statics. The default
    /// implementation delegates to [`Self::try_execute_static`]
    /// (legacy static-only executors keep working unchanged).
    #[allow(unused_variables)]
    fn try_execute_method(
        &mut self,
        class_name: &str,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
        args: &[JValue],
        field_ctx: Option<*mut ()>,
    ) -> Option<Result<Option<JValue>, ClassLoadError>> {
        self.try_execute_static(class_name, class_bytes, method_name, descriptor, args)
    }

    /// Whether this executor supports [`Self::prepare_method`] (preferred,
    /// releasing `&mut self` before native code runs so re-entrant
    /// `invoke_method` trampolines never alias `&mut NativeMethodExecutor`).
    fn supports_prepared(&self) -> bool {
        false
    }

    /// Compiles/looks up a method and returns an owned callable that can
    /// execute after `&mut self` is dropped. Returns `None` to fall back
    /// cleanly to the bytecode interpreter.
    #[allow(unused_variables)]
    fn prepare_method(
        &mut self,
        class_name: &str,
        class_bytes: &[u8],
        method_name: &str,
        descriptor: &str,
        has_field_ctx: bool,
    ) -> Option<PreparedNativeCall> {
        None
    }

    /// Returns `(compiled_methods, native_hits, fallback_misses)`.
    fn stats(&self) -> (u64, u64, u64);
}

/// Live heap context handed to native field trampolines while a
/// natively-compiled method runs. Holds raw pointers to the loader
/// and runtime (valid only for the duration of one native call; the
/// loader stores no reference to it) plus the defining class whose
/// constant pool the `field_cp` indices belong to.
pub struct LiveFieldCtx {
    loader: *mut ModClassLoader,
    runtime: *mut McRuntime,
    defining_class: String,
    /// Slot holding the native executor during one native call
    /// (`Some` while native code runs). The `invoke_method`
    /// trampoline temporarily moves the executor back into the
    /// loader so re-entrant calls can hit native code again, then
    /// restores it into this slot before returning to native code.
    executor_slot: *mut Option<Box<dyn NativeMethodExecutor>>,
    /// First trampoline error recorded during this native call.
    error: Option<ClassLoadError>,
}

/// Alias for [`LiveFieldCtx`]: the full live native-runtime context
/// (fields, strings, allocation, arrays, and method calls).
pub type LiveNativeCtx = LiveFieldCtx;
/// Alias for [`LiveFieldCtx`].
pub type NativeRuntimeHost = LiveFieldCtx;

impl LiveFieldCtx {
    /// Creates a live context for one native call.
    pub fn new(loader: *mut ModClassLoader, runtime: *mut McRuntime, defining_class: &str) -> Self {
        Self {
            loader,
            runtime,
            defining_class: defining_class.to_owned(),
            executor_slot: std::ptr::null_mut(),
            error: None,
        }
    }

    /// Creates a live context whose native executor lives in
    /// `executor_slot` for re-entrant trampolines.
    pub fn with_executor_slot(
        loader: *mut ModClassLoader,
        runtime: *mut McRuntime,
        defining_class: &str,
        executor_slot: *mut Option<Box<dyn NativeMethodExecutor>>,
    ) -> Self {
        Self {
            executor_slot,
            ..Self::new(loader, runtime, defining_class)
        }
    }

    /// The first trampoline error recorded for this native call.
    pub fn error(&self) -> Option<&ClassLoadError> {
        self.error.as_ref()
    }
}

fn with_live_field_ctx<R>(
    user: *mut (),
    f: impl FnOnce(&mut ModClassLoader, &mut McRuntime, &str) -> R,
) -> Option<R> {
    if user.is_null() {
        return None;
    }
    // SAFETY: `user` points at a `LiveFieldCtx` kept alive by the
    // loader for the duration of this native call; the loader itself
    // is not otherwise borrowed while native code runs.
    let ctx = unsafe { &mut *user.cast::<LiveFieldCtx>() };
    // The native caller is unwinding. Never perform a later callback or
    // commit writes after the first failed call returned its ABI sentinel.
    if ctx.error.is_some() {
        return None;
    }
    let defining = ctx.defining_class.clone();
    let loader = unsafe { &mut *ctx.loader };
    let runtime = unsafe { &mut *ctx.runtime };
    Some(f(loader, runtime, &defining))
}

fn encode_jvalue_bits(value: JValue) -> i64 {
    match value {
        JValue::Null => 0,
        JValue::I32(x) => i64::from(x),
        JValue::I64(x) => x,
        JValue::F64(x) => x.to_bits() as i64,
        JValue::Ref(handle) => i64::from(handle.0),
    }
}

fn decode_bits_jvalue(descriptor: &str, bits: i64) -> JValue {
    match descriptor.chars().next() {
        Some('J') => JValue::I64(bits),
        Some('F') | Some('D') => JValue::F64(f64::from_bits(bits as u64)),
        Some('L') | Some('[') => {
            if bits == 0 {
                JValue::Null
            } else {
                JValue::Ref(ObjHandle(bits as i32))
            }
        }
        _ => JValue::I32(bits as i32),
    }
}

/// `getfield` trampoline callback for live native execution:
/// `(user, obj_handle, field_cp, ignored) -> value_bits`.
pub extern "C" fn live_get_field(user: *mut (), obj: i32, field_cp: i32, _val: i64) -> i64 {
    with_live_field_ctx(user, |loader, rt, defining| {
        loader.native_get_field(defining, obj, field_cp, rt)
    })
    .unwrap_or(0)
}

/// `putfield` trampoline callback for live native execution.
pub extern "C" fn live_put_field(user: *mut (), obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    with_live_field_ctx(user, |loader, rt, defining| {
        loader.native_put_field(defining, obj, field_cp, val_bits, rt);
        0
    })
    .unwrap_or(0)
}

/// `getstatic` trampoline callback for live native execution.
pub extern "C" fn live_get_static(user: *mut (), _obj: i32, field_cp: i32, _val: i64) -> i64 {
    with_live_native_ctx(user, |loader, rt, defining| {
        loader.native_get_static(defining, field_cp, rt)
    })
    .unwrap_or(0)
}

/// `putstatic` trampoline callback for live native execution.
pub extern "C" fn live_put_static(user: *mut (), _obj: i32, field_cp: i32, val_bits: i64) -> i64 {
    with_live_field_ctx(user, |loader, rt, defining| {
        loader.native_put_static(defining, field_cp, val_bits, rt);
        0
    })
    .unwrap_or(0)
}

fn with_live_native_ctx<R>(
    user: *mut (),
    f: impl FnOnce(&mut ModClassLoader, &mut McRuntime, &str) -> Result<R, ClassLoadError>,
) -> Option<R> {
    if user.is_null() {
        return None;
    }
    // SAFETY: as `with_live_field_ctx`; the error slot lives in the
    // same live context, so recording is race-free on this thread.
    let ctx = unsafe { &mut *user.cast::<LiveFieldCtx>() };
    // The native caller is unwinding. Never perform a later callback or
    // commit writes after the first failed call returned its ABI sentinel.
    if ctx.error.is_some() {
        return None;
    }
    let defining = ctx.defining_class.clone();
    let loader = unsafe { &mut *ctx.loader };
    let runtime = unsafe { &mut *ctx.runtime };
    match f(loader, runtime, &defining) {
        Ok(value) => Some(value),
        Err(err) => {
            if ctx.error.is_none() {
                ctx.error = Some(err);
            }
            None
        }
    }
}

/// `const_string` trampoline callback for live native execution.
pub extern "C" fn live_const_string(user: *mut (), cp_idx: i32) -> i64 {
    with_live_native_ctx(user, |loader, rt, defining| {
        loader.native_const_string(defining, cp_idx, rt)
    })
    .unwrap_or(0)
}

/// `new_obj` trampoline callback for live native execution.
pub extern "C" fn live_new_obj(user: *mut (), class_cp: i32) -> i64 {
    with_live_native_ctx(user, |loader, rt, defining| loader.native_new_obj(defining, class_cp, rt))
        .unwrap_or(0)
}

/// `array_len` trampoline callback for live native execution.
pub extern "C" fn live_array_len(user: *mut (), arr: i32) -> i32 {
    with_live_native_ctx(user, |loader, rt, _defining| loader.native_array_len(arr, rt))
        .unwrap_or(0) as i32
}

/// `array_get` trampoline callback for live native execution.
pub extern "C" fn live_array_get(user: *mut (), arr: i32, idx: i32, ty_tag: i32) -> i64 {
    with_live_native_ctx(user, |loader, rt, _defining| {
        loader.native_array_get(arr, idx, ty_tag, rt)
    })
    .unwrap_or(0)
}

/// `array_set` trampoline callback for live native execution.
pub extern "C" fn live_array_set(
    user: *mut (),
    arr: i32,
    idx: i32,
    val_bits: i64,
    ty_tag: i32,
) -> i32 {
    with_live_native_ctx(user, |loader, rt, _defining| {
        loader.native_array_set(arr, idx, val_bits, ty_tag, rt)
    })
    .unwrap_or(0) as i32
}

/// `new_array` trampoline callback for live native execution.
pub extern "C" fn live_new_array(user: *mut (), elem_kind: i32, len: i32) -> i64 {
    with_live_native_ctx(user, |loader, rt, _defining| loader.native_new_array(elem_kind, len, rt))
        .unwrap_or(0)
}

/// Shim keys for one `(owner, name)`, in descriptor order, without
/// scanning every registered shim.
fn shim_overloads<'a, V>(
    map: &'a BTreeMap<(String, String, String), V>,
    owner: &'a str,
    name: &'a str,
) -> impl Iterator<Item = &'a (String, String, String)> + 'a {
    map.range((owner.to_owned(), name.to_owned(), String::new())..)
        .map(|(key, _)| key)
        .take_while(move |(o, n, _)| o == owner && n == name)
}

/// `invoke_method` trampoline callback for live native execution.
///
/// Re-entrancy: the native executor currently lives in the live
/// context's slot (taken out by `execute_method` before native code
/// ran). Move it back into the loader first so the dispatched call
/// can itself execute natively, then restore it into the slot
/// before returning control to native code — the owning
/// `execute_method` frame therefore always observes its executor
/// back in the slot. Errors are recorded on the live context and
/// `0` is returned, never a panic.
pub extern "C" fn live_invoke_method(
    user: *mut (),
    kind: i32,
    method_cp: i32,
    argc: i32,
    a0: i64,
    a1: i64,
    a2: i64,
) -> i64 {
    if user.is_null() {
        return 0;
    }
    // SAFETY: `user` points at a live `LiveFieldCtx` for this call.
    let (loader_ptr, slot) = unsafe {
        let ctx = &mut *user.cast::<LiveFieldCtx>();
        (ctx.loader, ctx.executor_slot)
    };
    if !loader_ptr.is_null() && !slot.is_null() {
        // SAFETY: slot points at the owning frame's executor Option;
        // the loader has no executor while native code runs.
        let taken = unsafe { (*slot).take() };
        if let Some(executor) = taken {
            // SAFETY: loader pointer is valid for this native call.
            unsafe {
                (*loader_ptr).native_executor = Some(executor);
            }
        }
    }
    let result = with_live_native_ctx(user, |loader, rt, defining| {
        loader.native_invoke_method(defining, kind, method_cp, argc, [a0, a1, a2], rt)
    });
    if !loader_ptr.is_null() && !slot.is_null() {
        // SAFETY: as above; restore the executor into the slot.
        let restored = unsafe { (*loader_ptr).native_executor.take() };
        if let Some(executor) = restored {
            unsafe {
                (*slot) = Some(executor);
            }
        }
    }
    result.unwrap_or(0)
}

/// The class loader: loaded classes, their static store, native
/// shims, and initialization state.
#[derive(Default)]
pub struct ModClassLoader {
    preview_major: Option<u16>,
    pub(crate) mod_versions: BTreeMap<String, String>,
    ambiguous_mod_ids: BTreeSet<String>,
    pub(crate) mod_containers: BTreeMap<String, ObjHandle>,
    classes: BTreeMap<String, LoadedClass>,
    /// Direct loaded subclasses per superclass name (`super -> [sub...]`)
    /// so defining a class refreshes only itself and its loaded
    /// descendants in O(descendants) instead of rebuilding all N classes.
    subclasses: std::collections::HashMap<String, Vec<String>>,
    statics: BTreeMap<(String, String), JValue>,
    shims: BTreeMap<(String, String, String), NativeShimFn>,
    context_shims: BTreeMap<(String, String, String), ContextShimFn>,
    // Methods backed by host state must not shadow Java implementations
    // on objects allocated and initialized by the original library.
    shim_receivers: BTreeMap<&'static str, BTreeMap<&'static str, ClassId>>,
    class_ids: BTreeMap<String, ClassId>,
    /// Reverse of `class_ids`: every dispatch on a receiver maps its heap
    /// class id back to a name, so this must not scan all loaded classes.
    class_names: std::collections::HashMap<ClassId, String>,
    next_class_id: u32,
    initialized: BTreeSet<String>,
    init_stack: Vec<String>,
    /// Classes currently executing their `<clinit>` body (after their
    /// superclass hierarchy has already initialized). Per JVMS §5.5,
    /// same-thread re-entrant initialization of a class in this set
    /// (e.g. an enum instantiating anonymous subclasses during `<clinit>`)
    /// succeeds immediately instead of reporting a superclass cycle.
    in_clinit_body: BTreeSet<String>,
    pub(crate) field_handles: BTreeMap<ObjHandle, crate::mod_shims::field_handles::FieldHandle>,
    lambdas: BTreeMap<ObjHandle, CapturedLambda>,
    static_field_shims: BTreeMap<(String, String, String), ContextFieldShimFn>,
    exact_field_owners: BTreeSet<&'static str>,
    resolved_static_fields: BTreeMap<(String, String, String), JValue>,
    shim_instance_fields: BTreeMap<ObjHandle, BTreeMap<(&'static str, &'static str, &'static str), JValue>>,
    class_objects: BTreeMap<ObjHandle, String>,
    annotation_values: BTreeMap<ObjHandle, BTreeMap<String, AnnVal>>,
    annotation_instances: BTreeMap<(String, Option<String>, String), ObjHandle>,
    class_object_by_name: BTreeMap<String, ObjHandle>,
    intermediary: Option<Arc<intermediary::Intermediary>>,
    application_index: Option<Arc<PlatformClassIndex>>,
    declaration_index: Option<Arc<PlatformClassIndex>>,
    enum_index: Option<Arc<PlatformClassIndex>>,
    /// JVMS 5.5: a class whose initializer failed is erroneous, and later
    /// initialization attempts fail at once instead of re-running it.
    init_failures: BTreeMap<String, ClassLoadError>,
    /// Initializers that ran out of the interpreter's step or depth budget,
    /// with the `(steps used, depth, native depth)` they started from. Such
    /// a failure is not a Java error: retry only with more headroom.
    init_budget_failures: BTreeMap<String, (u64, u32, u32)>,
    reflected_classes: BTreeMap<String, LoadedClass>,
    platform_index: Option<Arc<PlatformClassIndex>>,
    platform_loaded: BTreeSet<String>,
    platform_init_errors: Option<Vec<(String, String)>>,
    pub(crate) isolated_root: Option<std::path::PathBuf>,
    lazy_loaded_count: usize,
    native_executor: Option<Box<dyn NativeMethodExecutor>>,
    native_invoke_depth: u32,
    exec_depth: u32,
    // Defining class of the Java frame currently calling into host shims.
    active_owner: Option<ClassId>,
    parent_owner: Option<ClassId>,
    total_exec_steps: u64,
    /// Opt-in per-method wall time, for finding interpreter hot spots.
    method_profile: Option<Box<MethodProfile>>,
}

/// Inclusive and self wall time per executed method.
#[derive(Debug, Default)]
pub struct MethodProfile {
    totals: std::collections::HashMap<String, (u64, u128, u128)>,
    child_ns: Vec<u128>,
}

/// One profiled method: `(owner.name+descriptor, calls, inclusive ns, self ns)`.
pub type MethodProfileRow = (String, u64, u128, u128);

/// Descriptors from javap -s for the bootstraps handled by ModClassLoader.
/// A constant-pool entry alone does not mean that the call site ran.
pub fn bootstrap_keys() -> impl Iterator<Item = (String, String, String)> {
    let prefix = "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;";
    let varargs = format!("{prefix}[Ljava/lang/Object;)Ljava/lang/invoke/CallSite;");
    [
        ("java/lang/invoke/LambdaMetafactory", "metafactory", format!("{prefix}Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;")),
        ("java/lang/invoke/LambdaMetafactory", "altMetafactory", varargs.clone()),
        ("java/lang/invoke/StringConcatFactory", "makeConcatWithConstants", format!("{prefix}Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/invoke/CallSite;")),
        ("java/lang/runtime/ObjectMethods", "bootstrap", "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/TypeDescriptor;Ljava/lang/Class;Ljava/lang/String;[Ljava/lang/invoke/MethodHandle;)Ljava/lang/Object;".into()),
        ("java/lang/runtime/SwitchBootstraps", "typeSwitch", varargs),
    ].into_iter().map(|(owner, name, desc)| (owner.to_owned(), name.to_owned(), desc))
}

impl ModClassLoader {
    /// Creates an empty loader.
    pub fn new() -> Self {
        Self {
            next_class_id: FIRST_CUSTOM_CLASS_ID,
            ..Self::default()
        }
    }

    /// Start recording per-method wall time (inclusive and self).
    pub fn enable_method_profile(&mut self) {
        self.method_profile = Some(Box::default());
    }

    /// Recorded rows since the last call, sorted by self time; keeps recording.
    pub fn take_method_profile(&mut self) -> Vec<MethodProfileRow> {
        let Some(profile) = self.method_profile.as_mut() else {
            return Vec::new();
        };
        let mut rows: Vec<MethodProfileRow> =
            profile.totals.drain().map(|(k, (calls, incl, own))| (k, calls, incl, own)).collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.3));
        rows
    }

    /// Supply the session's MMT name table before defining any classes.
    pub fn set_intermediary(&mut self, names: Arc<intermediary::Intermediary>) {
        self.intermediary = Some(names);
    }

    /// Opt in at VM creation only. The default loader rejects preview classes.
    pub fn with_preview(java_release: u16) -> Result<Self, ClassLoadError> {
        let major = java_release.checked_add(44).filter(|&m| m >= 56)
            .ok_or_else(|| invalid("invalid Java release for preview features"))?;
        Ok(Self { preview_major: Some(major), ..Self::new() })
    }

    pub(crate) fn preview_enabled(&self) -> bool {
        self.preview_major.is_some()
    }

    /// Lazily define selected mod jars with the same strict initialization
    /// rules as explicit classes. Application entries precede platform libraries.
    pub fn set_application_index(&mut self, index: Arc<PlatformClassIndex>) {
        self.application_index = Some(index);
    }

    /// A mapped reference jar can supply field declarations for host-backed
    /// types. Never install its methods, static values or class initializers.
    pub fn set_declaration_index(&mut self, index: Arc<PlatformClassIndex>) {
        self.reflected_classes.clear();
        self.declaration_index = Some(index);
    }

    /// Optional executable fallback, independent of reflection declarations.
    pub fn set_enum_index(&mut self, index: Arc<PlatformClassIndex>) {
        self.enum_index = Some(index);
    }

    fn load_enum(&mut self, name: &str) -> bool {
        let Some(bytes) = self.enum_index.as_ref().and_then(|i| i.load_class_bytes(name)) else {
            return false;
        };
        let Ok(class) = parse_jvm_class(&bytes) else { return false };
        if class.name != name || class.access_flags & 0x4000 == 0 {
            return false;
        }
        // Constant-specific anonymous subclasses have an enum superclass
        // already being initialized. Never lift an ordinary sibling.
        let Some(parent) = class.super_name.as_deref() else { return false };
        if parent != "java/lang/Enum" && !self.is_enum(parent) {
            return false;
        }
        self.install_class(class).is_ok()
    }

    pub(crate) fn is_enum(&self, owner: &str) -> bool {
        self.classes.get(owner).is_some_and(|c| {
            c.access_flags & 0x4000 != 0 && c.super_name.as_deref() == Some("java/lang/Enum")
        })
    }

    pub(crate) fn declared_class(&mut self, name: &str) -> Option<&LoadedClass> {
        if self.ensure_class_loaded(name) {
            return self.classes.get(name);
        }
        if !self.reflected_classes.contains_key(name) {
            let bytes = self.declaration_index.as_ref()?.load_class_bytes(name)?;
            let parsed = parse_jvm_class(&bytes).ok()?;
            if parsed.name != name { return None; }
            self.reflected_classes.insert(name.to_owned(), parsed);
        }
        self.reflected_classes.get(name)
    }

    /// Attaches a lazy multi-jar class index used as a fallback for
    /// external owners that have no registered native shim.
    pub fn set_platform_index(&mut self, index: Arc<PlatformClassIndex>) {
        self.platform_index = Some(index);
    }

    pub(crate) fn java_home(&self) -> Option<&std::path::Path> {
        self.platform_index.as_ref()?.java_home()
    }

    /// Install descriptor identities before invoking any constructors. An
    /// unresolved version still means the mod is present, but cannot supply
    /// a version. Multiple providers of one ID have no unambiguous identity.
    pub fn install_mod_versions(&mut self, versions: impl IntoIterator<Item = (String, String)>) {
        for (id, version) in versions {
            if self.ambiguous_mod_ids.contains(&id) {
                continue;
            }
            if self.mod_versions.remove(&id).is_some() {
                self.ambiguous_mod_ids.insert(id);
            } else {
                self.mod_versions.insert(id, version);
            }
        }
    }

    /// Allocate a stable constructor receiver even if a lookup by another
    /// mod predated this constructor or its first access is deferred.
    pub fn mod_container_for(&mut self, id: &str, rt: &mut McRuntime) -> ObjHandle {
        *self.mod_containers.entry(id.to_owned()).or_insert_with(|| {
            rt.heap.alloc_instance(SHIM_CLASS_MOD_CONTAINER, 0)
        })
    }

    pub(crate) fn resource_indices(&self) -> impl Iterator<Item = &Arc<PlatformClassIndex>> {
        self.application_index.iter().chain(self.platform_index.iter())
    }

    pub(crate) fn jdk_module(&self, class: &str) -> Option<&str> {
        if self.application_index.as_ref().is_some_and(|index| index.contains(class)) {
            return None;
        }
        self.platform_index.as_ref()?.module_for(class)
    }

    /// Opt in to observing suppressed platform failures without changing dispatch.
    pub fn capture_platform_init_errors(&mut self) {
        self.platform_init_errors = Some(Vec::new());
    }

    /// Opt into an empty, per-loader game directory with mods and config
    /// subdirectories. No host filesystem reads or writes are forwarded.
    pub fn use_isolated_game_directory(&mut self, root: std::path::PathBuf) {
        assert!(root.is_absolute() && self.isolated_root.is_none());
        self.isolated_root = Some(root);
    }

    /// Failed platform initializers in completion order since capture began.
    pub fn platform_init_errors(&self) -> &[(String, String)] {
        self.platform_init_errors.as_deref().unwrap_or_default()
    }

    /// Resolves `META-INF/services/<service_binary_name>` provider internal
    /// class names from the attached [`PlatformClassIndex`].
    pub fn service_providers(&self, service_binary_name: &str) -> Vec<String> {
        let mut seen = BTreeSet::new();
        self.application_index
            .iter()
            .chain(&self.platform_index)
            .flat_map(|index| index.service_providers(service_binary_name))
            .filter(|provider| seen.insert(provider.clone()))
            .collect()
    }

    /// Installed services are supplied by the selected JDK modules only.
    pub(crate) fn installed_providers(&self, service: &str) -> Result<Vec<String>, ClassLoadError> {
        let platform = self.platform_index.as_ref().ok_or_else(|| invalid("missing platform service index"))?;
        if platform.invalid_module {
            return Err(invalid("unreadable platform service declarations"));
        }
        Ok(platform.installed.get(service).cloned().unwrap_or_default())
    }

    /// Attaches the native-first static method executor.
    pub fn set_native_executor(&mut self, exec: Box<dyn NativeMethodExecutor>) {
        self.native_executor = Some(exec);
    }

    /// Returns `(compiled_methods, native_hits, fallback_misses)` for
    /// the attached native executor, or all zeros when none is attached.
    pub fn native_exec_stats(&self) -> (u64, u64, u64) {
        self.native_executor
            .as_ref()
            .map_or((0, 0, 0), |exec| exec.stats())
    }

    /// Number of classes pulled lazily from either attached class
    /// index (never counts classes defined explicitly).
    pub fn lazy_loaded_class_count(&self) -> usize {
        self.lazy_loaded_count
    }

    /// Lazily loads `class_name` from the attached indexes on
    /// demand, then lazily loads its superclass chain as well.
    /// Returns whether the class is loaded afterwards.
    pub fn ensure_class_loaded(&mut self, class_name: &str) -> bool {
        let mut visiting = BTreeSet::new();
        self.ensure_class_loaded_inner(class_name, &mut visiting)
    }

    /// Parses and installs a `.class` file, assigning it a heap
    /// class id, seeding its static defaults, and rebuilding every
    /// loaded class's inherited field layout / vtable.
    pub fn define_class_bytes(&mut self, bytes: &[u8]) -> Result<String, ClassLoadError> {
        self.install_class(parse_jvm_class(bytes)?)
    }

    fn install_class(&mut self, mut parsed: LoadedClass) -> Result<String, ClassLoadError> {
        if let Some(version) = parsed.preview_major
            && self.preview_major != Some(version)
        {
            return Err(invalid(format!("preview features not enabled for classfile {version}.65535")));
        }
        if let Some(names) = &self.intermediary {
            names.link(&mut parsed, self.application_index.as_deref())?;
        }
        let name = parsed.name.clone();
        self.ensure_class_id(&name);
        for field in &parsed.fields {
            if field.is_static {
                self.statics
                    .entry((name.clone(), field.name.clone()))
                    .or_insert_with(|| default_value(&field.descriptor));
            }
        }
        let super_name = parsed.super_name.clone();
        self.initialized.remove(&name);
        self.init_failures.remove(&name);
        self.init_budget_failures.remove(&name);
        self.platform_loaded.remove(&name);
        let previous = self.classes.insert(name.clone(), parsed);
        if let Some(sup) = super_name {
            // Classes are never removed, so `name` is already listed under
            // `sup` only when an earlier definition had the same superclass.
            // Scanning every sibling (all of Object's) made defining N
            // classes quadratic.
            let listed = previous.as_ref().is_some_and(|old| old.super_name.as_ref() == Some(&sup));
            let subs = self.subclasses.entry(sup).or_default();
            if !listed && (previous.is_none() || !subs.iter().any(|s| s == &name)) {
                subs.push(name.clone());
            }
        }
        self.refresh_subtree(&name);
        Ok(name)
    }

    /// Registers a native bridge for `(owner, name, descriptor)`,
    /// used when the owner class is not loaded (or does not define
    /// the method in bytecode).
    pub fn register_native_shim(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        shim: NativeShimFn,
    ) {
        self.shims.insert(
            (owner.to_owned(), name.to_owned(), descriptor.to_owned()),
            shim,
        );
    }

    /// Registers a context-aware native bridge for `(owner, name, descriptor)`;
    /// the closure receives the loader so it can invoke captured lambdas or
    /// dispatch through loaded mod classes.
    pub fn register_context_shim(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        shim: ContextShimFn,
    ) {
        self.context_shims.insert(
            (owner.to_owned(), name.to_owned(), descriptor.to_owned()),
            shim,
        );
    }

    /// Registers an external static field value served by `getstatic`
    /// when `owner` is not a loaded class.
    pub fn register_static_field(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        value: JValue,
    ) {
        self.register_static_field_factory(
            owner,
            name,
            descriptor,
            Arc::new(move |_| value),
        );
    }

    /// Registers a lazy external static field factory (first fetch
    /// allocates and caches the value, so identity is stable).
    pub fn register_static_field_factory(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        factory: StaticFieldShimFn,
    ) {
        self.register_context_field(owner, name, descriptor, Arc::new(move |_, rt| factory(rt)));
    }

    pub(crate) fn register_context_field(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        factory: ContextFieldShimFn,
    ) {
        self.static_field_shims.insert(
            (owner.to_owned(), name.to_owned(), descriptor.to_owned()),
            factory,
        );
    }

    /// Generated tables have exact descriptors from Java, unlike partial
    /// host bindings that sometimes supply only the base type.
    pub(crate) fn require_exact_fields(&mut self, owner: &'static str) {
        self.exact_field_owners.insert(owner);
    }

    /// Resolves a registered external static field, if any.
    pub fn resolve_static_field_shim(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        rt: &mut McRuntime,
    ) -> Option<JValue> {
        let key = (owner.to_owned(), name.to_owned(), descriptor.to_owned());
        if self.exact_field_owners.contains(owner) && !self.static_field_shims.contains_key(&key) {
            return None;
        }
        if let Some(value) = self.resolved_static_fields.get(&key).copied() {
            return Some(value);
        }
        if let Some(factory) = self.static_field_shims.get(&key).cloned() {
            let value = factory(self, rt);
            self.resolved_static_fields.insert(key, value);
            return Some(value);
        }
        // Descriptor-tolerant lookup: registered shims may use a base
        // type (e.g. `Codec` for `PrimitiveCodec`) while callers use a
        // narrower descriptor for the same static field.
        let matched_key = shim_overloads(&self.static_field_shims, owner, name).next().cloned()?;
        let factory = self.static_field_shims.get(&matched_key)?.clone();
        let value = factory(self, rt);
        self.resolved_static_fields.insert(key, value);
        Some(value)
    }

    /// The `CapturedLambda` behind a lambda handle, if any.
    pub fn lambda_of(&self, handle: ObjHandle) -> Option<&CapturedLambda> {
        self.lambdas.get(&handle)
    }

    pub(crate) fn capture_lambda(&mut self, lambda: CapturedLambda, rt: &mut McRuntime) -> ObjHandle {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_LAMBDA, 0);
        self.lambdas.insert(handle, lambda);
        handle
    }

    /// The internal class name behind a `java/lang/Class` handle.
    pub fn class_name_of_object(&self, handle: ObjHandle) -> Option<&str> {
        self.class_objects.get(&handle).map(String::as_str)
    }

    /// Returns the JVM internal superclass name for `class_name` (lazily
    /// loading from the attached platform index if needed). Returns `None`
    /// for `java/lang/Object`, primitives, and interfaces without a class
    /// superclass.
    pub fn superclass_of(&mut self, class_name: &str) -> Option<String> {
        if class_name == "java/lang/Object" || class_name.starts_with('[') {
            return if class_name.starts_with('[') {
                Some("java/lang/Object".to_owned())
            } else {
                None
            };
        }
        self.declared_class(class_name)
            .filter(|cls| cls.access_flags & 0x0200 == 0)
            .and_then(|cls| cls.super_name.clone())
    }

    /// Direct interface internal names declared on `class_name`.
    pub fn interfaces_of(&mut self, class_name: &str) -> Vec<String> {
        let _ = self.ensure_class_loaded(class_name);
        self.classes
            .get(class_name)
            .map(|cls| cls.interfaces.clone())
            .unwrap_or_default()
    }

    /// True when `other` is equal to, a subclass of, or implements `target`
    /// (`Class.isAssignableFrom` native JVM semantics).
    pub fn is_assignable_from(&mut self, target: &str, other: &str) -> bool {
        if target == other || target == "java/lang/Object" {
            return true;
        }
        let mut queue = vec![other.to_owned()];
        let mut visited = BTreeSet::new();
        while let Some(curr) = queue.pop() {
            if !visited.insert(curr.clone()) {
                continue;
            }
            if curr == target {
                return true;
            }
            let _ = self.ensure_class_loaded(&curr);
            if let Some(cls) = self.classes.get(&curr) {
                if let Some(sup) = &cls.super_name {
                    queue.push(sup.clone());
                }
                for iface in &cls.interfaces {
                    queue.push(iface.clone());
                }
            }
        }
        false
    }

    /// Best-effort class name for any heap object (loaded classes first,
    /// then shim class ids). Used by `Object.getClass` / reflection shims.
    pub fn class_name_of_handle(&self, handle: ObjHandle, rt: &McRuntime) -> Option<String> {
        if let Some(name) = self.concrete_class_of_maybe(JValue::Ref(handle), rt) {
            return Some(name);
        }
        let class_id = rt.heap.class_id_of(handle)?;
        let name = match class_id {
            CLASS_OBJECT => "java/lang/Object",
            CLASS_STRING => "java/lang/String",
            CLASS_ARRAY_LIST => "java/util/ArrayList",
            CLASS_HASH_MAP => "java/util/HashMap",
            CLASS_BLOCK_POS => "net/minecraft/core/BlockPos",
            CLASS_ITEM_STACK => "net/minecraft/world/item/ItemStack",
            CLASS_LEVEL => "net/minecraft/world/level/Level",
            _ => shim_class_name(class_id)?,
        };
        Some(name.to_owned())
    }

    fn annotation_pairs(
        class: &LoadedClass,
        field: Option<&str>,
        annotation: &str,
    ) -> Result<Option<BTreeMap<String, AnnVal>>, ClassLoadError> {
        let data = match field {
            Some(field) => &class.fields.iter().find(|f| f.name == field)
                .ok_or_else(|| invalid("unknown reflected field"))?.visible_annotations,
            None => &class.visible_annotations,
        };
        if data.is_empty() {
            return Ok(None);
        }
        let mut input = Cursor::new(data);
        let cp = &class.const_pool;
        let target = format!("L{annotation};");
        for _ in 0..input.u16()? {
            let desc = cp_utf8(cp, input.u16()?)?;
            let mut pairs = BTreeMap::new();
            for _ in 0..input.u16()? {
                let name = cp_utf8(cp, input.u16()?)?;
                let value = parse_element_value(&mut input, cp, 0)
                    .ok_or_else(|| invalid("malformed runtime annotation"))?;
                pairs.insert(name, value);
            }
            if desc == target {
                return Ok(Some(pairs));
            }
        }
        Ok(None)
    }

    /// Read retained metadata without executing either class initializer.
    /// Only @Inherited class queries search superclasses, never interfaces.
    pub(crate) fn reflected_annotation(
        &mut self,
        owner: &str,
        field: Option<&str>,
        annotation: &str,
        inherited: bool,
        rt: &mut McRuntime,
    ) -> Result<JValue, ClassLoadError> {
        if owner.starts_with('[') || matches!(owner, "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void") {
            return Ok(JValue::Null);
        }
        let mut current = owner.to_owned();
        let mut visited = BTreeSet::new();
        loop {
            if !visited.insert(current.clone()) {
                return Err(invalid("cyclic annotation superclass chain"));
            }
            let key = (current.clone(), field.map(str::to_owned), annotation.to_owned());
            if let Some(&handle) = self.annotation_instances.get(&key) {
                return Ok(JValue::Ref(handle));
            }
            let class = self.declared_class(&current).ok_or_else(|| ClassLoadError::ClassNotFound(current.clone()))?;
            let parent = class.super_name.clone();
            if let Some(pairs) = Self::annotation_pairs(class, field, annotation)? {
                let ty = self.declared_class(annotation)
                    .ok_or_else(|| ClassLoadError::ClassNotFound(annotation.to_owned()))?;
                let mut values = ty.annotation_defaults.clone();
                values.extend(pairs);
                let handle = rt.heap.alloc_instance(self.ensure_class_id(annotation), 0);
                self.annotation_values.insert(handle, values);
                self.annotation_instances.insert(key, handle);
                return Ok(JValue::Ref(handle));
            }
            let Some(parent) = parent else { break };
            if field.is_some() || !inherited || parent == "java/lang/Object" {
                break;
            }
            if current == owner {
                let ty = self.declared_class(annotation)
                    .ok_or_else(|| ClassLoadError::ClassNotFound(annotation.to_owned()))?;
                if Self::annotation_pairs(ty, None, "java/lang/annotation/Inherited")?.is_none() {
                    break;
                }
            }
            current = parent;
        }
        Ok(JValue::Null)
    }

    /// Returns a cached `java/lang/Class` handle for an internal class name.
    pub fn class_object_for_name(&mut self, class_name: &str, rt: &mut McRuntime) -> JValue {
        if let Some(handle) = self.class_object_by_name.get(class_name).copied() {
            return JValue::Ref(handle);
        }
        let handle = rt.heap.alloc_instance(SHIM_CLASS_CLASS, 32);
        // Mirror identity is maintained here. Slot zero belongs to the
        // installed Class layout (cachedConstructor on JDK 21).
        self.class_objects.insert(handle, class_name.to_owned());
        self.class_object_by_name
            .insert(class_name.to_owned(), handle);
        JValue::Ref(handle)
    }

    /// Bulk-loads raw `.class` bytes (e.g. extracted from a mod
    /// `.jar`); returns `(loaded_ok, skipped_err)` and never fails
    /// the whole batch because of one malformed entry.
    pub fn load_classes_batch(&mut self, entries: &[Vec<u8>]) -> (usize, usize) {
        let mut ok = 0_usize;
        let mut skipped = 0_usize;
        for entry in entries {
            match self.define_class_bytes(entry) {
                Ok(_) => ok += 1,
                Err(_) => skipped += 1,
            }
        }
        (ok, skipped)
    }

    /// Structural inventory only. Listing factories must not initialize fields.
    pub fn registered_static_field_keys(&self) -> impl Iterator<Item = (String, String, String)> + '_ {
        self.static_field_shims.keys().cloned()
    }

    /// Every registered shim key `(owner, name, descriptor)`, sorted,
    /// so coverage tools can measure shim coverage against any jar.
    pub fn registered_shim_keys(&self) -> Vec<(String, String, String)> {
        let mut keys: BTreeSet<(String, String, String)> = BTreeSet::new();
        keys.extend(self.shims.keys().cloned());
        keys.extend(self.context_shims.keys().cloned());
        keys.into_iter().collect()
    }

    /// Whether any shim is registered for `(class_name, "<init>", _)`.
    fn has_shim_init(&self, class_name: &str) -> bool {
        self.has_shim_symbol(class_name, "<init>")
    }

    fn new_bytecode_object(
        &mut self,
        class_name: &str,
        caller: Option<&str>,
        rt: &mut McRuntime,
    ) -> Result<ObjHandle, ClassLoadError> {
        let has_shim = self.has_shim_init(class_name);
        // These constructors write stock fields when the installed game is
        // available. Allocate that layout even on the first call to `new`.
        if !self.classes.contains_key(class_name)
            && (!has_shim || matches!(class_name,
                "net/minecraft/world/item/BlockItem" |
                "net/minecraft/world/item/Item" |
                "net/minecraft/world/item/Item$Properties"))
        {
            let _ = self.ensure_class_loaded(class_name);
        }
        if self.classes.contains_key(class_name) {
            self.ensure_for_access(class_name, caller, rt)?;
            return self.allocate_loaded(class_name, rt);
        }
        if !has_shim {
            return Err(ClassLoadError::ClassNotFound(class_name.to_owned()));
        }
        let class_id = self.ensure_class_id(class_name);
        Ok(rt.heap.alloc_instance(class_id, 8))
    }

    /// Allocates an array on `rt.heap` (`ClassId(8)` for reference arrays,
    /// typed primitive array `ClassId` for `newarray`) with `len` copies of
    /// `default` as the single source of truth across bytecode, Cranelift
    /// trampolines, and native shims (`System.arraycopy`, `Arrays.*`).
    fn alloc_array(
        &mut self,
        rt: &mut McRuntime,
        len: usize,
        default: JValue,
    ) -> ObjHandle {
        self.alloc_typed_array(rt, ClassId(8), len, default)
    }

    fn alloc_typed_array(
        &mut self,
        rt: &mut McRuntime,
        class_id: ClassId,
        len: usize,
        default: JValue,
    ) -> ObjHandle {
        let handle = rt.heap.alloc_instance(class_id, len);
        for slot in 0..len {
            if default != JValue::Null {
                let _ = rt.heap.set_field(handle, slot, default);
            }
        }
        handle
    }

    /// Allocates a primitive array exactly as `newarray` would (same typed
    /// class id per JVMS §6.5 newarray) and stores `values` into it.
    pub fn new_primitive_array(
        &mut self,
        rt: &mut McRuntime,
        descriptor: &str,
        values: &[JValue],
    ) -> Result<ObjHandle, ClassLoadError> {
        let (class_id, default) = match descriptor {
            "[Z" => (CLASS_ARRAY_BOOL, JValue::I32(0)),
            "[C" => (CLASS_ARRAY_CHAR, JValue::I32(0)),
            "[F" => (CLASS_ARRAY_FLOAT, JValue::F64(0.0)),
            "[D" => (CLASS_ARRAY_DOUBLE, JValue::F64(0.0)),
            "[B" => (CLASS_ARRAY_BYTE, JValue::I32(0)),
            "[S" => (CLASS_ARRAY_SHORT, JValue::I32(0)),
            "[I" => (CLASS_ARRAY_INT, JValue::I32(0)),
            "[J" => (CLASS_ARRAY_LONG, JValue::I64(0)),
            other => return Err(invalid(format!("{other} is not a primitive array descriptor"))),
        };
        let handle = self.alloc_typed_array(rt, class_id, values.len(), default);
        for (slot, value) in values.iter().enumerate() {
            rt.heap
                .set_field(handle, slot, *value)
                .map_err(|err| invalid(format!("primitive array store: {err:?}")))?;
        }
        Ok(handle)
    }

    /// Allocates an object array (`SHIM_CLASS_OBJECT_ARRAY`) whose
    /// elements live in heap fields, readable by native shims.
    pub fn alloc_object_array(
        &mut self,
        rt: &mut McRuntime,
        elements: &[JValue],
    ) -> ObjHandle {
        let handle = rt
            .heap
            .alloc_instance(SHIM_CLASS_OBJECT_ARRAY, elements.len());
        for (slot, value) in elements.iter().enumerate() {
            let _ = rt.heap.set_field(handle, slot, *value);
        }
        handle
    }

    fn array_len(&mut self, rt: &mut McRuntime, handle: ObjHandle) -> Result<usize, ClassLoadError> {
        if handle.is_null() {
            return Err(self.implicit_exception("java/lang/NullPointerException", rt));
        }
        if rt.heap.class_id_of(handle).is_some_and(is_heap_array_class)
            && let Ok(crate::heap::HeapObject::Instance { fields, .. }) = rt.heap.object(handle)
        {
            return Ok(fields.len());
        }
        rt.heap
            .int_array_len(handle)
            .map_err(|err| invalid(format!("arraylength on non-array: {err:?}")))
    }

    fn array_get(
        &self,
        rt: &McRuntime,
        handle: ObjHandle,
        index: usize,
    ) -> Result<JValue, ClassLoadError> {
        if rt.heap.class_id_of(handle).is_some_and(is_heap_array_class) {
            return rt
                .heap
                .get_field(handle, index)
                .map_err(|err| invalid(format!("array load out of bounds: {err:?}")));
        }
        rt.heap
            .int_array_get(handle, index)
            .map(JValue::I32)
            .map_err(|err| invalid(format!("array load on non-array: {err:?}")))
    }

    fn array_set(
        &mut self,
        rt: &mut McRuntime,
        handle: ObjHandle,
        index: usize,
        value: JValue,
    ) -> Result<(), ClassLoadError> {
        if rt.heap.class_id_of(handle).is_some_and(is_heap_array_class) {
            return rt
                .heap
                .set_field(handle, index, value)
                .map_err(|err| invalid(format!("array store out of bounds: {err:?}")));
        }
        match value.as_i32() {
            Some(int_value) => rt
                .heap
                .int_array_set(handle, index, int_value)
                .map_err(|err| invalid(format!("array store on non-array: {err:?}"))),
            None => Err(invalid("array store on non-array")),
        }
    }

    /// `instanceof` name check: loaded-class hierarchy (superclass
    /// chain + interfaces) or the well-known/shim heap class mapping.
    pub(crate) fn is_instance_of_name(
        &self,
        handle: ObjHandle,
        target: &str,
        rt: &McRuntime,
    ) -> bool {
        if !rt.heap.is_live(handle) {
            return false;
        }
        if target == "java/lang/Object" {
            return true;
        }
        // Reflection, catch matching and instanceof must cross the same
        // boundary from a loaded subclass to a library-provided superclass.
        let matches = |name: &str| crate::mod_shims::class_name_is_assignable(self, name, target);
        self.concrete_class_of(handle, rt).is_ok_and(|name| matches(&name))
            || self.lambdas.get(&handle).is_some_and(|lambda| matches(&lambda.interface_name))
            || rt.heap.class_id_of(handle).is_some_and(|id| {
                Self::shim_class_names(id).iter().any(|name| matches(name))
            })
    }

    /// The loaded class with this internal name, if any.
    pub fn loaded_class(&self, name: &str) -> Option<&LoadedClass> {
        self.classes.get(name)
    }

    // StackWalker.getCallerClass skips its immediate Java caller. Track frame
    // identity, not distinct owners: two adjacent frames may be in one class.
    pub(crate) fn parent_class(&self) -> Option<&str> {
        self.class_name_of_id(self.parent_owner?)
    }

    pub(crate) fn caller_class(&self) -> Option<&str> {
        self.class_name_of_id(self.active_owner?)
    }

    /// The heap class id assigned to a loaded class, if any.
    pub fn class_id_of(&self, name: &str) -> Option<ClassId> {
        self.class_ids.get(name).copied()
    }

    /// Runs `<clinit>` for `class_name` exactly once, after its
    /// superclass; re-entrant or cyclic initialization fails closed
    /// with [`ClassLoadError::ClinitCycle`].
    pub fn ensure_initialized(
        &mut self,
        class_name: &str,
        rt: &mut McRuntime,
    ) -> Result<(), ClassLoadError> {
        self.ensure_initialized_inner(class_name, rt, false)
    }

    fn ensure_initialized_inner(
        &mut self,
        class_name: &str,
        rt: &mut McRuntime,
        from_super: bool,
    ) -> Result<(), ClassLoadError> {
        if !self.classes.contains_key(class_name) && !self.ensure_class_loaded(class_name) {
            return Err(ClassLoadError::ClassNotFound(class_name.to_owned()));
        }
        if self.initialized.contains(class_name) {
            return Ok(());
        }
        if let Some(failure) = self.init_failures.get(class_name) {
            return Err(match failure {
                ClassLoadError::JavaException { .. } => {
                    self.implicit_exception("java/lang/NoClassDefFoundError", rt)
                }
                other => other.clone(),
            });
        }
        let headroom = (self.total_exec_steps, self.exec_depth, self.native_invoke_depth);
        if let Some(&(steps, depth, native)) = self.init_budget_failures.get(class_name)
            && headroom.0 >= steps && headroom.1 >= depth && headroom.2 >= native
        {
            return Err(ClassLoadError::StepLimitExceeded);
        }
        if self.init_stack.iter().any(|name| name == class_name) {
            if from_super && !self.in_clinit_body.contains(class_name) {
                return Err(ClassLoadError::ClinitCycle(class_name.to_owned()));
            }
            return Ok(());
        }
        self.init_stack.push(class_name.to_owned());
        if self.platform_init_errors.is_some()
            && let Ok(filter) = std::env::var("MCHYPER_TRACE_INIT")
            && class_name.contains(&filter)
        {
            eprintln!("init {:?} from {:?}: {}", std::thread::current().id(),
                self.caller_class(), self.init_stack.join(" -> "));
        }
        let mut result: Result<(), ClassLoadError> = Ok(());
        let super_name = self
            .classes
            .get(class_name)
            .and_then(|class| class.super_name.clone());
        if let Some(super_name) = super_name {
            if !self.classes.contains_key(&super_name) {
                let _ = self.ensure_class_loaded(&super_name);
            }
            if self.classes.contains_key(&super_name) {
                result = self.ensure_initialized_inner(&super_name, rt, true);
            }
        }
        if result.is_ok() {
            let clinit = self.find_own_method(class_name, "<clinit>", "()V");
            if let Some((defining, method)) = clinit {
                self.in_clinit_body.insert(class_name.to_owned());
                result = self.execute_method(&defining, &method, &[], rt).map(|_| ());
                self.in_clinit_body.remove(class_name);
                // Best-effort `<clinit>` for lazily-lifted platform classes:
                // a partially unshimmed static initializer must not abort the
                // requested target method or field access on the class, so
                // mark initialization done and continue. Explicitly defined
                // mod classes keep strict `<clinit>` error propagation.
                if let Err(err) = &result
                    && self.platform_loaded.contains(class_name)
                {
                    if let Some(errors) = &mut self.platform_init_errors {
                        errors.push((class_name.to_owned(), err.to_string()));
                    }
                    if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                        eprintln!("platform <clinit> {class_name}: {err}");
                    }
                    result = Ok(());
                }
            }
        }
        if let Some(pos) = self.init_stack.iter().rposition(|name| name == class_name) {
            self.init_stack.remove(pos);
        }
        if let Err(error) = &result {
            if matches!(error, ClassLoadError::StepLimitExceeded) {
                self.init_budget_failures.insert(class_name.to_owned(), headroom);
            } else {
                self.init_failures.insert(class_name.to_owned(), error.clone());
            }
            if self.is_enum(class_name)
                && let ClassLoadError::JavaException { class, object, .. } = error
                && !crate::mod_shims::class_name_is_assignable(self, class, "java/lang/Error")
            {
                let wrapper = self.implicit_exception("java/lang/ExceptionInInitializerError", rt);
                if let ClassLoadError::JavaException { object: handle, .. } = &wrapper {
                    // Root the cause in the wrapper while the exception unwinds.
                    rt.heap.set_field(*handle, 0, JValue::Ref(*object))
                        .map_err(|_| invalid("missing initializer cause slot"))?;
                    if let Some(bound) = self.call_exact_shim(
                        "java/lang/ExceptionInInitializerError",
                        "<init>",
                        "(Ljava/lang/Throwable;)V",
                        &[JValue::Ref(*handle), JValue::Ref(*object)],
                        rt,
                    ) {
                        bound?;
                    }
                }
                return Err(wrapper);
            }
        } else {
            self.initialized.insert(class_name.to_owned());
        }
        result
    }

    /// Reads a static field, resolving inherited fields to their
    /// defining class; `None` when no such static exists.
    pub fn get_static(&self, class_name: &str, field_name: &str) -> Option<JValue> {
        let owner = self
            .static_owner_by_name(class_name, field_name)
            .unwrap_or_else(|| class_name.to_owned());
        self.statics.get(&(owner, field_name.to_owned())).copied()
    }

    /// Read a field supplied by its original class, with JVM initialization order.
    pub(crate) fn read_platform_static(
        &mut self,
        class: &str,
        field: &str,
        descriptor: &str,
        rt: &mut McRuntime,
    ) -> Result<JValue, ClassLoadError> {
        self.ensure_class_loaded(class);
        let owner = self.static_owner(class, field, descriptor)
            .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{class}.{field}:{descriptor}")))?;
        self.ensure_initialized(&owner, rt)?;
        Ok(self.get_static(&owner, field).unwrap_or_else(|| default_value(descriptor)))
    }

    /// Resolves a `field_cp` against the defining class constant
    /// pool to `(owner, name, descriptor)` for native trampolines.
    fn native_field_ref(
        &self,
        defining_class: &str,
        field_cp: i32,
    ) -> Option<(String, String, String)> {
        let class = self.classes.get(defining_class)?;
        cp_member_ref(&class.const_pool, u16::try_from(field_cp).ok()?).ok()
    }

    fn string_virtual_field(
        &mut self,
        handle: ObjHandle,
        field_name: &str,
        descriptor: &str,
        rt: &mut McRuntime,
    ) -> Option<JValue> {
        let text = rt.heap.java_string(handle).ok()?.to_owned();
        Some(match field_name {
            "value" => {
                // JDK compact strings use one byte per Latin-1 code unit,
                // otherwise UTF-16 in the byte order exposed by StringUTF16.
                let bytes: Vec<u8> = if text.chars().all(|c| c <= '\u{ff}') {
                    text.chars().map(|c| c as u8).collect()
                } else {
                    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
                };
                let arr = self.alloc_typed_array(rt, CLASS_ARRAY_BYTE, bytes.len(), JValue::I32(0));
                for (i, &b) in bytes.iter().enumerate() {
                    let _ = self.array_set(rt, arr, i, JValue::I32(i32::from(b as i8)));
                }
                JValue::Ref(arr)
            }
            "coder" => JValue::I32(i32::from(text.chars().any(|c| c > '\u{ff}'))),
            "hash" => {
                let mut h: i32 = 0;
                for ch in text.encode_utf16() {
                    h = h.wrapping_mul(31).wrapping_add(i32::from(ch));
                }
                JValue::I32(h)
            }
            "hashIsZero" => {
                let mut h: i32 = 0;
                for ch in text.encode_utf16() {
                    h = h.wrapping_mul(31).wrapping_add(i32::from(ch));
                }
                JValue::I32(i32::from(h == 0))
            }
            _ => default_value(descriptor),
        })
    }

    /// Reads a heap instance field for a native getter trampoline,
    /// bit-encoding the stored value exactly as the interpreter's
    /// `getfield` would return it (descriptor default when unset or
    /// on an external/unloaded layout).
    pub fn native_get_field(
        &mut self,
        defining_class: &str,
        obj: i32,
        field_cp: i32,
        rt: &mut McRuntime,
    ) -> i64 {
        let Some((owner, name, descriptor)) = self.native_field_ref(defining_class, field_cp)
        else {
            return 0;
        };
        let handle = ObjHandle(obj);
        if owner == "java/lang/String"
            && let Some(val) = self.string_virtual_field(handle, &name, &descriptor, rt)
        {
            return encode_jvalue_bits(val);
        }
        let Some(slot) = self.field_slot(&owner, &name, &descriptor) else {
            return encode_jvalue_bits(self.shim_instance_field(handle, &owner, &name, &descriptor)
                .unwrap_or_else(|| default_value(&descriptor)));
        };
        match rt.heap.get_field(handle, slot) {
            Ok(JValue::Null) => encode_jvalue_bits(default_value(&descriptor)),
            Ok(value) => encode_jvalue_bits(value),
            Err(_) => encode_jvalue_bits(default_value(&descriptor)),
        }
    }

    /// Writes a heap instance field for a native setter trampoline.
    pub fn native_put_field(
        &mut self,
        defining_class: &str,
        obj: i32,
        field_cp: i32,
        val_bits: i64,
        rt: &mut McRuntime,
    ) {
        let Some((owner, name, descriptor)) = self.native_field_ref(defining_class, field_cp)
        else {
            return;
        };
        let Some(slot) = self.field_slot(&owner, &name, &descriptor) else {
            return;
        };
        let value = decode_bits_jvalue(&descriptor, val_bits);
        let _result = rt.heap.set_field(ObjHandle(obj), slot, value);
    }

    /// Reads a static field for a native getter trampoline,
    /// resolving inherited/shimmed statics like the interpreter.
    pub fn native_get_static(
        &mut self,
        defining_class: &str,
        field_cp: i32,
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        let Some((owner, name, descriptor)) = self.native_field_ref(defining_class, field_cp)
        else {
            return Err(invalid("getstatic without a field reference"));
        };
        let _ = self.ensure_class_loaded(&owner);
        if self.platform_loaded.contains(&owner)
            && let Some(value) = self.resolve_static_field_shim(&owner, &name, &descriptor, rt)
        {
            return Ok(encode_jvalue_bits(value));
        }
        if let Some(declaring) = self.static_owner(&owner, &name, &descriptor) {
            if !self.initialized.contains(&declaring) {
                self.ensure_initialized(&declaring, rt)?;
            }
            if let Some(value) = self.statics.get(&(declaring, name.clone())) {
                return Ok(encode_jvalue_bits(*value));
            }
        }
        if let Some(value) = self.resolve_static_field_shim(&owner, &name, &descriptor, rt) {
            return Ok(encode_jvalue_bits(value));
        }
        Err(ClassLoadError::FieldNotFound(format!("{owner}.{name}:{descriptor}")))
    }

    /// Writes a static field for a native setter trampoline.
    pub fn native_put_static(
        &mut self,
        defining_class: &str,
        field_cp: i32,
        val_bits: i64,
        rt: &mut McRuntime,
    ) {
        let Some((owner, name, descriptor)) = self.native_field_ref(defining_class, field_cp)
        else {
            return;
        };
        let _ = rt;
        let value = decode_bits_jvalue(&descriptor, val_bits);
        let declaring = self.static_owner(&owner, &name, &descriptor);
        if (declaring.is_none()
            || self.platform_loaded.contains(&owner))
            && self
                .static_field_shims
                .keys()
                .any(|(o, n, _)| o == &owner && n == &name)
        {
            self.resolved_static_fields
                .insert((owner.clone(), name.clone(), descriptor), value);
        }
        self.set_static(declaring.as_deref().unwrap_or(&owner), &name, value);
    }

    /// Resolves a constant-pool index against the defining class.
    fn native_cp_entry(&self, defining_class: &str, cp_idx: i32) -> Option<CpEntry> {
        let idx = usize::try_from(cp_idx).ok()?;
        self.classes.get(defining_class)?.const_pool.get(idx).cloned()
    }

    /// `ldc` string constant for a native trampoline: allocates the
    /// string on the live heap (mirroring the interpreter's `ldc`).
    pub fn native_const_string(
        &mut self,
        defining_class: &str,
        cp_idx: i32,
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        match self.native_cp_entry(defining_class, cp_idx) {
            Some(CpEntry::String { string_index }) => {
                let class = self
                    .classes
                    .get(defining_class)
                    .ok_or_else(|| ClassLoadError::ClassNotFound(defining_class.to_owned()))?;
                let text = cp_utf8(&class.const_pool, string_index)?;
                Ok(i64::from(rt.heap.intern_string(text, None).0))
            }
            other => Err(invalid(format!(
                "const_string index {cp_idx} is not a String constant: {other:?}"
            ))),
        }
    }

    /// `new` allocation for a native trampoline: allocates a loaded
    /// class instance (or a shim-init placeholder), mirroring the
    /// interpreter's `new` opcode.
    pub fn native_new_obj(
        &mut self,
        defining_class: &str,
        class_cp: i32,
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        let class_idx = u16::try_from(class_cp)
            .map_err(|_| invalid(format!("new_obj bad class index {class_cp}")))?;
        let class_name = {
            let class = self
                .classes
                .get(defining_class)
                .ok_or_else(|| ClassLoadError::ClassNotFound(defining_class.to_owned()))?;
            cp_class_name(&class.const_pool, class_idx)?
        };
        let handle = self.new_bytecode_object(&class_name, Some(defining_class), rt)?;
        Ok(i64::from(handle.0))
    }

    fn native_handle(arr: i32) -> Result<ObjHandle, ClassLoadError> {
        if arr == 0 {
            return Err(invalid("null array reference"));
        }
        Ok(ObjHandle(arr))
    }

    /// `arraylength` for a native trampoline.
    pub fn native_array_len(
        &mut self,
        arr: i32,
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        let len = self.array_len(rt, ObjHandle(arr))?;
        Ok(len as i64)
    }

    /// Element load for a native trampoline; result bits follow
    /// `ty_tag` (0 Void, 1 Bool, 2 I32, 3 I64, 4 F64, 5 Ref).
    pub fn native_array_get(
        &self,
        arr: i32,
        idx: i32,
        ty_tag: i32,
        rt: &McRuntime,
    ) -> Result<i64, ClassLoadError> {
        let handle = Self::native_handle(arr)?;
        let index = usize::try_from(idx)
            .map_err(|_| invalid(format!("array index {idx} out of bounds")))?;
        let value = self.array_get(rt, handle, index)?;
        Ok(match ty_tag {
            3 => match value {
                JValue::I64(v) => v,
                JValue::I32(v) => i64::from(v),
                JValue::F64(v) => v.to_bits() as i64,
                JValue::Ref(h) => i64::from(h.0),
                JValue::Null => 0,
            },
            4 => match value {
                JValue::F64(v) => v.to_bits() as i64,
                JValue::I64(v) => v,
                JValue::I32(v) => i64::from(v),
                JValue::Ref(h) => i64::from(h.0),
                JValue::Null => 0,
            },
            5 => match value {
                JValue::Ref(h) => i64::from(h.0),
                JValue::Null => 0,
                JValue::I32(v) => i64::from(v),
                JValue::I64(v) => v,
                JValue::F64(v) => v.to_bits() as i64,
            },
            _ => match value {
                JValue::I32(v) => i64::from(v),
                JValue::I64(v) => v,
                JValue::F64(v) => v.to_bits() as i64,
                JValue::Ref(h) => i64::from(h.0),
                JValue::Null => 0,
            },
        })
    }

    /// Element store for a native trampoline.
    pub fn native_array_set(
        &mut self,
        arr: i32,
        idx: i32,
        val_bits: i64,
        ty_tag: i32,
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        let handle = Self::native_handle(arr)?;
        let index = usize::try_from(idx)
            .map_err(|_| invalid(format!("array index {idx} out of bounds")))?;
        let value = match ty_tag {
            3 => JValue::I64(val_bits),
            4 => JValue::F64(f64::from_bits(val_bits as u64)),
            5 => {
                if val_bits == 0 {
                    JValue::Null
                } else {
                    JValue::Ref(ObjHandle(val_bits as i32))
                }
            }
            _ => JValue::I32(val_bits as i32),
        };
        self.array_set(rt, handle, index, value)?;
        Ok(0)
    }

    /// Array allocation for a native trampoline. `elem_kind = 0`
    /// denotes a reference array; otherwise the JVM `atype` byte.
    pub fn native_new_array(
        &mut self,
        elem_kind: i32,
        len: i32,
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        let count = usize::try_from(len)
            .map_err(|_| invalid(format!("newarray negative count {len}")))?;
        let default = match elem_kind {
            0 => JValue::Null,
            4 | 5 | 8 | 9 | 10 => JValue::I32(0),
            6 | 7 => JValue::F64(0.0),
            11 => JValue::I64(0),
            other => return Err(invalid(format!("newarray bad atype {other}"))),
        };
        check_array_size(&[len], self.caller_class().unwrap_or("native"))?;
        let handle = self.alloc_array(rt, count, default);
        Ok(i64::from(handle.0))
    }

    /// Method call for a native trampoline: resolves `method_cp`
    /// against the defining class and dispatches through this
    /// loader, so the callee re-enters `execute_method` (and its
    /// native executor, restored by the trampoline wrapper) cleanly.
    pub fn native_invoke_method(
        &mut self,
        defining_class: &str,
        kind: i32,
        method_cp: i32,
        argc: i32,
        args_bits: [i64; 3],
        rt: &mut McRuntime,
    ) -> Result<i64, ClassLoadError> {
        const MAX_NATIVE_INVOKE_DEPTH: u32 = 64;
        const MAX_TOTAL_EXEC_STEPS: u64 = 5_000_000;
        self.total_exec_steps = self.total_exec_steps.saturating_add(1);
        if self.native_invoke_depth >= MAX_NATIVE_INVOKE_DEPTH
            || self.total_exec_steps >= MAX_TOTAL_EXEC_STEPS
        {
            if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                eprintln!(
                    "native_invoke_depth/budget limit in {defining_class} cp={method_cp} depth={} total_steps={}",
                    self.native_invoke_depth, self.total_exec_steps
                );
            }
            return Err(ClassLoadError::StepLimitExceeded);
        }
        let method_idx = u16::try_from(method_cp)
            .map_err(|_| invalid(format!("invoke_method bad method index {method_cp}")))?;
        let (owner, name, descriptor) = {
            let class = self
                .classes
                .get(defining_class)
                .ok_or_else(|| ClassLoadError::ClassNotFound(defining_class.to_owned()))?;
            cp_member_ref(&class.const_pool, method_idx)?
        };
        // Split descriptor parameters and decode argument bits.
        let param_types = descriptor_param_types(&descriptor)?;
        let argc = usize::try_from(argc)
            .map_err(|_| invalid("invoke_method negative argc"))?
            .min(3);
        let invoke_kind = match kind {
            0 => InvokeKind::Static,
            1 => InvokeKind::Virtual,
            3 => InvokeKind::Interface,
            _ => InvokeKind::Special,
        };
        let is_static = matches!(invoke_kind, InvokeKind::Static);
        let expected = param_types.len() + usize::from(!is_static);
        if argc != expected {
            return Err(invalid(format!(
                "invoke_method argc {argc} != expected {expected} for {owner}.{name}{descriptor}"
            )));
        }
        let mut cursor = 0usize;
        let receiver = if is_static {
            None
        } else {
            let recv_bits = args_bits[cursor];
            cursor += 1;
            Some(JValue::Ref(ObjHandle(recv_bits as i32)))
        };
        let mut call_args: Vec<JValue> = Vec::with_capacity(param_types.len());
        for param in &param_types {
            call_args.push(decode_bits_jvalue(param, args_bits[cursor]));
            cursor += 1;
        }
        self.native_invoke_depth += 1;
        let result = self.dispatch_invoke(
            invoke_kind,
            &owner,
            &name,
            &descriptor,
            receiver,
            call_args,
            Some(defining_class),
            rt,
        );
        self.native_invoke_depth -= 1;
        let value = result?;
        Ok(match value {
            None => 0,
            Some(v) => encode_jvalue_bits(v),
        })
    }

    /// Writes a static field, resolving inherited fields to their
    /// defining class (creating the entry under `class_name` when
    /// the field is not declared on any loaded class).
    pub fn set_static(&mut self, class_name: &str, field_name: &str, value: JValue) {
        let owner = self
            .static_owner_by_name(class_name, field_name)
            .unwrap_or_else(|| class_name.to_owned());
        self.statics.insert((owner, field_name.to_owned()), value);
    }

    /// Resolves a virtual call on `concrete_class` to the class
    /// defining the implementation (subclass overrides win).
    pub fn resolve_virtual(
        &self,
        concrete_class: &str,
        method_name: &str,
        descriptor: &str,
    ) -> Result<String, ClassLoadError> {
        if !self.classes.contains_key(concrete_class) {
            return Err(ClassLoadError::ClassNotFound(concrete_class.to_owned()));
        }
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut current = Some(concrete_class.to_owned());
        while let Some(class_name) = current {
            if !visited.insert(class_name.clone()) {
                return Err(ClassLoadError::ClinitCycle(class_name));
            }
            let Some(class) = self.classes.get(&class_name) else {
                break;
            };
            if class
                .methods
                .iter()
                .any(|m| !m.is_static && m.name == method_name && m.descriptor == descriptor)
            {
                return Ok(class_name);
            }
            current = class.super_name.clone();
        }
        for class_name in self.chain_top_down(concrete_class) {
            if let Some(class) = self.classes.get(&class_name) {
                let mut pending = class.interfaces.clone();
                let mut seen_interfaces: BTreeSet<String> = BTreeSet::new();
                while let Some(interface) = pending.pop() {
                    if !seen_interfaces.insert(interface.clone()) {
                        continue;
                    }
                    if let Some((defining, _method)) =
                        self.find_method(&interface, method_name, descriptor)
                    {
                        return Ok(defining);
                    }
                    if let Some(interface_class) = self.classes.get(&interface) {
                        pending.extend(interface_class.interfaces.iter().cloned());
                    }
                }
            }
        }
        Err(ClassLoadError::MethodNotFound(format!(
            "{concrete_class}.{method_name}{descriptor}"
        )))
    }

    /// Allocates an instance of a loaded class on the runtime heap
    /// with descriptor defaults in every inherited field slot.
    pub fn new_instance(
        &mut self,
        class_name: &str,
        rt: &mut McRuntime,
    ) -> Result<ObjHandle, ClassLoadError> {
        if !self.classes.contains_key(class_name) && !self.ensure_class_loaded(class_name) {
            return Err(ClassLoadError::ClassNotFound(class_name.to_owned()));
        }
        let _ = self.ensure_class_loaded(class_name);
        self.ensure_initialized(class_name, rt)?;
        self.allocate_loaded(class_name, rt)
    }

    /// Writes `value` into the named instance field of `handle` when its
    /// concrete class (or any loaded superclass) defines that slot.
    /// Returns the heap field slot for `field_name` on `class_name`
    /// (loading the class and walking its superclass layout if needed).
    /// Used by `jdk.internal.misc.Unsafe.objectFieldOffset`.
    pub fn field_slot_by_name(&mut self, class_name: &str, field_name: &str) -> Option<usize> {
        let _ = self.ensure_class_loaded(class_name);
        self.classes.get(class_name).and_then(|class| {
            class.instance_field_slots.get(field_name).copied().or_else(|| {
                self.layout_entries(class_name)
                    .into_iter()
                    .rev()
                    .find(|entry| entry.name == field_name)
                    .map(|entry| entry.slot)
            })
        })
    }

    /// Reads an instance field by name on a loaded class handle (walking
    /// the superclass layout), or `None` if absent.
    pub fn get_instance_field_by_name(
        &self,
        handle: ObjHandle,
        field_name: &str,
        rt: &McRuntime,
    ) -> Option<JValue> {
        let concrete = self.concrete_class_of_maybe(JValue::Ref(handle), rt)?;
        let slot = self.classes.get(&concrete).and_then(|class| {
            class.instance_field_slots.get(field_name).copied().or_else(|| {
                self.layout_entries(&concrete)
                    .into_iter()
                    .rev()
                    .find(|entry| entry.name == field_name)
                    .map(|entry| entry.slot)
            })
        })?;
        rt.heap.get_field(handle, slot).ok()
    }

    pub fn set_instance_field_by_name(
        &self,
        handle: ObjHandle,
        field_name: &str,
        value: JValue,
        rt: &mut McRuntime,
    ) -> bool {
        let Some(concrete) = self.concrete_class_of_maybe(JValue::Ref(handle), rt) else {
            return false;
        };
        let slot = self.classes.get(&concrete).and_then(|class| {
            class.instance_field_slots.get(field_name).copied().or_else(|| {
                self.layout_entries(&concrete)
                    .into_iter()
                    .rev()
                    .find(|entry| entry.name == field_name)
                    .map(|entry| entry.slot)
            })
        });
        slot.is_some_and(|s| rt.heap.set_field(handle, s, value).is_ok())
    }

    /// Store an instance field owned by a Java boundary constructor when the
    /// declaring class has no loaded object layout.
    pub(crate) fn set_shim_instance_field(
        &mut self, handle: ObjHandle, field: (&'static str, &'static str, &'static str),
        value: JValue,
    ) {
        self.shim_instance_fields.entry(handle).or_default().insert(field, value);
    }

    fn shim_instance_field(&mut self, handle: ObjHandle, owner: &str, name: &str, descriptor: &str) -> Option<JValue> {
        let fields = self.shim_instance_fields.get(&handle)?;
        let (&(declaring, _, _), &value) = fields.iter()
            .find(|((_, key, ty), _)| *key == name && *ty == descriptor)?;
        self.is_assignable_from(declaring, owner).then_some(value)
    }

    /// Returns all explicitly loaded classes carrying `@Mod("...")`
    /// (`(class_name, mod_id, init_descriptors)`), sorted deterministically.
    pub fn mod_entrypoints(&self) -> Vec<(String, String, Vec<String>)> {
        let mut out = Vec::new();
        for (name, cls) in &self.classes {
            if self.platform_loaded.contains(name) {
                continue;
            }
            if let Some(mod_id) = &cls.mod_annotation_id {
                let inits: Vec<String> = cls
                    .methods
                    .iter()
                    .filter(|m| !m.is_static && m.name == "<init>")
                    .map(|m| m.descriptor.clone())
                    .collect();
                out.push((name.clone(), mod_id.clone(), inits));
            }
        }
        out
    }

    /// Invokes a constructor `<init>` on an already-allocated `handle`.
    pub fn invoke_constructor(
        &mut self,
        handle: ObjHandle,
        class_name: &str,
        descriptor: &str,
        args: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<(), ClassLoadError> {
        let _ = self.dispatch_invoke(
            InvokeKind::Special,
            class_name,
            "<init>",
            descriptor,
            Some(JValue::Ref(handle)),
            args.to_vec(),
            None,
            rt,
        )?;
        Ok(())
    }

    /// Invokes a static method (initializing the class first), or a
    /// registered native shim when the class/method is not bytecode.
    pub fn invoke_static(
        &mut self,
        class_name: &str,
        method_name: &str,
        descriptor: &str,
        args: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        if !self.classes.contains_key(class_name) {
            if let Some(result) = self.call_shim(class_name, method_name, descriptor, args, rt) {
                return result;
            }
            if !self.ensure_class_loaded(class_name) {
                return Err(ClassLoadError::ClassNotFound(class_name.to_owned()));
            }
        }
        let _ = self.ensure_class_loaded(class_name);
        if self.platform_loaded.contains(class_name)
            && let Some(result) =
                self.call_exact_shim(class_name, method_name, descriptor, args, rt)
        {
            return result;
        }
        self.ensure_initialized(class_name, rt)?;
        match self.find_method(class_name, method_name, descriptor) {
            Some((defining, method)) => {
                if defining != class_name
                    && self.platform_loaded.contains(&defining)
                    && let Some(result) =
                        self.call_exact_shim(&defining, method_name, descriptor, args, rt)
                {
                    return result;
                }
                if !method.is_static {
                    return Err(invalid(format!(
                        "{defining}.{method_name}{descriptor} is not static"
                    )));
                }
                self.execute_method(&defining, &method, args, rt)
            }
            None => match self.call_shim(class_name, method_name, descriptor, args, rt) {
                Some(result) => result,
                None => Err(ClassLoadError::MethodNotFound(format!(
                    "{class_name}.{method_name}{descriptor}"
                ))),
            },
        }
    }

    /// Dispatch a collection's equals callback. Resolve before executing so a
    /// missing method *inside* an override cannot trigger a second comparison.
    pub(crate) fn invoke_equals(
        &mut self,
        receiver: ObjHandle,
        other: JValue,
        rt: &mut McRuntime,
    ) -> Result<bool, ClassLoadError> {
        const DESC: &str = "(Ljava/lang/Object;)Z";
        let concrete = self.concrete_class_of(receiver, rt)?;
        self.ensure_hierarchy_loaded(&concrete);
        let result = match self.resolve_virtual(&concrete, "equals", DESC) {
            Ok(_) if !self.lambdas.contains_key(&receiver) => {
                self.invoke_virtual(receiver, "equals", DESC, &[other], rt)?
            }
            // A lambda inherits Object.equals, never its functional method.
            Ok(_) | Err(ClassLoadError::ClassNotFound(_) | ClassLoadError::MethodNotFound(_)) => {
                let args = [JValue::Ref(receiver), other];
                self.call_exact_shim(&concrete, "equals", DESC, &args, rt)
                    .or_else(|| self.call_exact_shim("java/lang/Object", "equals", DESC, &args, rt))
                    .ok_or_else(|| ClassLoadError::MethodNotFound(format!("{concrete}.equals{DESC}")))??
            }
            Err(err) => return Err(err),
        };
        match result {
            Some(JValue::I32(value)) => Ok(value != 0),
            _ => Err(invalid("equals did not return a boolean")),
        }
    }

    /// Invokes a virtual method on a heap object, dispatching to
    /// the concrete class's override.
    pub fn invoke_virtual(
        &mut self,
        obj_handle: ObjHandle,
        method_name: &str,
        descriptor: &str,
        args: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        if let Some(lambda) = self.lambdas.get(&obj_handle).cloned() {
            return self.invoke_captured_lambda(lambda, args.to_vec(), rt);
        }
        let concrete = self.concrete_class_of(obj_handle, rt)?;
        let _ = self.ensure_class_loaded(&concrete);
        self.ensure_hierarchy_loaded(&concrete);
        let defining = match self.resolve_virtual(&concrete, method_name, descriptor) {
            Ok(defining) => defining,
            Err(err) => {
                let mut shim_args = Vec::with_capacity(args.len() + 1);
                shim_args.push(JValue::Ref(obj_handle));
                shim_args.extend_from_slice(args);
                if self.platform_loaded.contains(&concrete)
                    && let Some(result) = self.call_exact_shim(
                        &concrete,
                        method_name,
                        descriptor,
                        &shim_args,
                        rt,
                    )
                {
                    return result;
                }
                if let Some(result) =
                    self.call_shim(&concrete, method_name, descriptor, &shim_args, rt)
                {
                    return result;
                }
                return Err(err);
            }
        };
        if self.platform_loaded.contains(&defining) {
            let mut shim_args = Vec::with_capacity(args.len() + 1);
            shim_args.push(JValue::Ref(obj_handle));
            shim_args.extend_from_slice(args);
            if let Some(result) =
                self.call_exact_shim(&defining, method_name, descriptor, &shim_args, rt)
            {
                return result;
            }
        }
        self.ensure_initialized(&concrete, rt)?;
        let Some(method) = self.find_own_method(&defining, method_name, descriptor) else {
            return Err(ClassLoadError::MethodNotFound(format!(
                "{defining}.{method_name}{descriptor}"
            )));
        };
        let mut locals = Vec::with_capacity(args.len() + 1);
        locals.push(JValue::Ref(obj_handle));
        locals.extend_from_slice(args);
        self.execute_method(&defining, &method.1, &locals, rt)
    }

    // ---- internal helpers ----

    fn ensure_class_loaded_inner(
        &mut self,
        class_name: &str,
        visiting: &mut BTreeSet<String>,
    ) -> bool {
        if class_name.is_empty() || class_name.starts_with('[') {
            return false;
        }
        if !visiting.insert(class_name.to_owned()) {
            return self.classes.contains_key(class_name);
        }
        if !self.classes.contains_key(class_name) {
            let application = self.application_index.as_ref().filter(|i| i.contains(class_name));
            let platform = application.is_none();
            if let Some(bytes) = application
                .or(self.platform_index.as_ref())
                .and_then(|index| index.load_class_bytes(class_name))
            {
                if self.define_class_bytes(&bytes).is_err() {
                    visiting.remove(class_name);
                    return false;
                }
                if platform {
                    self.platform_loaded.insert(class_name.to_owned());
                }
            } else if !self.load_enum(class_name) {
                visiting.remove(class_name);
                return false;
            }
            self.lazy_loaded_count += 1;
        }
        let super_name = self
            .classes
            .get(class_name)
            .and_then(|class| class.super_name.clone());
        if let Some(super_name) = super_name
            && super_name != "java/lang/Object"
        {
            let _ = self.ensure_class_loaded_inner(&super_name, visiting);
        }
        visiting.remove(class_name);
        true
    }

    /// Lazily materializes `class_name`, its superclass chain, and its
    /// declared (super)interfaces when they are available in the
    /// attached platform index.
    fn ensure_hierarchy_loaded(&mut self, class_name: &str) {
        let mut pending = vec![class_name.to_owned()];
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let _ = self.ensure_class_loaded(&name);
            let Some(class) = self.classes.get(&name) else {
                continue;
            };
            if let Some(super_name) = &class.super_name
                && super_name != "java/lang/Object"
            {
                pending.push(super_name.clone());
            }
            for interface in &class.interfaces {
                pending.push(interface.clone());
            }
        }
    }

    fn has_shim_symbol(&self, owner: &str, name: &str) -> bool {
        shim_overloads(&self.shims, owner, name).next().is_some()
            || shim_overloads(&self.context_shims, owner, name).next().is_some()
    }

    fn has_exact_shim(&self, owner: &str, name: &str, descriptor: &str) -> bool {
        if self.shims.is_empty() && self.context_shims.is_empty() {
            return false;
        }
        let key = (owner.to_owned(), name.to_owned(), descriptor.to_owned());
        self.context_shims.contains_key(&key) || self.shims.contains_key(&key)
    }

    pub(crate) fn restrict_shim_receiver(
        &mut self,
        owner: &'static str,
        methods: &[&'static str],
        id: ClassId,
    ) {
        let entries = self.shim_receivers.entry(owner).or_default();
        for &name in methods {
            entries.insert(name, id);
        }
    }

    fn accepts_receiver(&self, owner: &str, name: &str, id: Option<ClassId>) -> bool {
        self.shim_receivers.get(owner).and_then(|methods| methods.get(name))
            .is_none_or(|expected| Some(*expected) == id)
    }

    fn platform_shim_owner(
        &mut self,
        owner: &str,
        concrete: &str,
        defining: Option<&str>,
        class_id: Option<ClassId>,
        name: &str,
        descriptor: &str,
    ) -> Option<String> {
        // JVMS §5.4.6: selection starts at the receiver's class. When a real
        // bytecode object's own class chain declares the method below the
        // candidate, that override is selected and a supertype shim must not
        // preempt it (e.g. `Object.toString` on a `java/lang/Byte`).
        let real_receiver = class_id.is_some_and(|id| id.0 >= FIRST_CUSTOM_CLASS_ID)
            && !self.has_shim_init(concrete);
        for candidate in [Some(owner), Some(concrete), defining]
            .into_iter()
            .flatten()
        {
            if !self.accepts_receiver(candidate, name, class_id) {
                continue;
            }
            if real_receiver
                && let Some(defining) = defining
                && defining != candidate
                && self.is_assignable_from(candidate, defining)
            {
                continue;
            }
            // Only route `java/util/{Iterator,Map,Set}` interface shims to
            // shim-backed objects (`ClassId < FIRST_CUSTOM_CLASS_ID` or classes
            // with shimmed `<init>` like `HashMap`/`HashSet`/`EnumMap`); real
            // lifted maps/sets/iterators (Guava `CompactHashMap`, `KeySet`,
            // FastUtil) carry real JVM fields and must run their own bytecode.
            if matches!(candidate, "java/util/Iterator" | "java/util/ListIterator")
                && class_id != Some(SHIM_CLASS_ITERATOR)
            {
                continue;
            }
            if (candidate == "java/util/Map$Entry" && class_id != Some(SHIM_CLASS_MAP_ENTRY))
                || (candidate == "java/util/Enumeration" && class_id != Some(SHIM_CLASS_ENUMERATION))
                || (candidate == "java/net/URL" && class_id != Some(SHIM_CLASS_RESOURCE_URL))
                || (candidate == "java/lang/ClassLoader" && class_id != Some(SHIM_CLASS_CLASS_LOADER))
            {
                continue;
            }
            if (candidate == "java/util/stream/Stream" && class_id != Some(SHIM_CLASS_STREAM))
                || (candidate == "java/util/stream/IntStream" && class_id != Some(SHIM_CLASS_INT_STREAM))
            {
                continue;
            }
            if matches!(
                candidate,
                "java/util/Map"
                    | "java/util/Set"
                    | "java/util/Collection"
                    | "java/util/List"
                    | "java/lang/Iterable"
            ) && class_id.is_some_and(|id| id.0 >= FIRST_CUSTOM_CLASS_ID)
                && !self.has_shim_init(concrete)
            {
                continue;
            }
            if self.platform_loaded.contains(candidate)
                && self.has_exact_shim(candidate, name, descriptor)
            {
                return Some(candidate.to_owned());
            }
        }
        None
    }

    /// Calls a shim registered for the exact `(owner, name, descriptor)`
    /// key only (no descriptor-tolerant fallback).
    fn call_exact_shim(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        args: &[JValue],
        rt: &mut McRuntime,
    ) -> Option<Result<Option<JValue>, ClassLoadError>> {
        if self.use_platform_range(owner, name) {
            return None;
        }
        if !self.accepts_receiver(owner, name, args.first().and_then(|v| v.as_ref()).and_then(|h| rt.heap.class_id_of(h))) {
            return None;
        }
        let key = (owner.to_owned(), name.to_owned(), descriptor.to_owned());
        if let Some(shim) = self.context_shims.get(&key).cloned() {
            return Some(shim(self, rt, args));
        }
        if let Some(shim) = self.shims.get(&key).cloned() {
            return Some(shim(rt, args).map_err(ClassLoadError::NativeBridgeError));
        }
        None
    }

    pub(crate) fn ensure_class_id(&mut self, name: &str) -> ClassId {
        if let Some(id) = self.class_ids.get(name) {
            return *id;
        }
        let id = ClassId(self.next_class_id);
        self.next_class_id = self
            .next_class_id
            .wrapping_add(1)
            .max(FIRST_CUSTOM_CLASS_ID);
        self.class_ids.insert(name.to_owned(), id);
        self.class_names.insert(id, name.to_owned());
        id
    }

    /// The loaded class name behind a heap class id.
    pub(crate) fn class_name_of_id(&self, id: ClassId) -> Option<&str> {
        self.class_names.get(&id).map(String::as_str)
    }

    /// Loaded ancestor chain, root first, stopping at missing or
    /// cyclic superclasses (cycles are reported by the strict
    /// initialization path, never by layout computation).
    fn chain_top_down(&self, class_name: &str) -> Vec<String> {
        let mut chain: Vec<String> = Vec::new();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut current = Some(class_name.to_owned());
        while let Some(name) = current {
            if !visited.insert(name.clone()) {
                break;
            }
            let Some(class) = self.classes.get(&name) else {
                break;
            };
            chain.push(name);
            current = class.super_name.clone();
        }
        chain.reverse();
        chain
    }

    fn layout_entries(&self, class_name: &str) -> Vec<LayoutEntry> {
        let mut entries: Vec<LayoutEntry> = Vec::new();
        for owner in self.chain_top_down(class_name) {
            if let Some(class) = self.classes.get(&owner) {
                for field in &class.fields {
                    if !field.is_static {
                        let slot = entries.len();
                        entries.push(LayoutEntry {
                            name: field.name.clone(),
                            descriptor: field.descriptor.clone(),
                            slot,
                        });
                    }
                }
            }
        }
        entries
    }

    fn refresh_subtree(&mut self, root: &str) {
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
        visited.insert(root.to_owned());
        queue.push_back(root.to_owned());
        while let Some(name) = queue.pop_front() {
            self.refresh_class(&name);
            if let Some(subs) = self.subclasses.get(&name).cloned() {
                for sub in subs {
                    if visited.insert(sub.clone()) {
                        queue.push_back(sub);
                    }
                }
            }
        }
    }

    fn refresh_class(&mut self, class_name: &str) {
        let entries = self.layout_entries(class_name);
        let mut slots: BTreeMap<String, usize> = BTreeMap::new();
        for entry in &entries {
            slots.insert(entry.name.clone(), entry.slot);
        }
        let mut vtable: BTreeMap<(String, String), String> = BTreeMap::new();
        for owner in self.chain_top_down(class_name) {
            if let Some(class) = self.classes.get(&owner) {
                for method in &class.methods {
                    if !method.is_static && method.name != "<init>" && method.name != "<clinit>" {
                        vtable.insert(
                            (method.name.clone(), method.descriptor.clone()),
                            owner.clone(),
                        );
                    }
                }
            }
        }
        if let Some(class) = self.classes.get_mut(class_name) {
            class.instance_field_slots = slots;
            class.vtable = vtable;
        }
    }

    fn find_own_method(
        &self,
        class_name: &str,
        method_name: &str,
        descriptor: &str,
    ) -> Option<(String, MethodCode)> {
        let class = self.classes.get(class_name)?;
        class
            .methods
            .iter()
            .find(|m| m.name == method_name && m.descriptor == descriptor)
            .map(|method| (class_name.to_owned(), method.clone()))
    }

    /// Finds a method starting at `start_class`, walking superclasses.
    fn find_method(
        &self,
        start_class: &str,
        method_name: &str,
        descriptor: &str,
    ) -> Option<(String, MethodCode)> {
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut current = Some(start_class.to_owned());
        while let Some(class_name) = current {
            if !visited.insert(class_name.clone()) {
                return None;
            }
            let class = self.classes.get(&class_name)?;
            if let Some(method) = class
                .methods
                .iter()
                .find(|m| m.name == method_name && m.descriptor == descriptor)
            {
                return Some((class_name, method.clone()));
            }
            current = class.super_name.clone();
        }
        None
    }

    /// A symbolic superclass can inherit the implementation of super.m()
    /// from an interface. Search from that owner, never from the receiver:
    /// the receiver often overrides m() with the very call being resolved.
    fn inherited_special_method(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        rt: &mut McRuntime,
    ) -> Result<Option<(String, MethodCode)>, ClassLoadError> {
        if name.starts_with('<') {
            return Ok(None);
        }
        self.ensure_hierarchy_loaded(owner);
        if let Some(method) = self.find_method(owner, name, descriptor) {
            return Ok(Some(method));
        }
        let mut pending: Vec<_> = self.chain_top_down(owner).iter()
            .flat_map(|class| self.classes[class].interfaces.iter().cloned())
            .collect();
        let mut seen = BTreeSet::new();
        let mut declarations = Vec::new();
        while let Some(interface) = pending.pop() {
            if !seen.insert(interface.clone()) {
                continue;
            }
            let Some(class) = self.classes.get(&interface) else { continue };
            pending.extend(class.interfaces.iter().cloned());
            if let Some((declaring, method)) = self.find_own_method(&interface, name, descriptor)
                && method.is_public && !method.is_static
            {
                declarations.push((declaring, method));
            }
        }
        // An abstract redeclaration also suppresses a parent default. Two
        // unrelated surviving implementations cannot be resolved by order.
        let mut selected = None;
        for (declaring, method) in &declarations {
            if method.code.is_empty() || declarations.iter().any(|(other, _)| {
                other != declaring && self.is_assignable_from(declaring, other)
            }) {
                continue;
            }
            if selected.is_some() {
                return Err(self.implicit_exception("java/lang/IncompatibleClassChangeError", rt));
            }
            selected = Some((declaring.clone(), method.clone()));
        }
        if selected.is_none() && !declarations.is_empty() {
            return Err(self.implicit_exception("java/lang/AbstractMethodError", rt));
        }
        Ok(selected)
    }

    /// Finds a concrete (non-abstract) default method across `start_class`,
    /// its superclasses, and all transitively implemented interfaces.
    fn find_interface_default_method(
        &mut self,
        start_class: &str,
        method_name: &str,
        descriptor: &str,
    ) -> Option<(String, MethodCode)> {
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
        queue.push_back(start_class.to_owned());
        while let Some(class_name) = queue.pop_front() {
            if !visited.insert(class_name.clone()) {
                continue;
            }
            let _ = self.ensure_class_loaded(&class_name);
            let Some(class) = self.classes.get(&class_name) else {
                continue;
            };
            if let Some(method) = class
                .methods
                .iter()
                .find(|m| m.name == method_name && m.descriptor == descriptor && !m.code.is_empty())
            {
                return Some((class_name, method.clone()));
            }
            if let Some(super_name) = &class.super_name {
                queue.push_back(super_name.clone());
            }
            for interface in &class.interfaces {
                queue.push_back(interface.clone());
            }
        }
        None
    }

    fn static_owner_by_name(&self, class_name: &str, field_name: &str) -> Option<String> {
        for owner in self.chain_top_down(class_name).into_iter().rev() {
            if let Some(class) = self.classes.get(&owner)
                && class
                    .fields
                    .iter()
                    .any(|f| f.is_static && f.name == field_name)
            {
                return Some(owner);
            }
        }
        None
    }

    fn static_owner(&mut self, class_name: &str, field_name: &str, descriptor: &str) -> Option<String> {
        // JVMS 5.4.3.2: search direct superinterfaces recursively before
        // the superclass. Loading a declaration must not initialize it.
        // Keep an unloaded symbolic owner eligible for exact host bindings.
        let class = self.classes.get(class_name)?;
        let matches = |f: &&FieldMeta| f.name == field_name && f.descriptor == descriptor;
        if let Some(field) = class.fields.iter().find(matches) {
            return field.is_static.then(|| class_name.to_owned());
        }
        let enqueue = |pending: &mut Vec<String>, c: &LoadedClass| {
            if let Some(parent) = &c.super_name && parent != "java/lang/Object" {
                pending.push(parent.clone());
            }
            pending.extend(c.interfaces.iter().rev().cloned());
        };
        let mut pending = Vec::new();
        enqueue(&mut pending, class);
        let mut visited = BTreeSet::from([class_name.to_owned()]);
        while let Some(current) = pending.pop() {
            if !visited.insert(current.clone()) { continue; }
            self.ensure_class_loaded(&current);
            if let Some(c) = self.classes.get(&current) {
                if let Some(field) = c.fields.iter().find(matches) {
                    return field.is_static.then_some(current);
                }
                enqueue(&mut pending, c);
            }
        }
        None
    }

    fn has_external_ancestor(&self, class_name: &str) -> bool {
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut current = Some(class_name.to_owned());
        while let Some(name) = current {
            if !visited.insert(name.clone()) {
                return false;
            }
            let Some(class) = self.classes.get(&name) else {
                return true;
            };
            let Some(super_name) = class.super_name.clone() else {
                return false;
            };
            if super_name == "java/lang/Object" {
                return false;
            }
            if !self.classes.contains_key(&super_name) {
                return true;
            }
            current = Some(super_name);
        }
        false
    }

    /// Returns the heap field slot for `(class_name, field_name, descriptor)`.
    pub fn field_slot(&self, class_name: &str, field_name: &str, descriptor: &str) -> Option<usize> {
        // The declaring class's own segment wins (hidden fields):
        // searching its full layout from the end picks its own field.
        self.layout_entries(class_name)
            .into_iter()
            .rev()
            .find(|entry| entry.name == field_name && entry.descriptor == descriptor)
            .map(|entry| entry.slot)
    }

    fn shim_class_names(class_id: ClassId) -> &'static [&'static str] {
        match class_id {
            CLASS_OBJECT => &["java/lang/Object"],
            ClassId(8) => &["java/lang/Object", "[Ljava/lang/Object;"],
            CLASS_ARRAY_BOOL => &["[Z", "java/lang/Object"],
            CLASS_ARRAY_BYTE => &["[B", "java/lang/Object"],
            CLASS_ARRAY_CHAR => &["[C", "java/lang/Object"],
            CLASS_ARRAY_SHORT => &["[S", "java/lang/Object"],
            CLASS_ARRAY_INT => &["[I", "java/lang/Object"],
            CLASS_ARRAY_LONG => &["[J", "java/lang/Object"],
            CLASS_ARRAY_FLOAT => &["[F", "java/lang/Object"],
            CLASS_ARRAY_DOUBLE => &["[D", "java/lang/Object"],
            CLASS_STRING => &["java/lang/String"],
            CLASS_ARRAY_LIST => &["java/util/ArrayList", "java/util/List"],
            CLASS_HASH_MAP => &["java/util/HashMap", "java/util/Map"],
            CLASS_BLOCK_POS => &["net/minecraft/core/BlockPos"],
            CLASS_ITEM_STACK => &["net/minecraft/world/item/ItemStack"],
            CLASS_LEVEL => &["net/minecraft/world/level/Level"],
            _ => shim_class_supertypes(class_id),
        }
    }

    fn concrete_class_of(
        &self,
        handle: ObjHandle,
        rt: &McRuntime,
    ) -> Result<String, ClassLoadError> {
        let class_id = rt
            .heap
            .class_id_of(handle)
            .ok_or_else(|| invalid(format!("invalid object handle {}", handle.0)))?;
        if let Some(name) = self.class_name_of_id(class_id) {
            return Ok(name.to_owned());
        }
        if let Some(name) = Self::shim_class_names(class_id).first() {
            return Ok((*name).to_owned());
        }
        Err(invalid(format!("unknown heap class id {}", class_id.0)))
    }

    // Keep JDK ranges lazy and preserve their real spliterator, including
    // splitting, characteristics, and the stream's single-use checks.
    fn use_platform_range(&self, owner: &str, name: &str) -> bool {
        owner == "java/util/stream/IntStream"
            && matches!(name, "range" | "rangeClosed")
            && self.platform_index.as_ref().is_some_and(|index| index.contains(owner))
    }

    fn call_shim(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        args: &[JValue],
        rt: &mut McRuntime,
    ) -> Option<Result<Option<JValue>, ClassLoadError>> {
        if self.use_platform_range(owner, name)
            || !self.accepts_receiver(owner, name, args.first().and_then(|v| v.as_ref()).and_then(|h| rt.heap.class_id_of(h)))
        {
            return None;
        }
        let key = (owner.to_owned(), name.to_owned(), descriptor.to_owned());
        if let Some(shim) = self.context_shims.get(&key).cloned() {
            return Some(shim(self, rt, args));
        }
        if let Some(shim) = self.shims.get(&key).cloned() {
            return Some(shim(rt, args).map_err(ClassLoadError::NativeBridgeError));
        }
        // A context shim isn't a unique constructor if native shims also
        // provide other overloads. In particular (IF)V must never enter
        // the map copy constructor with an integer in place of a reference.
        if name == "<init>"
            && shim_overloads(&self.context_shims, owner, name).next().is_some()
            && shim_overloads(&self.shims, owner, name).next().is_some()
        {
            return None;
        }
        // Formatting, Style and function overloads have different semantics.
        if owner == "net/minecraft/network/chat/MutableComponent" && name == "withStyle" {
            return None;
        }
        // Descriptor-tolerant fallback when exactly one shim exists for
        // this `(owner, name)`: the API contract is identified by the
        // symbol; the descriptor differs only in widened parameter/return
        // types or erased overload forms.
        let context_key = {
            let mut matches = self
                .context_shims
                .keys()
                .filter(|(o, n, _)| o == owner && n == name);
            match (matches.next(), matches.next()) {
                (Some(first), None) => Some(first.clone()),
                _ => None,
            }
        };
        if let Some(matched) = context_key
            && let Some(shim) = self.context_shims.get(&matched).cloned() {
                return Some(shim(self, rt, args));
            }
        let shim_key = {
            let mut matches = self
                .shims
                .keys()
                .filter(|(o, n, _)| o == owner && n == name);
            match (matches.next(), matches.next()) {
                (Some(first), None) => Some(first.clone()),
                _ => None,
            }
        };
        if let Some(matched) = shim_key
            && let Some(shim) = self.shims.get(&matched).cloned() {
                return Some(shim(rt, args).map_err(ClassLoadError::NativeBridgeError));
            }
        None
    }

    /// Initializes `target` unless it is already initialized, or it
    /// is the class whose frame is currently running (its own
    /// `<clinit>` may touch its own statics / instantiate itself).
    /// Any other in-progress target is a genuine cycle and is
    /// reported by the strict path.
    fn ensure_for_access(
        &mut self,
        target: &str,
        frame_class: Option<&str>,
        rt: &mut McRuntime,
    ) -> Result<(), ClassLoadError> {
        if self.initialized.contains(target) {
            return Ok(());
        }
        // JLS 12.4.2: a recursive initialization request made by the
        // same thread returns immediately instead of re-running
        // `<clinit>`; genuine superclass hierarchy cycles are still
        // rejected by `ensure_initialized`'s direct super progression.
        let _ = frame_class;
        if self.init_stack.iter().any(|name| name == target) {
            return Ok(());
        }
        self.ensure_initialized(target, rt)
    }

    fn allocate_loaded(
        &mut self,
        class_name: &str,
        rt: &mut McRuntime,
    ) -> Result<ObjHandle, ClassLoadError> {
        let entries = self.layout_entries(class_name);
        let class_id = self.ensure_class_id(class_name);
        let handle = rt.heap.alloc_instance(class_id, entries.len());
        for entry in &entries {
            let value = default_value(&entry.descriptor);
            if value != JValue::Null {
                rt.heap
                    .set_field(handle, entry.slot, value)
                    .map_err(|err| invalid(format!("allocating {class_name}: {err:?}")))?;
            }
        }
        Ok(handle)
    }

    /// Boxes a primitive value into its JDK wrapper per `LambdaMetafactory` adaptation.
    pub(crate) fn box_primitive(
        &mut self,
        prim_ty: &str,
        value: JValue,
        rt: &mut McRuntime,
    ) -> Result<JValue, ClassLoadError> {
        if matches!(value, JValue::Ref(_) | JValue::Null) {
            return Ok(value);
        }
        let Some((cls, desc)) = (match prim_ty {
            "Z" => Some(("java/lang/Boolean", "(Z)Ljava/lang/Boolean;")),
            "B" => Some(("java/lang/Byte", "(B)Ljava/lang/Byte;")),
            "S" => Some(("java/lang/Short", "(S)Ljava/lang/Short;")),
            "C" => Some(("java/lang/Character", "(C)Ljava/lang/Character;")),
            "I" => Some(("java/lang/Integer", "(I)Ljava/lang/Integer;")),
            "J" => Some(("java/lang/Long", "(J)Ljava/lang/Long;")),
            "F" => Some(("java/lang/Float", "(F)Ljava/lang/Float;")),
            "D" => Some(("java/lang/Double", "(D)Ljava/lang/Double;")),
            _ => None,
        }) else {
            return Ok(value);
        };
        Ok(self
            .dispatch_invoke(
                InvokeKind::Static,
                cls,
                "valueOf",
                desc,
                None,
                vec![value],
                None,
                rt,
            )?
            .unwrap_or(value))
    }

    /// Unboxes a JDK wrapper reference into a primitive per `LambdaMetafactory` adaptation.
    fn unbox_primitive_for_lambda(
        &mut self,
        prim_ty: &str,
        value: JValue,
        rt: &mut McRuntime,
    ) -> Result<JValue, ClassLoadError> {
        let JValue::Ref(_) = value else {
            return Ok(value);
        };
        let Some((cls, method, desc)) = (match prim_ty {
            "Z" => Some(("java/lang/Boolean", "booleanValue", "()Z")),
            "B" => Some(("java/lang/Byte", "byteValue", "()B")),
            "S" => Some(("java/lang/Short", "shortValue", "()S")),
            "C" => Some(("java/lang/Character", "charValue", "()C")),
            "I" => Some(("java/lang/Integer", "intValue", "()I")),
            "J" => Some(("java/lang/Long", "longValue", "()J")),
            "F" => Some(("java/lang/Float", "floatValue", "()F")),
            "D" => Some(("java/lang/Double", "doubleValue", "()D")),
            _ => None,
        }) else {
            return Ok(value);
        };
        Ok(self
            .dispatch_invoke(
                InvokeKind::Virtual,
                cls,
                method,
                desc,
                Some(value),
                Vec::new(),
                None,
                rt,
            )?
            .unwrap_or(value))
    }

    /// Adapts a lambda return value between `impl_desc` and `sam_desc`
    /// (auto-boxing primitive returns when SAM expects a reference, or unboxing).
    fn adapt_lambda_return(
        &mut self,
        impl_desc: &str,
        sam_desc: &str,
        result: Option<JValue>,
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        let Some(val) = result else {
            return Ok(None);
        };
        if sam_desc.is_empty() {
            return Ok(Some(val));
        }
        let impl_ret = impl_desc.rsplit_once(')').map_or("V", |(_, r)| r);
        let sam_ret = sam_desc.rsplit_once(')').map_or("V", |(_, r)| r);
        if sam_ret == "V" {
            return Ok(None);
        }
        let impl_is_prim = matches!(impl_ret, "Z" | "B" | "S" | "C" | "I" | "J" | "F" | "D");
        let sam_is_ref = sam_ret.starts_with('L') || sam_ret.starts_with('[');
        if impl_is_prim && sam_is_ref {
            return Ok(Some(self.box_primitive(impl_ret, val, rt)?));
        }
        let sam_is_prim = matches!(sam_ret, "Z" | "B" | "S" | "C" | "I" | "J" | "F" | "D");
        if sam_is_prim && matches!(val, JValue::Ref(_)) {
            return Ok(Some(self.unbox_primitive_for_lambda(sam_ret, val, rt)?));
        }
        Ok(Some(val))
    }

    /// Invokes a captured lambda's target with captured + call args.
    fn invoke_captured_lambda(
        &mut self,
        lambda: CapturedLambda,
        mut call_args: Vec<JValue>,
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        let impl_desc = lambda.descriptor.clone();
        let sam_desc = lambda.sam_descriptor.clone();
        // Adapt call_args between SAM parameter types and impl parameter types
        // (boxing primitive SAM args for reference impl params, unboxing vice versa).
        if !call_args.is_empty() && !sam_desc.is_empty() {
            let sam_params = parse_descriptor_param_types(&sam_desc);
            let impl_params = parse_descriptor_param_types(&impl_desc);
            let impl_offset = impl_params.len().saturating_sub(call_args.len());
            for (idx, arg) in call_args.iter_mut().enumerate() {
                let Some(sam_ty) = sam_params.get(idx) else {
                    continue;
                };
                let Some(impl_ty) = impl_params.get(impl_offset + idx) else {
                    continue;
                };
                let sam_is_prim =
                    matches!(sam_ty.as_str(), "Z" | "B" | "S" | "C" | "I" | "J" | "F" | "D");
                let impl_is_prim =
                    matches!(impl_ty.as_str(), "Z" | "B" | "S" | "C" | "I" | "J" | "F" | "D");
                if impl_is_prim && matches!(*arg, JValue::Ref(_)) {
                    *arg = self.unbox_primitive_for_lambda(impl_ty, *arg, rt)?;
                } else if sam_is_prim && !impl_is_prim && !matches!(*arg, JValue::Ref(_) | JValue::Null) {
                    *arg = self.box_primitive(sam_ty, *arg, rt)?;
                }
            }
        }
        let raw = self.invoke_captured_lambda_raw(lambda, call_args, rt)?;
        self.adapt_lambda_return(&impl_desc, &sam_desc, raw, rt)
    }

    /// Dispatches the underlying lambda target before SAM return adaptation.
    fn invoke_captured_lambda_raw(
        &mut self,
        lambda: CapturedLambda,
        call_args: Vec<JValue>,
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        let mut combined = lambda.captured.clone();
        combined.extend(call_args);
        if lambda.name == "<init>" {
            let handle = self.new_bytecode_object(&lambda.owner, None, rt)?;
            self.invoke_constructor(handle, &lambda.owner, &lambda.descriptor, &combined, rt)?;
            return Ok(Some(JValue::Ref(handle)));
        }
        if !self.classes.contains_key(&lambda.owner)
            && !self.has_shim_init(&lambda.owner)
            && !self.has_shim_symbol(&lambda.owner, &lambda.name)
        {
            let _ = self.ensure_class_loaded(&lambda.owner);
        }
        // Loaded bytecode target: static or instance heuristics.
        if self.classes.contains_key(&lambda.owner)
            && let Some((_, method)) =
                self.find_method(&lambda.owner, &lambda.name, &lambda.descriptor)
        {
            if method.is_static {
                // Direct calls and method references must use the same platform representation.
                return self.dispatch_invoke(
                    InvokeKind::Static,
                    &lambda.owner,
                    &lambda.name,
                    &lambda.descriptor,
                    None,
                    combined,
                    None,
                    rt,
                );
            }
            let params = method_param_count(&lambda.descriptor)?;
            if combined.len() == params + 1 {
                let recv = combined[0];
                return self.dispatch_invoke(
                    InvokeKind::Virtual,
                    &lambda.owner,
                    &lambda.name,
                    &lambda.descriptor,
                    Some(recv),
                    combined[1..].to_vec(),
                    None,
                    rt,
                );
            }
            if !combined.is_empty() {
                // Bound receiver is the first captured value.
                let recv = combined[0];
                return self.dispatch_invoke(
                    InvokeKind::Virtual,
                    &lambda.owner,
                    &lambda.name,
                    &lambda.descriptor,
                    Some(recv),
                    combined[1..].to_vec(),
                    None,
                    rt,
                );
            }
            return Err(invalid(format!(
                "lambda target {}.{}{} has no receiver",
                lambda.owner, lambda.name, lambda.descriptor
            )));
        }
        // Shim target: try static form first, then instance form.
        if let Some(result) =
            self.call_shim(&lambda.owner, &lambda.name, &lambda.descriptor, &combined, rt)
        {
            return result;
        }
        if !combined.is_empty() {
            let recv = combined[0];
            return self.dispatch_invoke(
                InvokeKind::Virtual,
                &lambda.owner,
                &lambda.name,
                &lambda.descriptor,
                Some(recv),
                combined[1..].to_vec(),
                None,
                rt,
            );
        }
        Err(ClassLoadError::MethodNotFound(format!(
            "{}.{}{}",
            lambda.owner, lambda.name, lambda.descriptor
        )))
    }

    /// Dispatches one bytecode-level invocation.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_invoke(
        &mut self,
        kind: InvokeKind,
        owner: &str,
        name: &str,
        descriptor: &str,
        receiver: Option<JValue>,
        args: Vec<JValue>,
        frame_class: Option<&str>,
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        let array_clone = owner.starts_with('[')
            && matches!(kind, InvokeKind::Virtual | InvokeKind::Interface)
            && name == "clone"
            && descriptor == "()Ljava/lang/Object;";
        let null_receiver = match receiver {
            Some(JValue::Null) => true,
            Some(JValue::Ref(handle)) => handle.is_null(),
            _ => false,
        };
        if kind != InvokeKind::Static && null_receiver {
            // A JVM resolves the symbolic call before checking the receiver.
            // Keep absent providers visible, including when the caller catches Throwable.
            self.ensure_hierarchy_loaded(owner);
            let declared = if name == "<init>" {
                self.find_own_method(owner, name, descriptor).is_some()
                    || (owner == "java/lang/Object" && descriptor == "()V")
            } else {
                self.resolve_virtual(owner, name, descriptor).is_ok()
            };
            if array_clone || declared || self.has_exact_shim(owner, name, descriptor) {
                return Err(self.implicit_exception("java/lang/NullPointerException", rt));
            }
            return Err(ClassLoadError::MethodNotFound(format!("{owner}.{name}{descriptor}")));
        }
        // MethodHandles.lookup is caller-sensitive. Use the actual invoking
        // class instead of the generic reflection fallback's Object mirror.
        if kind == InvokeKind::Static && owner == "java/lang/invoke/MethodHandles"
            && name == "lookup" && descriptor == "()Ljava/lang/invoke/MethodHandles$Lookup;"
            && let Some(caller) = frame_class
            && self.ensure_class_loaded(owner)
        {
            self.ensure_for_access(owner, frame_class, rt)?;
            let lookup = "java/lang/invoke/MethodHandles$Lookup";
            let handle = self.new_instance(lookup, rt)?;
            let class = self.class_object_for_name(caller, rt);
            self.invoke_constructor(handle, lookup, "(Ljava/lang/Class;)V", &[class], rt)?;
            return Ok(Some(JValue::Ref(handle)));
        }
        if owner == "java/lang/invoke/VarHandle" && kind == InvokeKind::Virtual
            && let Some(JValue::Ref(handle)) = receiver
            && let Some(field) = self.field_handles.get(&handle).cloned()
        {
            return field.invoke(self, rt, name, descriptor, &args);
        }
        // JDK 21's caller-sensitive overload takes its defining loader
        // from the invoking frame, including when the target is absent.
        if kind == InvokeKind::Static && owner == "java/lang/Class" && name == "forName"
            && descriptor == "(Ljava/lang/String;)Ljava/lang/Class;"
            && let (Some(caller), [text]) = (frame_class, args.as_slice())
        {
            let mirror = self.class_object_for_name(caller, rt);
            if let Some(result) = self.call_exact_shim(owner, name,
                "(Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/Class;", &[*text, mirror], rt)
            {
                return result;
            }
        }
        if name == "<init>" && owner == "java/lang/Object" {
            return Ok(None);
        }
        if matches!(kind, InvokeKind::Virtual | InvokeKind::Interface)
            && let Some(JValue::Ref(handle)) = receiver
            && let Some(lambda) = self.lambdas.get(&handle).cloned()
        {
            if lambda.sam_name.is_empty() || name == lambda.sam_name {
                return self.invoke_captured_lambda(lambda, args, rt);
            }
            // Non-SAM method on a lambda (e.g., interface default methods like
            // `Pattern$CharPredicate.union`, `Predicate.and`/`negate`,
            // `Function.andThen`, `Comparator.thenComparing`): execute the real
            // lifted default method bytecode with `this = handle`.
            for iface in [lambda.interface_name.as_str(), owner] {
                if iface.is_empty() || iface == "java/lang/Object" {
                    continue;
                }
                if let Some((defining, method)) =
                    self.find_interface_default_method(iface, name, descriptor)
                {
                    self.ensure_for_access(&defining, frame_class, rt)?;
                    let mut locals = Vec::with_capacity(args.len() + 1);
                    locals.push(JValue::Ref(handle));
                    locals.extend(args);
                    return self.execute_method(&defining, &method, &locals, rt);
                }
            }
        }
        if matches!(
            owner,
            "java/lang/invoke/VarHandle" | "java/lang/invoke/VarHandleReferences$Array"
        ) && matches!(kind, InvokeKind::Virtual | InvokeKind::Special)
            && let Some(JValue::Ref(vh_handle)) = receiver
            && self.concrete_class_of(vh_handle, rt).ok().as_deref()
                == Some("java/lang/invoke/VarHandleReferences$Array")
            && let Some(arr) = args.first().and_then(|v| v.as_ref())
            && let Some(idx) = args.get(1).and_then(|v| v.as_i32())
            && let Ok(i) = usize::try_from(idx)
        {
            match name {
                "get" | "getVolatile" | "getAcquire" | "getOpaque" => {
                    let val = rt.heap.get_field(arr, i).unwrap_or(JValue::Null);
                    return Ok(Some(val));
                }
                "set" | "setVolatile" | "setRelease" | "setOpaque" => {
                    let val = args.get(2).copied().unwrap_or(JValue::Null);
                    let _ = rt.heap.set_field(arr, i, val);
                    return Ok(None);
                }
                "getAndSet" | "getAndSetAcquire" | "getAndSetRelease" => {
                    let new_val = args.get(2).copied().unwrap_or(JValue::Null);
                    let old = rt.heap.get_field(arr, i).unwrap_or(JValue::Null);
                    let _ = rt.heap.set_field(arr, i, new_val);
                    return Ok(Some(old));
                }
                "compareAndSet"
                | "weakCompareAndSet"
                | "weakCompareAndSetPlain"
                | "weakCompareAndSetAcquire"
                | "weakCompareAndSetRelease" => {
                    let expected = args.get(2).copied().unwrap_or(JValue::Null);
                    let new_val = args.get(3).copied().unwrap_or(JValue::Null);
                    let cur = rt.heap.get_field(arr, i).unwrap_or(JValue::Null);
                    let ok = cur == expected;
                    if ok {
                        let _ = rt.heap.set_field(arr, i, new_val);
                    }
                    return Ok(Some(JValue::I32(i32::from(ok))));
                }
                _ => {}
            }
        }
        if array_clone && let Some(JValue::Ref(handle)) = receiver {
            let cloned = self.clone_array_value(rt, handle)?;
            return Ok(Some(JValue::Ref(cloned)));
        }
        let owner_loaded = self.classes.contains_key(owner);
        if !owner_loaded {
            if kind != InvokeKind::Static
                && let Some(JValue::Ref(handle)) = receiver
            {
                let concrete = self.concrete_class_of(handle, rt).ok();
                if let (Some(concrete), InvokeKind::Virtual | InvokeKind::Interface) =
                    (concrete, kind)
                {
                    let _ = self.ensure_class_loaded(owner);
                    return self.dispatch_virtual(
                        &concrete,
                        owner,
                        name,
                        descriptor,
                        handle,
                        args,
                        frame_class,
                        rt,
                    );
                }
            }
            let mut shim_args = Vec::with_capacity(args.len() + 1);
            if kind != InvokeKind::Static
                && let Some(recv) = receiver
            {
                shim_args.push(recv);
            }
            shim_args.extend(args.iter().copied());
            if let Some(result) = self.call_shim(owner, name, descriptor, &shim_args, rt) {
                return result;
            }
            // No registered shim matched: lazily pull the owner (and its
            // superclass chain) from the multi-jar platform index and
            // dispatch to its real bytecode.
            if self.ensure_class_loaded(owner) {
                return self.dispatch_invoke(
                    kind,
                    owner,
                    name,
                    descriptor,
                    receiver,
                    args,
                    frame_class,
                    rt,
                );
            }
            return Err(ClassLoadError::MethodNotFound(format!(
                "{owner}.{name}{descriptor}"
            )));
        }
        let _ = self.ensure_class_loaded(owner);
        match kind {
            InvokeKind::Static => {
                if self.platform_loaded.contains(owner)
                    && let Some(result) =
                        self.call_exact_shim(owner, name, descriptor, &args, rt)
                {
                    return result;
                }
                if let Some((defining, method)) = self.find_method(owner, name, descriptor) {
                    if defining != owner
                        && self.platform_loaded.contains(&defining)
                        && let Some(result) =
                            self.call_exact_shim(&defining, name, descriptor, &args, rt)
                    {
                        return result;
                    }
                    self.ensure_for_access(&defining, frame_class, rt)?;
                    return self.execute_method(&defining, &method, &args, rt);
                }
                match self.call_shim(owner, name, descriptor, &args, rt) {
                    Some(result) => result,
                    None => Err(ClassLoadError::MethodNotFound(format!(
                        "{owner}.{name}{descriptor}"
                    ))),
                }
            }
            InvokeKind::Special => {
                let Some(handle) = receiver else {
                    return Err(invalid(format!(
                        "invokespecial without receiver: {owner}.{name}{descriptor}"
                    )));
                };
                let mut shim_args = Vec::with_capacity(args.len() + 1);
                shim_args.push(handle);
                shim_args.extend(args.iter().copied());
                if self.platform_loaded.contains(owner)
                    && let Some(result) =
                        self.call_exact_shim(owner, name, descriptor, &shim_args, rt)
                {
                    return result;
                }
                let target = match self.find_method(owner, name, descriptor) {
                    Some(target) => Some(target),
                    None => self.inherited_special_method(owner, name, descriptor, rt)?,
                };
                if let Some((defining, method)) = target {
                    if defining != owner
                        && self.platform_loaded.contains(&defining)
                        && let Some(result) =
                            self.call_exact_shim(&defining, name, descriptor, &shim_args, rt)
                    {
                        return result;
                    }
                    self.ensure_for_access(&defining, frame_class, rt)?;
                    let mut locals = Vec::with_capacity(args.len() + 1);
                    locals.push(handle);
                    locals.extend(args);
                    return self.execute_method(&defining, &method, &locals, rt);
                }
                match self.call_shim(owner, name, descriptor, &shim_args, rt) {
                    Some(result) => result,
                    None => Err(ClassLoadError::MethodNotFound(format!(
                        "{owner}.{name}{descriptor}"
                    ))),
                }
            }
            InvokeKind::Virtual | InvokeKind::Interface => {
                let Some(JValue::Ref(handle)) = receiver else {
                    return Err(invalid(format!(
                        "invokevirtual without receiver in {}: {owner}.{name}{descriptor}",
                        frame_class.unwrap_or("<external>")
                    )));
                };
                let concrete = self.concrete_class_of(handle, rt)?;
                self.dispatch_virtual(
                    &concrete,
                    owner,
                    name,
                    descriptor,
                    handle,
                    args,
                    frame_class,
                    rt,
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_virtual(
        &mut self,
        concrete: &str,
        owner: &str,
        name: &str,
        descriptor: &str,
        handle: ObjHandle,
        args: Vec<JValue>,
        frame_class: Option<&str>,
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        if let Some(values) = self.annotation_values.get(&handle)
            && args.is_empty()
        {
            if name == "annotationType" && descriptor == "()Ljava/lang/Class;" {
                return Ok(Some(self.class_object_for_name(concrete, rt)));
            }
            if let Some(value) = values.get(name) {
                if let AnnVal::Class(desc) = value && descriptor == "()Ljava/lang/Class;" {
                    let desc = desc.clone();
                    let (class, component) = if desc == "V" {
                        ("void", None)
                    } else {
                        crate::mod_shims::reflected_fields::field_type(&desc)?
                    };
                    if let Some(name) = component
                        && !matches!(name, "java/lang/String" | "java/lang/Object" | "java/lang/Class")
                        && self.declared_class(name).is_none()
                    {
                        return Err(self.implicit_exception("java/lang/TypeNotPresentException", rt));
                    }
                    return Ok(Some(self.class_object_for_name(class, rt)));
                }
                if let AnnVal::Enum(ty, constant) = value
                    && descriptor.strip_prefix("()") == Some(ty.as_str())
                {
                    let (ty, constant) = (ty.clone(), constant.clone());
                    let owner = ty.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
                        .ok_or_else(|| invalid("invalid annotation enum descriptor"))?;
                    if let Some(value) = self.resolve_static_field_shim(owner, &constant, &ty, rt) {
                        return Ok(Some(value));
                    }
                    self.ensure_initialized(owner, rt)?;
                    let value = self.get_static(owner, &constant)
                        .filter(|v| v.as_ref().is_some_and(|h| !h.is_null()))
                        .ok_or_else(|| self.implicit_exception("java/lang/EnumConstantNotPresentException", rt))?;
                    return Ok(Some(value));
                }
                return match (value, descriptor) {
                    (AnnVal::Long(n), "()J") => Ok(Some(JValue::I64(*n))),
                    (AnnVal::Float(n), "()F") => Ok(Some(JValue::F64(f64::from(*n)))),
                    (AnnVal::Double(n), "()D") => Ok(Some(JValue::F64(*n))),
                    (AnnVal::Array(items), "()[Ljava/lang/String;") => {
                        // Each invocation returns a fresh array, so a caller's
                        // edits cannot mutate the retained annotation values.
                        let elements = items.iter().map(|item| match item {
                            AnnVal::Str(s) => Ok(JValue::Ref(rt.heap.intern_string(s.clone(), None))),
                            _ => Err(invalid("invalid String[] annotation element")),
                        }).collect::<Result<Vec<_>, _>>()?;
                        Ok(Some(JValue::Ref(self.alloc_object_array(rt, &elements))))
                    }
                    (AnnVal::Str(text), "()Ljava/lang/String;") => Ok(Some(JValue::Ref(rt.heap.alloc_string(text.clone())))),
                    (AnnVal::Int(value), "()Z" | "()B" | "()C" | "()I" | "()S") => Ok(Some(JValue::I32(*value))),
                    _ => Err(invalid(format!("unsupported annotation element {concrete}.{name}{descriptor}"))),
                };
            }
        }
        let _ = self.ensure_class_loaded(concrete);
        self.ensure_hierarchy_loaded(concrete);
        let _ = self.ensure_class_loaded(owner);
        let resolved = self.resolve_virtual(concrete, name, descriptor);
        if let Some(shim_owner) = self.platform_shim_owner(
            owner,
            concrete,
            resolved.as_ref().ok().map(String::as_str),
            rt.heap.class_id_of(handle),
            name,
            descriptor,
        ) {
            let mut shim_args = Vec::with_capacity(args.len() + 1);
            shim_args.push(JValue::Ref(handle));
            shim_args.extend(args.iter().copied());
            if let Some(result) =
                self.call_exact_shim(&shim_owner, name, descriptor, &shim_args, rt)
            {
                return result;
            }
        }
        match resolved {
            Ok(defining) => {
                self.ensure_for_access(&defining, frame_class, rt)?;
                let Some(method) = self.find_own_method(&defining, name, descriptor) else {
                    return Err(ClassLoadError::MethodNotFound(format!(
                        "{defining}.{name}{descriptor}"
                    )));
                };
                let mut locals = Vec::with_capacity(args.len() + 1);
                locals.push(JValue::Ref(handle));
                locals.extend(args);
                self.execute_method(&defining, &method.1, &locals, rt)
            }
            Err(err) => {
                let mut shim_args = Vec::with_capacity(args.len() + 1);
                shim_args.push(JValue::Ref(handle));
                shim_args.extend(args);
                let mut shim_result = match self.call_shim(owner, name, descriptor, &shim_args, rt) {
                    Some(result) => Some(result),
                    None => self.call_shim(concrete, name, descriptor, &shim_args, rt),
                };
                if shim_result.is_none() {
                    // The implementation may be inherited from an external
                    // superclass (e.g. `java/lang/Enum`) that is shimmed but
                    // not loaded from the probed jar.
                    let mut current = Some(concrete.to_owned());
                    let mut visited: BTreeSet<String> = BTreeSet::new();
                    while let Some(class_name) = current {
                        if !visited.insert(class_name.clone()) {
                            break;
                        }
                        let Some(class) = self.classes.get(&class_name) else {
                            break;
                        };
                        let next = class.super_name.clone();
                        if let Some(super_name) = next {
                            if !self.classes.contains_key(&super_name) {
                                shim_result = self.call_shim(&super_name, name, descriptor, &shim_args, rt);
                                if shim_result.is_some() {
                                    break;
                                }
                            }
                            current = Some(super_name);
                        } else {
                            break;
                        }
                    }
                }
                match shim_result {
                    Some(result) => result,
                    None => {
                        if matches!(err, ClassLoadError::ClassNotFound(_)) {
                            Err(ClassLoadError::MethodNotFound(format!(
                                "{owner}.{name}{descriptor}"
                            )))
                        } else {
                            Err(err)
                        }
                    }
                }
            }
        }
    }

}
