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
    pub code: Vec<u8>,
    /// `exception_table` entries from the `Code` attribute.
    pub exception_table: Vec<ExceptionHandler>,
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
    pub const_pool: Vec<CpEntry>,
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
    pub bootstrap_methods: Vec<BootstrapMethod>,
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

/// Heap class id for shim-allocated `java/util/Optional` objects.
pub const SHIM_CLASS_OPTIONAL: ClassId = ClassId(910);
/// Heap class id for shim-allocated `java/util/Iterator` objects.
pub const SHIM_CLASS_ITERATOR: ClassId = ClassId(911);
/// Heap class id for shim-allocated `ResourceLocation` objects.
pub const SHIM_CLASS_RESOURCE_LOCATION: ClassId = ClassId(912);
/// Heap class id for shim-allocated `BlockPos` objects.
pub const SHIM_CLASS_BLOCK_POS: ClassId = ClassId(913);
/// Heap class id for shim-allocated `ItemStack` objects.
pub const SHIM_CLASS_ITEM_STACK: ClassId = ClassId(914);
/// Heap class id for shim-allocated `CompoundTag` objects.
pub const SHIM_CLASS_COMPOUND_TAG: ClassId = ClassId(915);
/// Heap class id for shim-allocated boxed `java/lang/Integer` objects.
pub const SHIM_CLASS_INTEGER: ClassId = ClassId(919);
/// Heap class id for shim-allocated boxed `java/lang/Long` objects.
pub const SHIM_CLASS_LONG: ClassId = ClassId(920);
/// Heap class id for shim-allocated boxed `java/lang/Boolean` objects.
pub const SHIM_CLASS_BOOLEAN: ClassId = ClassId(921);
/// Heap class id for shim-allocated lambda objects.
pub const SHIM_CLASS_LAMBDA: ClassId = ClassId(922);
/// Heap class id for shim-allocated `java/lang/Class` objects.
pub const SHIM_CLASS_CLASS: ClassId = ClassId(923);
/// Heap class id for shim-allocated `net/minecraft/core/Direction` values.
pub const SHIM_CLASS_DIRECTION: ClassId = ClassId(924);
/// Heap class id for shim-allocated chat `Component` values.
pub const SHIM_CLASS_COMPONENT: ClassId = ClassId(925);
/// Heap class id for shim-allocated object arrays (elements in fields).
pub const SHIM_CLASS_OBJECT_ARRAY: ClassId = ClassId(926);
/// Heap class id for shim `IllegalArgumentException` objects.
pub const SHIM_CLASS_ILLEGAL_ARGUMENT: ClassId = ClassId(927);
/// Heap class id for shim `IllegalStateException` objects.
pub const SHIM_CLASS_ILLEGAL_STATE: ClassId = ClassId(928);
/// Heap class id for shim `RuntimeException` objects.
pub const SHIM_CLASS_RUNTIME: ClassId = ClassId(929);
/// Heap class id for shim `NullPointerException` objects.
pub const SHIM_CLASS_NULL_POINTER: ClassId = ClassId(930);
/// Heap class id for shim-allocated `java/util/HashSet` objects.
pub const SHIM_CLASS_HASH_SET: ClassId = ClassId(931);
/// Heap class id for shim-allocated `java/util/stream/Stream` objects.
pub const SHIM_CLASS_STREAM: ClassId = ClassId(932);
/// Heap class id for shim-allocated `java/util/stream/Collector` objects.
pub const SHIM_CLASS_COLLECTOR: ClassId = ClassId(933);
/// Heap class id for shim-allocated `net/minecraft/core/NonNullList` objects.
pub const SHIM_CLASS_NONNULL_LIST: ClassId = ClassId(934);
/// Heap class id for shim-allocated `DeferredRegister` objects.
pub const SHIM_CLASS_DEFERRED_REGISTER: ClassId = ClassId(935);
/// Heap class id for shim-allocated `DeferredHolder` objects.
pub const SHIM_CLASS_DEFERRED_HOLDER: ClassId = ClassId(936);
/// Heap class id for shim-allocated network byte buffers.
pub const SHIM_CLASS_BYTE_BUF: ClassId = ClassId(937);
/// Heap class id for shim-allocated boxed `java/lang/Character` objects.
pub const SHIM_CLASS_CHARACTER: ClassId = ClassId(938);
/// Heap class id for shim-allocated `ResourceKey` objects.
pub const SHIM_CLASS_RESOURCE_KEY: ClassId = ClassId(939);
/// Heap class id for shim-allocated `Registry` objects.
pub const SHIM_CLASS_REGISTRY: ClassId = ClassId(940);
/// Heap class id for shim-allocated item-handler inventory objects.
pub const SHIM_CLASS_INVENTORY_HANDLER: ClassId = ClassId(941);
/// Heap class id for shim-allocated `Item` objects.
pub const SHIM_CLASS_ITEM: ClassId = ClassId(942);
/// Heap class id for shim-allocated `Block` objects.
pub const SHIM_CLASS_BLOCK: ClassId = ClassId(943);
/// Heap class id for shim-allocated `BlockState` objects.
pub const SHIM_CLASS_BLOCK_STATE: ClassId = ClassId(944);
/// Heap class id for shim-allocated `BlockEntity` objects.
pub const SHIM_CLASS_BLOCK_ENTITY: ClassId = ClassId(945);
/// Heap class id for shim-allocated `ChatFormatting` values.
pub const SHIM_CLASS_CHAT_FORMATTING: ClassId = ClassId(946);
/// Heap class id for shim-allocated block-state property objects.
pub const SHIM_CLASS_PROPERTY: ClassId = ClassId(947);
/// Heap class id for shim-allocated `IntStream` objects.
pub const SHIM_CLASS_INT_STREAM: ClassId = ClassId(948);
/// Heap class id for shim-allocated data-component type objects.
pub const SHIM_CLASS_DATA_COMPONENT: ClassId = ClassId(949);
/// Heap class id for shim-allocated `VoxelShape` objects.
pub const SHIM_CLASS_VOXEL_SHAPE: ClassId = ClassId(950);
/// Heap class id for shim-allocated `TagKey` objects.
pub const SHIM_CLASS_TAG_KEY: ClassId = ClassId(951);
/// Heap class id for shim-allocated `java/lang/reflect/Constructor` objects.
pub const SHIM_CLASS_CONSTRUCTOR: ClassId = ClassId(952);
/// Heap class id for shim-allocated creative-tab objects/builders.
pub const SHIM_CLASS_CREATIVE_TAB: ClassId = ClassId(953);
/// Heap class id for shim-allocated client model-location objects.
pub const SHIM_CLASS_MODEL_LOCATION: ClassId = ClassId(954);
/// Heap class id for shim-allocated event-bus objects.
pub const SHIM_CLASS_EVENT_BUS: ClassId = ClassId(955);
/// Heap class id for shim-allocated mod-list objects.
pub const SHIM_CLASS_MOD_LIST: ClassId = ClassId(956);
/// Heap class id for shim-allocated `MenuType` objects.
pub const SHIM_CLASS_MENU_TYPE: ClassId = ClassId(957);
/// Heap class id for shim-allocated `BlockEntityType` objects.
pub const SHIM_CLASS_BLOCK_ENTITY_TYPE: ClassId = ClassId(958);
/// Heap class id for shim-allocated logger objects.
pub const SHIM_CLASS_LOGGER: ClassId = ClassId(959);
/// NBT list tag objects (`ListTag`).
pub const SHIM_CLASS_LIST_TAG: ClassId = ClassId(960);
/// NBT `ByteTag`.
pub const SHIM_CLASS_BYTE_TAG: ClassId = ClassId(961);
/// NBT `ShortTag`.
pub const SHIM_CLASS_SHORT_TAG: ClassId = ClassId(962);
/// NBT `IntTag`.
pub const SHIM_CLASS_INT_TAG: ClassId = ClassId(963);
/// NBT `LongTag`.
pub const SHIM_CLASS_LONG_TAG: ClassId = ClassId(964);
/// NBT `FloatTag`.
pub const SHIM_CLASS_FLOAT_TAG: ClassId = ClassId(965);
/// NBT `DoubleTag`.
pub const SHIM_CLASS_DOUBLE_TAG: ClassId = ClassId(966);
/// NBT `StringTag`.
pub const SHIM_CLASS_STRING_TAG: ClassId = ClassId(967);
/// NBT `ByteArrayTag`.
pub const SHIM_CLASS_BYTE_ARRAY_TAG: ClassId = ClassId(968);
/// NBT `IntArrayTag`.
pub const SHIM_CLASS_INT_ARRAY_TAG: ClassId = ClassId(969);
/// NBT `LongArrayTag`.
pub const SHIM_CLASS_LONG_ARRAY_TAG: ClassId = ClassId(970);
/// Generic NBT `Tag` handle.
pub const SHIM_CLASS_TAG: ClassId = ClassId(971);
/// NeoForge `FluidStack` handle.
pub const SHIM_CLASS_FLUID_STACK: ClassId = ClassId(972);
/// NeoForge fluid handler (`IFluidHandler` / `FluidTank`).
pub const SHIM_CLASS_FLUID_HANDLER: ClassId = ClassId(973);
/// NeoForge `FluidTank`.
pub const SHIM_CLASS_FLUID_TANK: ClassId = ClassId(974);
/// NeoForge energy storage (`IEnergyStorage` / `EnergyStorage`).
pub const SHIM_CLASS_ENERGY_STORAGE: ClassId = ClassId(975);
/// Minecraft `Container` handle.
pub const SHIM_CLASS_CONTAINER: ClassId = ClassId(976);
/// Minecraft `SimpleContainer` handle.
pub const SHIM_CLASS_SIMPLE_CONTAINER: ClassId = ClassId(977);
/// Minecraft `Slot` handle.
pub const SHIM_CLASS_SLOT: ClassId = ClassId(978);
/// Minecraft `AbstractContainerMenu` handle.
pub const SHIM_CLASS_MENU: ClassId = ClassId(979);
/// `java/util/Map$Entry` handle.
pub const SHIM_CLASS_MAP_ENTRY: ClassId = ClassId(980);
/// `java/util/UUID` handle.
pub const SHIM_CLASS_UUID: ClassId = ClassId(981);
/// Minecraft `Vec3` handle.
pub const SHIM_CLASS_VEC3: ClassId = ClassId(982);
/// Minecraft `AABB` handle.
pub const SHIM_CLASS_AABB: ClassId = ClassId(983);
/// Minecraft `Vec2` handle.
pub const SHIM_CLASS_VEC2: ClassId = ClassId(984);
/// Mojang `Codec` handle.
pub const SHIM_CLASS_CODEC: ClassId = ClassId(985);
/// Mojang `MapCodec` handle.
pub const SHIM_CLASS_MAP_CODEC: ClassId = ClassId(986);
/// Minecraft `StreamCodec` handle.
pub const SHIM_CLASS_STREAM_CODEC: ClassId = ClassId(987);
/// Mojang `DataResult` handle.
pub const SHIM_CLASS_DATA_RESULT: ClassId = ClassId(988);
/// Mojang `Pair` handle.
pub const SHIM_CLASS_PAIR: ClassId = ClassId(989);
/// JOML `Vector3f` handle.
pub const SHIM_CLASS_VECTOR3F: ClassId = ClassId(990);
/// JOML `Vector3d` handle.
pub const SHIM_CLASS_VECTOR3D: ClassId = ClassId(991);
/// JOML `Quaternionf` handle.
pub const SHIM_CLASS_QUATERNIONF: ClassId = ClassId(992);
/// JOML `Matrix4f` handle.
pub const SHIM_CLASS_MATRIX4F: ClassId = ClassId(993);
/// `PoseStack` handle.
pub const SHIM_CLASS_POSE_STACK: ClassId = ClassId(994);
/// `VertexConsumer` / `BufferBuilder` handle.
pub const SHIM_CLASS_VERTEX_CONSUMER: ClassId = ClassId(995);
/// `EditBox` handle.
pub const SHIM_CLASS_EDIT_BOX: ClassId = ClassId(996);
/// `GuiGraphics` handle.
pub const SHIM_CLASS_GUI_GRAPHICS: ClassId = ClassId(997);
/// `java/io/File` handle.
pub const SHIM_CLASS_FILE: ClassId = ClassId(998);
/// `java/nio/file/Path` handle.
pub const SHIM_CLASS_PATH: ClassId = ClassId(999);
/// `BlockBehaviour$Properties` handle.
pub const SHIM_CLASS_BLOCK_PROPERTIES: ClassId = ClassId(1000);
/// `Item$Properties` handle.
pub const SHIM_CLASS_ITEM_PROPERTIES: ClassId = ClassId(1001);
/// Data-gen recipe builder handle.
pub const SHIM_CLASS_RECIPE_BUILDER: ClassId = ClassId(1002);
/// `SynchedEntityData` handle.
pub const SHIM_CLASS_SYNCED_DATA: ClassId = ClassId(1003);
/// `DynamicOps` handle.
pub const SHIM_CLASS_DYNAMIC_OPS: ClassId = ClassId(1004);
/// Guava `ImmutableMap` handle.
pub const SHIM_CLASS_IMMUTABLE_MAP: ClassId = ClassId(1005);
/// Guava `ImmutableList` handle.
pub const SHIM_CLASS_IMMUTABLE_LIST: ClassId = ClassId(1006);
/// Guava `ImmutableSet` handle.
pub const SHIM_CLASS_IMMUTABLE_SET: ClassId = ClassId(1007);
/// Guava `Multimap` handle.
pub const SHIM_CLASS_MULTIMAP: ClassId = ClassId(1008);
/// `ModConfigSpec` handle.
pub const SHIM_CLASS_MOD_CONFIG_SPEC: ClassId = ClassId(1009);
/// NeoForge event object handle.
pub const SHIM_CLASS_EVENT: ClassId = ClassId(1010);
/// `FluidState` handle.
pub const SHIM_CLASS_FLUID_STATE: ClassId = ClassId(1011);
/// `Fluid` handle.
pub const SHIM_CLASS_FLUID: ClassId = ClassId(1012);
/// `Holder` / `Holder$Reference` handle.
pub const SHIM_CLASS_HOLDER: ClassId = ClassId(1013);
/// `RandomSource` handle.
pub const SHIM_CLASS_RANDOM_SOURCE: ClassId = ClassId(1014);
/// `Player` handle.
pub const SHIM_CLASS_PLAYER: ClassId = ClassId(1015);
/// NeoForge `ModContainer` / `FMLModContainer` handle.
pub const SHIM_CLASS_MOD_CONTAINER: ClassId = ClassId(1016);
/// `java/lang/Thread` handle.
pub const SHIM_CLASS_THREAD: ClassId = ClassId(1017);
/// `java/nio/file/FileSystem` handle.
pub const SHIM_CLASS_FILE_SYSTEM: ClassId = ClassId(1018);
/// NeoForge physical distribution enum.
pub const SHIM_CLASS_DIST: ClassId = ClassId(1019);
/// java.lang.reflect.Method for supported static factories.
pub const SHIM_CLASS_METHOD: ClassId = ClassId(1020);
/// Class path service factory.
pub const SHIM_CLASS_SERVICE_PROVIDER: ClassId = ClassId(1021);
/// Service loader with a private instance cache.
pub const SHIM_CLASS_SERVICE_LOADER: ClassId = ClassId(1022);
/// Mutable data component builder.
pub const SHIM_CLASS_DATA_COMPONENT_BUILDER: ClassId = ClassId(1023);
/// Immutable codec pair captured by DataComponentType.Builder.build.
pub const SHIM_CLASS_DATA_COMPONENT_SIMPLE_TYPE: ClassId = ClassId(1024);
/// Deferred registry bootstrap record.
pub const SHIM_CLASS_REGISTRY_STUB: ClassId = ClassId(1026);
/// NeoForge configuration scope.
pub const SHIM_CLASS_CONFIG_TYPE: ClassId = ClassId(1031);
/// Reflected declared field.
pub const SHIM_CLASS_FIELD: ClassId = ClassId(1027);
/// Isolated directory provider.
pub const SHIM_CLASS_DIRECTORY_PROVIDER: ClassId = ClassId(1029);
/// Attributes from a directory lookup.
pub const SHIM_CLASS_DIRECTORY_ATTRIBUTES: ClassId = ClassId(1030);
/// JDK logger.
pub const SHIM_CLASS_JAVA_LOGGER: ClassId = ClassId(1032);
/// JDK logging level.
pub const SHIM_CLASS_LOG_LEVEL: ClassId = ClassId(1033);
/// Installed mod information.
pub const SHIM_CLASS_MOD_INFO: ClassId = ClassId(1035);
/// Installed artifact version.
pub const SHIM_CLASS_ARTIFACT_VERSION: ClassId = ClassId(1036);
/// Classpath resource java/util/Enumeration handle.
pub const SHIM_CLASS_ENUMERATION: ClassId = ClassId(1041);
/// Classpath resource java/net/URL handle.
pub const SHIM_CLASS_RESOURCE_URL: ClassId = ClassId(1042);
/// Application and platform class loader handles.
pub const SHIM_CLASS_CLASS_LOADER: ClassId = ClassId(1040);
/// Bridge for jdk/internal/reflect/ConstantPool.
pub const SHIM_CLASS_CONSTANT_POOL: ClassId = ClassId(1044);
/// FML's per-thread loading context.
pub const SHIM_CLASS_MOD_CONTEXT: ClassId = ClassId(1045);
/// Bridge for java/lang/invoke/VarHandle.
pub const SHIM_CLASS_FIELD_HANDLE: ClassId = ClassId(1043);
/// SoundEvent location and optional fixed range.
pub const SHIM_CLASS_SOUND_EVENT: ClassId = ClassId(1046);
/// A named marker in the installed SLF4J provider.
pub const SHIM_CLASS_LOG_MARKER: ClassId = ClassId(1047);
/// SLF4J's adapter implements a different API from its Log4j delegate.
pub const SHIM_CLASS_SLF4J_LOGGER: ClassId = ClassId(1048);
/// Stock properties retain their concrete Java types for casts and overloads.
pub const SHIM_CLASS_BOOLEAN_PROPERTY: ClassId = ClassId(1049);
pub const SHIM_CLASS_INTEGER_PROPERTY: ClassId = ClassId(1050);
pub const SHIM_CLASS_ENUM_PROPERTY: ClassId = ClassId(1051);
pub const SHIM_CLASS_DIRECTION_PROPERTY: ClassId = ClassId(1052);
/// A placement context supplied by the game host.
pub const SHIM_CLASS_BLOCK_PLACE_CONTEXT: ClassId = ClassId(1053);
/// A JVM standard output or error stream backed by the host.
pub const SHIM_CLASS_SYSTEM_OUTPUT: ClassId = ClassId(1054);
/// `BlockEntity` model / BakedModel handle.
pub const SHIM_CLASS_OBJECT: ClassId = ClassId::OBJECT;

fn invalid(msg: impl Into<String>) -> ClassLoadError {
    ClassLoadError::InvalidBytecode(msg.into())
}

fn default_value(descriptor: &str) -> JValue {
    match descriptor.chars().next() {
        Some('Z') | Some('B') | Some('C') | Some('S') | Some('I') => JValue::I32(0),
        Some('J') => JValue::I64(0),
        Some('F') | Some('D') => JValue::F64(0.0),
        _ => JValue::Null,
    }
}

/// Places call arguments into JVM local slots: `long`/`double` values
/// occupy two consecutive slots, matching the descriptor layout used by
/// explicit and implicit `lload`/`dload` instructions.
fn bind_locals(
    descriptor: &str,
    args: &[JValue],
    max_locals: usize,
    is_static: bool,
) -> Result<Vec<JValue>, ClassLoadError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(invalid(format!("bad method descriptor: {descriptor}")));
    }
    let mut locals = vec![JValue::Null; max_locals];
    let mut i = 1_usize;
    let mut arg_index = 0_usize;
    let mut slot = 0_usize;
    if !is_static {
        if slot >= locals.len() {
            locals.resize(1, JValue::Null);
        }
        if let Some(&receiver) = args.first() {
            locals[0] = receiver;
        }
        arg_index = 1;
        slot = 1;
    }
    while i < bytes.len() && bytes[i] != b')' {
        let width = match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                i += 1;
                1
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                i += 1;
                1
            }
            b'J' | b'D' => {
                i += 1;
                2
            }
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'F' => {
                i += 1;
                1
            }
            other => {
                return Err(invalid(format!(
                    "bad descriptor byte {} in {descriptor}",
                    other as char
                )));
            }
        };
        if slot >= locals.len() {
            locals.resize(slot + 1, JValue::Null);
        }
        if let Some(&value) = args.get(arg_index) {
            locals[slot] = value;
        }
        arg_index += 1;
        slot += width;
    }
    if i >= bytes.len() {
        return Err(invalid(format!("unterminated descriptor: {descriptor}")));
    }
    Ok(locals)
}

/// Parses parameter field descriptors out of a JVM method descriptor.
fn parse_descriptor_param_types(descriptor: &str) -> Vec<String> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 1_usize;
    while i < bytes.len() && bytes[i] != b')' {
        let start = i;
        match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            _ => i += 1,
        }
        if let Ok(slice) = std::str::from_utf8(&bytes[start..i]) {
            out.push(slice.to_owned());
        }
    }
    out
}

/// Number of argument values in a method descriptor (wide types are
/// one [`JValue`] word in this runtime).
fn method_param_count(descriptor: &str) -> Result<usize, ClassLoadError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(invalid(format!("bad method descriptor: {descriptor}")));
    }
    let mut count = 0_usize;
    let mut i = 1_usize;
    while i < bytes.len() && bytes[i] != b')' {
        match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                i += 1;
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                i += 1;
            }
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' => i += 1,
            other => {
                return Err(invalid(format!(
                    "bad descriptor byte {} in {descriptor}",
                    other as char
                )));
            }
        }
        count += 1;
    }
    if i >= bytes.len() {
        return Err(invalid(format!("unterminated descriptor: {descriptor}")));
    }
    Ok(count)
}

/// Parameter type substrings of a method descriptor (e.g. `I`, `J`,
/// `Ljava/lang/String;`), for bit-decoding trampoline arguments.
pub(crate) fn descriptor_param_types(descriptor: &str) -> Result<Vec<String>, ClassLoadError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(invalid(format!("bad method descriptor: {descriptor}")));
    }
    let mut out = Vec::new();
    let mut i = 1usize;
    while i < bytes.len() && bytes[i] != b')' {
        let start = i;
        match bytes[i] {
            b'[' => {
                while i < bytes.len() && bytes[i] == b'[' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'L' {
                    while i < bytes.len() && bytes[i] != b';' {
                        i += 1;
                    }
                }
                i += 1;
            }
            b'L' => {
                while i < bytes.len() && bytes[i] != b';' {
                    i += 1;
                }
                i += 1;
            }
            b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D' => i += 1,
            other => {
                return Err(invalid(format!(
                    "bad descriptor byte {} in {descriptor}",
                    other as char
                )));
            }
        }
        if i > bytes.len() {
            return Err(invalid(format!("unterminated descriptor: {descriptor}")));
        }
        out.push(descriptor[start..i].to_owned());
    }
    if i >= bytes.len() {
        return Err(invalid(format!("unterminated descriptor: {descriptor}")));
    }
    Ok(out)
}

fn method_return_type(descriptor: &str) -> Result<char, ClassLoadError> {
    let ret = descriptor
        .rsplit(')')
        .next()
        .and_then(|tail| tail.chars().next())
        .ok_or_else(|| invalid(format!("bad method descriptor: {descriptor}")))?;
    Ok(ret)
}

fn cp_utf8(cp: &[CpEntry], index: u16) -> Result<String, ClassLoadError> {
    match cp.get(usize::from(index)) {
        Some(CpEntry::Utf8(text)) => Ok(text.clone()),
        slot => Err(invalid(format!(
            "constant pool index {index} is not Utf8: {slot:?}"
        ))),
    }
}

pub(crate) fn cp_class_name(cp: &[CpEntry], index: u16) -> Result<String, ClassLoadError> {
    match cp.get(usize::from(index)) {
        Some(CpEntry::Class { name_index }) => cp_utf8(cp, *name_index),
        slot => Err(invalid(format!(
            "constant pool index {index} is not a Class: {slot:?}"
        ))),
    }
}

fn cp_name_and_type(cp: &[CpEntry], index: u16) -> Result<(String, String), ClassLoadError> {
    match cp.get(usize::from(index)) {
        Some(CpEntry::NameAndType {
            name_index,
            descriptor_index,
        }) => Ok((cp_utf8(cp, *name_index)?, cp_utf8(cp, *descriptor_index)?)),
        slot => Err(invalid(format!(
            "constant pool index {index} is not a NameAndType: {slot:?}"
        ))),
    }
}

/// Resolves a field/method/interface-method reference pool entry to
/// `(class name, member name, descriptor)`.
pub(crate) fn cp_member_ref(cp: &[CpEntry], index: u16) -> Result<(String, String, String), ClassLoadError> {
    let (class_index, nat_index) = match cp.get(usize::from(index)) {
        Some(CpEntry::Fieldref {
            class_index,
            name_and_type_index,
        })
        | Some(CpEntry::Methodref {
            class_index,
            name_and_type_index,
        })
        | Some(CpEntry::InterfaceMethodref {
            class_index,
            name_and_type_index,
        }) => (*class_index, *name_and_type_index),
        slot => {
            return Err(invalid(format!(
                "constant pool index {index} is not a member reference: {slot:?}"
            )));
        }
    };
    let owner = cp_class_name(cp, class_index)?;
    let (name, descriptor) = cp_name_and_type(cp, nat_index)?;
    Ok((owner, name, descriptor))
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ClassLoadError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| invalid("classfile length overflow"))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| invalid("truncated classfile"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ClassLoadError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ClassLoadError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ClassLoadError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> Result<i32, ClassLoadError> {
        Ok(self.u32()? as i32)
    }

    fn i64(&mut self) -> Result<i64, ClassLoadError> {
        let b = self.take(8)?;
        Ok(i64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn field_annotations(&mut self, cp: &[CpEntry]) -> Result<Vec<u8>, ClassLoadError> {
        let count = self.u16()?;
        let mut annotations = Vec::new();
        for _ in 0..count {
            let name = cp_utf8(cp, self.u16()?)?;
            let len = self.u32()? as usize;
            let payload = self.take(len)?;
            if name == "RuntimeVisibleAnnotations" {
                annotations = payload.to_vec();
            }
        }
        Ok(annotations)
    }
}

/// Parses a JVM `.class` file into a [`LoadedClass`]. The pool,
/// fields, interfaces, and every method's `Code` attribute are
/// extracted; malformed input fails closed with
/// [`ClassLoadError::InvalidBytecode`].
pub fn parse_jvm_class(bytes: &[u8]) -> Result<LoadedClass, ClassLoadError> {
    let mut cur = Cursor::new(bytes);
    if cur.u32()? != 0xCAFE_BABE {
        return Err(invalid("bad classfile magic"));
    }
    let minor = cur.u16()?;
    let major = cur.u16()?;
    if major >= 56 && !matches!(minor, 0 | u16::MAX) {
        return Err(invalid(format!("invalid classfile version {major}.{minor}")));
    }
    let cp_count = usize::from(cur.u16()?);
    let mut cp: Vec<CpEntry> = vec![CpEntry::Unused];
    while cp.len() < cp_count {
        let entry_pos = cp.len();
        let tag = cur.u8()?;
        let entry = match tag {
            1 => {
                let len = usize::from(cur.u16()?);
                let raw = cur.take(len)?;
                CpEntry::Utf8(String::from_utf8_lossy(raw).into_owned())
            }
            3 => CpEntry::Integer(cur.i32()?),
            4 => CpEntry::Float(f32::from_bits(cur.u32()?)),
            5 => CpEntry::Long(cur.i64()?),
            6 => CpEntry::Double(f64::from_bits(cur.i64()? as u64)),
            7 => CpEntry::Class {
                name_index: cur.u16()?,
            },
            8 => CpEntry::String {
                string_index: cur.u16()?,
            },
            9 => CpEntry::Fieldref {
                class_index: cur.u16()?,
                name_and_type_index: cur.u16()?,
            },
            10 => CpEntry::Methodref {
                class_index: cur.u16()?,
                name_and_type_index: cur.u16()?,
            },
            11 => CpEntry::InterfaceMethodref {
                class_index: cur.u16()?,
                name_and_type_index: cur.u16()?,
            },
            12 => CpEntry::NameAndType {
                name_index: cur.u16()?,
                descriptor_index: cur.u16()?,
            },
            15 => CpEntry::MethodHandle {
                kind: cur.u8()?,
                index: cur.u16()?,
            },
            16 => CpEntry::MethodType {
                descriptor_index: cur.u16()?,
            },
            17 | 18 => {
                let bootstrap = cur.u16()?;
                let index = cur.u16()?;
                if tag == 17 {
                    CpEntry::Dynamic { bootstrap, index }
                } else {
                    CpEntry::InvokeDynamic { bootstrap, index }
                }
            }
            19 => CpEntry::Module { index: cur.u16()? },
            20 => CpEntry::Package { index: cur.u16()? },
            other => return Err(invalid(format!("unknown constant pool tag {other}"))),
        };
        cp.push(entry);
        if matches!(cp[entry_pos], CpEntry::Long(_) | CpEntry::Double(_)) {
            cp.push(CpEntry::Unused);
        }
    }
    let access_flags = cur.u16()?;
    let this_index = cur.u16()?;
    let super_index = cur.u16()?;
    let name = cp_class_name(&cp, this_index)?;
    let super_name = if super_index == 0 {
        None
    } else {
        Some(cp_class_name(&cp, super_index)?)
    };
    let interface_count = usize::from(cur.u16()?);
    let mut interfaces = Vec::with_capacity(interface_count);
    for _ in 0..interface_count {
        interfaces.push(cp_class_name(&cp, cur.u16()?)?);
    }
    let mut fields = Vec::new();
    let field_count = usize::from(cur.u16()?);
    for _ in 0..field_count {
        let access = cur.u16()?;
        let field_name = cp_utf8(&cp, cur.u16()?)?;
        let descriptor = cp_utf8(&cp, cur.u16()?)?;
        fields.push(FieldMeta {
            visible_annotations: cur.field_annotations(&cp)?,
            access_flags: access,
            name: field_name,
            descriptor,
            is_static: access & 0x0008 != 0,
        });
    }
    let mut methods = Vec::new();
    let mut annotation_defaults = BTreeMap::new();
    let method_count = usize::from(cur.u16()?);
    for _ in 0..method_count {
        let access = cur.u16()?;
        let method_name = cp_utf8(&cp, cur.u16()?)?;
        let descriptor = cp_utf8(&cp, cur.u16()?)?;
        let attr_count = usize::from(cur.u16()?);
        let mut max_locals = 0_u16;
        let mut code: Vec<u8> = Vec::new();
        let mut exception_table: Vec<ExceptionHandler> = Vec::new();
        for _ in 0..attr_count {
            let attr_name = cp_utf8(&cp, cur.u16()?)?;
            let len = cur.u32()? as usize;
            let payload = cur.take(len)?;
            if attr_name == "AnnotationDefault" {
                let value = parse_element_value(&mut Cursor::new(payload), &cp, 0).unwrap_or(AnnVal::Other);
                annotation_defaults.insert(method_name.clone(), value);
            } else if attr_name == "Code" {
                let mut code_cur = Cursor::new(payload);
                code_cur.u16()?; // max_stack
                max_locals = code_cur.u16()?;
                let code_len = code_cur.u32()? as usize;
                code = code_cur.take(code_len)?.to_vec();
                let exc_count = usize::from(code_cur.u16()?);
                for _ in 0..exc_count {
                    let start_pc = code_cur.u16()?;
                    let end_pc = code_cur.u16()?;
                    let handler_pc = code_cur.u16()?;
                    let catch_index = code_cur.u16()?;
                    let catch_type = if catch_index == 0 {
                        None
                    } else {
                        Some(cp_class_name(&cp, catch_index)?)
                    };
                    exception_table.push(ExceptionHandler {
                        start_pc,
                        end_pc,
                        handler_pc,
                        catch_type,
                    });
                }
            }
        }
        methods.push(MethodCode {
            access_flags: access,
            is_public: access & 0x0001 != 0,
            name: method_name,
            descriptor,
            is_static: access & 0x0008 != 0,
            max_locals,
            code,
            exception_table,
        });
    }
    let mut bootstrap_methods: Vec<BootstrapMethod> = Vec::new();
    let mut visible_annotations = Vec::new();
    let mut visible_type_annotations = Vec::new();
    let mut mod_annotation_id: Option<String> = None;
    let mut module_providers = Vec::new();
    let mut inner_access_flags = None;
    let class_attr_count = cur.u16()?;
    for _ in 0..class_attr_count {
        let attr_name = cp_utf8(&cp, cur.u16()?)?;
        let len = cur.u32()? as usize;
        let payload = cur.take(len)?;
        if attr_name == "Module" {
            // JVMS 4.7.25. Only provides entries participate in discovery.
            let mut module = Cursor::new(payload);
            module.take(6)?;
            let requires = usize::from(module.u16()?);
            module.take(requires * 6)?;
            for _ in 0..2 {
                for _ in 0..module.u16()? {
                    module.take(4)?;
                    let targets = usize::from(module.u16()?);
                    module.take(targets * 2)?;
                }
            }
            let uses = usize::from(module.u16()?);
            module.take(uses * 2)?;
            for _ in 0..module.u16()? {
                let service = cp_class_name(&cp, module.u16()?)?;
                for _ in 0..module.u16()? {
                    module_providers.push((service.clone(), cp_class_name(&cp, module.u16()?)?));
                }
            }
        } else if attr_name == "InnerClasses" {
            // Reflection uses the declaring class's InnerClasses entry for
            // nested visibility and static, which are absent from the header.
            let mut inner = Cursor::new(payload);
            for _ in 0..inner.u16()? {
                let class_index = inner.u16()?;
                inner.take(4)?;
                let flags = inner.u16()?;
                if class_index == this_index {
                    inner_access_flags = Some(flags);
                }
            }
        } else if attr_name == "BootstrapMethods" {
            let mut boot_cur = Cursor::new(payload);
            let boot_count = boot_cur.u16()?;
            for _ in 0..boot_count {
                let method_handle_index = boot_cur.u16()?;
                let arg_count = usize::from(boot_cur.u16()?);
                let mut arguments = Vec::with_capacity(arg_count);
                for _ in 0..arg_count {
                    arguments.push(boot_cur.u16()?);
                }
                bootstrap_methods.push(BootstrapMethod {
                    method_handle_index,
                    arguments,
                });
            }
        } else if attr_name == "RuntimeVisibleAnnotations" {
            visible_annotations = payload.to_vec();
            mod_annotation_id = parse_mod_annotation_id(payload, &cp);
        } else if attr_name == "RuntimeVisibleTypeAnnotations" {
            visible_type_annotations = payload.to_vec();
        }
    }
    let mut instance_field_slots = BTreeMap::new();
    let mut slot = 0_usize;
    for field in &fields {
        if !field.is_static {
            instance_field_slots.insert(field.name.clone(), slot);
            slot += 1;
        }
    }
    let mut vtable = BTreeMap::new();
    for method in &methods {
        if !method.is_static && method.name != "<init>" && method.name != "<clinit>" {
            vtable.insert(
                (method.name.clone(), method.descriptor.clone()),
                name.clone(),
            );
        }
    }
    Ok(LoadedClass {
        preview_major: (major >= 56 && minor == u16::MAX).then_some(major),
        access_flags,
        inner_access_flags,
        visible_annotations,
        visible_type_annotations,
        module_providers,
        annotation_defaults,
        name,
        super_name,
        interfaces,
        const_pool: cp,
        fields,
        methods,
        instance_field_slots,
        vtable,
        bootstrap_methods,
        raw_bytes: Some(Arc::from(bytes)),
        mod_annotation_id,
    })
}

fn parse_mod_annotation_id(payload: &[u8], cp: &[CpEntry]) -> Option<String> {
    let mut cur = Cursor::new(payload);
    let count = cur.u16().ok()?;
    for _ in 0..count {
        if let Some(found) = parse_one_annotation(&mut cur, cp, 0)? {
            return Some(found);
        }
    }
    None
}

fn parse_one_annotation(
    cur: &mut Cursor<'_>,
    cp: &[CpEntry],
    depth: u8,
) -> Option<Option<String>> {
    if depth > 8 {
        return None;
    }
    let type_idx = cur.u16().ok()?;
    let desc = cp_utf8(cp, type_idx).ok()?;
    let is_mod_ann = matches!(
        desc.as_str(),
        "Lnet/neoforged/fml/common/Mod;" | "Lnet/minecraftforge/fml/common/Mod;"
    );
    let pair_count = cur.u16().ok()?;
    let mut found_id: Option<String> = None;
    let mut dist_values: Option<Vec<String>> = None;
    for _ in 0..pair_count {
        let name_idx = cur.u16().ok()?;
        let elem_name = cp_utf8(cp, name_idx).ok()?;
        let val = parse_element_value(cur, cp, depth + 1)?;
        if is_mod_ann
            && elem_name == "value"
            && let AnnVal::Str(ref id) = val
            && !id.is_empty()
        {
            found_id = Some(id.clone());
        } else if is_mod_ann && elem_name == "dist" {
            dist_values = match val {
                AnnVal::Enum(_, name) => Some(vec![name]),
                AnnVal::Array(values) => values.into_iter().map(|v| match v {
                    AnnVal::Enum(_, name) => Some(name),
                    _ => None,
                }).collect(),
                _ => None,
            };
        }
    }
    if let Some(ref dists) = dist_values
        && !dists.is_empty()
        && !dists.iter().any(|d| d == "DEDICATED_SERVER")
    {
        return Some(None);
    }
    Some(found_id)
}

#[derive(Clone, Debug, PartialEq)]
enum AnnVal {
    Class(String),
    Enum(String, String),
    Int(i32),
    Str(String),
    Array(Vec<AnnVal>),
    Long(i64),
    Float(f32),
    Double(f64),
    Other,
}

fn parse_element_value(
    cur: &mut Cursor<'_>,
    cp: &[CpEntry],
    depth: u8,
) -> Option<AnnVal> {
    if depth > 10 {
        return None;
    }
    let tag = cur.u8().ok()?;
    match tag {
        b's' => {
            let idx = cur.u16().ok()?;
            Some(cp_utf8(cp, idx).ok().map_or(AnnVal::Other, AnnVal::Str))
        }
        b'B' | b'C' | b'I' | b'S' | b'Z' => {
            match cp.get(usize::from(cur.u16().ok()?))? {
                CpEntry::Integer(value) => Some(AnnVal::Int(*value)),
                _ => None,
            }
        }
        b'c' => Some(AnnVal::Class(cp_utf8(cp, cur.u16().ok()?).ok()?)),
        b'D' | b'F' | b'J' => match (tag, cp.get(usize::from(cur.u16().ok()?))?) {
            (b'D', CpEntry::Double(value)) => Some(AnnVal::Double(*value)),
            (b'F', CpEntry::Float(value)) => Some(AnnVal::Float(*value)),
            (b'J', CpEntry::Long(value)) => Some(AnnVal::Long(*value)),
            _ => None,
        },
        b'e' => {
            let type_idx = cur.u16().ok()?;
            let const_idx = cur.u16().ok()?;
            Some(AnnVal::Enum(cp_utf8(cp, type_idx).ok()?, cp_utf8(cp, const_idx).ok()?))
        }
        b'@' => {
            let _ = parse_one_annotation(cur, cp, depth + 1)?;
            Some(AnnVal::Other)
        }
        b'[' => {
            let n = cur.u16().ok()?;
            (0..n).map(|_| parse_element_value(cur, cp, depth + 1))
                .collect::<Option<Vec<_>>>().map(AnnVal::Array)
        }
        _ => None,
    }
}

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
    enum_failures: BTreeMap<String, ClassLoadError>,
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
}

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
        self.enum_failures.remove(&name);
        self.platform_loaded.remove(&name);
        self.classes.insert(name.clone(), parsed);
        if let Some(sup) = super_name {
            let subs = self.subclasses.entry(sup).or_default();
            if !subs.iter().any(|s| s == &name) {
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
        let matched_key = self
            .static_field_shims
            .keys()
            .find(|(key_owner, key_name, _)| key_owner == owner && key_name == name)
            .cloned()?;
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
            SHIM_CLASS_OPTIONAL => "java/util/Optional",
            SHIM_CLASS_ITERATOR => "java/util/Iterator",
            SHIM_CLASS_RESOURCE_LOCATION => "net/minecraft/resources/ResourceLocation",
            SHIM_CLASS_BLOCK_POS => "net/minecraft/core/BlockPos",
            SHIM_CLASS_ITEM_STACK => "net/minecraft/world/item/ItemStack",
            SHIM_CLASS_COMPOUND_TAG => "net/minecraft/nbt/CompoundTag",
            SHIM_CLASS_LIST_TAG => "net/minecraft/nbt/ListTag",
            SHIM_CLASS_BYTE_TAG => "net/minecraft/nbt/ByteTag",
            SHIM_CLASS_SHORT_TAG => "net/minecraft/nbt/ShortTag",
            SHIM_CLASS_INT_TAG => "net/minecraft/nbt/IntTag",
            SHIM_CLASS_LONG_TAG => "net/minecraft/nbt/LongTag",
            SHIM_CLASS_FLOAT_TAG => "net/minecraft/nbt/FloatTag",
            SHIM_CLASS_DOUBLE_TAG => "net/minecraft/nbt/DoubleTag",
            SHIM_CLASS_STRING_TAG => "net/minecraft/nbt/StringTag",
            SHIM_CLASS_INTEGER => "java/lang/Integer",
            SHIM_CLASS_LONG => "java/lang/Long",
            SHIM_CLASS_BOOLEAN => "java/lang/Boolean",
            SHIM_CLASS_CHARACTER => "java/lang/Character",
            SHIM_CLASS_DIRECTION => "net/minecraft/core/Direction",
            SHIM_CLASS_BOOLEAN_PROPERTY => "net/minecraft/world/level/block/state/properties/BooleanProperty",
            SHIM_CLASS_INTEGER_PROPERTY => "net/minecraft/world/level/block/state/properties/IntegerProperty",
            SHIM_CLASS_ENUM_PROPERTY => "net/minecraft/world/level/block/state/properties/EnumProperty",
            SHIM_CLASS_DIRECTION_PROPERTY => "net/minecraft/world/level/block/state/properties/DirectionProperty",
            SHIM_CLASS_COMPONENT => "net/minecraft/network/chat/Component",
            SHIM_CLASS_UUID => "java/util/UUID",
            SHIM_CLASS_MAP_ENTRY => "java/util/Map$Entry",
            SHIM_CLASS_FLUID_STACK => "net/neoforged/neoforge/fluids/FluidStack",
            SHIM_CLASS_VEC3 => "net/minecraft/world/phys/Vec3",
            SHIM_CLASS_AABB => "net/minecraft/world/phys/AABB",
            SHIM_CLASS_VEC2 => "net/minecraft/world/phys/Vec2",
            SHIM_CLASS_VECTOR3F => "org/joml/Vector3f",
            SHIM_CLASS_VECTOR3D => "org/joml/Vector3d",
            SHIM_CLASS_QUATERNIONF => "org/joml/Quaternionf",
            SHIM_CLASS_MATRIX4F => "org/joml/Matrix4f",
            SHIM_CLASS_POSE_STACK => "com/mojang/blaze3d/vertex/PoseStack",
            SHIM_CLASS_VERTEX_CONSUMER => "com/mojang/blaze3d/vertex/VertexConsumer",
            SHIM_CLASS_EDIT_BOX => "net/minecraft/client/gui/components/EditBox",
            SHIM_CLASS_GUI_GRAPHICS => "net/minecraft/client/gui/GuiGraphics",
            SHIM_CLASS_FILE => "java/io/File",
            SHIM_CLASS_PATH => "java/nio/file/Path",
            SHIM_CLASS_BLOCK_PROPERTIES => "net/minecraft/world/level/block/state/BlockBehaviour$Properties",
            SHIM_CLASS_ITEM_PROPERTIES => "net/minecraft/world/item/Item$Properties",
            SHIM_CLASS_CODEC => "com/mojang/serialization/Codec",
            SHIM_CLASS_MAP_CODEC => "com/mojang/serialization/MapCodec",
            SHIM_CLASS_STREAM_CODEC => "net/minecraft/network/codec/StreamCodec",
            SHIM_CLASS_DATA_RESULT => "com/mojang/serialization/DataResult",
            SHIM_CLASS_PAIR => "com/mojang/datafixers/util/Pair",
            SHIM_CLASS_PLAYER => "net/minecraft/world/entity/player/Player",
            SHIM_CLASS_MOD_CONTAINER => "net/neoforged/fml/javafmlmod/FMLModContainer",
            SHIM_CLASS_THREAD => "java/lang/Thread",
            SHIM_CLASS_FILE_SYSTEM => "java/nio/file/FileSystem",
            SHIM_CLASS_DIST => "net/neoforged/api/distmarker/Dist",
            SHIM_CLASS_METHOD => "java/lang/reflect/Method",
            SHIM_CLASS_CONSTRUCTOR => "java/lang/reflect/Constructor",
            SHIM_CLASS_SERVICE_PROVIDER => "java/util/ServiceLoader$Provider",
            SHIM_CLASS_SERVICE_LOADER => "java/util/ServiceLoader",
            SHIM_CLASS_DATA_COMPONENT_BUILDER => "net/minecraft/core/component/DataComponentType$Builder",
            SHIM_CLASS_DATA_COMPONENT_SIMPLE_TYPE => "net/minecraft/core/component/DataComponentType$Builder$SimpleType",
            SHIM_CLASS_REGISTRY_STUB => "net/minecraft/core/RegistrySetBuilder$RegistryStub",
            SHIM_CLASS_CONFIG_TYPE => "net/neoforged/fml/config/ModConfig$Type",
            SHIM_CLASS_FIELD => "java/lang/reflect/Field",
            SHIM_CLASS_DIRECTORY_PROVIDER => "java/nio/file/spi/FileSystemProvider",
            SHIM_CLASS_DIRECTORY_ATTRIBUTES => "java/nio/file/attribute/BasicFileAttributes",
            SHIM_CLASS_JAVA_LOGGER => "java/util/logging/Logger",
            SHIM_CLASS_LOG_LEVEL => "java/util/logging/Level",
            SHIM_CLASS_MOD_INFO => "net/neoforged/fml/loading/moddiscovery/ModInfo",
            SHIM_CLASS_ARTIFACT_VERSION => "org/apache/maven/artifact/versioning/DefaultArtifactVersion",
            SHIM_CLASS_ENUMERATION => "java/util/Enumeration",
            SHIM_CLASS_RESOURCE_URL => "java/net/URL",
            SHIM_CLASS_CLASS_LOADER => "java/lang/ClassLoader",
            SHIM_CLASS_CONSTANT_POOL => "jdk/internal/reflect/ConstantPool",
            SHIM_CLASS_MOD_CONTEXT => "net/neoforged/fml/ModLoadingContext",
            SHIM_CLASS_FIELD_HANDLE => "java/lang/invoke/VarHandle",
            SHIM_CLASS_SOUND_EVENT => "net/minecraft/sounds/SoundEvent",
            SHIM_CLASS_LOG_MARKER => "org/slf4j/Marker",
            SHIM_CLASS_LOGGER => "org/apache/logging/log4j/Logger",
            SHIM_CLASS_SLF4J_LOGGER => "org/slf4j/Logger",
            _ => return None,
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
        self.shims
            .keys()
            .chain(self.context_shims.keys())
            .any(|(owner, name, _)| owner == class_name && name == "<init>")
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
        let owner = self.parent_owner?;
        self.class_ids.iter().find_map(|(name, id)| (*id == owner).then_some(name.as_str()))
    }

    pub(crate) fn caller_class(&self) -> Option<&str> {
        let owner = self.active_owner?;
        self.class_ids.iter().find_map(|(name, id)| (*id == owner).then_some(name.as_str()))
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
        if let Some(failure) = self.enum_failures.get(class_name) {
            return Err(match failure {
                ClassLoadError::JavaException { .. } => {
                    self.implicit_exception("java/lang/NoClassDefFoundError", rt)
                }
                other => other.clone(),
            });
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
            if self.is_enum(class_name) {
                self.enum_failures.insert(class_name.to_owned(), error.clone());
                if let ClassLoadError::JavaException { class, object, .. } = error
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
        self.shims
            .keys()
            .chain(self.context_shims.keys())
            .any(|(shim_owner, shim_name, _)| shim_owner == owner && shim_name == name)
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
        &self,
        owner: &str,
        concrete: &str,
        defining: Option<&str>,
        class_id: Option<ClassId>,
        name: &str,
        descriptor: &str,
    ) -> Option<String> {
        for candidate in [Some(owner), Some(concrete), defining]
            .into_iter()
            .flatten()
        {
            if !self.accepts_receiver(candidate, name, class_id) {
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
        id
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
            SHIM_CLASS_OPTIONAL => &["java/util/Optional"],
            SHIM_CLASS_ITERATOR => &["java/util/ListIterator", "java/util/Iterator"],
            SHIM_CLASS_RESOURCE_LOCATION => &["net/minecraft/resources/ResourceLocation"],
            SHIM_CLASS_BLOCK_POS => &["net/minecraft/core/BlockPos"],
            SHIM_CLASS_ITEM_STACK => &["net/minecraft/world/item/ItemStack"],
            SHIM_CLASS_COMPOUND_TAG => &["net/minecraft/nbt/CompoundTag"],
            SHIM_CLASS_INTEGER => &["java/lang/Integer", "java/lang/Number"],
            SHIM_CLASS_LONG => &["java/lang/Long", "java/lang/Number"],
            SHIM_CLASS_BOOLEAN => &["java/lang/Boolean"],
            SHIM_CLASS_LAMBDA => &["java/lang/Object"],
            SHIM_CLASS_CLASS => &["java/lang/Class"],
            SHIM_CLASS_DIRECTION => &["net/minecraft/core/Direction"],
            SHIM_CLASS_COMPONENT => &[
                "net/minecraft/network/chat/Component",
                "net/minecraft/network/chat/MutableComponent",
            ],
            SHIM_CLASS_OBJECT_ARRAY => &["java/lang/Object"],
            SHIM_CLASS_ILLEGAL_ARGUMENT => &[
                "java/lang/IllegalArgumentException",
                "java/lang/RuntimeException",
                "java/lang/Exception",
            ],
            SHIM_CLASS_ILLEGAL_STATE => &[
                "java/lang/IllegalStateException",
                "java/lang/RuntimeException",
                "java/lang/Exception",
            ],
            SHIM_CLASS_RUNTIME => &["java/lang/RuntimeException", "java/lang/Exception"],
            SHIM_CLASS_NULL_POINTER => &[
                "java/lang/NullPointerException",
                "java/lang/RuntimeException",
                "java/lang/Exception",
            ],
            SHIM_CLASS_HASH_SET => &["java/util/HashSet", "java/util/Set", "java/util/EnumSet"],
            SHIM_CLASS_STREAM => &["java/util/stream/Stream"],
            SHIM_CLASS_COLLECTOR => &["java/util/stream/Collector"],
            SHIM_CLASS_NONNULL_LIST => &[
                "net/minecraft/core/NonNullList",
                "java/util/List",
                "java/util/Collection",
            ],
            SHIM_CLASS_DEFERRED_REGISTER => &["net/neoforged/neoforge/registries/DeferredRegister"],
            SHIM_CLASS_DEFERRED_HOLDER => &[
                "net/neoforged/neoforge/registries/DeferredHolder",
                "java/util/function/Supplier",
            ],
            SHIM_CLASS_BYTE_BUF => &[
                "net/minecraft/network/FriendlyByteBuf",
                "net/minecraft/network/RegistryFriendlyByteBuf",
            ],
            SHIM_CLASS_CHARACTER => &["java/lang/Character"],
            SHIM_CLASS_RESOURCE_KEY => &["net/minecraft/resources/ResourceKey"],
            SHIM_CLASS_REGISTRY => &[
                "net/minecraft/core/Registry",
                "net/minecraft/core/DefaultedRegistry",
            ],
            SHIM_CLASS_INVENTORY_HANDLER => &[
                "net/neoforged/neoforge/items/IItemHandler",
                "net/neoforged/neoforge/items/IItemHandlerModifiable",
                "net/neoforged/neoforge/items/ItemStackHandler",
            ],
            SHIM_CLASS_ITEM => &["net/minecraft/world/item/Item", "net/minecraft/world/level/ItemLike"],
            SHIM_CLASS_BLOCK => &["net/minecraft/world/level/block/Block", "net/minecraft/world/level/ItemLike"],
            SHIM_CLASS_BLOCK_STATE => &["net/minecraft/world/level/block/state/BlockState"],
            SHIM_CLASS_BLOCK_ENTITY => &["net/minecraft/world/level/block/entity/BlockEntity"],
            SHIM_CLASS_CHAT_FORMATTING => &["net/minecraft/ChatFormatting"],
            SHIM_CLASS_PROPERTY => &["net/minecraft/world/level/block/state/properties/Property"],
            SHIM_CLASS_BOOLEAN_PROPERTY => &[
                "net/minecraft/world/level/block/state/properties/BooleanProperty",
                "net/minecraft/world/level/block/state/properties/Property",
            ],
            SHIM_CLASS_INTEGER_PROPERTY => &[
                "net/minecraft/world/level/block/state/properties/IntegerProperty",
                "net/minecraft/world/level/block/state/properties/Property",
            ],
            SHIM_CLASS_ENUM_PROPERTY => &[
                "net/minecraft/world/level/block/state/properties/EnumProperty",
                "net/minecraft/world/level/block/state/properties/Property",
            ],
            SHIM_CLASS_DIRECTION_PROPERTY => &[
                "net/minecraft/world/level/block/state/properties/DirectionProperty",
                "net/minecraft/world/level/block/state/properties/EnumProperty",
                "net/minecraft/world/level/block/state/properties/Property",
            ],
            SHIM_CLASS_INT_STREAM => &["java/util/stream/IntStream"],
            SHIM_CLASS_DATA_COMPONENT => &["net/minecraft/core/component/DataComponentType"],
            SHIM_CLASS_VOXEL_SHAPE => &["net/minecraft/world/phys/shapes/VoxelShape"],
            SHIM_CLASS_TAG_KEY => &["net/minecraft/tags/TagKey"],
            SHIM_CLASS_CONSTRUCTOR => &["java/lang/reflect/Constructor", "java/lang/reflect/Executable",
                "java/lang/reflect/AccessibleObject", "java/lang/reflect/Member", "java/lang/reflect/AnnotatedElement"],
            SHIM_CLASS_CREATIVE_TAB => &[
                "net/minecraft/world/item/CreativeModeTab",
                "net/minecraft/world/item/CreativeModeTab$Builder",
            ],
            SHIM_CLASS_MODEL_LOCATION => &["net/minecraft/client/resources/model/ModelResourceLocation"],
            SHIM_CLASS_EVENT_BUS => &["net/neoforged/bus/api/IEventBus"],
            SHIM_CLASS_MOD_LIST => &["net/neoforged/fml/ModList"],
            SHIM_CLASS_MENU_TYPE => &["net/minecraft/world/inventory/MenuType"],
            SHIM_CLASS_BLOCK_ENTITY_TYPE => &["net/minecraft/world/level/block/entity/BlockEntityType"],
            SHIM_CLASS_BLOCK_PLACE_CONTEXT => &[
                "net/minecraft/world/item/context/BlockPlaceContext",
                "net/minecraft/world/item/context/UseOnContext",
            ],
            SHIM_CLASS_SYSTEM_OUTPUT => &["java/io/PrintStream"],
            SHIM_CLASS_LOGGER => &["org/apache/logging/log4j/Logger"],
            SHIM_CLASS_SLF4J_LOGGER => &["org/slf4j/Logger"],
            SHIM_CLASS_LIST_TAG => &["net/minecraft/nbt/ListTag", "net/minecraft/nbt/Tag", "java/util/List"],
            SHIM_CLASS_BYTE_TAG => &["net/minecraft/nbt/ByteTag", "net/minecraft/nbt/NumericTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_SHORT_TAG => &["net/minecraft/nbt/ShortTag", "net/minecraft/nbt/NumericTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_INT_TAG => &["net/minecraft/nbt/IntTag", "net/minecraft/nbt/NumericTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_LONG_TAG => &["net/minecraft/nbt/LongTag", "net/minecraft/nbt/NumericTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_FLOAT_TAG => &["net/minecraft/nbt/FloatTag", "net/minecraft/nbt/NumericTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_DOUBLE_TAG => &["net/minecraft/nbt/DoubleTag", "net/minecraft/nbt/NumericTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_STRING_TAG => &["net/minecraft/nbt/StringTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_BYTE_ARRAY_TAG => &["net/minecraft/nbt/ByteArrayTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_INT_ARRAY_TAG => &["net/minecraft/nbt/IntArrayTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_LONG_ARRAY_TAG => &["net/minecraft/nbt/LongArrayTag", "net/minecraft/nbt/Tag"],
            SHIM_CLASS_TAG => &["net/minecraft/nbt/Tag"],
            SHIM_CLASS_FLUID_STACK => &["net/neoforged/neoforge/fluids/FluidStack"],
            SHIM_CLASS_FLUID_HANDLER => &[
                "net/neoforged/neoforge/fluids/capability/IFluidHandler",
                "net/neoforged/neoforge/fluids/capability/templates/FluidTank",
            ],
            SHIM_CLASS_FLUID_TANK => &[
                "net/neoforged/neoforge/fluids/capability/templates/FluidTank",
                "net/neoforged/neoforge/fluids/capability/IFluidHandler",
            ],
            SHIM_CLASS_ENERGY_STORAGE => &[
                "net/neoforged/neoforge/energy/IEnergyStorage",
                "net/neoforged/neoforge/energy/EnergyStorage",
            ],
            SHIM_CLASS_CONTAINER => &["net/minecraft/world/Container"],
            SHIM_CLASS_SIMPLE_CONTAINER => &[
                "net/minecraft/world/SimpleContainer",
                "net/minecraft/world/Container",
            ],
            SHIM_CLASS_SLOT => &["net/minecraft/world/inventory/Slot"],
            SHIM_CLASS_MENU => &["net/minecraft/world/inventory/AbstractContainerMenu"],
            SHIM_CLASS_MAP_ENTRY => &["java/util/Map$Entry"],
            SHIM_CLASS_UUID => &["java/util/UUID"],
            SHIM_CLASS_VEC3 => &["net/minecraft/world/phys/Vec3"],
            SHIM_CLASS_AABB => &["net/minecraft/world/phys/AABB"],
            SHIM_CLASS_VEC2 => &["net/minecraft/world/phys/Vec2"],
            SHIM_CLASS_CODEC => &["com/mojang/serialization/Codec"],
            SHIM_CLASS_MAP_CODEC => &["com/mojang/serialization/MapCodec"],
            SHIM_CLASS_STREAM_CODEC => &["net/minecraft/network/codec/StreamCodec"],
            SHIM_CLASS_DATA_RESULT => &["com/mojang/serialization/DataResult"],
            SHIM_CLASS_PAIR => &["com/mojang/datafixers/util/Pair"],
            SHIM_CLASS_VECTOR3F => &["org/joml/Vector3f"],
            SHIM_CLASS_VECTOR3D => &["org/joml/Vector3d"],
            SHIM_CLASS_QUATERNIONF => &["org/joml/Quaternionf"],
            SHIM_CLASS_MATRIX4F => &["org/joml/Matrix4f", "org/joml/Matrix4fStack"],
            SHIM_CLASS_POSE_STACK => &["com/mojang/blaze3d/vertex/PoseStack"],
            SHIM_CLASS_VERTEX_CONSUMER => &[
                "com/mojang/blaze3d/vertex/VertexConsumer",
                "com/mojang/blaze3d/vertex/BufferBuilder",
            ],
            SHIM_CLASS_EDIT_BOX => &["net/minecraft/client/gui/components/EditBox"],
            SHIM_CLASS_GUI_GRAPHICS => &["net/minecraft/client/gui/GuiGraphics"],
            SHIM_CLASS_FILE => &["java/io/File"],
            SHIM_CLASS_PATH => &["java/nio/file/Path"],
            SHIM_CLASS_MOD_CONTAINER => &[
                "net/neoforged/fml/javafmlmod/FMLModContainer",
                "net/neoforged/fml/ModContainer",
            ],
            SHIM_CLASS_THREAD => &["java/lang/Thread"],
            SHIM_CLASS_FILE_SYSTEM => &["java/nio/file/FileSystem"],
            SHIM_CLASS_DIST => &["net/neoforged/api/distmarker/Dist", "java/lang/Enum"],
            SHIM_CLASS_METHOD => &["java/lang/reflect/Method", "java/lang/reflect/AccessibleObject"],
            SHIM_CLASS_SERVICE_PROVIDER => &["java/util/ServiceLoader$Provider", "java/util/function/Supplier"],
            SHIM_CLASS_SERVICE_LOADER => &["java/util/ServiceLoader", "java/lang/Iterable"],
            SHIM_CLASS_DATA_COMPONENT_BUILDER => &["net/minecraft/core/component/DataComponentType$Builder"],
            SHIM_CLASS_DATA_COMPONENT_SIMPLE_TYPE => &["net/minecraft/core/component/DataComponentType$Builder$SimpleType", "net/minecraft/core/component/DataComponentType"],
            SHIM_CLASS_REGISTRY_STUB => &["net/minecraft/core/RegistrySetBuilder$RegistryStub"],
            SHIM_CLASS_CONFIG_TYPE => &["net/neoforged/fml/config/ModConfig$Type", "java/lang/Enum"],
            SHIM_CLASS_FIELD => &["java/lang/reflect/Field", "java/lang/reflect/AccessibleObject", "java/lang/reflect/Member", "java/lang/reflect/AnnotatedElement"],
            SHIM_CLASS_DIRECTORY_PROVIDER => &["java/nio/file/spi/FileSystemProvider"],
            SHIM_CLASS_DIRECTORY_ATTRIBUTES => &["java/nio/file/attribute/BasicFileAttributes"],
            SHIM_CLASS_JAVA_LOGGER => &["java/util/logging/Logger"],
            SHIM_CLASS_LOG_LEVEL => &["java/util/logging/Level", "java/io/Serializable"],
            SHIM_CLASS_MOD_INFO => &["net/neoforged/fml/loading/moddiscovery/ModInfo", "net/neoforged/neoforgespi/language/IModInfo"],
            SHIM_CLASS_ARTIFACT_VERSION => &["org/apache/maven/artifact/versioning/DefaultArtifactVersion", "org/apache/maven/artifact/versioning/ArtifactVersion"],
            SHIM_CLASS_ENUMERATION => &["java/util/Enumeration"],
            SHIM_CLASS_RESOURCE_URL => &["java/net/URL"],
            SHIM_CLASS_CLASS_LOADER => &["java/lang/ClassLoader"],
            SHIM_CLASS_CONSTANT_POOL => &["jdk/internal/reflect/ConstantPool"],
            SHIM_CLASS_MOD_CONTEXT => &["net/neoforged/fml/ModLoadingContext"],
            SHIM_CLASS_FIELD_HANDLE => &["java/lang/invoke/VarHandle"],
            SHIM_CLASS_SOUND_EVENT => &["net/minecraft/sounds/SoundEvent"],
            SHIM_CLASS_LOG_MARKER => &["org/slf4j/Marker"],
            SHIM_CLASS_BLOCK_PROPERTIES => &["net/minecraft/world/level/block/state/BlockBehaviour$Properties"],
            SHIM_CLASS_ITEM_PROPERTIES => &["net/minecraft/world/item/Item$Properties"],
            SHIM_CLASS_RECIPE_BUILDER => &[
                "net/minecraft/data/recipes/ShapedRecipeBuilder",
                "net/minecraft/data/recipes/ShapelessRecipeBuilder",
            ],
            SHIM_CLASS_SYNCED_DATA => &["net/minecraft/network/syncher/SynchedEntityData"],
            SHIM_CLASS_DYNAMIC_OPS => &["com/mojang/serialization/DynamicOps"],
            SHIM_CLASS_IMMUTABLE_MAP => &[
                "com/google/common/collect/ImmutableMap",
                "com/google/common/collect/BiMap",
                "java/util/Map",
            ],
            SHIM_CLASS_IMMUTABLE_LIST => &[
                "com/google/common/collect/ImmutableList",
                "com/google/common/collect/ImmutableCollection",
            ],
            SHIM_CLASS_IMMUTABLE_SET => &[
                "com/google/common/collect/ImmutableSet",
                "com/google/common/collect/ImmutableCollection",
            ],
            SHIM_CLASS_MULTIMAP => &[
                "com/google/common/collect/Multimap",
                "com/google/common/collect/ListMultimap",
            ],
            SHIM_CLASS_MOD_CONFIG_SPEC => &[
                "net/neoforged/neoforge/common/ModConfigSpec",
                "net/neoforged/neoforge/common/ModConfigSpec$IntValue",
            ],
            SHIM_CLASS_EVENT => &["net/neoforged/bus/api/Event"],
            SHIM_CLASS_FLUID_STATE => &["net/minecraft/world/level/material/FluidState"],
            SHIM_CLASS_FLUID => &["net/minecraft/world/level/material/Fluid", "net/minecraft/world/level/material/FlowingFluid"],
            SHIM_CLASS_HOLDER => &["net/minecraft/core/Holder", "net/minecraft/core/Holder$Reference"],
            SHIM_CLASS_RANDOM_SOURCE => &["net/minecraft/util/RandomSource"],
            SHIM_CLASS_PLAYER => &["net/minecraft/world/entity/player/Player", "net/minecraft/world/entity/LivingEntity"],
            _ => &[],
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
        if let Some((name, _id)) = self.class_ids.iter().find(|(_name, id)| **id == class_id) {
            return Ok(name.clone());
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
            && self.context_shims.keys().any(|(o, n, _)| o == owner && n == name)
            && self.shims.keys().any(|(o, n, _)| o == owner && n == name)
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

    fn exception_name_of(&self, value: JValue, rt: &McRuntime) -> String {
        let JValue::Ref(handle) = value else {
            return "java/lang/RuntimeException".to_owned();
        };
        if handle.is_null() {
            return "java/lang/NullPointerException".to_owned();
        }
        if let Ok(name) = self.concrete_class_of(handle, rt) {
            return name;
        }
        match rt.heap.class_id_of(handle) {
            Some(SHIM_CLASS_ILLEGAL_ARGUMENT) => "java/lang/IllegalArgumentException".to_owned(),
            Some(SHIM_CLASS_ILLEGAL_STATE) => "java/lang/IllegalStateException".to_owned(),
            Some(SHIM_CLASS_NULL_POINTER) => "java/lang/NullPointerException".to_owned(),
            Some(SHIM_CLASS_RUNTIME) => "java/lang/RuntimeException".to_owned(),
            _ => "java/lang/RuntimeException".to_owned(),
        }
    }

    fn exception_matches(
        &self,
        thrown: JValue,
        catch_type: Option<&str>,
        rt: &McRuntime,
    ) -> bool {
        let Some(catch) = catch_type else {
            return true;
        };
        if matches!(catch, "java/lang/Throwable" | "java/lang/Object") {
            return true;
        }
        crate::mod_shims::class_name_is_assignable(self, &self.exception_name_of(thrown, rt), catch)
    }

    fn describe_exception(&self, thrown: JValue, rt: &McRuntime) -> String {
        let name = self.exception_name_of(thrown, rt);
        if let JValue::Ref(handle) = thrown
            && let Ok(field) = rt.heap.get_field(handle, 0)
            && let Some(text_handle) = field.as_ref()
            && let Ok(text) = rt.heap.java_string(text_handle)
        {
            return format!("{name}: {text}");
        }
        name
    }

    pub(crate) fn thrown(&self, object: ObjHandle, rt: &McRuntime) -> ClassLoadError {
        let value = JValue::Ref(object);
        ClassLoadError::JavaException {
            object,
            class: self.exception_name_of(value, rt),
            description: self.describe_exception(value, rt),
        }
    }

    pub(crate) fn implicit_exception(&mut self, class: &str, rt: &mut McRuntime) -> ClassLoadError {
        let object = rt.heap.alloc_instance(self.ensure_class_id(class), 1);
        self.thrown(object, rt)
    }

    // Use the *throwing instruction's* PC, including the caller's invoke
    // instruction. The first matching handler receives only the throwable.
    fn catch_at(
        &self,
        error: ClassLoadError,
        method: &MethodCode,
        opcode_pc: usize,
        stack: &mut Vec<JValue>,
        rt: &McRuntime,
    ) -> Result<usize, ClassLoadError> {
        let ClassLoadError::JavaException { object, .. } = &error else {
            return Err(error);
        };
        let thrown = JValue::Ref(*object);
        let Some(handler) = method.exception_table.iter().find(|h| {
            usize::from(h.start_pc) <= opcode_pc
                && opcode_pc < usize::from(h.end_pc)
                && self.exception_matches(thrown, h.catch_type.as_deref(), rt)
        }) else {
            return Err(error);
        };
        let target = usize::from(handler.handler_pc);
        if target >= method.code.len() {
            return Err(invalid(format!("exception handler {target} out of range")));
        }
        stack.clear();
        stack.push(thrown);
        Ok(target)
    }

    fn clone_array_value(
        &mut self,
        rt: &mut McRuntime,
        handle: ObjHandle,
    ) -> Result<ObjHandle, ClassLoadError> {
        if let Some(class_id) = rt.heap.class_id_of(handle)
            && is_heap_array_class(class_id)
            && let Ok(crate::heap::HeapObject::Instance { fields, .. }) =
                rt.heap.object(handle)
        {
            let fields = fields.clone();
            let new_handle = rt.heap.alloc_instance(class_id, fields.len());
            for (index, value) in fields.into_iter().enumerate() {
                let _ = rt.heap.set_field(new_handle, index, value);
            }
            return Ok(new_handle);
        }
        if let Ok(len) = rt.heap.int_array_len(handle) {
            let new_handle = rt.heap.alloc_int_array(len);
            for index in 0..len {
                if let Ok(value) = rt.heap.int_array_get(handle, index) {
                    let _ = rt.heap.int_array_set(new_handle, index, value);
                }
            }
            return Ok(new_handle);
        }
        Err(invalid(format!("clone on non-array handle {}", handle.0)))
    }

    fn alloc_multianewarray(
        &mut self,
        rt: &mut McRuntime,
        dims: &[i32],
    ) -> Result<ObjHandle, ClassLoadError> {
        if dims.is_empty() {
            return Err(invalid("multianewarray with zero dimensions"));
        }
        if dims[0] < 0 {
            return Err(invalid(format!(
                "multianewarray negative dimension {}",
                dims[0]
            )));
        }
        let handle = self.alloc_array(rt, dims[0] as usize, JValue::Null);
        if dims.len() > 1 {
            for index in 0..dims[0] as usize {
                let child = self.alloc_multianewarray(rt, &dims[1..])?;
                self.array_set(rt, handle, index, JValue::Ref(child))?;
            }
        }
        Ok(handle)
    }

    /// Executes one method frame on the operand-stack interpreter with a
    /// strict recursion depth guard so runaway Java recursion fails closed
    /// with `StepLimitExceeded` instead of overflowing the OS stack.
    fn execute_method(
        &mut self,
        defining_class: &str,
        method: &MethodCode,
        args_in: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        const MAX_EXEC_DEPTH: u32 = 96;
        const MAX_TOTAL_EXEC_STEPS: u64 = 5_000_000;
        if self.exec_depth == 0 {
            self.total_exec_steps = 0;
        }
        self.total_exec_steps = self.total_exec_steps.saturating_add(1);
        if self.exec_depth >= MAX_EXEC_DEPTH || self.total_exec_steps >= MAX_TOTAL_EXEC_STEPS {
            if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                eprintln!("method limit depth={} total={} at {defining_class}.{}{}", self.exec_depth, self.total_exec_steps, method.name, method.descriptor);
            }
            return Err(ClassLoadError::StepLimitExceeded);
        }
        self.exec_depth += 1;
        let previous = self.active_owner;
        let parent = std::mem::replace(&mut self.parent_owner, previous);
        self.active_owner = self.class_id_of(defining_class);
        let result = self.execute_method_inner(defining_class, method, args_in, rt);
        self.active_owner = previous;
        self.parent_owner = parent;
        self.exec_depth -= 1;
        if matches!(result, Err(ClassLoadError::StepLimitExceeded))
            && std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some()
        {
            eprintln!("unwinding {} {defining_class}.{}{}", self.exec_depth, method.name, method.descriptor);
        }
        if let Err(message) = &result
            && let Ok(filter) = std::env::var("MCHYPER_TRACE_BRIDGE")
            && message.to_string().contains(&filter)
        {
            eprintln!("bridge: {defining_class}.{}{}: {message}", method.name, method.descriptor);
        }
        result
    }

    fn execute_method_inner(
        &mut self,
        defining_class: &str,
        method: &MethodCode,
        args_in: &[JValue],
        rt: &mut McRuntime,
    ) -> Result<Option<JValue>, ClassLoadError> {
        if method.code.is_empty() {
            if defining_class == "java/lang/Object"
                && method.name == "clone"
                && method.descriptor == "()Ljava/lang/Object;"
                && let Some(JValue::Ref(handle)) = args_in.first().copied()
            {
                if rt.heap.class_id_of(handle).is_some_and(is_heap_array_class) {
                    let cloned = self.clone_array_value(rt, handle)?;
                    return Ok(Some(JValue::Ref(cloned)));
                }
                if let Ok(crate::heap::HeapObject::Instance { class_id, fields }) =
                    rt.heap.object(handle)
                {
                    let class_id = *class_id;
                    let fields_copy = fields.clone();
                    let cloned = rt.heap.alloc_instance(class_id, fields_copy.len());
                    for (slot, val) in fields_copy.into_iter().enumerate() {
                        let _ = rt.heap.set_field(cloned, slot, val);
                    }
                    return Ok(Some(JValue::Ref(cloned)));
                }
            }
            if let Some(result) =
                self.call_shim(defining_class, &method.name, &method.descriptor, args_in, rt)
            {
                return result;
            }
            return Err(ClassLoadError::MethodNotFound(format!(
                "{defining_class}.{}{}",
                method.name, method.descriptor
            )));
        }
        // Native-first for BOTH static and instance methods.
        // Preferred zero-aliasing path: `prepare_method` clones an
        // `Arc<CompiledNativeFn>` and drops `&mut self.native_executor`
        // BEFORE native machine code executes, so re-entrant
        // `invoke_method` trampolines never alias `&mut NativeMethodExecutor`
        // under LLVM LTO (`noalias`).
        let raw_bytes = self
            .classes
            .get(defining_class)
            .and_then(|class| class.raw_bytes.clone());
        if let Some(raw_bytes) = raw_bytes {
            let uses_prepared = self
                .native_executor
                .as_ref()
                .is_some_and(|exec| exec.supports_prepared());
            if uses_prepared {
                let prepared = self.native_executor.as_deref_mut().and_then(|exec| {
                    exec.prepare_method(
                        defining_class,
                        &raw_bytes,
                        &method.name,
                        &method.descriptor,
                        true,
                    )
                });
                if let Some(call) = prepared {
                    let loader_ptr: *mut ModClassLoader = self;
                    let runtime_ptr: *mut McRuntime = rt;
                    let mut field_ctx = LiveFieldCtx::new(loader_ptr, runtime_ptr, defining_class);
                    let result = call(
                        args_in,
                        Some(std::ptr::from_mut(&mut field_ctx).cast::<()>()),
                    );
                    let recorded_error = field_ctx.error().cloned();
                    drop(field_ctx);
                    if let Some(err) = recorded_error {
                        return Err(err);
                    }
                    return result;
                }
            } else {
                let mut executor_opt = self.native_executor.take();
                if executor_opt.is_some() {
                    let loader_ptr: *mut ModClassLoader = self;
                    let runtime_ptr: *mut McRuntime = rt;
                    let mut field_ctx = LiveFieldCtx::with_executor_slot(
                        loader_ptr,
                        runtime_ptr,
                        defining_class,
                        std::ptr::from_mut(&mut executor_opt),
                    );
                    let result = executor_opt
                        .as_deref_mut()
                        .expect("checked above")
                        .try_execute_method(
                            defining_class,
                            &raw_bytes,
                            &method.name,
                            &method.descriptor,
                            args_in,
                            Some(std::ptr::from_mut(&mut field_ctx).cast::<()>()),
                        );
                    let recorded_error = field_ctx.error().cloned();
                    drop(field_ctx);
                    if executor_opt.is_some() {
                        self.native_executor = executor_opt;
                    }
                    if let Some(err) = recorded_error {
                        return Err(err);
                    }
                    if let Some(result) = result {
                        return result;
                    }
                }
            }
        }
        let (cp, bootstrap_methods): (Vec<CpEntry>, Vec<BootstrapMethod>) = self
            .classes
            .get(defining_class)
            .map(|class| (class.const_pool.clone(), class.bootstrap_methods.clone()))
            .ok_or_else(|| ClassLoadError::ClassNotFound(defining_class.to_owned()))?;
        let code = method.code.clone();
        let frame_desc = method.descriptor.clone();
        let frame_name = method.name.clone();
        let mut locals = bind_locals(
            &method.descriptor,
            args_in,
            usize::from(method.max_locals),
            method.is_static,
        )?;
        let mut stack: Vec<JValue> = Vec::new();
        let mut pc = 0_usize;
        let mut steps: u64 = 0;
        loop {
            const MAX_TOTAL_EXEC_STEPS: u64 = 5_000_000;
            self.total_exec_steps = self.total_exec_steps.saturating_add(1);
            if steps >= STEP_LIMIT || self.total_exec_steps >= MAX_TOTAL_EXEC_STEPS {
                if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                    let fields_dbg = locals
                        .first()
                        .and_then(|v| v.as_ref())
                        .and_then(|h| rt.heap.object(h).ok())
                        .map(|o| format!("{o:?}"))
                        .unwrap_or_default();
                    eprintln!("STEP_LIMIT in {defining_class}.{frame_name}{frame_desc} pc={pc} steps={steps} total_steps={} locals={locals:?} this={fields_dbg}", self.total_exec_steps);
                }
                return Err(ClassLoadError::StepLimitExceeded);
            }
            steps += 1;
            let opcode_pc = pc;
            let op = read_u8(&code, &mut pc)?;
            match op {
                0x00 => {}
                0x01 => stack.push(JValue::Null),
                0x02 => stack.push(JValue::I32(-1)),
                0x03..=0x08 => stack.push(JValue::I32(i32::from(op - 0x03))),
                0x09 => stack.push(JValue::I64(0)),
                0x0A => stack.push(JValue::I64(1)),
                0x0B..=0x0D => stack.push(JValue::F64(f64::from(op - 0x0B))),
                0x0E..=0x0F => stack.push(JValue::F64(f64::from(op - 0x0E))),
                0x10 => {
                    let value = read_u8(&code, &mut pc)? as i8;
                    stack.push(JValue::I32(i32::from(value)));
                }
                0x11 => {
                    let value = read_i16(&code, &mut pc)?;
                    stack.push(JValue::I32(i32::from(value)));
                }
                0x12 => {
                    let index = read_u8(&code, &mut pc)?;
                    stack.push(self.ldc_value(&cp, usize::from(index), rt)?);
                }
                0x13 => {
                    let index = read_u16(&code, &mut pc)?;
                    stack.push(self.ldc_value(&cp, usize::from(index), rt)?);
                }
                0x14 => {
                    let index = read_u16(&code, &mut pc)?;
                    match cp.get(usize::from(index)) {
                        Some(CpEntry::Long(value)) => stack.push(JValue::I64(*value)),
                        Some(CpEntry::Double(value)) => stack.push(JValue::F64(*value)),
                        slot => {
                            return Err(invalid(format!(
                                "ldc2_w index {index} is not wide: {slot:?}"
                            )));
                        }
                    }
                }
                0x15 | 0x16 | 0x17 | 0x19 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    stack.push(local_get(&locals, index));
                }
                0x18 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    stack.push(local_get(&locals, index));
                }
                0x1A..=0x2D => {
                    let offset = op - 0x1A;
                    let index = usize::from(offset % 4);
                    stack.push(local_get(&locals, index));
                }
                0x2E..=0x35 => {
                    let index = pop_i32(&mut stack)?;
                    let array = pop(&mut stack)?;
                    let handle = match array {
                        JValue::Ref(handle) => handle,
                        _ => return Err(invalid("array load on non-reference")),
                    };
                    if index < 0 {
                        return Err(invalid(format!("array index {index} out of bounds")));
                    }
                    let value = self.array_get(rt, handle, index as usize)?;
                    stack.push(match op {
                        0x2F => match value {
                            JValue::I32(v) => JValue::I64(i64::from(v)),
                            JValue::F64(v) => JValue::I64(v as i64),
                            other => other,
                        },
                        0x30 | 0x31 => match value {
                            JValue::I32(v) => JValue::F64(f64::from(v)),
                            JValue::I64(v) => JValue::F64(v as f64),
                            other => other,
                        },
                        _ => value,
                    });
                }
                0x36 | 0x37 | 0x38 | 0x3A => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    let value = pop(&mut stack)?;
                    local_set(&mut locals, index, value);
                }
                0x39 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    let value = pop(&mut stack)?;
                    local_set(&mut locals, index, value);
                }
                0x3B..=0x4E => {
                    let offset = op - 0x3B;
                    let index = usize::from(offset % 4);
                    let value = pop(&mut stack)?;
                    local_set(&mut locals, index, value);
                }
                0x4F..=0x56 => {
                    let value = pop(&mut stack)?;
                    let index = pop_i32(&mut stack)?;
                    let array = pop(&mut stack)?;
                    let handle = match array {
                        JValue::Ref(handle) => handle,
                        _ => return Err(invalid("array store on non-reference")),
                    };
                    if index < 0 {
                        return Err(invalid(format!("array index {index} out of bounds")));
                    }
                    self.array_set(rt, handle, index as usize, value)?;
                }
                0x57 => {
                    pop(&mut stack)?;
                }
                0x58 => {
                    let top = pop(&mut stack)?;
                    if !matches!(top, JValue::I64(_) | JValue::F64(_)) {
                        pop(&mut stack)?;
                    }
                }
                0x59 => {
                    let value = *stack.last().ok_or(ClassLoadError::StackUnderflow)?;
                    stack.push(value);
                }
                0x5A => {
                    let top = *stack.last().ok_or(ClassLoadError::StackUnderflow)?;
                    let second = *stack
                        .get(stack.len().wrapping_sub(2))
                        .ok_or(ClassLoadError::StackUnderflow)?;
                    stack.pop();
                    stack.pop();
                    stack.push(top);
                    stack.push(second);
                    stack.push(top);
                }
                0x5B => {
                    if stack.len() < 3 {
                        return Err(ClassLoadError::StackUnderflow);
                    }
                    let v3 = pop(&mut stack)?;
                    let v2 = pop(&mut stack)?;
                    let v1 = pop(&mut stack)?;
                    stack.push(v3);
                    stack.push(v1);
                    stack.push(v2);
                    stack.push(v3);
                }
                0x5C => {
                    if stack.is_empty() {
                        return Err(ClassLoadError::StackUnderflow);
                    }
                    let top = *stack.last().ok_or(ClassLoadError::StackUnderflow)?;
                    if matches!(top, JValue::I64(_) | JValue::F64(_)) {
                        stack.push(top);
                    } else {
                        let second = *stack
                            .get(stack.len().wrapping_sub(2))
                            .ok_or(ClassLoadError::StackUnderflow)?;
                        stack.push(second);
                        stack.push(top);
                    }
                }
                0x5D => {
                    let top = pop(&mut stack)?;
                    match top {
                        JValue::I64(_) => {
                            let receiver = pop_dup_narrow(&mut stack)?;
                            stack.extend([top, receiver, top]);
                        }
                        JValue::F64(_) => return Err(invalid("dup2_x1 needs the JVM width of a floating operand")),
                        _ => {
                            let second = pop_dup_narrow(&mut stack)?;
                            let third = pop_dup_narrow(&mut stack)?;
                            stack.extend([second, top, third, second, top]);
                        }
                    }
                }
                0x5F => {
                    if stack.len() < 2 {
                        return Err(ClassLoadError::StackUnderflow);
                    }
                    let top = stack.len() - 1;
                    stack.swap(top, top - 1);
                }
                0x60..=0x73 => {
                    if let Err(error) = self.exec_arith(op, &mut stack, rt) {
                        pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                    }
                }
                0x74 => {
                    let value = pop_i32(&mut stack)?;
                    stack.push(JValue::I32(value.wrapping_neg()));
                }
                0x75 => {
                    let value = pop_i64(&mut stack)?;
                    stack.push(JValue::I64(value.wrapping_neg()));
                }
                0x76 | 0x77 => {
                    self.exec_arith(op, &mut stack, rt)?;
                }
                0x78..=0x83 => {
                    self.exec_bitwise(op, &mut stack)?;
                }
                0x85..=0x93 => {
                    exec_conversion(op, &mut stack)?;
                }
                0x94..=0x98 => {
                    exec_compare(op, &mut stack)?;
                }
                0x84 => {
                    let index = usize::from(read_u8(&code, &mut pc)?);
                    let delta = read_u8(&code, &mut pc)? as i8;
                    let current = local_get(&locals, index).as_i32().unwrap_or(0);
                    local_set(
                        &mut locals,
                        index,
                        JValue::I32(current.wrapping_add(i32::from(delta))),
                    );
                }
                0x99..=0xA4 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    let taken = match op {
                        0x99 => pop_i32(&mut stack)? == 0,
                        0x9A => pop_i32(&mut stack)? != 0,
                        0x9B => pop_i32(&mut stack)? < 0,
                        0x9C => pop_i32(&mut stack)? >= 0,
                        0x9D => pop_i32(&mut stack)? > 0,
                        0x9E => pop_i32(&mut stack)? <= 0,
                        _ => {
                            let rhs = pop_i32(&mut stack)?;
                            let lhs = pop_i32(&mut stack)?;
                            match op {
                                0x9F => lhs == rhs,
                                0xA0 => lhs != rhs,
                                0xA1 => lhs < rhs,
                                0xA2 => lhs >= rhs,
                                0xA3 => lhs > rhs,
                                _ => lhs <= rhs,
                            }
                        }
                    };
                    if taken {
                        pc = branch_target(&code, opcode_pc, offset)?;
                    }
                }
                0xA5 | 0xA6 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    let rhs = pop(&mut stack)?;
                    let lhs = pop(&mut stack)?;
                    let equal = values_equal(lhs, rhs);
                    pc = if (op == 0xA5) == equal {
                        branch_target(&code, opcode_pc, offset)?
                    } else {
                        pc
                    };
                }
                0xA7 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    pc = branch_target(&code, opcode_pc, offset)?;
                }
                0xAA => {
                    let padding = (4 - ((opcode_pc + 1) % 4)) % 4;
                    for _ in 0..padding {
                        read_u8(&code, &mut pc)?;
                    }
                    let default = read_i32_code(&code, &mut pc)?;
                    let low = read_i32_code(&code, &mut pc)?;
                    let high = read_i32_code(&code, &mut pc)?;
                    let key = pop_i32(&mut stack)?;
                    let count = if high >= low {
                        (high as i64 - low as i64 + 1) as usize
                    } else {
                        0
                    };
                    let mut chosen = default;
                    for i in 0..count {
                        let offset = read_i32_code(&code, &mut pc)?;
                        if key >= low && key as i64 - low as i64 == i as i64 {
                            chosen = offset;
                        }
                    }
                    let target = opcode_pc as i32 + chosen;
                    pc = branch_target(&code, opcode_pc, target as usize)?;
                }
                0xAB => {
                    let padding = (4 - ((opcode_pc + 1) % 4)) % 4;
                    for _ in 0..padding {
                        read_u8(&code, &mut pc)?;
                    }
                    let default = read_i32_code(&code, &mut pc)?;
                    let npairs = read_i32_code(&code, &mut pc)?;
                    let key = pop_i32(&mut stack)?;
                    let mut chosen = default;
                    for _ in 0..npairs.max(0) {
                        let match_key = read_i32_code(&code, &mut pc)?;
                        let offset = read_i32_code(&code, &mut pc)?;
                        if match_key == key {
                            chosen = offset;
                        }
                    }
                    let target = opcode_pc as i32 + chosen;
                    pc = branch_target(&code, opcode_pc, target as usize)?;
                }
                0xC6 | 0xC7 => {
                    let offset = read_branch(&code, &mut pc, opcode_pc)?;
                    let value = pop(&mut stack)?;
                    let is_null = matches!(value, JValue::Null)
                        || matches!(value, JValue::Ref(handle) if handle.is_null());
                    if is_null == (op == 0xC6) {
                        pc = branch_target(&code, opcode_pc, offset)?;
                    }
                }
                0xAC => return Ok(Some(JValue::I32(pop_i32(&mut stack)?))),
                0xAD => return Ok(Some(JValue::I64(pop_i64(&mut stack)?))),
                0xAE | 0xAF => return Ok(Some(JValue::F64(pop_f64(&mut stack)?))),
                0xB0 => {
                    let value = pop(&mut stack)?;
                    return Ok(Some(value));
                }
                0xB1 => return Ok(None),
                0xB2 | 0xB3 => {
                    let index = read_u16(&code, &mut pc)?;
                    let (ref_class, field_name, descriptor) = cp_member_ref(&cp, index)?;
                    if self.enum_index.is_some() && descriptor == format!("L{ref_class};") {
                        self.ensure_class_loaded(&ref_class);
                    }
                    let mut owner = self.static_owner(&ref_class, &field_name, &descriptor);
                    if owner.is_none() {
                        if op == 0xB2
                            && let Some(value) = self.resolve_static_field_shim(
                                &ref_class,
                                &field_name,
                                &descriptor,
                                rt,
                            )
                        {
                            stack.push(value);
                            continue;
                        }
                        if op == 0xB3
                            && self
                                .static_field_shims
                                .keys()
                                .any(|(o, n, _)| o == &ref_class && n == &field_name)
                        {
                            let value = pop(&mut stack)?;
                            self.resolved_static_fields.insert(
                                (ref_class, field_name, descriptor),
                                value,
                            );
                            continue;
                        }
                        if op == 0xB2 {
                            // Inherited static field on an external superclass.
                            let mut resolved = None;
                            let mut current = Some(ref_class.clone());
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
                                    if !self.classes.contains_key(&super_name)
                                        && let Some(value) = self.resolve_static_field_shim(
                                            &super_name,
                                            &field_name,
                                            &descriptor,
                                            rt,
                                        )
                                    {
                                        resolved = Some(value);
                                        break;
                                    }
                                    current = Some(super_name);
                                } else {
                                    break;
                                }
                            }
                            if let Some(value) = resolved {
                                stack.push(value);
                                continue;
                            }
                        }
                        // No shim matched: lazily pull the owner and its
                        // superclass chain, then resolve the real field.
                        let _ = self.ensure_class_loaded(&ref_class);
                        owner = self.static_owner(&ref_class, &field_name, &descriptor);
                    }
                    let Some(owner) = owner else {
                        return Err(ClassLoadError::FieldNotFound(format!(
                            "{ref_class}.{field_name}:{descriptor}"
                        )));
                    };
                    if self.platform_loaded.contains(&owner) {
                        if op == 0xB2
                            && let Some(value) = self.resolve_static_field_shim(
                                &owner,
                                &field_name,
                                &descriptor,
                                rt,
                            )
                        {
                            stack.push(value);
                            continue;
                        }
                        if op == 0xB3
                            && self
                                .static_field_shims
                                .keys()
                                .any(|(o, n, _)| o == &owner && n == &field_name)
                        {
                            let value = pop(&mut stack)?;
                            self.resolved_static_fields.insert(
                                (ref_class, field_name.clone(), descriptor),
                                value,
                            );
                            self.statics.insert((owner, field_name), value);
                            continue;
                        }
                    }
                    // Initialize the declaring class once. A second attempt
                    // can repeat writes and mask the original exception.
                    if let Err(error) = self.ensure_for_access(&owner, Some(defining_class), rt) {
                        pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                        continue;
                    }
                    if op == 0xB2 {
                        let value = self
                            .statics
                            .get(&(owner.clone(), field_name.clone()))
                            .copied()
                            .unwrap_or_else(|| default_value(&descriptor));
                        stack.push(value);
                    } else {
                        let value = pop(&mut stack)?;
                        self.statics.insert((owner, field_name), value);
                    }
                }
                0xB4 | 0xB5 => {
                    let index = read_u16(&code, &mut pc)?;
                    let (ref_class, field_name, descriptor) = cp_member_ref(&cp, index)?;
                    let Some(slot) = self.field_slot(&ref_class, &field_name, &descriptor) else {
                        if !self.classes.contains_key(&ref_class)
                            || self.has_external_ancestor(&ref_class)
                        {
                            // Instance field on an external shim class, or
                            // inherited from an external superclass whose
                            // layout is unavailable: consume the receiver
                            // (and store value) with descriptor defaults.
                            let receiver = pop(&mut stack)?;
                            if op == 0xB5 {
                                let _value = pop(&mut stack)?;
                            } else {
                                let value = receiver.as_ref().and_then(|handle| self.shim_instance_field(
                                    handle, &ref_class, &field_name, &descriptor,
                                ));
                                stack.push(value.unwrap_or_else(|| default_value(&descriptor)));
                            }
                            continue;
                        }
                        return Err(ClassLoadError::FieldNotFound(format!(
                            "{ref_class}.{field_name}:{descriptor}"
                        )));
                    };
                    if op == 0xB4 {
                        let handle = pop_ref(&mut stack).map_err(|err| {
                            invalid(format!("getfield {ref_class}.{field_name}: {err}"))
                        })?;
                        if ref_class == "java/lang/String"
                            && let Some(val) =
                                self.string_virtual_field(handle, &field_name, &descriptor, rt)
                        {
                            stack.push(val);
                            continue;
                        }
                        let value = rt
                            .heap
                            .get_field(handle, slot)
                            .map_err(|err| invalid(format!("getfield {ref_class}.{field_name} {err:?}")))?;
                        stack.push(if value == JValue::Null {
                            default_value(&descriptor)
                        } else {
                            value
                        });
                    } else {
                        let value = pop(&mut stack)?;
                        let handle = pop_ref(&mut stack).map_err(|err| {
                            invalid(format!("putfield {ref_class}.{field_name}: {err}"))
                        })?;
                        rt.heap
                            .set_field(handle, slot, value)
                            .map_err(|err| {
                                let concrete = self.concrete_class_of_maybe(JValue::Ref(handle), rt);
                                invalid(format!("putfield {ref_class}.{field_name}:{descriptor} on {concrete:?}: {err:?}"))
                            })?;
                    }
                }
                0xB6..=0xB9 => {
                    let index = read_u16(&code, &mut pc)?;
                    if op == 0xB9 {
                        read_u8(&code, &mut pc)?;
                        read_u8(&code, &mut pc)?;
                    }
                    let (owner, name, descriptor) = cp_member_ref(&cp, index)?;
                    let params = method_param_count(&descriptor)?;
                    let is_static = op == 0xB8;
                    let total = params + usize::from(!is_static);
                    let mut popped: Vec<JValue> = Vec::with_capacity(total);
                    for _ in 0..total {
                        popped.push(pop(&mut stack)?);
                    }
                    popped.reverse();
                    let (receiver, call_args) = if is_static {
                        (None, popped)
                    } else {
                        let recv = popped.first().copied();
                        (recv, popped[1..].to_vec())
                    };
                    let kind = match op {
                        0xB6 => InvokeKind::Virtual,
                        0xB7 => InvokeKind::Special,
                        0xB8 => InvokeKind::Static,
                        _ => InvokeKind::Interface,
                    };
                    let result = match self.dispatch_invoke(
                        kind,
                        &owner,
                        &name,
                        &descriptor,
                        receiver,
                        call_args,
                        Some(defining_class),
                        rt,
                    ) {
                        Ok(value) => value,
                        Err(error) => {
                            pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                            continue;
                        }
                    };
                    if method_return_type(&descriptor)? != 'V' {
                        match result {
                            Some(value) => stack.push(value),
                            None => {
                                return Err(invalid(format!(
                                    "{owner}.{name}{descriptor} returned no value"
                                )));
                            }
                        }
                    }
                }
                0xBA => {
                    let index = read_u16(&code, &mut pc)?;
                    read_u8(&code, &mut pc)?;
                    read_u8(&code, &mut pc)?;
                    let (bootstrap_idx, idy_name, idy_descriptor) = match cp
                        .get(usize::from(index))
                    {
                        Some(CpEntry::InvokeDynamic {
                            bootstrap,
                            index: nat_index,
                        }) => {
                            let (name, descriptor) = cp_name_and_type(&cp, *nat_index)?;
                            (*bootstrap, name, descriptor)
                        }
                        slot => {
                            return Err(invalid(format!(
                                "invokedynamic index {index} is not InvokeDynamic: {slot:?}"
                            )));
                        }
                    };
                    let params = method_param_count(&idy_descriptor)?;
                    let mut idy_args: Vec<JValue> = Vec::with_capacity(params);
                    for _ in 0..params {
                        idy_args.push(pop(&mut stack)?);
                    }
                    idy_args.reverse();
                    let bootstrap = bootstrap_methods.get(usize::from(bootstrap_idx));
                    let is_concat = bootstrap
                        .and_then(|entry| {
                            match cp.get(usize::from(entry.method_handle_index)) {
                                Some(CpEntry::MethodHandle { index, .. }) => {
                                    cp_member_ref(&cp, *index).ok()
                                }
                                _ => None,
                            }
                        })
                        .map(|(owner, name, _)| {
                            owner == "java/lang/invoke/StringConcatFactory"
                                && name == "makeConcatWithConstants"
                        })
                        .unwrap_or(false);
                    let object_methods = bootstrap.and_then(|entry| {
                        let (b_owner, b_name, _) = match cp
                            .get(usize::from(entry.method_handle_index))
                        {
                            Some(CpEntry::MethodHandle { index, .. }) => {
                                cp_member_ref(&cp, *index).ok()?
                            }
                            _ => return None,
                        };
                        if b_owner != "java/lang/runtime/ObjectMethods" || b_name != "bootstrap" {
                            return None;
                        }
                        let mut record_class = String::new();
                        let mut field_names = String::new();
                        for arg in &entry.arguments {
                            match cp.get(usize::from(*arg)) {
                                Some(CpEntry::Class { name_index }) => {
                                    record_class = cp_utf8(&cp, *name_index).ok()?;
                                }
                                Some(CpEntry::String { string_index }) => {
                                    field_names = cp_utf8(&cp, *string_index).ok()?;
                                }
                                _ => {}
                            }
                        }
                        Some((record_class, field_names))
                    });
                    let lambda_target = bootstrap.and_then(|entry| {
                        let arg1 = entry.arguments.get(1).copied()?;
                        let (kind, mh_index) = match cp.get(usize::from(arg1)) {
                            Some(CpEntry::MethodHandle { kind, index }) => (*kind, *index),
                            _ => return None,
                        };
                        let (t_owner, t_name, t_desc) = cp_member_ref(&cp, mh_index).ok()?;
                        let (b_owner, b_name, _) = bootstrap
                            .and_then(|e| {
                                match cp.get(usize::from(e.method_handle_index)) {
                                    Some(CpEntry::MethodHandle { index, .. }) => {
                                        cp_member_ref(&cp, *index).ok()
                                    }
                                    _ => None,
                                }
                            })?;
                        if b_owner == "java/lang/invoke/LambdaMetafactory"
                            && (b_name == "metafactory" || b_name == "altMetafactory")
                        {
                            Some((t_owner, t_name, t_desc, kind))
                        } else {
                            None
                        }
                    });
                    let type_switch = bootstrap.and_then(|entry| {
                        let (b_owner, b_name, _) = match cp
                            .get(usize::from(entry.method_handle_index))
                        {
                            Some(CpEntry::MethodHandle { index, .. }) => {
                                cp_member_ref(&cp, *index).ok()?
                            }
                            _ => return None,
                        };
                        if b_owner == "java/lang/runtime/SwitchBootstraps" && b_name == "typeSwitch" {
                            Some(entry.arguments.clone())
                        } else {
                            None
                        }
                    });
                    if let Some(label_args) = type_switch {
                        let value = idy_args.first().copied().unwrap_or(JValue::Null);
                        let start = idy_args
                            .get(1)
                            .and_then(|v| v.as_i32())
                            .unwrap_or(0)
                            .max(0) as usize;
                        let mut matched: i32 = -1;
                        for (label_index, arg) in label_args.iter().enumerate().skip(start) {
                            let Some(CpEntry::Class { name_index }) = cp.get(usize::from(*arg)) else {
                                continue;
                            };
                            let Ok(target) = cp_utf8(&cp, *name_index) else {
                                continue;
                            };
                            let is_match = value
                                .as_ref()
                                .is_some_and(|handle| self.is_instance_of_name(handle, &target, rt));
                            if is_match {
                                matched = label_index as i32;
                                break;
                            }
                        }
                        stack.push(JValue::I32(matched));
                    } else if let Some((t_owner, t_name, t_desc, kind)) = lambda_target {
                        let interface_name = idy_descriptor
                            .rsplit_once(')')
                            .and_then(|(_, ret)| {
                                ret.strip_prefix('L').and_then(|s| s.strip_suffix(';'))
                            })
                            .unwrap_or("")
                            .to_owned();
                        let sam_descriptor = bootstrap
                            .and_then(|entry| entry.arguments.first().copied())
                            .and_then(|arg_index| match cp.get(usize::from(arg_index)) {
                                Some(CpEntry::MethodType { descriptor_index }) => {
                                    cp_utf8(&cp, *descriptor_index).ok()
                                }
                                _ => None,
                            })
                            .unwrap_or_default();
                        let handle = self.capture_lambda(
                            CapturedLambda {
                                owner: t_owner,
                                name: t_name,
                                descriptor: t_desc,
                                sam_name: idy_name.clone(),
                                sam_descriptor,
                                interface_name,
                                ref_kind: kind,
                                captured: idy_args.clone(),
                            },
                            rt,
                        );
                        stack.push(JValue::Ref(handle));
                    } else if is_concat {
                        let recipe = bootstrap
                            .and_then(|entry| entry.arguments.first().copied())
                            .and_then(|arg_index| match cp.get(usize::from(arg_index)) {
                                Some(CpEntry::String { string_index }) => {
                                    cp_utf8(&cp, *string_index).ok()
                                }
                                _ => None,
                            })
                            .ok_or_else(|| {
                                invalid("StringConcatFactory missing recipe string")
                            })?;
                        let mut out = String::new();
                        let types = descriptor_param_types(&idy_descriptor)?;
                        let mut arg_iter = idy_args.iter().zip(types);
                        for ch in recipe.chars() {
                            if ch == '\u{1}' {
                                if let Some((value, ty)) = arg_iter.next() {
                                    match (ty.as_str(), *value) {
                                        ("Z", JValue::I32(v)) => out.push_str(if v == 0 { "false" } else { "true" }),
                                        ("C", JValue::I32(v)) => out.push_str(&String::from_utf16_lossy(&[v as u16])),
                                        _ => out.push_str(&indy_arg_string(*value, rt)),
                                    }
                                }
                            } else {
                                out.push(ch);
                            }
                        }
                        let handle = rt.heap.alloc_string(out);
                        stack.push(JValue::Ref(handle));
                    } else if let Some((record_class, field_names)) = object_methods {
                        let fields: Vec<String> = field_names
                            .split(';')
                            .filter(|name| !name.is_empty())
                            .map(ToOwned::to_owned)
                            .collect();
                        let receiver = idy_args.first().copied().unwrap_or(JValue::Null);
                        match idy_name.as_str() {
                            "toString" => {
                                let simple = record_class
                                    .rsplit(['/', '$'])
                                    .next()
                                    .unwrap_or(&record_class);
                                let mut parts: Vec<String> = Vec::with_capacity(fields.len());
                                for field in &fields {
                                    let value =
                                        self.record_field_value(receiver, field, rt);
                                    let text = self.record_value_string(value, rt);
                                    parts.push(format!("{field}={text}"));
                                }
                                let out =
                                    format!("{simple}[{}]", parts.join(", "));
                                let handle = rt.heap.alloc_string(out);
                                stack.push(JValue::Ref(handle));
                            }
                            "hashCode" => {
                                let mut hash: i32 = 0;
                                for field in &fields {
                                    let value =
                                        self.record_field_value(receiver, field, rt);
                                    let field_hash = Self::record_value_hash(value, rt);
                                    hash = hash.wrapping_mul(31).wrapping_add(field_hash);
                                }
                                stack.push(JValue::I32(hash));
                            }
                            "equals" => {
                                let other = idy_args.get(1).copied().unwrap_or(JValue::Null);
                                let equal = match (receiver, other) {
                                    (JValue::Ref(a), JValue::Ref(b)) if a == b => true,
                                    (JValue::Ref(_), JValue::Ref(_)) => {
                                        let same_class = match (
                                            self.concrete_class_of_maybe(receiver, rt),
                                            self.concrete_class_of_maybe(other, rt),
                                        ) {
                                            (Some(ca), Some(cb)) => ca == cb,
                                            _ => false,
                                        };
                                        if !same_class {
                                            false
                                        } else {
                                            fields.iter().all(|field| {
                                                let lhs = self.record_field_value(
                                                    receiver, field, rt,
                                                );
                                                let rhs = self.record_field_value(
                                                    other, field, rt,
                                                );
                                                self.record_values_equal(lhs, rhs, rt)
                                            })
                                        }
                                    }
                                    _ => false,
                                };
                                stack.push(JValue::I32(i32::from(equal)));
                            }
                            other => {
                                return Err(invalid(format!(
                                    "ObjectMethods unsupported operation {other}"
                                )));
                            }
                        }
                    } else if let Some(result) = self.call_shim(
                        "<invokedynamic>",
                        &idy_name,
                        &idy_descriptor,
                        &idy_args,
                        rt,
                    ) {
                        if method_return_type(&idy_descriptor)? != 'V' {
                            match result? {
                                Some(value) => stack.push(value),
                                None => {
                                    return Err(invalid(format!(
                                        "invokedynamic {idy_name}{idy_descriptor} returned no value"
                                    )));
                                }
                            }
                        }
                    } else {
                        return Err(invalid(format!(
                            "unsupported invokedynamic {idy_name}{idy_descriptor} at {opcode_pc} in {defining_class}.{frame_name}{frame_desc}"
                        )));
                    }
                }
                0xC0 => {
                    read_u16(&code, &mut pc)?;
                    let value = pop(&mut stack)?;
                    stack.push(value);
                }
                0xC1 => {
                    let index = read_u16(&code, &mut pc)?;
                    let target = cp_class_name(&cp, index)?;
                    let value = pop(&mut stack)?;
                    let result = match value {
                        JValue::Null => 0,
                        JValue::Ref(handle) if handle.is_null() => 0,
                        JValue::Ref(handle) => {
                            i32::from(self.is_instance_of_name(handle, &target, rt))
                        }
                        _ => 0,
                    };
                    stack.push(JValue::I32(result));
                }
                0xC2 | 0xC3 => {
                    pop(&mut stack)?;
                }
                0xBC => {
                    let atype = read_u8(&code, &mut pc)?;
                    let count = pop_i32(&mut stack)?;
                    if count < 0 {
                        return Err(invalid(format!("newarray negative count {count}")));
                    }
                    let (array_class, default) = match atype {
                        4 => (CLASS_ARRAY_BOOL, JValue::I32(0)),
                        5 => (CLASS_ARRAY_CHAR, JValue::I32(0)),
                        6 => (CLASS_ARRAY_FLOAT, JValue::F64(0.0)),
                        7 => (CLASS_ARRAY_DOUBLE, JValue::F64(0.0)),
                        8 => (CLASS_ARRAY_BYTE, JValue::I32(0)),
                        9 => (CLASS_ARRAY_SHORT, JValue::I32(0)),
                        10 => (CLASS_ARRAY_INT, JValue::I32(0)),
                        11 => (CLASS_ARRAY_LONG, JValue::I64(0)),
                        other => {
                            return Err(invalid(format!("newarray bad atype {other}")));
                        }
                    };
                    check_array_size(&[count], defining_class)?;
                    let handle =
                        self.alloc_typed_array(rt, array_class, count as usize, default);
                    stack.push(JValue::Ref(handle));
                }
                0xBD => {
                    read_u16(&code, &mut pc)?;
                    let count = pop_i32(&mut stack)?;
                    if count < 0 {
                        return Err(invalid(format!("anewarray negative count {count}")));
                    }
                    check_array_size(&[count], defining_class)?;
                    let handle = self.alloc_array(rt, count as usize, JValue::Null);
                    stack.push(JValue::Ref(handle));
                }
                0xBE => {
                    let array = pop(&mut stack)?;
                    let handle = match array {
                        JValue::Ref(handle) => handle,
                        JValue::Null => ObjHandle(0),
                        _ => return Err(invalid(format!("arraylength on {array:?} at {opcode_pc} in {defining_class}.{frame_name}{frame_desc}"))),
                    };
                    match self.array_len(rt, handle) {
                        Ok(len) => stack.push(JValue::I32(len as i32)),
                        Err(error) => pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?,
                    }
                }
                0xBB => {
                    let index = read_u16(&code, &mut pc)?;
                    let class_name = cp_class_name(&cp, index)?;
                    let handle = self.new_bytecode_object(&class_name, Some(defining_class), rt)?;
                    stack.push(JValue::Ref(handle));
                }
                0xBF => {
                    let error = match pop(&mut stack)? {
                        JValue::Ref(handle) if !handle.is_null() => self.thrown(handle, rt),
                        JValue::Null | JValue::Ref(_) => self.implicit_exception("java/lang/NullPointerException", rt),
                        _ => return Err(invalid("athrow requires an object")),
                    };
                    pc = self.catch_at(error, method, opcode_pc, &mut stack, rt)?;
                }
                0xC4 => {
                    let wide_op = read_u8(&code, &mut pc)?;
                    match wide_op {
                        0x84 => {
                            let index = usize::from(read_u16(&code, &mut pc)?);
                            let delta = read_i16(&code, &mut pc)?;
                            let current = local_get(&locals, index).as_i32().unwrap_or(0);
                            local_set(
                                &mut locals,
                                index,
                                JValue::I32(current.wrapping_add(i32::from(delta))),
                            );
                        }
                        0x15..=0x19 => {
                            let index = usize::from(read_u16(&code, &mut pc)?);
                            stack.push(local_get(&locals, index));
                        }
                        0x36..=0x3A => {
                            let index = usize::from(read_u16(&code, &mut pc)?);
                            let value = pop(&mut stack)?;
                            local_set(&mut locals, index, value);
                        }
                        other_wide => {
                            return Err(invalid(format!(
                                "wide opcode 0x{other_wide:02x} at {opcode_pc}"
                            )));
                        }
                    }
                }
                0xC5 => {
                    read_u16(&code, &mut pc)?;
                    let dimensions = usize::from(read_u8(&code, &mut pc)?);
                    if dimensions == 0 {
                        return Err(invalid("multianewarray with zero dimensions"));
                    }
                    let mut dims: Vec<i32> = Vec::with_capacity(dimensions);
                    for _ in 0..dimensions {
                        dims.push(pop_i32(&mut stack)?);
                    }
                    dims.reverse();
                    check_array_size(&dims, defining_class)?;
                    let handle = self.alloc_multianewarray(rt, &dims)?;
                    stack.push(JValue::Ref(handle));
                }
                0xC8 => {
                    let offset = read_i32_code(&code, &mut pc)?;
                    let target = opcode_pc as i32 + offset;
                    if target < 0 || target as usize > code.len() {
                        return Err(invalid(format!("goto_w to {target} out of range")));
                    }
                    pc = target as usize;
                }
                other => {
                    return Err(invalid(format!(
                        "opcode 0x{other:02x} at {opcode_pc} in {defining_class}.{frame_name}{frame_desc}"
                    )));
                }
            }
        }
    }

    fn ldc_value(
        &mut self,
        cp: &[CpEntry],
        index: usize,
        rt: &mut McRuntime,
    ) -> Result<JValue, ClassLoadError> {
        match cp.get(index) {
            Some(CpEntry::Integer(value)) => Ok(JValue::I32(*value)),
            Some(CpEntry::Float(value)) => Ok(JValue::F64(f64::from(*value))),
            Some(CpEntry::String { string_index }) => {
                let text = cp_utf8(cp, *string_index)?;
                Ok(JValue::Ref(rt.heap.intern_string(text, None)))
            }
            Some(CpEntry::Class { name_index }) => {
                let class_name = cp_utf8(cp, *name_index)?;
                Ok(self.class_object_for_name(&class_name, rt))
            }
            slot => Err(invalid(format!("ldc index {index} unsupported: {slot:?}"))),
        }
    }

    fn concrete_class_of_maybe(
        &self,
        value: JValue,
        rt: &McRuntime,
    ) -> Option<String> {
        let JValue::Ref(handle) = value else {
            return None;
        };
        let class_id = rt.heap.class_id_of(handle)?;
        self.class_ids
            .iter()
            .find(|(_name, id)| **id == class_id)
            .map(|(name, _id)| name.clone())
    }

    fn record_field_value(
        &self,
        receiver: JValue,
        field_name: &str,
        rt: &McRuntime,
    ) -> JValue {
        let JValue::Ref(handle) = receiver else {
            return JValue::Null;
        };
        if let Some(concrete) = self.concrete_class_of_maybe(receiver, rt) {
            let slot = self.classes.get(&concrete).and_then(|class| {
                class.instance_field_slots.get(field_name).copied().or_else(|| {
                    self.layout_entries(&concrete)
                        .into_iter()
                        .rev()
                        .find(|entry| entry.name == field_name)
                        .map(|entry| entry.slot)
                })
            });
            if let Some(slot) = slot
                && let Ok(value) = rt.heap.get_field(handle, slot)
            {
                return value;
            }
        }
        JValue::Null
    }

    fn record_value_string(&mut self, value: JValue, rt: &mut McRuntime) -> String {
        match value {
            JValue::Null => "null".to_owned(),
            JValue::I32(v) => v.to_string(),
            JValue::I64(v) => v.to_string(),
            JValue::F64(v) => format_float(v),
            JValue::Ref(handle) => {
                if let Ok(text) = rt.heap.java_string(handle) {
                    return text.to_owned();
                }
                if let Ok(Some(JValue::Ref(result))) =
                    self.invoke_virtual(handle, "toString", "()Ljava/lang/String;", &[], rt)
                    && let Ok(text) = rt.heap.java_string(result)
                {
                    return text.to_owned();
                }
                format!("object#{}", handle.0)
            }
        }
    }

    fn record_value_hash(value: JValue, rt: &McRuntime) -> i32 {
        match value {
            JValue::Null => 0,
            JValue::I32(v) => v,
            JValue::I64(v) => (v ^ (v >> 32)) as i32,
            JValue::F64(v) => {
                let bits = v.to_bits();
                (bits ^ (bits >> 32)) as i32
            }
            JValue::Ref(handle) => match rt.heap.java_string(handle) {
                Ok(text) => {
                    let mut hash: i32 = 0;
                    for unit in text.encode_utf16() {
                        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
                    }
                    hash
                }
                Err(_) => handle.0,
            },
        }
    }

    fn record_values_equal(
        &self,
        lhs: JValue,
        rhs: JValue,
        rt: &McRuntime,
    ) -> bool {
        match (lhs, rhs) {
            (JValue::Ref(a), JValue::Ref(b)) => {
                if a == b {
                    return true;
                }
                match (rt.heap.java_string(a), rt.heap.java_string(b)) {
                    (Ok(sa), Ok(sb)) => sa == sb,
                    _ => false,
                }
            }
            _ => values_equal(lhs, rhs),
        }
    }

    fn exec_bitwise(&self, op: u8, stack: &mut Vec<JValue>) -> Result<(), ClassLoadError> {
        // Long forms: 0x79 lshl, 0x7B lshr, 0x7D lushr, 0x7F land,
        // 0x81 lor, 0x83 lxor. Shifts take an i32 shift distance.
        if matches!(op, 0x79 | 0x7B | 0x7D) {
            let shift = pop_i32(stack)? as u32 & 63;
            let lhs = pop_i64(stack)?;
            let value = match op {
                0x79 => lhs.wrapping_shl(shift),
                0x7B => lhs.wrapping_shr(shift),
                _ => (lhs as u64).wrapping_shr(shift) as i64,
            };
            stack.push(JValue::I64(value));
            return Ok(());
        }
        if matches!(op, 0x7F | 0x81 | 0x83) {
            let rhs = pop_i64(stack)?;
            let lhs = pop_i64(stack)?;
            let value = match op {
                0x7F => lhs & rhs,
                0x81 => lhs | rhs,
                _ => lhs ^ rhs,
            };
            stack.push(JValue::I64(value));
            return Ok(());
        }
        if matches!(op, 0x78 | 0x7A | 0x7C) {
            let shift = pop_i32(stack)? as u32 & 31;
            let lhs = pop_i32(stack)?;
            let value = match op {
                0x78 => lhs.wrapping_shl(shift),
                0x7A => lhs.wrapping_shr(shift),
                _ => (lhs as u32).wrapping_shr(shift) as i32,
            };
            stack.push(JValue::I32(value));
            return Ok(());
        }
        let rhs = pop_i32(stack)?;
        let lhs = pop_i32(stack)?;
        let value = match op {
            0x7E => lhs & rhs,
            0x80 => lhs | rhs,
            0x82 => lhs ^ rhs,
            _ => {
                return Err(invalid(format!(
                    "unsupported bitwise opcode 0x{op:02x}"
                )));
            }
        };
        stack.push(JValue::I32(value));
        Ok(())
    }

    fn exec_arith(&mut self, op: u8, stack: &mut Vec<JValue>, rt: &mut McRuntime) -> Result<(), ClassLoadError> {
        if matches!(op, 0x76 | 0x77) {
            let value = pop_f64(stack)?;
            stack.push(JValue::F64(if op == 0x76 { f64::from(-(value as f32)) } else { -value }));
            return Ok(());
        }
        if matches!(
            op,
            0x62 | 0x63 | 0x66 | 0x67 | 0x6A | 0x6B | 0x6E | 0x6F | 0x72 | 0x73
        ) {
            let rhs = pop_f64(stack)?;
            let lhs = pop_f64(stack)?;
            // Float and double share a stack representation, but Java rounds
            // each float operation to binary32 before the next instruction.
            let value = if op & 1 == 0 {
                let (lhs, rhs) = (lhs as f32, rhs as f32);
                f64::from(match op {
                    0x62 => lhs + rhs,
                    0x66 => lhs - rhs,
                    0x6A => lhs * rhs,
                    0x6E => lhs / rhs,
                    _ => lhs % rhs,
                })
            } else {
                match op {
                    0x63 => lhs + rhs,
                    0x67 => lhs - rhs,
                    0x6B => lhs * rhs,
                    0x6F => lhs / rhs,
                    _ => lhs % rhs,
                }
            };
            stack.push(JValue::F64(value));
            return Ok(());
        }
        // Long forms sit beside the int forms (0x61/65/69/6D/71).
        if matches!(op, 0x61 | 0x65 | 0x69 | 0x6D | 0x71) {
            let rhs = pop_i64(stack)?;
            let lhs = pop_i64(stack)?;
            let value = match op {
                0x61 => lhs.wrapping_add(rhs),
                0x65 => lhs.wrapping_sub(rhs),
                0x69 => lhs.wrapping_mul(rhs),
                0x6D | 0x71 if rhs == 0 => {
                    return Err(self.implicit_exception("java/lang/ArithmeticException", rt));
                }
                0x6D => lhs.wrapping_div(rhs),
                _ => lhs.wrapping_rem(rhs),
            };
            stack.push(JValue::I64(value));
            return Ok(());
        }
        let rhs = pop_i32(stack)?;
        let lhs = pop_i32(stack)?;
        let value = match op {
            0x60 => lhs.wrapping_add(rhs),
            0x64 => lhs.wrapping_sub(rhs),
            0x68 => lhs.wrapping_mul(rhs),
            0x6C | 0x70 if rhs == 0 => {
                return Err(self.implicit_exception("java/lang/ArithmeticException", rt));
            }
            0x6C => lhs.wrapping_div(rhs),
            0x70 => lhs.wrapping_rem(rhs),
            _ => {
                return Err(invalid(format!("unsupported arithmetic opcode 0x{op:02x}")));
            }
        };
        stack.push(JValue::I32(value));
        Ok(())
    }
}

fn read_u8(code: &[u8], pc: &mut usize) -> Result<u8, ClassLoadError> {
    let byte = code
        .get(*pc)
        .copied()
        .ok_or_else(|| invalid("truncated bytecode"))?;
    *pc += 1;
    Ok(byte)
}

fn read_u16(code: &[u8], pc: &mut usize) -> Result<u16, ClassLoadError> {
    let hi = read_u8(code, pc)?;
    let lo = read_u8(code, pc)?;
    Ok(u16::from_be_bytes([hi, lo]))
}

fn read_i16(code: &[u8], pc: &mut usize) -> Result<i16, ClassLoadError> {
    Ok(read_u16(code, pc)? as i16)
}

fn read_branch(code: &[u8], pc: &mut usize, opcode_pc: usize) -> Result<usize, ClassLoadError> {
    let offset = i32::from(read_i16(code, pc)?);
    let target = opcode_pc as i32 + offset;
    if target < 0 || target as usize > code.len() {
        return Err(invalid(format!("branch to {target} out of range")));
    }
    Ok(target as usize)
}

fn branch_target(code: &[u8], _opcode_pc: usize, target: usize) -> Result<usize, ClassLoadError> {
    if target > code.len() {
        return Err(invalid(format!("branch to {target} out of range")));
    }
    Ok(target)
}

fn pop_dup_narrow(stack: &mut Vec<JValue>) -> Result<JValue, ClassLoadError> {
    match pop(stack)? {
        JValue::I64(_) => Err(invalid("dup2_x1 requires a category-1 operand below the duplicated values")),
        // Both JVM float and double use F64 in the interpreter.
        JValue::F64(_) => Err(invalid("dup2_x1 needs the JVM width of a floating operand")),
        value => Ok(value),
    }
}

fn pop(stack: &mut Vec<JValue>) -> Result<JValue, ClassLoadError> {
    stack.pop().ok_or(ClassLoadError::StackUnderflow)
}

fn pop_i32(stack: &mut Vec<JValue>) -> Result<i32, ClassLoadError> {
    match pop(stack)? {
        JValue::I32(value) => Ok(value),
        JValue::I64(value) => Ok(value as i32),
        JValue::Null => Ok(0),
        value => Err(invalid(format!("expected i32 operand, got {value:?}"))),
    }
}

fn pop_i64(stack: &mut Vec<JValue>) -> Result<i64, ClassLoadError> {
    match pop(stack)? {
        JValue::I64(value) => Ok(value),
        JValue::I32(value) => Ok(i64::from(value)),
        JValue::Null => Ok(0),
        value => Err(invalid(format!("expected i64 operand, got {value:?}"))),
    }
}

fn pop_f64(stack: &mut Vec<JValue>) -> Result<f64, ClassLoadError> {
    match pop(stack)? {
        JValue::F64(value) => Ok(value),
        JValue::I32(value) => Ok(f64::from(value)),
        JValue::I64(value) => Ok(value as f64),
        JValue::Null => Ok(0.0),
        value => Err(invalid(format!("expected f64 operand, got {value:?}"))),
    }
}

fn pop_ref(stack: &mut Vec<JValue>) -> Result<ObjHandle, ClassLoadError> {
    match pop(stack)? {
        JValue::Ref(handle) => Ok(handle),
        JValue::Null => Err(invalid("null receiver")),
        value => Err(invalid(format!(
            "expected reference operand, got {value:?}"
        ))),
    }
}

fn values_equal(lhs: JValue, rhs: JValue) -> bool {
    match (lhs, rhs) {
        (JValue::Null, JValue::Null) => true,
        (JValue::Ref(a), JValue::Ref(b)) => a == b,
        (JValue::I32(a), JValue::I32(b)) => a == b,
        (JValue::I64(a), JValue::I64(b)) => a == b,
        (JValue::F64(a), JValue::F64(b)) => a == b,
        _ => false,
    }
}

fn local_get(locals: &[JValue], index: usize) -> JValue {
    locals.get(index).copied().unwrap_or(JValue::Null)
}

fn local_set(locals: &mut Vec<JValue>, index: usize, value: JValue) {
    if index >= locals.len() {
        locals.resize(index + 1, JValue::Null);
    }
    locals[index] = value;
}

fn read_i32_code(code: &[u8], pc: &mut usize) -> Result<i32, ClassLoadError> {
    let mut bytes = [0_u8; 4];
    for byte in &mut bytes {
        *byte = read_u8(code, pc)?;
    }
    Ok(i32::from_be_bytes(bytes))
}

/// Conversions `0x85..=0x93` (`i2l` .. `i2s`).
fn exec_conversion(op: u8, stack: &mut Vec<JValue>) -> Result<(), ClassLoadError> {
    let value = match op {
        0x85 => JValue::I64(i64::from(pop_i32(stack)?)),
        0x86 => JValue::F64(f64::from(pop_i32(stack)? as f32)),
        0x87 => JValue::F64(f64::from(pop_i32(stack)?)),
        0x88 => JValue::I32(pop_i64(stack)? as i32),
        0x89 => JValue::F64(pop_i64(stack)? as f32 as f64),
        0x8A => JValue::F64(pop_i64(stack)? as f64),
        0x8B => JValue::I32(pop_f64(stack)? as i32),
        0x8C => JValue::I64(pop_f64(stack)? as i64),
        0x8D => JValue::F64(pop_f64(stack)? as f32 as f64),
        0x8E => JValue::I32(pop_f64(stack)? as i32),
        0x8F => JValue::I64(pop_f64(stack)? as i64),
        0x90 => JValue::F64(pop_f64(stack)? as f32 as f64),
        0x91 => JValue::I32(i32::from(pop_i32(stack)? as i8)),
        0x92 => JValue::I32(i32::from(pop_i32(stack)? as u16)),
        0x93 => JValue::I32(i32::from(pop_i32(stack)? as i16)),
        _ => return Err(invalid(format!("unsupported conversion opcode 0x{op:02x}"))),
    };
    stack.push(value);
    Ok(())
}

/// Comparisons `0x94..=0x98` (`lcmp`, `fcmpl/g`, `dcmpl/g`); NaN
/// compares less for the `l` forms and greater for the `g` forms.
fn exec_compare(op: u8, stack: &mut Vec<JValue>) -> Result<(), ClassLoadError> {
    let value = if op == 0x94 {
        let rhs = pop_i64(stack)?;
        let lhs = pop_i64(stack)?;
        lhs.cmp(&rhs) as i32
    } else {
        let rhs = pop_f64(stack)?;
        let lhs = pop_f64(stack)?;
        let greater_on_nan = matches!(op, 0x96 | 0x98);
        if lhs.is_nan() || rhs.is_nan() {
            if greater_on_nan { 1 } else { -1 }
        } else {
            lhs.partial_cmp(&rhs)
                .map_or(0, |ord| ord as i32)
        }
    };
    stack.push(JValue::I32(value));
    Ok(())
}

fn format_float(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_owned()
        } else {
            "-Infinity".to_owned()
        };
    }
    if value.fract() == 0.0 && value.abs() < 1.0e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

/// Stringifies one `invokedynamic` concat argument.
fn indy_arg_string(value: JValue, rt: &McRuntime) -> String {
    match value {
        JValue::Null => "null".to_owned(),
        JValue::I32(int_value) => int_value.to_string(),
        JValue::I64(long_value) => long_value.to_string(),
        JValue::F64(float_value) => format_float(float_value),
        JValue::Ref(handle) => rt
            .heap
            .java_string(handle)
            .map_or_else(|_| "null".to_owned(), ToOwned::to_owned),
    }
}
