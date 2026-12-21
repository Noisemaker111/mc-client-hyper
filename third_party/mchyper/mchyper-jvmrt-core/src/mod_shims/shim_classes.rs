//! Heap class ids of shim-allocated objects and the Java names and
//! supertypes the interpreter reports for them. Values never change: heaps,
//! receipts and the edit-check class ID lint key on them.

use crate::heap::ClassId;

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

/// Java class name of a shim class id.
pub(crate) fn shim_class_name(class_id: ClassId) -> Option<&'static str> {
    let name = match class_id {
        SHIM_CLASS_OPTIONAL => "java/util/Optional",
        SHIM_CLASS_ITERATOR => "java/util/Iterator",
        SHIM_CLASS_RESOURCE_LOCATION => "net/minecraft/resources/ResourceLocation",
        SHIM_CLASS_BLOCK_POS => "net/minecraft/core/BlockPos",
        SHIM_CLASS_ITEM_STACK => "net/minecraft/world/item/ItemStack",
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
    Some(name)
}

/// Classes and interfaces a shim class id is assignable to.
pub(crate) fn shim_class_supertypes(class_id: ClassId) -> &'static [&'static str] {
    match class_id {
        SHIM_CLASS_OPTIONAL => &["java/util/Optional"],
        SHIM_CLASS_ITERATOR => &["java/util/ListIterator", "java/util/Iterator"],
        SHIM_CLASS_RESOURCE_LOCATION => &["net/minecraft/resources/ResourceLocation"],
        SHIM_CLASS_BLOCK_POS => &["net/minecraft/core/BlockPos"],
        SHIM_CLASS_ITEM_STACK => &["net/minecraft/world/item/ItemStack"],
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
