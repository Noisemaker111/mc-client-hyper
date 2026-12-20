//! Stateful BlockBehaviour.Properties and Item.Properties setters for
//! packs without game bytecode.

use super::*;
use crate::classloader::{CapturedLambda, SHIM_CLASS_BLOCK_PROPERTIES, SHIM_CLASS_ITEM_PROPERTIES};

const OWNER: &str = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
const ONE: &str = "(F)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const TWO: &str = "(FF)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const SOUND: &str = "(Lnet/minecraft/world/level/block/SoundType;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const COLOR: &str = "(Lnet/minecraft/world/level/material/MapColor;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const FUNCTION: &str = "(Ljava/util/function/Function;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const LIGHT: &str = "(Ljava/util/function/ToIntFunction;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const PREDICATE: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$StatePredicate;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const SPAWN: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$StateArgumentPredicate;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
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
    let props = properties.and_then(|v| v.as_ref())
        .and_then(|h| lock(state).object_props.get(&h.0).cloned())
        .unwrap_or_default();
    if props.contains_key("damage")
        && props.get("max_stack_size").and_then(|v| v.as_i32()).is_some_and(|n| n > 1)
    {
        let exception = rt.heap.alloc_instance(SHIM_CLASS_ILLEGAL_STATE, 1);
        let message = JValue::Ref(rt.heap.alloc_string("Item cannot have both durability and be stackable"));
        loader.invoke_constructor(exception, "java/lang/IllegalStateException",
            "(Ljava/lang/String;)V", &[message], rt)?;
        return Err(loader.thrown(exception, rt));
    }
    Ok(props)
}

/// Resolves a `DataComponents` type handle by field name: shim factory
/// first, then the real static after initializing the owning class.
fn item_data_type(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    name: &str,
) -> Result<JValue, ClassLoadError> {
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
        st.data_components
            .get(&handle.0)
            .and_then(|name| match name.as_str() {
                "MAX_STACK_SIZE" => Some("max_stack_size"),
                "MAX_DAMAGE" => Some("max_damage"),
                "DAMAGE" => Some("damage"),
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

/// Named component setter (`food`, `rarity`, ...): the type is known by
/// field name, so shim mode can key it without a resolvable type handle.
fn named_item_component(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    field_name: &str,
    value: JValue,
) -> Result<(), ClassLoadError> {
    if is_item_shim(loader, rt, receiver) {
        match loader.resolve_static_field_shim(DATA_COMPONENTS, field_name, TYPE_DESC, rt) {
            Some(type_value) => {
                shim_item_component(state, rt, receiver, type_value, value);
            }
            None => {
                let key = format!("component:{field_name}");
                let mut st = lock(state);
                if is_null_value(value) {
                    if let Some(props) = st.object_props.get_mut(&receiver.0) {
                        props.remove(&key);
                    }
                } else {
                    set_object_prop(&mut st, receiver, &key, value);
                }
            }
        }
        Ok(())
    } else {
        let type_value = item_data_type(loader, rt, field_name)?;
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

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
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
                let type_value = item_data_type(loader, rt, "MAX_STACK_SIZE")?;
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
                    let type_value = item_data_type(loader, rt, field)?;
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
        let result = loader.invoke_constructor(item, "net/minecraft/world/item/Item",
            &format!("(L{ITEM_OWNER};)V"), &[JValue::Ref(p)], &mut rt);
        assert!(matches!(result, Err(ClassLoadError::JavaException {class,..})
            if class == "java/lang/IllegalStateException"));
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
                "component:FOOD",
            ),
            (
                "rarity",
                "(Lnet/minecraft/world/item/Rarity;)Lnet/minecraft/world/item/Item$Properties;",
                "component:RARITY",
            ),
            (
                "attributes",
                "(Lnet/minecraft/world/item/component/ItemAttributeModifiers;)Lnet/minecraft/world/item/Item$Properties;",
                "component:ATTRIBUTE_MODIFIERS",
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
        assert_eq!(probe.object_prop(p, "dc:JUKEBOX_PLAYABLE"), sentinel);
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
        assert_eq!(probe.object_prop(p, "dc:JUKEBOX_PLAYABLE"), JValue::Null);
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
        assert_eq!(probe.object_prop(p, "dc:JUKEBOX_PLAYABLE"), sentinel);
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
        assert_eq!(probe.object_prop(p, "dc:JUKEBOX_PLAYABLE"), sentinel);
        assert!(matches!(
            loader.invoke_virtual(p, "component", COMPONENT_SUPPLIER, &[JValue::Null, sentinel], &mut rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException"
        ));
    }
}
