//! Stateful BlockBehaviour.Properties and Item.Properties setters for
//! packs without game bytecode.

use super::*;
use crate::mod_shims::boxed_numbers::boxed_inner;
use crate::mod_shims::item_stack::register_component_key;
use crate::classloader::{CapturedLambda, SHIM_CLASS_BLOCK_PROPERTIES, SHIM_CLASS_ITEM_PROPERTIES};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) stock_block_predicates: HashMap<&'static str, JValue>,
}

mod stock_settings;

const OWNER: &str = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
const ONE: &str = "(F)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const TWO: &str = "(FF)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const SOUND: &str = "(Lnet/minecraft/world/level/block/SoundType;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const COLOR: &str = "(Lnet/minecraft/world/level/material/MapColor;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const FUNCTION: &str = "(Ljava/util/function/Function;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const LIGHT: &str = "(Ljava/util/function/ToIntFunction;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const PREDICATE: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$StatePredicate;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const SPAWN: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$StateArgumentPredicate;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const INSTRUMENT: &str = "(Lnet/minecraft/world/level/block/state/properties/NoteBlockInstrument;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const COPY_ARG: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const LOOT_TABLES: &str = "net/minecraft/world/level/storage/loot/BuiltInLootTables";
const RESOURCE_KEY: &str = "net/minecraft/resources/ResourceKey";
const RESOURCE_KEY_DESC: &str = "Lnet/minecraft/resources/ResourceKey;";
const RESOURCE_LOCATION: &str = "net/minecraft/resources/ResourceLocation";
// Field order is the bytecode order of ofLegacyCopy in both the named
// 1.21.1 jar and the patched NeoForge 21.1.268 client jar (javap -c -p
// on BlockBehaviour$Properties; the patched copy is identical here and
// additionally does NOT copy its lootTableSupplier field).
const LEGACY_COPY_FIELDS: &[&str] = &[
    "destroyTime",
    "explosionResistance",
    "hasCollision",
    "isRandomlyTicking",
    "lightEmission",
    "mapColor",
    "soundType",
    "friction",
    "speedFactor",
    "dynamicShape",
    "canOcclude",
    "isAir",
    "ignitedByLava",
    "liquid",
    "forceSolidOff",
    "forceSolidOn",
    "pushReaction",
    "requiresCorrectToolForDrops",
    "offsetFunction",
    "spawnTerrainParticles",
    "requiredFeatures",
    "emissiveRendering",
    "instrument",
    "replaceable",
];
// The seven fields ofFullCopy layers on top of ofLegacyCopy, same order.
const FULL_COPY_EXTRA_FIELDS: &[&str] = &[
    "jumpFactor",
    "isRedstoneConductor",
    "isValidSpawn",
    "hasPostProcess",
    "isSuffocating",
    "isViewBlocking",
    "drops",
];
const CALLBACKS: [(&str, &str, &str); 7] = [
    ("emissiveRendering", PREDICATE, "emissiveRendering"),
    ("hasPostProcess", PREDICATE, "hasPostProcess"),
    ("isRedstoneConductor", PREDICATE, "isRedstoneConductor"),
    ("isSuffocating", PREDICATE, "isSuffocating"),
    ("isValidSpawn", SPAWN, "isValidSpawn"),
    ("isViewBlocking", PREDICATE, "isViewBlocking"),
    ("lightLevel", LIGHT, "lightEmission"),
];
const APPLY: &str = "(Ljava/lang/Object;)Ljava/lang/Object;";
const FLAG: &str = "()Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const PUSH: &str = "(Lnet/minecraft/world/level/material/PushReaction;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const CONSTANT: &str = "mchyper/runtime/ConstantFunction";
const CONSTANT_APPLY: &str = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";

// ---- Item$Properties (1.21.1; NeoForge 21.1.268 stacksTo/component are
// byte-identical to stock, plus setNoRepair and the interface-default
// component(Supplier, Object) on IItemPropertiesExtensions) ----
// Vanilla shapes (javap on minecraft-1.21.1-named.jar and the NeoForge
// patched client jar):
//   stacksTo(n)    -> component(MAX_STACK_SIZE, Integer.valueOf(n))
//   durability(n)  -> component(MAX_DAMAGE, n); component(MAX_STACK_SIZE, 1);
//                     component(DAMAGE, 0)
//   food/rarity/attributes -> component(<TYPE>, value)
//   craftRemainder -> craftingRemainingItem = value (plain field)
//   setNoRepair    -> canRepair = false (NeoForge-added field)
//   component(t,v) -> lazily seed a DataComponentMap.Builder from
//                     COMMON_ITEM_COMPONENTS, then Builder.set(t, v);
//                     set(null) removes the entry. No range validation:
//                     the MAX_STACK_SIZE codec range (1..=99) only applies
//                     to serialisation, never to construction.
const ITEM_OWNER: &str = "net/minecraft/world/item/Item$Properties";
const ITEM: &str = "net/minecraft/world/item/Item";
const ITEM_RET: &str = "Lnet/minecraft/world/item/Item$Properties;";
const INT_ITEM: &str = "(I)Lnet/minecraft/world/item/Item$Properties;";
const COMPONENT: &str = "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Lnet/minecraft/world/item/Item$Properties;";
const COMPONENT_SUPPLIER: &str =
    "(Ljava/util/function/Supplier;Ljava/lang/Object;)Lnet/minecraft/world/item/Item$Properties;";
const DATA_COMPONENTS: &str = "net/minecraft/core/component/DataComponents";
const DATA_COMPONENT_BUILDER: &str = "net/minecraft/core/component/DataComponentMap$Builder";
const TYPE_DESC: &str = "Lnet/minecraft/core/component/DataComponentType;";
const BUILDER_SET: &str = "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Lnet/minecraft/core/component/DataComponentMap$Builder;";
const BUILDER_ADD_ALL: &str = "(Lnet/minecraft/core/component/DataComponentMap;)Lnet/minecraft/core/component/DataComponentMap$Builder;";

fn is_item_shim(loader: &ModClassLoader, rt: &McRuntime, receiver: ObjHandle) -> bool {
    // Java new (both execution paths) gives even an unloaded, shim-only
    // class a dynamic ID. Only a loaded class supplies real field slots.
    rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_ITEM_PROPERTIES)
        || (loader.loaded_class(ITEM_OWNER).is_none()
            && loader.class_name_of_handle(receiver, rt).as_deref() == Some(ITEM_OWNER))
}

// Item.Properties.buildAndValidateComponents checks the completed snapshot.
// A setter may temporarily leave incompatible values on the builder.
pub(super) fn item_snapshot(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    properties: Option<&JValue>,
) -> Result<HashMap<String, JValue>, ClassLoadError> {
    let props = properties
        .and_then(|v| v.as_ref())
        .and_then(|h| lock(state).object_props.get(&h.0).cloned())
        .unwrap_or_default();
    if props.contains_key("damage")
        && props
            .get("max_stack_size")
            .and_then(|v| v.as_i32())
            .is_some_and(|n| n > 1)
    {
        let exception = rt.heap.alloc_instance(SHIM_CLASS_ILLEGAL_STATE, 1);
        let message = JValue::Ref(
            rt.heap
                .alloc_string("Item cannot have both durability and be stackable"),
        );
        loader.invoke_constructor(
            exception,
            "java/lang/IllegalStateException",
            "(Ljava/lang/String;)V",
            &[message],
            rt,
        )?;
        return Err(loader.thrown(exception, rt));
    }
    Ok(props)
}

/// Match the field writes of the named Item constructor when the game
/// supplies real Properties and field slots. The lightweight path keeps its
/// existing property snapshot for provider sets without the game classes.
pub(super) fn initialize_item(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    item: ObjHandle,
    properties: Option<&JValue>,
) -> Result<(), ClassLoadError> {
    let snapshot = item_snapshot(loader, state, rt, properties)?;
    if let Some(props) = properties.and_then(|value| value.as_ref()).filter(|h| !h.is_null())
        && !is_item_shim(loader, rt, props)
        && loader.field_slot(ITEM, "components", "Lnet/minecraft/core/component/DataComponentMap;").is_some()
    {
        let map = loader.invoke_virtual(
            props, "buildAndValidateComponents", "()Lnet/minecraft/core/component/DataComponentMap;", &[], rt,
        )?.filter(|value| !is_null_value(*value))
          .ok_or_else(|| "Item.Properties returned no component map".to_owned())?;
        if !loader.set_instance_field_by_name(item, "components", map, rt) {
            return Err("Item component map has no receiver field".to_owned().into());
        }
        for field in ["craftingRemainingItem", "requiredFeatures"] {
            let value = loader.get_instance_field_by_name(props, field, rt)
                .ok_or_else(|| format!("Item.Properties is missing {field}"))?;
            if !loader.set_instance_field_by_name(item, field, value, rt) {
                return Err(format!("Item is missing {field}").into());
            }
        }
    }
    lock(state).object_props.insert(item.0, snapshot);
    Ok(())
}

/// Resolves a `DataComponents` type handle by field name: shim factory
/// first, then the real static after initializing the owning class.
fn item_data_type(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    name: &str,
    installed: bool,
) -> Result<JValue, ClassLoadError> {
    // The original initializer replaces the provisional shim handles with
    // registered types. Resolve them only after the common map is initialized.
    if installed {
        loader.ensure_initialized(DATA_COMPONENTS, rt)?;
    }
    if let Some(value) = loader.resolve_static_field_shim(DATA_COMPONENTS, name, TYPE_DESC, rt) {
        return Ok(value);
    }
    loader.ensure_initialized(DATA_COMPONENTS, rt)?;
    loader
        .get_static(DATA_COMPONENTS, name)
        .filter(|value| !is_null_value(*value))
        .ok_or_else(|| format!("{DATA_COMPONENTS}.{name}").into())
}

/// Mirrors vanilla `component()` on a real (platform-loaded) receiver:
/// seed the builder from COMMON_ITEM_COMPONENTS on first use, then
/// `Builder.set(type, value)` (a null value removes the entry).
fn real_item_component(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    type_value: JValue,
    value: JValue,
) -> Result<(), ClassLoadError> {
    let builder = match loader.get_instance_field_by_name(receiver, "components", rt) {
        Some(JValue::Ref(handle)) if !handle.is_null() => handle,
        _ => {
            let builder = loader.new_instance(DATA_COMPONENT_BUILDER, rt)?;
            loader.invoke_constructor(builder, DATA_COMPONENT_BUILDER, "()V", &[], rt)?;
            loader.ensure_initialized(DATA_COMPONENTS, rt)?;
            let common = loader
                .get_static(DATA_COMPONENTS, "COMMON_ITEM_COMPONENTS")
                .filter(|value| !is_null_value(*value))
                .ok_or_else(|| format!("{DATA_COMPONENTS}.COMMON_ITEM_COMPONENTS"))?;
            loader.invoke_virtual(builder, "addAll", BUILDER_ADD_ALL, &[common], rt)?;
            if !loader.set_instance_field_by_name(receiver, "components", JValue::Ref(builder), rt)
            {
                return Err(format!("missing {ITEM_OWNER}.components on {receiver:?}").into());
            }
            builder
        }
    };
    loader.invoke_virtual(builder, "set", BUILDER_SET, &[type_value, value], rt)?;
    Ok(())
}

/// Shim-side `component()` storage. Generic entries use the same key as
/// `ItemStack.get` (`register_component_key`) so builder state snapshots
/// into items through the existing clone in `Item.<init>`; the three
/// integer components additionally land on the flat keys the existing
/// central readers consume (`max_stack_size`, `max_damage`).
fn shim_item_component(
    state: &Arc<Mutex<ShimState>>,
    rt: &McRuntime,
    receiver: ObjHandle,
    type_value: JValue,
    value: JValue,
) {
    let mut st = lock(state);
    let generic_key = register_component_key(rt, &st, type_value, Some("dc"));
    let flat_key = type_value.as_ref().and_then(|handle| {
        st.data_component_type.data_components
            .get(&handle.0)
            .and_then(|name| match name.as_str() {
                "minecraft:max_stack_size" => Some("max_stack_size"),
                "minecraft:max_damage" => Some("max_damage"),
                "minecraft:damage" => Some("damage"),
                _ => None,
            })
    });
    let remove = |st: &mut ShimState, key: &str| {
        if let Some(props) = st.object_props.get_mut(&receiver.0) {
            props.remove(key);
        }
    };
    if is_null_value(value) {
        remove(&mut st, &generic_key);
        if let Some(flat) = flat_key {
            match flat {
                // Builder.set(null) removes the seeded entry, and
                // ItemStack.getMaxStackSize() is getOrDefault(type, 1).
                "max_stack_size" => {
                    set_object_prop(&mut st, receiver, flat, JValue::I32(1));
                }
                _ => remove(&mut st, flat),
            }
        }
        return;
    }
    set_object_prop(&mut st, receiver, &generic_key, value);
    if let Some(flat) = flat_key {
        let stored = boxed_inner(rt, &st, value).unwrap_or(value);
        set_object_prop(&mut st, receiver, flat, stored);
    }
}

fn item_component_write(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    type_value: JValue,
    value: JValue,
) -> Result<(), ClassLoadError> {
    if is_item_shim(loader, rt, receiver) {
        shim_item_component(state, rt, receiver, type_value, value);
        Ok(())
    } else {
        real_item_component(loader, rt, receiver, type_value, value)
    }
}

/// Resolve the same registered type as component(type, value).
fn named_item_component(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    field_name: &str,
    value: JValue,
) -> Result<(), ClassLoadError> {
    if is_item_shim(loader, rt, receiver) {
        let type_value = item_data_type(loader, rt, field_name, false)?;
        shim_item_component(state, rt, receiver, type_value, value);
        Ok(())
    } else {
        let type_value = item_data_type(loader, rt, field_name, true)?;
        real_item_component(loader, rt, receiver, type_value, value)
    }
}

fn boxed_int(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    value: i32,
) -> Result<JValue, ClassLoadError> {
    let boxed = loader
        .invoke_static(
            "java/lang/Integer",
            "valueOf",
            "(I)Ljava/lang/Integer;",
            &[JValue::I32(value)],
            rt,
        )?
        .ok_or_else(|| "Integer.valueOf returned nothing".to_owned())?;
    Ok(boxed)
}

fn write(
    loader: &ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    field: &str,
    value: JValue,
) -> Result<(), ClassLoadError> {
    // Properties.of() uses a zero-slot handle only when the class is absent.
    // Compiled consumers of a loaded class read the actual instance layout.
    if rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_BLOCK_PROPERTIES) {
        set_object_prop(&mut lock(state), receiver, field, value);
    } else if !loader.set_instance_field_by_name(receiver, field, value, rt) {
        return Err(format!("missing {OWNER}.{field} on {receiver:?}").into());
    }
    Ok(())
}

/// A static ResourceKey field: shim factory first, then the real static
/// after initializing the owning class. Anything else is an explicit
/// missing-provider error, never a fabricated key.
fn static_resource_key(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    owner: &str,
    name: &str,
) -> Result<JValue, ClassLoadError> {
    if let Some(value) = loader
        .resolve_static_field_shim(owner, name, RESOURCE_KEY_DESC, rt)
        .filter(|value| !is_null_value(*value))
    {
        return Ok(value);
    }
    loader.ensure_initialized(owner, rt)?;
    loader
        .get_static(owner, name)
        .filter(|value| !is_null_value(*value))
        .ok_or_else(|| format!("missing {owner}.{name}").into())
}

/// `BuiltInLootTables.EMPTY`, exactly as its `<clinit>` builds it:
/// `ResourceKey.create(Registries.LOOT_TABLE,
/// ResourceLocation.withDefaultNamespace("empty"))` (javap on the named
/// jar; the assignment is a direct create, not the `register(...)` path,
/// so EMPTY is not added to LOCATIONS). Resolution order: a registered
/// shim factory, then that `<clinit>` recipe through the loader, then
/// the real static when the recipe cannot run but the loot-table class
/// is loadable. Executing the real `<clinit>` is not attempted first:
/// in the mapped-jar harness it fails inside initialization
/// (FieldNotFound for EMPTY itself), while the recipe is the same
/// proven construction the `<clinit>` performs.
fn empty_loot_table(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
) -> Result<JValue, ClassLoadError> {
    if let Some(value) = loader
        .resolve_static_field_shim(LOOT_TABLES, "EMPTY", RESOURCE_KEY_DESC, rt)
        .filter(|value| !is_null_value(*value))
    {
        return Ok(value);
    }
    match empty_loot_table_recipe(loader, rt) {
        Ok(value) => Ok(value),
        Err(_) if loader.ensure_class_loaded(LOOT_TABLES) => {
            static_resource_key(loader, rt, LOOT_TABLES, "EMPTY")
        }
        Err(error) => Err(error),
    }
}

fn empty_loot_table_recipe(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
) -> Result<JValue, ClassLoadError> {
    let registry = static_resource_key(
        loader,
        rt,
        "net/minecraft/core/registries/Registries",
        "LOOT_TABLE",
    )?;
    let location = loader
        .invoke_static(
            RESOURCE_LOCATION,
            "withDefaultNamespace",
            "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;",
            &[JValue::Ref(rt.heap.alloc_string("empty"))],
            rt,
        )?
        .filter(|value| !is_null_value(*value))
        .ok_or_else(|| "ResourceLocation.withDefaultNamespace returned nothing".to_owned())?;
    Ok(loader
        .invoke_static(
            RESOURCE_KEY,
            "create",
            &format!("({RESOURCE_KEY_DESC}L{RESOURCE_LOCATION};){RESOURCE_KEY_DESC}"),
            &[registry, location],
            rt,
        )?
        .filter(|value| !is_null_value(*value))
        .ok_or_else(|| "ResourceKey.create returned nothing".to_owned())?)
}

/// Where `ofFullCopy`/`ofLegacyCopy` read the source settings from. The
/// bytecode reads `block.properties`; a shim-mode block may carry that
/// Properties handle under the same field name, or (lead wiring) a
/// snapshot of the Properties values directly on the block handle.
enum CopySource {
    Props(ObjHandle),
    Snapshot(ObjHandle),
}

fn copy_source(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    block: ObjHandle,
) -> Result<CopySource, ClassLoadError> {
    if let Some(value) = loader
        .get_instance_field_by_name(block, "properties", rt)
        .and_then(|value| value.as_ref())
        .filter(|handle| !handle.is_null())
    {
        return Ok(CopySource::Props(value));
    }
    let st = lock(state);
    if let Some(props) = st.object_props.get(&block.0) {
        if let Some(value) = props
            .get("properties")
            .and_then(|value| value.as_ref())
            .filter(|handle| !handle.is_null())
        {
            return Ok(CopySource::Props(value));
        }
        if LEGACY_COPY_FIELDS
            .iter()
            .chain(FULL_COPY_EXTRA_FIELDS)
            .any(|field| props.contains_key(*field))
        {
            return Ok(CopySource::Snapshot(block));
        }
    }
    drop(st);
    if stock_settings::load(loader, state, rt, block)? {
        return Ok(CopySource::Snapshot(block));
    }
    Err(format!(
        "{OWNER} copy source {block:?} has no readable properties \
         (need BlockBehaviour.properties or a stored properties snapshot)"
    )
    .into())
}

fn read_copy_field(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    source: &CopySource,
    field: &str,
) -> Result<Option<JValue>, ClassLoadError> {
    match source {
        CopySource::Props(handle) => {
            if rt.heap.class_id_of(*handle) == Some(SHIM_CLASS_BLOCK_PROPERTIES) {
                return Ok(lock(state)
                    .object_props
                    .get(&handle.0)
                    .and_then(|props| props.get(field))
                    .copied());
            }
            if let Some(value) = loader.get_instance_field_by_name(*handle, field, rt) {
                return Ok(Some(value));
            }
            if let Some(value) = lock(state)
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get(field))
                .copied()
            {
                return Ok(Some(value));
            }
            Err(format!("missing {OWNER}.{field} on source properties {handle:?}").into())
        }
        CopySource::Snapshot(block) => Ok(lock(state)
            .object_props
            .get(&block.0)
            .and_then(|props| props.get(field))
            .copied()),
    }
}

/// Shared body of `ofLegacyCopy` (legacy fields) and `ofFullCopy`
/// (legacy fields plus the seven full-only fields). Java order is
/// preserved: the destination is built by `Properties.of()` first, then
/// the source `properties` is read, so a null source is an NPE after
/// construction and a missing source fails explicitly instead of
/// inventing default block data. The source is never written; each call
/// returns a fresh Properties (shallow-copied field values, as Java).
fn copy_properties(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    args: &[JValue],
    full: bool,
) -> Result<Option<JValue>, ClassLoadError> {
    let dest = loader
        .invoke_static(OWNER, "of", &format!("()L{OWNER};"), &[], rt)?
        .and_then(|value| value.as_ref())
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| format!("{OWNER}.of returned no instance"))?;
    let Some(block) = args
        .first()
        .and_then(|value| value.as_ref())
        .filter(|handle| !handle.is_null())
    else {
        return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
    };
    let source = copy_source(loader, state, rt, block)?;
    let extra: &[&str] = if full { FULL_COPY_EXTRA_FIELDS } else { &[] };
    for field in LEGACY_COPY_FIELDS.iter().chain(extra) {
        if let Some(value) = read_copy_field(loader, state, rt, &source, field)? {
            write(loader, state, rt, dest, field, value)?;
        }
    }
    Ok(Some(JValue::Ref(dest)))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    stock_settings::register(loader, state, count);
    for (method, field, enabled) in [
        ("noOcclusion", "canOcclude", false),
        ("noCollission", "hasCollision", false),
        (
            "requiresCorrectToolForDrops",
            "requiresCorrectToolForDrops",
            true,
        ),
        ("randomTicks", "isRandomlyTicking", true),
        ("forceSolidOn", "forceSolidOn", true),
        ("forceSolidOff", "forceSolidOff", true),
        ("air", "isAir", true),
        ("noTerrainParticles", "spawnTerrainParticles", false),
        ("dynamicShape", "dynamicShape", true),
        ("ignitedByLava", "ignitedByLava", true),
        ("replaceable", "replaceable", true),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            method,
            FLAG,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    field,
                    JValue::I32(i32::from(enabled)),
                )?;
                if method == "noCollission" {
                    write(loader, state, rt, receiver, "canOcclude", JValue::I32(0))?;
                }
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }
    for field in [
        "friction",
        "speedFactor",
        "jumpFactor",
        "destroyTime",
        "explosionResistance",
    ] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            field,
            ONE,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                let mut value = f32_arg(args, 1)?;
                if field == "explosionResistance" && value <= 0.0 {
                    value = 0.0;
                }
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    field,
                    JValue::F64(value.into()),
                )?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "instabreak",
        FLAG,
        |loader, _, rt, args| {
            loader.invoke_virtual(recv_handle(args)?, "strength", ONE, &[JValue::F64(0.0)], rt)
        },
    );
    for (descriptor, resistance_index) in [(ONE, 1), (TWO, 2)] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            "strength",
            descriptor,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                if args.len() != resistance_index + 1 {
                    return Err(
                        format!("wrong argument count for {OWNER}.strength{descriptor}").into(),
                    );
                }
                let time = f32_arg(args, 1)?;
                let resistance = f32_arg(args, resistance_index)?;
                // Math.max(0.0F, resistance) propagates NaN and maps -0 to +0.
                let resistance = if resistance <= 0.0 { 0.0 } else { resistance };
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    "destroyTime",
                    JValue::F64(time.into()),
                )?;
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    "explosionResistance",
                    JValue::F64(resistance.into()),
                )?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }

    // Keep the capture on the callback. A caller can retain and invoke an
    // earlier function after replacing the color on this same builder.
    reg(
        loader,
        state,
        count,
        CONSTANT,
        "apply",
        CONSTANT_APPLY,
        |_, _, args| {
            let [color, _block_state] = args else {
                return Err("constant function requires a capture and an argument".into());
            };
            Ok(Some(*color))
        },
    );
    // Register both overloads so descriptor-tolerant lookup cannot interpret
    // the unrelated DyeColor overload as a constant MapColor.
    for (method, descriptor, field) in [
        ("mapColor", COLOR, "mapColor"),
        ("mapColor", FUNCTION, "mapColor"),
        ("sound", SOUND, "soundType"),
        ("instrument", INSTRUMENT, "instrument"),
        ("pushReaction", PUSH, "pushReaction"),
    ]
    .into_iter()
    .chain(CALLBACKS)
    {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            method,
            descriptor,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                let [_, value @ (JValue::Ref(_) | JValue::Null)] = args else {
                    return Err(format!("{OWNER}.{method} requires one reference").into());
                };
                let stored = if descriptor == COLOR {
                    let lambda = CapturedLambda {
                        owner: CONSTANT.into(),
                        name: "apply".into(),
                        descriptor: CONSTANT_APPLY.into(),
                        sam_name: "apply".into(),
                        sam_descriptor: APPLY.into(),
                        interface_name: "java/util/function/Function".into(),
                        ref_kind: 6, // REF_invokeStatic
                        captured: vec![*value],
                    };
                    JValue::Ref(loader.capture_lambda(lambda, rt))
                } else {
                    *value
                };
                write(loader, state, rt, receiver, field, stored)?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }

    // noLootTable: drops = BuiltInLootTables.EMPTY. The key is resolved
    // before any write, so a missing/broken provider preserves prior drops.
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "noLootTable",
        FLAG,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let empty = empty_loot_table(loader, rt)?;
            write(loader, state, rt, receiver, "drops", empty)?;
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "ofLegacyCopy",
        COPY_ARG,
        |loader, state, rt, args| copy_properties(loader, state, rt, args, false),
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "ofFullCopy",
        COPY_ARG,
        |loader, state, rt, args| copy_properties(loader, state, rt, args, true),
    );

    // ---- Item$Properties construction setters ----
    // Every setter returns the receiver itself (builder identity), and
    // a failed argument check leaves prior state untouched.
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "stacksTo",
        INT_ITEM,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let limit = i32_arg(args, 1)?;
            if is_item_shim(loader, rt, receiver) {
                set_object_prop(
                    &mut lock(state),
                    receiver,
                    "max_stack_size",
                    JValue::I32(limit),
                );
            } else {
                let type_value = item_data_type(loader, rt, "MAX_STACK_SIZE", true)?;
                let boxed = boxed_int(loader, rt, limit)?;
                real_item_component(loader, rt, receiver, type_value, boxed)?;
            }
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "durability",
        INT_ITEM,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let durability = i32_arg(args, 1)?;
            if is_item_shim(loader, rt, receiver) {
                let mut st = lock(state);
                set_object_prop(&mut st, receiver, "max_damage", JValue::I32(durability));
                set_object_prop(&mut st, receiver, "max_stack_size", JValue::I32(1));
                set_object_prop(&mut st, receiver, "damage", JValue::I32(0));
            } else {
                for (field, value) in [
                    ("MAX_DAMAGE", durability),
                    ("MAX_STACK_SIZE", 1),
                    ("DAMAGE", 0),
                ] {
                    let type_value = item_data_type(loader, rt, field, true)?;
                    let boxed = boxed_int(loader, rt, value)?;
                    real_item_component(loader, rt, receiver, type_value, boxed)?;
                }
            }
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "component",
        COMPONENT,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, type_value, value] = args else {
                return Err(format!("{ITEM_OWNER}.component requires a type and a value").into());
            };
            item_component_write(loader, state, rt, receiver, *type_value, *value)?;
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    // NeoForge's IItemPropertiesExtensions default: component(type.get(), value).
    // A throwing supplier propagates its own exception unchanged.
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "component",
        COMPONENT_SUPPLIER,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, supplier, value] = args else {
                return Err(
                    format!("{ITEM_OWNER}.component requires a supplier and a value").into(),
                );
            };
            let Some(supplier) = supplier.as_ref().filter(|h| !h.is_null()) else {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            };
            let type_value = loader
                .invoke_virtual(supplier, "get", "()Ljava/lang/Object;", &[], rt)?
                .unwrap_or(JValue::Null);
            item_component_write(loader, state, rt, receiver, type_value, *value)?;
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    for (method, descriptor, field) in [
        (
            "food",
            "(Lnet/minecraft/world/food/FoodProperties;)Lnet/minecraft/world/item/Item$Properties;",
            "FOOD",
        ),
        (
            "rarity",
            "(Lnet/minecraft/world/item/Rarity;)Lnet/minecraft/world/item/Item$Properties;",
            "RARITY",
        ),
        (
            "attributes",
            "(Lnet/minecraft/world/item/component/ItemAttributeModifiers;)Lnet/minecraft/world/item/Item$Properties;",
            "ATTRIBUTE_MODIFIERS",
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            ITEM_OWNER,
            method,
            descriptor,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                let [_, value] = args else {
                    return Err(format!("{ITEM_OWNER}.{method} requires one argument").into());
                };
                named_item_component(loader, state, rt, receiver, field, *value)?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "craftRemainder",
        "(Lnet/minecraft/world/item/Item;)Lnet/minecraft/world/item/Item$Properties;",
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, value] = args else {
                return Err(format!("{ITEM_OWNER}.craftRemainder requires one argument").into());
            };
            if is_item_shim(loader, rt, receiver) {
                set_object_prop(
                    &mut lock(state),
                    receiver,
                    "crafting_remaining_item",
                    *value,
                );
            } else if !loader.set_instance_field_by_name(
                receiver,
                "craftingRemainingItem",
                *value,
                rt,
            ) {
                return Err(
                    format!("missing {ITEM_OWNER}.craftingRemainingItem on {receiver:?}").into(),
                );
            }
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    // NeoForge-added field setter (canRepair starts true in <init>).
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "setNoRepair",
        &format!("(){ITEM_RET}"),
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            if is_item_shim(loader, rt, receiver) {
                set_object_prop(&mut lock(state), receiver, "can_repair", JValue::I32(0));
            } else if !loader.set_instance_field_by_name(receiver, "canRepair", JValue::I32(0), rt)
            {
                return Err(format!("missing {ITEM_OWNER}.canRepair on {receiver:?}").into());
            }
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        ITEM_OWNER,
        "jukeboxPlayable",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/world/item/Item$Properties;",
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, key] = args else {
                return Err(format!("{ITEM_OWNER}.jukeboxPlayable requires one argument").into());
            };
            // Vanilla: component(JUKEBOX_PLAYABLE,
            //   new JukeboxPlayable(new EitherHolder(key), true)).
            // Construction goes through the loader, so a platform without
            // those classes fails explicitly instead of storing a stub.
            let either = loader.new_instance("net/minecraft/world/item/EitherHolder", rt)?;
            loader.invoke_constructor(
                either,
                "net/minecraft/world/item/EitherHolder",
                "(Lnet/minecraft/resources/ResourceKey;)V",
                &[*key],
                rt,
            )?;
            let playable = loader.new_instance("net/minecraft/world/item/JukeboxPlayable", rt)?;
            loader.invoke_constructor(
                playable,
                "net/minecraft/world/item/JukeboxPlayable",
                "(Lnet/minecraft/world/item/EitherHolder;Z)V",
                &[JValue::Ref(either), JValue::I32(1)],
                rt,
            )?;
            named_item_component(
                loader,
                state,
                rt,
                receiver,
                "JUKEBOX_PLAYABLE",
                JValue::Ref(playable),
            )?;
            Ok(Some(JValue::Ref(receiver)))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(loader: &mut ModClassLoader, rt: &mut McRuntime) -> ObjHandle {
        loader
            .invoke_static(OWNER, "of", &format!("()L{OWNER};"), &[], rt)
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap()
    }

    #[test]
    fn stock_block_copies_preserve_values_and_callback_identity() {
        let mut loader = ModClassLoader::new();
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        for (field, time, light, color) in [
            ("ENCHANTING_TABLE", 5.0, 7, "COLOR_RED"),
            ("OBSIDIAN", 50.0, 0, "COLOR_BLACK"),
        ] {
            let block = loader
                .resolve_static_field_shim(
                    "net/minecraft/world/level/block/Blocks",
                    field,
                    "Lnet/minecraft/world/level/block/Block;",
                    &mut rt,
                )
                .unwrap();
            let one = copy_properties(&mut loader, &state, &mut rt, &[block], true)
                .unwrap()
                .and_then(JValue::as_ref)
                .unwrap();
            let two = copy_properties(&mut loader, &state, &mut rt, &[block], true)
                .unwrap()
                .and_then(JValue::as_ref)
                .unwrap();
            assert_ne!(one, two);
            let fields = lock(&state).object_props[&one.0].clone();
            assert_eq!(fields, lock(&state).object_props[&two.0]);
            assert_eq!(
                fields.len(),
                LEGACY_COPY_FIELDS.len() + FULL_COPY_EXTRA_FIELDS.len()
            );
            assert_eq!(fields["destroyTime"], JValue::F64(time));
            assert_eq!(fields["explosionResistance"], JValue::F64(1200.0));
            assert_eq!(fields["isViewBlocking"], fields["isSuffocating"]);
            assert_eq!(
                loader.invoke_virtual(
                    fields["lightEmission"].as_ref().unwrap(),
                    "applyAsInt",
                    "(Ljava/lang/Object;)I",
                    &[JValue::Null],
                    &mut rt
                ),
                Ok(Some(JValue::I32(light)))
            );
            let color = loader
                .resolve_static_field_shim(
                    "net/minecraft/world/level/material/MapColor",
                    color,
                    "Lnet/minecraft/world/level/material/MapColor;",
                    &mut rt,
                )
                .unwrap();
            assert_eq!(
                loader.invoke_virtual(
                    fields["mapColor"].as_ref().unwrap(),
                    "apply",
                    APPLY,
                    &[JValue::Null],
                    &mut rt
                ),
                Ok(Some(color))
            );
            write(
                &loader,
                &state,
                &mut rt,
                one,
                "destroyTime",
                JValue::F64(1.0),
            )
            .unwrap();
            assert_eq!(
                lock(&state).object_props[&two.0]["destroyTime"],
                JValue::F64(time)
            );
        }
    }

    #[test]
    #[ignore = "requires MCHYPER_MAPPED_SERVER_JAR with Minecraft 1.21.1 mapped classes"]
    fn mapped_properties_expose_mutations_to_compiled_field_reads() {
        use crate::platform_loader::PlatformClassIndex;

        let jar = std::env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![jar.into()])));
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let wood = loader
            .resolve_static_field_shim(
                "net/minecraft/world/level/block/SoundType",
                "WOOD",
                "Lnet/minecraft/world/level/block/SoundType;",
                &mut rt,
            )
            .unwrap();
        assert!(wood.as_ref().is_some());
        let strength = [JValue::F64(-2.0), JValue::F64(5.0)];
        assert_eq!(
            loader.invoke_virtual(p, "strength", TWO, &strength, &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(
            loader.invoke_virtual(p, "sound", SOUND, &[wood], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        for (field, value) in [
            ("destroyTime", strength[0]),
            ("explosionResistance", strength[1]),
            ("soundType", wood),
        ] {
            assert_eq!(
                loader.get_instance_field_by_name(p, field, &rt),
                Some(value),
                "{field}"
            );
        }
    }

    #[test]
    #[ignore = "requires MCHYPER_MAPPED_SERVER_JAR and MCHYPER_CONSTRUCTOR_RUN"]
    fn callback_setters_match_original_field_writes() {
        use crate::platform_loader::PlatformClassIndex;
        let jar = std::env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap();
        let index = PlatformClassIndex::from_jars(vec![jar.into()]);
        let run = std::path::PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let libraries = std::fs::read_to_string(run.join("libraries.tsv")).unwrap();
        let platform = Arc::new(PlatformClassIndex::from_jars(
            libraries
                .lines()
                .map(|row| std::path::PathBuf::from(row.split_once('\t').unwrap().1))
                .collect::<Vec<_>>(),
        ));
        for original in [true, false] {
            let mut loader = ModClassLoader::new();
            let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
            let mut rt = McRuntime::new();
            loader.set_platform_index(platform.clone());
            let p = if original {
                // Explicit definitions execute the original methods. Allocate
                // only the receiver so construction cannot mask a setter error.
                loader
                    .define_class_bytes(&index.load_class_bytes(OWNER).unwrap())
                    .unwrap();
                loader.new_instance(OWNER, &mut rt).unwrap()
            } else {
                properties(&mut loader, &mut rt)
            };
            let read = |loader: &ModClassLoader, rt: &McRuntime, field: &str| {
                if original {
                    loader.get_instance_field_by_name(p, field, rt).unwrap()
                } else {
                    probe.object_prop(p, field)
                }
            };
            let mut stored = Vec::new();
            for (method, desc, field) in CALLBACKS {
                let callback = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
                assert_eq!(
                    loader.invoke_virtual(p, method, desc, &[callback], &mut rt),
                    Ok(Some(JValue::Ref(p)))
                );
                stored.push((field, callback));
            }
            loader
                .invoke_virtual(p, "strength", ONE, &[JValue::F64(7.0)], &mut rt)
                .unwrap();
            assert_eq!(read(&loader, &rt, "explosionResistance"), JValue::F64(7.0));
            assert_eq!(
                loader.invoke_virtual(p, "instabreak", FLAG, &[], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            for (field, value) in stored {
                assert_eq!(
                    read(&loader, &rt, field),
                    value,
                    "{field} original={original}"
                );
            }
            for field in ["explosionResistance", "destroyTime"] {
                assert_eq!(read(&loader, &rt, field), JValue::F64(0.0));
            }
        }
    }

    #[test]
    #[ignore = "requires the mapped 1.21.1 game and pinned constructor libraries"]
    fn registered_item_keeps_the_real_component_map() {
        use crate::platform_loader::PlatformClassIndex;
        let game = std::path::PathBuf::from(std::env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap());
        let run = std::path::PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let libraries = std::fs::read_to_string(run.join("libraries.tsv")).unwrap();
        let paths = std::iter::once(game).chain(libraries.lines().map(|row| {
            std::path::PathBuf::from(row.split_once('\t').unwrap().1)
        })).collect::<Vec<_>>();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(paths)));
        let mut rt = McRuntime::new();
        let props = loader.new_instance(ITEM_OWNER, &mut rt).unwrap();
        loader.invoke_constructor(props, ITEM_OWNER, "()V", &[], &mut rt).unwrap();
        loader.invoke_virtual(props, "stacksTo", INT_ITEM, &[JValue::I32(1)], &mut rt).unwrap();
        let epic = loader.resolve_static_field_shim(
            "net/minecraft/world/item/Rarity", "EPIC", "Lnet/minecraft/world/item/Rarity;", &mut rt,
        ).unwrap();
        loader.invoke_virtual(props, "rarity", "(Lnet/minecraft/world/item/Rarity;)Lnet/minecraft/world/item/Item$Properties;",
            &[epic], &mut rt).unwrap();
        let construct = |loader: &mut ModClassLoader, rt: &mut McRuntime, item, props| {
            loader.invoke_constructor(item, ITEM, "(Lnet/minecraft/world/item/Item$Properties;)V", &[JValue::Ref(props)], rt)
        };
        let first = loader.new_instance(ITEM, &mut rt).unwrap();
        construct(&mut loader, &mut rt, first, props).unwrap();
        loader.invoke_virtual(props, "stacksTo", INT_ITEM, &[JValue::I32(7)], &mut rt).unwrap();
        let second = loader.new_instance(ITEM, &mut rt).unwrap();
        construct(&mut loader, &mut rt, second, props).unwrap();
        for (item, size) in [(first, 1), (second, 7)] {
            assert_eq!(loader.invoke_virtual(item, "getDefaultMaxStackSize", "()I", &[], &mut rt),
                Ok(Some(JValue::I32(size))));
            let components = loader.invoke_virtual(item, "components", "()Lnet/minecraft/core/component/DataComponentMap;", &[], &mut rt)
                .unwrap().and_then(JValue::as_ref).unwrap();
            let rarity_type = item_data_type(&mut loader, &mut rt, "RARITY", true).unwrap();
            assert_eq!(loader.invoke_virtual(components, "get", "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;",
                &[rarity_type], &mut rt), Ok(Some(epic)));
        }
    }

    #[test]
    fn chained_flags_and_scalar_setters_update_the_same_receiver() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        for (method, field, value) in [
            ("noOcclusion", "canOcclude", 0),
            ("noCollission", "hasCollision", 0),
            ("randomTicks", "isRandomlyTicking", 1),
            ("forceSolidOn", "forceSolidOn", 1),
            (
                "requiresCorrectToolForDrops",
                "requiresCorrectToolForDrops",
                1,
            ),
            ("dynamicShape", "dynamicShape", 1),
            ("ignitedByLava", "ignitedByLava", 1),
            ("forceSolidOff", "forceSolidOff", 1),
            ("noTerrainParticles", "spawnTerrainParticles", 0),
            ("air", "isAir", 1),
            ("replaceable", "replaceable", 1),
        ] {
            assert_eq!(
                loader
                    .invoke_virtual(p, method, FLAG, &[], &mut rt)
                    .unwrap(),
                Some(JValue::Ref(p))
            );
            assert_eq!(probe.object_prop(p, field), JValue::I32(value));
            assert_eq!(probe.object_prop(other, field), JValue::Null);
        }
        let reaction = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        loader
            .invoke_virtual(p, "pushReaction", PUSH, &[reaction], &mut rt)
            .unwrap();
        assert_eq!(probe.object_prop(p, "pushReaction"), reaction);
        for field in [
            "friction",
            "speedFactor",
            "jumpFactor",
            "destroyTime",
            "explosionResistance",
        ] {
            loader
                .invoke_virtual(p, field, ONE, &[JValue::F64(-2.5)], &mut rt)
                .unwrap();
            let expected = if field == "explosionResistance" {
                0.0
            } else {
                -2.5
            };
            assert_eq!(probe.object_prop(p, field), JValue::F64(expected));
        }
    }

    #[test]
    fn strength_clamps_only_resistance_and_keeps_prior_writes_on_bad_input() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        for (time, second, expected) in [
            (3.5, Some(7.25), 7.25_f64),
            (-2.0, Some(5.0), 5.0),
            (2.0, Some(-5.0), 0.0),
            (4.75, None, 4.75),
            (-3.0, None, 0.0),
            (-0.0, None, 0.0),
            (2.0, Some(f64::NAN), f64::NAN),
        ] {
            let mut args = vec![JValue::F64(time)];
            args.extend(second.map(JValue::F64));
            let desc = if second.is_some() { TWO } else { ONE };
            assert_eq!(
                loader.invoke_virtual(p, "strength", desc, &args, &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            let JValue::F64(destroy) = probe.object_prop(p, "destroyTime") else {
                panic!()
            };
            let JValue::F64(resistance) = probe.object_prop(p, "explosionResistance") else {
                panic!()
            };
            assert_eq!(destroy.to_bits(), time.to_bits());
            if expected.is_nan() {
                assert!(resistance.is_nan());
            } else {
                assert_eq!(resistance.to_bits(), expected.to_bits());
            }
        }
        assert!(
            loader
                .invoke_virtual(
                    p,
                    "strength",
                    TWO,
                    &[JValue::F64(77.0), JValue::Null],
                    &mut rt
                )
                .is_err()
        );
        assert_eq!(probe.object_prop(p, "destroyTime"), JValue::F64(2.0));
        assert_eq!(probe.object_prop(other, "destroyTime"), JValue::Null);
    }

    #[test]
    fn map_color_captures_survive_replacement_and_sound_preserves_identity() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        let red = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let blue = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let wood = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let mut captures = Vec::new();
        for color in [red, blue, JValue::Null] {
            assert_eq!(
                loader.invoke_virtual(p, "mapColor", COLOR, &[color], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            captures.push((probe.object_prop(p, "mapColor"), color));
        }
        for &(function, color) in &captures {
            assert_eq!(
                invoke_function(&mut loader, &mut rt, function, JValue::Null).unwrap(),
                color
            );
        }
        let first = captures[0].0;
        assert_eq!(
            loader.invoke_virtual(p, "mapColor", FUNCTION, &[first], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        let dye = format!("(Lnet/minecraft/world/item/DyeColor;)L{OWNER};");
        assert!(
            loader
                .invoke_virtual(p, "mapColor", &dye, &[JValue::Null], &mut rt)
                .is_err()
        );
        for sound in [wood, JValue::Null] {
            assert_eq!(
                loader.invoke_virtual(p, "sound", SOUND, &[sound], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            assert_eq!(probe.object_prop(p, "soundType"), sound);
        }
        assert_eq!(probe.object_prop(p, "mapColor"), first);
        assert_eq!(probe.object_prop(other, "mapColor"), JValue::Null);
    }

    fn expected_empty_loot_table(loader: &mut ModClassLoader, rt: &mut McRuntime) -> JValue {
        let registry = loader
            .resolve_static_field_shim(
                "net/minecraft/core/registries/Registries",
                "LOOT_TABLE",
                RESOURCE_KEY_DESC,
                rt,
            )
            .expect("LOOT_TABLE factory");
        let location = loader
            .invoke_static(
                RESOURCE_LOCATION,
                "withDefaultNamespace",
                "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;",
                &[JValue::Ref(rt.heap.alloc_string("empty"))],
                rt,
            )
            .unwrap()
            .unwrap();
        loader
            .invoke_static(
                RESOURCE_KEY,
                "create",
                &format!("({RESOURCE_KEY_DESC}L{RESOURCE_LOCATION};){RESOURCE_KEY_DESC}"),
                &[registry, location],
                rt,
            )
            .unwrap()
            .unwrap()
    }

    #[test]
    fn instrument_and_no_loot_table_chain_on_the_same_receiver() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        let cow_bell = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        assert_eq!(
            loader.invoke_virtual(p, "instrument", INSTRUMENT, &[cow_bell], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "instrument"), cow_bell);
        assert_eq!(probe.object_prop(other, "instrument"), JValue::Null);
        // Java stores the argument verbatim, including null.
        assert_eq!(
            loader.invoke_virtual(p, "instrument", INSTRUMENT, &[JValue::Null], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "instrument"), JValue::Null);
        loader
            .invoke_virtual(p, "instrument", INSTRUMENT, &[cow_bell], &mut rt)
            .unwrap();
        // A bad argument type errors and preserves the prior write.
        assert!(
            loader
                .invoke_virtual(p, "instrument", INSTRUMENT, &[JValue::I32(3)], &mut rt)
                .is_err()
        );
        assert_eq!(probe.object_prop(p, "instrument"), cow_bell);
        let expected = expected_empty_loot_table(&mut loader, &mut rt);
        assert_eq!(
            loader.invoke_virtual(p, "noLootTable", FLAG, &[], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "drops"), expected);
        assert_eq!(probe.object_prop(other, "drops"), JValue::Null);
        assert_eq!(
            loader.invoke_virtual(p, "noLootTable", FLAG, &[], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "drops"), expected);
    }

    #[test]
    fn no_loot_table_missing_provider_preserves_prior_drops() {
        // Only this module's handlers exist here: no EMPTY factory, no
        // loot-table class, and no Registries/ResourceLocation/ResourceKey
        // providers, so resolution must fail before touching `drops`.
        let mut loader = ModClassLoader::new();
        let state = Arc::new(Mutex::new(ShimState::default()));
        let mut count = 0;
        register(&mut loader, &state, &mut count);
        let mut rt = McRuntime::new();
        let p = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_PROPERTIES, 0);
        let prior = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        set_object_prop(&mut lock(&state), p, "drops", prior);
        assert!(
            loader
                .invoke_virtual(p, "noLootTable", FLAG, &[], &mut rt)
                .is_err()
        );
        assert_eq!(
            lock(&state)
                .object_props
                .get(&p.0)
                .and_then(|props| props.get("drops"))
                .copied(),
            Some(prior)
        );
    }

    #[test]
    fn of_full_copy_and_legacy_copy_preserve_state_and_isolate_the_source() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let src = properties(&mut loader, &mut rt);
        let sound = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let cow_bell = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let conductor = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        loader
            .invoke_virtual(
                src,
                "strength",
                TWO,
                &[JValue::F64(9.0), JValue::F64(8.0)],
                &mut rt,
            )
            .unwrap();
        loader
            .invoke_virtual(src, "sound", SOUND, &[sound], &mut rt)
            .unwrap();
        loader
            .invoke_virtual(src, "instrument", INSTRUMENT, &[cow_bell], &mut rt)
            .unwrap();
        loader
            .invoke_virtual(src, "noOcclusion", FLAG, &[], &mut rt)
            .unwrap();
        loader
            .invoke_virtual(src, "jumpFactor", ONE, &[JValue::F64(-1.5)], &mut rt)
            .unwrap();
        loader
            .invoke_virtual(src, "isRedstoneConductor", PREDICATE, &[conductor], &mut rt)
            .unwrap();
        loader
            .invoke_virtual(src, "noLootTable", FLAG, &[], &mut rt)
            .unwrap();
        // Patched NeoForge adds lootTableSupplier, but neither copy copies
        // it (javap on the patched jar): the copy must not inherit it.
        let supplier = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        probe.set_object_prop(src, "lootTableSupplier", supplier);
        let block = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let init = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V";
        loader
            .invoke_static(
                "net/minecraft/world/level/block/Block",
                "<init>",
                init,
                &[JValue::Ref(block), JValue::Ref(src)],
                &mut rt,
            )
            .unwrap();
        for bad in [JValue::Null, sound] {
            assert!(
                loader
                    .invoke_static(
                        "net/minecraft/world/level/block/Block",
                        "<init>",
                        init,
                        &[JValue::Ref(block), bad],
                        &mut rt
                    )
                    .is_err()
            );
        }
        let copy_of = |loader: &mut ModClassLoader, rt: &mut McRuntime, method: &str| {
            loader
                .invoke_static(OWNER, method, COPY_ARG, &[JValue::Ref(block)], rt)
                .unwrap()
                .and_then(JValue::as_ref)
                .unwrap()
        };
        let full = copy_of(&mut loader, &mut rt, "ofFullCopy");
        let legacy = copy_of(&mut loader, &mut rt, "ofLegacyCopy");
        for dest in [full, legacy] {
            assert_ne!(dest, src);
            assert_eq!(probe.object_prop(dest, "destroyTime"), JValue::F64(9.0));
            assert_eq!(
                probe.object_prop(dest, "explosionResistance"),
                JValue::F64(8.0)
            );
            assert_eq!(probe.object_prop(dest, "soundType"), sound);
            assert_eq!(probe.object_prop(dest, "instrument"), cow_bell);
            assert_eq!(probe.object_prop(dest, "canOcclude"), JValue::I32(0));
            assert_eq!(probe.object_prop(dest, "lootTableSupplier"), JValue::Null);
        }
        assert_ne!(full, legacy);
        // Full-only fields: present in ofFullCopy, absent in ofLegacyCopy.
        assert_eq!(probe.object_prop(full, "jumpFactor"), JValue::F64(-1.5));
        assert_eq!(probe.object_prop(full, "isRedstoneConductor"), conductor);
        assert_eq!(
            probe.object_prop(full, "drops"),
            probe.object_prop(src, "drops")
        );
        assert_eq!(probe.object_prop(legacy, "jumpFactor"), JValue::Null);
        assert_eq!(
            probe.object_prop(legacy, "isRedstoneConductor"),
            JValue::Null
        );
        assert_eq!(probe.object_prop(legacy, "drops"), JValue::Null);
        // Mutating a copy leaves the source and the other copy alone, and
        // mutating the source leaves existing copies alone.
        loader
            .invoke_virtual(
                full,
                "strength",
                TWO,
                &[JValue::F64(1.0), JValue::F64(1.0)],
                &mut rt,
            )
            .unwrap();
        let basedrum = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        loader
            .invoke_virtual(src, "instrument", INSTRUMENT, &[basedrum], &mut rt)
            .unwrap();
        assert_eq!(probe.object_prop(src, "destroyTime"), JValue::F64(9.0));
        assert_eq!(probe.object_prop(legacy, "destroyTime"), JValue::F64(9.0));
        assert_eq!(probe.object_prop(full, "instrument"), cow_bell);
        assert_eq!(probe.object_prop(legacy, "instrument"), cow_bell);
        assert_eq!(probe.object_prop(src, "lootTableSupplier"), supplier);
        // A snapshot-carrier block (lead wiring stores values directly)
        // copies exactly the keys it carries.
        let snap_block = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        probe.set_object_prop(snap_block, "destroyTime", JValue::F64(4.0));
        probe.set_object_prop(snap_block, "instrument", cow_bell);
        let snap_copy = loader
            .invoke_static(
                OWNER,
                "ofFullCopy",
                COPY_ARG,
                &[JValue::Ref(snap_block)],
                &mut rt,
            )
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap();
        assert_eq!(
            probe.object_prop(snap_copy, "destroyTime"),
            JValue::F64(4.0)
        );
        assert_eq!(probe.object_prop(snap_copy, "instrument"), cow_bell);
        assert_eq!(probe.object_prop(snap_copy, "soundType"), JValue::Null);
    }

    #[test]
    fn of_full_copy_bad_and_missing_sources_fail_explicitly() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let witness = properties(&mut loader, &mut rt);
        probe.set_object_prop(witness, "destroyTime", JValue::F64(5.0));
        // Java dereferences the argument after building the copy: NPE.
        assert!(matches!(
            loader.invoke_static(OWNER, "ofFullCopy", COPY_ARG, &[JValue::Null], &mut rt),
            Err(ClassLoadError::JavaException { class, .. })
                if class == "java/lang/NullPointerException"
        ));
        assert!(
            loader
                .invoke_static(OWNER, "ofFullCopy", COPY_ARG, &[JValue::I32(3)], &mut rt)
                .is_err()
        );
        // A block-shaped handle with no properties anywhere: stop at the
        // unsupported dependency instead of inventing block data.
        let bare = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        assert!(matches!(
            loader.invoke_static(OWNER, "ofFullCopy", COPY_ARG, &[JValue::Ref(bare)], &mut rt),
            Err(ClassLoadError::NativeBridgeError(message))
                if message.contains("has no readable properties")
        ));
        assert_eq!(probe.object_prop(witness, "destroyTime"), JValue::F64(5.0));
        assert_eq!(probe.object_prop(bare, "destroyTime"), JValue::Null);
    }

    #[test]
    #[ignore = "requires MCHYPER_MAPPED_SERVER_JAR with Minecraft 1.21.1 mapped classes"]
    fn mapped_instrument_no_loot_and_full_copy_match_real_layout() {
        use crate::platform_loader::PlatformClassIndex;

        let jar = std::env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![jar.into()])));
        let mut rt = McRuntime::new();
        // Platform-loaded (not explicitly defined) so dispatch reaches the
        // shims, which then write the real instance layout via of()'s
        // real <init> defaults. Explicitly defining the class would run
        // the original bytecode instead (see
        // callback_setters_match_original_field_writes).
        let src = properties(&mut loader, &mut rt);
        let block = loader
            .new_instance(
                "net/minecraft/world/level/block/state/BlockBehaviour",
                &mut rt,
            )
            .unwrap();
        assert!(loader.set_instance_field_by_name(block, "properties", JValue::Ref(src), &mut rt));
        let instrument = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        for (method, desc, args, field) in [
            ("instrument", INSTRUMENT, vec![instrument], "instrument"),
            ("noLootTable", FLAG, vec![], "drops"),
        ] {
            assert_eq!(
                loader.invoke_virtual(src, method, desc, &args, &mut rt),
                Ok(Some(JValue::Ref(src)))
            );
            assert!(
                loader
                    .get_instance_field_by_name(src, field, &rt)
                    .is_some_and(|value| !is_null_value(value)),
                "{method} must write real field {field}"
            );
        }
        let full = loader
            .invoke_static(
                OWNER,
                "ofFullCopy",
                COPY_ARG,
                &[JValue::Ref(block)],
                &mut rt,
            )
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap();
        assert_ne!(full, src);
        for field in ["instrument", "drops"] {
            assert_eq!(
                loader.get_instance_field_by_name(full, field, &rt),
                loader.get_instance_field_by_name(src, field, &rt),
                "{field}"
            );
        }
        let legacy = loader
            .invoke_static(
                OWNER,
                "ofLegacyCopy",
                COPY_ARG,
                &[JValue::Ref(block)],
                &mut rt,
            )
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap();
        assert_eq!(
            loader.get_instance_field_by_name(legacy, "instrument", &rt),
            loader.get_instance_field_by_name(src, "instrument", &rt)
        );
        assert!(
            loader
                .get_instance_field_by_name(legacy, "drops", &rt)
                .is_some_and(is_null_value),
            "ofLegacyCopy must not copy drops"
        );
    }

    fn item_properties(loader: &mut ModClassLoader, rt: &mut McRuntime) -> ObjHandle {
        let p = rt.heap.alloc_instance(SHIM_CLASS_ITEM_PROPERTIES, 0);
        loader
            .invoke_constructor(p, ITEM_OWNER, "()V", &[], rt)
            .unwrap();
        p
    }

    fn item_from(loader: &mut ModClassLoader, rt: &mut McRuntime, props: ObjHandle) -> ObjHandle {
        let item = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        loader
            .invoke_constructor(
                item,
                "net/minecraft/world/item/Item",
                &format!("(L{ITEM_OWNER};)V"),
                &[JValue::Ref(props)],
                rt,
            )
            .unwrap();
        item
    }

    fn stack_max_of(loader: &mut ModClassLoader, rt: &mut McRuntime, props: ObjHandle) -> i32 {
        let item = item_from(loader, rt, props);
        stack_max(loader, rt, item)
    }

    fn stack_max(loader: &mut ModClassLoader, rt: &mut McRuntime, item: ObjHandle) -> i32 {
        let stack = rt
            .heap
            .alloc_instance(crate::classloader::SHIM_CLASS_ITEM_STACK, 0);
        loader
            .invoke_constructor(
                stack,
                "net/minecraft/world/item/ItemStack",
                "(Lnet/minecraft/world/item/Item;)V",
                &[JValue::Ref(item)],
                rt,
            )
            .unwrap();
        loader
            .invoke_virtual(stack, "getMaxStackSize", "()I", &[], rt)
            .unwrap()
            .unwrap()
            .as_i32()
            .unwrap()
    }

    #[test]
    fn stacks_to_preserves_identity_snapshots_into_item_and_stack() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = item_properties(&mut loader, &mut rt);
        let other = item_properties(&mut loader, &mut rt);
        // <init> default is COMMON_ITEM_COMPONENTS' 64, per builder.
        assert_eq!(probe.object_prop(p, "max_stack_size"), JValue::I32(64));
        assert_eq!(stack_max_of(&mut loader, &mut rt, p), 64);
        // Vanilla stores any int verbatim: the 1..=99 codec range is a
        // serialisation constraint, never applied at construction.
        for limit in [1, 16, 64, 99, 100, 0, -3] {
            assert_eq!(
                loader.invoke_virtual(p, "stacksTo", INT_ITEM, &[JValue::I32(limit)], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            assert_eq!(probe.object_prop(p, "max_stack_size"), JValue::I32(limit));
            assert_eq!(probe.object_prop(other, "max_stack_size"), JValue::I32(64));
            assert_eq!(stack_max_of(&mut loader, &mut rt, p), limit);
        }
        // Item construction snapshots: later builder writes must not
        // leak into an already-built item (shared-builder aliasing).
        let item = item_from(&mut loader, &mut rt, p);
        loader
            .invoke_virtual(p, "stacksTo", INT_ITEM, &[JValue::I32(7)], &mut rt)
            .unwrap();
        assert_eq!(probe.object_prop(item, "max_stack_size"), JValue::I32(-3));
        assert_eq!(stack_max(&mut loader, &mut rt, item), -3);
        assert_eq!(stack_max_of(&mut loader, &mut rt, p), 7);
        // A bad argument errors and preserves the prior write.
        let bad = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        assert!(
            loader
                .invoke_virtual(p, "stacksTo", INT_ITEM, &[bad], &mut rt)
                .is_err()
        );
        assert_eq!(probe.object_prop(p, "max_stack_size"), JValue::I32(7));
    }

    #[test]
    fn durability_and_named_component_setters_chain_on_the_same_builder() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = item_properties(&mut loader, &mut rt);
        let other = item_properties(&mut loader, &mut rt);
        // durability(n): MAX_DAMAGE=n, MAX_STACK_SIZE=1, DAMAGE=0, overwriting
        // an earlier stacksTo exactly as the vanilla call order does.
        loader
            .invoke_virtual(p, "stacksTo", INT_ITEM, &[JValue::I32(16)], &mut rt)
            .unwrap();
        assert_eq!(
            loader.invoke_virtual(p, "durability", INT_ITEM, &[JValue::I32(250)], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "max_damage"), JValue::I32(250));
        assert_eq!(probe.object_prop(p, "max_stack_size"), JValue::I32(1));
        assert_eq!(probe.object_prop(p, "damage"), JValue::I32(0));
        // Order matters the other way too: stacksTo after durability wins,
        // and neither setter throws at construction time.
        loader
            .invoke_virtual(p, "stacksTo", INT_ITEM, &[JValue::I32(4)], &mut rt)
            .unwrap();
        assert_eq!(probe.object_prop(p, "max_stack_size"), JValue::I32(4));
        let item = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let result = loader.invoke_constructor(
            item,
            "net/minecraft/world/item/Item",
            &format!("(L{ITEM_OWNER};)V"),
            &[JValue::Ref(p)],
            &mut rt,
        );
        assert!(
            matches!(result, Err(ClassLoadError::JavaException {class,..})
            if class == "java/lang/IllegalStateException")
        );
        assert_eq!(probe.object_prop(item, "max_stack_size"), JValue::Null);
        // A bad durability argument preserves all three prior writes.
        let bad = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        assert!(
            loader
                .invoke_virtual(p, "durability", INT_ITEM, &[bad], &mut rt)
                .is_err()
        );
        assert_eq!(probe.object_prop(p, "max_damage"), JValue::I32(250));
        assert_eq!(probe.object_prop(p, "max_stack_size"), JValue::I32(4));
        // Named component setters evidenced chained after stacksTo in the
        // failing jars: food, rarity, attributes, craftRemainder, setNoRepair.
        let sentinel = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        for (method, desc, key) in [
            (
                "food",
                "(Lnet/minecraft/world/food/FoodProperties;)Lnet/minecraft/world/item/Item$Properties;",
                "dc:minecraft:food",
            ),
            (
                "rarity",
                "(Lnet/minecraft/world/item/Rarity;)Lnet/minecraft/world/item/Item$Properties;",
                "dc:minecraft:rarity",
            ),
            (
                "attributes",
                "(Lnet/minecraft/world/item/component/ItemAttributeModifiers;)Lnet/minecraft/world/item/Item$Properties;",
                "dc:minecraft:attribute_modifiers",
            ),
        ] {
            assert_eq!(
                loader.invoke_virtual(p, method, desc, &[sentinel], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            assert_eq!(probe.object_prop(p, key), sentinel, "{method}");
            assert_eq!(probe.object_prop(other, key), JValue::Null, "{method}");
            assert_eq!(
                loader.invoke_virtual(p, method, desc, &[JValue::Null], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            assert_eq!(probe.object_prop(p, key), JValue::Null, "{method} removal");
        }
        assert_eq!(
            loader.invoke_virtual(
                p,
                "craftRemainder",
                "(Lnet/minecraft/world/item/Item;)Lnet/minecraft/world/item/Item$Properties;",
                &[sentinel],
                &mut rt,
            ),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "crafting_remaining_item"), sentinel);
        assert_eq!(
            loader.invoke_virtual(p, "setNoRepair", &format!("(){ITEM_RET}"), &[], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(probe.object_prop(p, "can_repair"), JValue::I32(0));
        assert_eq!(probe.object_prop(other, "can_repair"), JValue::Null);
    }

    #[test]
    fn generic_component_and_supplier_component_store_throw_and_remove() {
        let mut loader = ModClassLoader::new();
        let (mut count, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = item_properties(&mut loader, &mut rt);
        let jukebox_type = loader
            .resolve_static_field_shim(DATA_COMPONENTS, "JUKEBOX_PLAYABLE", TYPE_DESC, &mut rt)
            .expect("JUKEBOX_PLAYABLE factory");
        let sentinel = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        assert_eq!(
            loader.invoke_virtual(
                p,
                "component",
                COMPONENT,
                &[jukebox_type, sentinel],
                &mut rt
            ),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(
            probe.object_prop(p, "dc:minecraft:jukebox_playable"),
            sentinel
        );
        // Builder.set(type, null) removes the entry.
        loader
            .invoke_virtual(
                p,
                "component",
                COMPONENT,
                &[jukebox_type, JValue::Null],
                &mut rt,
            )
            .unwrap();
        assert_eq!(
            probe.object_prop(p, "dc:minecraft:jukebox_playable"),
            JValue::Null
        );
        // Supplier overload: type is supplier.get(), evaluated at call time.
        let type_for_supplier = jukebox_type;
        reg_ctx(
            &mut loader,
            &probe.state,
            &mut count,
            "proof/TypeSupplier",
            "get",
            "()Ljava/lang/Object;",
            move |_, _, _, _| Ok(Some(type_for_supplier)),
        );
        let supplier = JValue::Ref(loader.capture_lambda(
            CapturedLambda {
                owner: "proof/TypeSupplier".into(),
                name: "get".into(),
                descriptor: "()Ljava/lang/Object;".into(),
                sam_name: "get".into(),
                sam_descriptor: "()Ljava/lang/Object;".into(),
                interface_name: "java/util/function/Supplier".into(),
                ref_kind: 6,
                captured: vec![],
            },
            &mut rt,
        ));
        assert_eq!(
            loader.invoke_virtual(
                p,
                "component",
                COMPONENT_SUPPLIER,
                &[supplier, sentinel],
                &mut rt
            ),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(
            probe.object_prop(p, "dc:minecraft:jukebox_playable"),
            sentinel
        );
        // A throwing supplier propagates its own exception and writes nothing.
        let marker = rt.heap.alloc_instance(SHIM_CLASS_ILLEGAL_STATE, 0);
        reg_ctx(
            &mut loader,
            &probe.state,
            &mut count,
            "proof/ThrowingSupplier",
            "get",
            "()Ljava/lang/Object;",
            move |loader, _, rt, _| Err(loader.thrown(marker, rt)),
        );
        let throwing = JValue::Ref(loader.capture_lambda(
            CapturedLambda {
                owner: "proof/ThrowingSupplier".into(),
                name: "get".into(),
                descriptor: "()Ljava/lang/Object;".into(),
                sam_name: "get".into(),
                sam_descriptor: "()Ljava/lang/Object;".into(),
                interface_name: "java/util/function/Supplier".into(),
                ref_kind: 6,
                captured: vec![],
            },
            &mut rt,
        ));
        let replacement = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        assert!(matches!(
            loader.invoke_virtual(p, "component", COMPONENT_SUPPLIER, &[throwing, replacement], &mut rt),
            Err(ClassLoadError::JavaException { object, .. }) if object == marker
        ));
        assert_eq!(
            probe.object_prop(p, "dc:minecraft:jukebox_playable"),
            sentinel
        );
        assert!(matches!(
            loader.invoke_virtual(p, "component", COMPONENT_SUPPLIER, &[JValue::Null, sentinel], &mut rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException"
        ));
    }
}
