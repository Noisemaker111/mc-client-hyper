//! Shims standing in for `Block`, `BlockState`, `BlockEntity`, state definitions and block properties.

use super::*;
use crate::mod_shims::block_pos::alloc_block_pos;
use crate::mod_shims::components::alloc_component;
use crate::mod_shims::direction::direction_of;
use crate::mod_shims::item_stack::item_identity;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) block_entity_positions: HashMap<i32, JValue>,
    pub(super) block_states: HashMap<i32, BlockStateData>,
    pub(super) blocks_air: HashMap<i32, bool>,
    pub(super) state_builder_properties: HashMap<i32, std::collections::BTreeMap<String, ObjHandle>>,
}

#[derive(Clone)]
pub(super) struct BlockStateData {
    pub(super) block: JValue,
    pub(super) air: bool,
    pub(super) props: Vec<(String, JValue, JValue)>,
}

pub(super) fn alloc_property_with_values(
    class_id: ClassId,
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: String,
    values: Vec<String>,
) -> JValue {
    let handle = rt.heap.alloc_instance(class_id, 0);
    state.state_properties.properties.insert(handle.0, name.clone());
    rt.property_possible_values.insert(handle.0, (name, values));
    JValue::Ref(handle)
}

pub(super) fn property_value_name(rt: &McRuntime, state: &ShimState, val: JValue) -> String {
    match val {
        JValue::I32(n) => n.to_string(),
        JValue::I64(n) => n.to_string(),
        JValue::F64(f) => f.to_string(),
        JValue::Null => "null".to_owned(),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, JValue::Ref(handle)) {
                return text;
            }
            if let Some((dir_name, _, _, _, _)) = direction_of(state, handle) {
                return dir_name.to_ascii_lowercase();
            }
            if let Some(inner) = state.boxed_numbers.boxed.get(&handle.0).copied() {
                if rt.heap.class_id_of(handle) == Some(SHIM_CLASS_BOOLEAN) {
                    return if matches!(inner, JValue::I32(n) if n != 0) {
                        "true".to_owned()
                    } else {
                        "false".to_owned()
                    };
                }
                return property_value_name(rt, state, inner);
            }
            if let Ok(name_val) = rt.heap.get_field(handle, 0)
                && let Some(enum_name) = heap_string(rt, name_val)
            {
                return enum_name.to_ascii_lowercase();
            }
            format!("ref_{}", handle.0)
        }
    }
}

pub(super) fn alloc_block_state(
    rt: &mut McRuntime,
    state: &mut ShimState,
    block: JValue,
    air: bool,
    props: Vec<(String, JValue, JValue)>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_STATE, 0);
    state.block_states.block_states.insert(
        handle.0,
        BlockStateData { block, air, props },
    );
    JValue::Ref(handle)
}

pub(super) fn property_key(state: &ShimState, property: JValue) -> String {
    if let Some(handle) = property.as_ref()
        && let Some(name) = state.state_properties.properties.get(&handle.0)
    {
        return format!("prop:{name}");
    }
    match property {
        JValue::Ref(handle) if !handle.is_null() => format!("prop_ref:{}", handle.0),
        other => format!("prop_val:{other:?}"),
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #2: BlockEntity ----
    reg(loader, state, count, "net/minecraft/world/level/block/entity/BlockEntity", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).block_states.block_entity_positions.remove(&handle.0);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/level/block/entity/BlockEntity", "getBlockPos", "()Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        if let Some(pos) = st.block_states.block_entity_positions.get(&handle.0).copied() {
            return Ok(Some(pos));
        }
        let pos = JValue::Ref(alloc_block_pos(rt, &mut st, (0, 0, 0)));
        st.block_states.block_entity_positions.insert(handle.0, pos);
        Ok(Some(pos))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/entity/BlockEntity", "setChanged", "()V", |_, _, _| Ok(None));

    // ---- Shim Pack #3: BlockState / Property / Block ----
    reg(loader, state, count, "net/minecraft/world/level/block/state/properties/BooleanProperty", "create", "(Ljava/lang/String;)Lnet/minecraft/world/level/block/state/properties/BooleanProperty;", |state, rt, args| {
        let name = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_property_with_values(
            crate::classloader::SHIM_CLASS_BOOLEAN_PROPERTY,
            rt,
            &mut st,
            name,
            vec!["true".to_owned(), "false".to_owned()],
        )))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/properties/IntegerProperty", "create", "(Ljava/lang/String;II)Lnet/minecraft/world/level/block/state/properties/IntegerProperty;", |state, rt, args| {
        let name = str_arg(rt, args, 0)?;
        let min = args.get(1).and_then(|v| v.as_i32()).unwrap_or(0);
        let max = args.get(2).and_then(|v| v.as_i32()).unwrap_or(min).max(min);
        let values: Vec<String> = (min..=max.min(min.saturating_add(1024)))
            .map(|n| n.to_string())
            .collect();
        let mut st = lock(state);
        Ok(Some(alloc_property_with_values(crate::classloader::SHIM_CLASS_INTEGER_PROPERTY, rt, &mut st, name, values)))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/level/block/state/StateDefinition$Builder", "add", "([Lnet/minecraft/world/level/block/state/properties/Property;)Lnet/minecraft/world/level/block/state/StateDefinition$Builder;", |loader, state, rt, args| {
        let builder = recv_handle(args)?;
        if let Some(arr_handle) = args.get(1).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, arr_handle).unwrap_or(0);
            let mut entries = Vec::new();
            for idx in 0..len {
                let Some(JValue::Ref(prop_handle)) = array_elem_of(rt, arr_handle, idx) else {
                    if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                        eprintln!("StateDefinition$Builder.add[{idx}]: null property");
                    }
                    continue;
                };
                if let Some((prop_name, values)) =
                    rt.property_possible_values.get(&prop_handle.0).cloned()
                {
                    entries.push((prop_name, values, prop_handle));
                    continue;
                }
                // Fall back to invoking real lifted Property.getName() + getPossibleValues()
                // so any vanilla or modded EnumProperty/DirectionProperty/IntegerProperty works
                // without manual property shims.
                let name_val = loader
                    .invoke_virtual(prop_handle, "getName", "()Ljava/lang/String;", &[], rt)
                    .ok()
                    .flatten();
                let Some(prop_name) = name_val.and_then(|v| heap_string(rt, v)) else {
                    continue;
                };
                let mut values = Vec::new();
                if let Ok(Some(JValue::Ref(coll_handle))) = loader.invoke_virtual(
                    prop_handle,
                    "getPossibleValues",
                    "()Ljava/util/Collection;",
                    &[],
                    rt,
                ) {
                    let raw_items: Vec<JValue> = {
                        let st = lock(state);
                        if let Some(list) = st.collections.lists.get(&coll_handle.0) {
                            list.clone()
                        } else if let Some(set) = st.collections.sets.get(&coll_handle.0) {
                            set.clone()
                        } else {
                            Vec::new()
                        }
                    };
                    let items = if !raw_items.is_empty() {
                        raw_items
                    } else if let Ok(Some(JValue::Ref(arr))) = loader.invoke_virtual(
                        coll_handle,
                        "toArray",
                        "()[Ljava/lang/Object;",
                        &[],
                        rt,
                    ) {
                        let n = array_len_of(rt, arr).unwrap_or(0);
                        (0..n)
                            .filter_map(|i| array_elem_of(rt, arr, i))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    for item in items {
                        let label = loader
                            .invoke_virtual(
                                prop_handle,
                                "getName",
                                "(Ljava/lang/Comparable;)Ljava/lang/String;",
                                &[item],
                                rt,
                            )
                            .ok()
                            .flatten()
                            .and_then(|v| heap_string(rt, v))
                            .unwrap_or_else(|| {
                                let st = lock(state);
                                stringify(rt, &st, item).to_ascii_lowercase()
                            });
                        values.push(label);
                    }
                }
                if !values.is_empty() {
                    rt.property_possible_values
                        .insert(prop_handle.0, (prop_name.clone(), values.clone()));
                    entries.push((prop_name, values, prop_handle));
                }
            }
            let target = rt.state_def_builders.entry(builder.0).or_default();
            let mut st = lock(state);
            let captured = st.block_states.state_builder_properties.entry(builder.0).or_default();
            for (prop_name, values, property) in entries {
                captured.insert(prop_name.clone(), property);
                target.insert(prop_name, values);
            }
        }
        Ok(Some(JValue::Ref(builder)))
    });
    for desc in ["()Lnet/minecraft/world/level/block/state/StateHolder;", "()Lnet/minecraft/world/level/block/state/BlockState;"] {
        reg(loader, state, count, "net/minecraft/world/level/block/state/StateDefinition", "any", desc, |state, _, args| {
            let value = object_prop_get(&lock(state), recv_handle(args)?, "first_state");
            if is_null_value(value) { return Err("StateDefinition.any on an uninitialized definition".into()) }
            Ok(Some(value))
        });
    }
    for owner in ["net/minecraft/world/level/block/Block", "net/minecraft/world/level/block/state/BlockBehaviour"] {
        reg_ctx(loader, state, count, owner, "<init>", "(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let props = args.get(1).copied().ok_or_else(|| "missing block properties".to_owned())?;
            if is_null_value(props) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            if !props.as_ref().is_some_and(|h| loader.is_instance_of_name(h, "net/minecraft/world/level/block/state/BlockBehaviour$Properties", rt)) {
                return Err("expected BlockBehaviour.Properties".to_owned().into());
            }
            loader.set_instance_field_by_name(handle, "properties", props, rt);
            lock(state).object_props.entry(handle.0).or_default().insert("properties".into(), props);
            if owner == "net/minecraft/world/level/block/Block" && loader.is_instance_of_name(handle, owner, rt) {
                state_properties::initialize_block_states(loader, state, rt, handle)?;
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "registerDefaultState", "(Lnet/minecraft/world/level/block/state/BlockState;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let state_value = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let mut prop_map = HashMap::new();
            if let Some(state_handle) = state_value.as_ref()
                && let Some(data) = st.block_states.block_states.get_mut(&state_handle.0)
            {
                data.block = JValue::Ref(handle);
                let props_snapshot = data.props.clone();
                for (prop_name, prop_ref, prop_val) in props_snapshot {
                    let clean_name = prop_name
                        .strip_prefix("prop:")
                        .unwrap_or(&prop_name)
                        .to_owned();
                    let label = state_properties::saved_label(&st, prop_ref, prop_val)
                        .map(str::to_owned).unwrap_or_else(|| property_value_name(rt, &st, prop_val));
                    prop_map.insert(clean_name, label);
                }
            }
            if !prop_map.is_empty() {
                rt.block_default_props.insert(handle.0, prop_map);
            }
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("default_state".to_owned(), state_value);
            Ok(None)
        });
        reg(loader, state, count, owner, "defaultBlockState", "()Lnet/minecraft/world/level/block/state/BlockState;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let stored = object_prop_get(&lock(state), handle, "default_state");
            if !is_null_value(stored) {
                return Ok(Some(stored));
            }
            let air = lock(state).block_states.blocks_air.get(&handle.0).copied().unwrap_or(false);
            let mut st = lock(state);
            Ok(Some(alloc_block_state(rt, &mut st, JValue::Ref(handle), air, Vec::new())))
        });
    }
    reg(loader, state, count, "net/minecraft/world/level/block/Block", "getDescriptionId", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = match lock(state).block_states.blocks_air.get(&handle.0).copied() {
            Some(true) => "block.minecraft.air".to_owned(),
            _ => format!("block.object.{}", handle.0),
        };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/Block", "getName", "()Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = match lock(state).block_states.blocks_air.get(&handle.0).copied() {
            Some(true) => "block.minecraft.air".to_owned(),
            _ => format!("block.object.{}", handle.0),
        };
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "<init>", "()V", |state, _rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        st.block_states.block_states.insert(handle.0, BlockStateData { block: JValue::Null, air: true, props: Vec::new() });
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "getBlock", "()Lnet/minecraft/world/level/block/Block;", |state, _, args| {
        let handle = recv_handle(args)?;
        let block = lock(state).block_states.block_states.get(&handle.0).map(|data| data.block).unwrap_or(JValue::Null);
        Ok(Some(block))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "isAir", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let air = lock(state).block_states.block_states.get(&handle.0).is_some_and(|data| data.air);
        Ok(Some(JValue::I32(i32::from(air))))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "getValue", "(Lnet/minecraft/world/level/block/state/properties/Property;)Ljava/lang/Comparable;", |state, _, args| {
        let handle = recv_handle(args)?;
        let property = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = property_key(&st, property);
        let value = st.block_states.block_states.get(&handle.0).and_then(|data| data.props.iter().find(|(k, _, _)| *k == key).map(|(_, _, v)| *v)).unwrap_or(JValue::Null);
        Ok(Some(value))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "setValue", "(Lnet/minecraft/world/level/block/state/properties/Property;Ljava/lang/Comparable;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let property = args.get(1).copied().unwrap_or(JValue::Null);
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        if let Some(h) = property.as_ref() {
            state_properties::label(loader, state, rt, h, value)?;
        }
        let lifted_prop_name = property
            .as_ref()
            .and_then(|h| loader.get_instance_field_by_name(h, "name", rt))
            .and_then(|v| heap_string(rt, v));
        let mut st = lock(state);
        if let (Some(h), Some(name)) = (property.as_ref(), lifted_prop_name) {
            st.state_properties.properties.entry(h.0).or_insert(name);
        }
        let data = st.block_states.block_states.get(&handle.0).cloned().ok_or_else(|| "BlockState.setValue on non-state".to_owned())?;
        let key = property_key(&st, property);
        let mut props = data.props.clone();
        if let Some(entry) = props.iter_mut().find(|(k, _, _)| *k == key) {
            entry.2 = value;
        } else {
            props.push((key, property, value));
        }
        Ok(Some(alloc_block_state(rt, &mut st, data.block, data.air, props)))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "is", "(Lnet/minecraft/world/level/block/Block;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let block = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let own = st.block_states.block_states.get(&handle.0).map(|data| data.block).unwrap_or(JValue::Null);
        let equal = item_identity(rt, &st, own) == item_identity(rt, &st, block);
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "hasProperty", "(Lnet/minecraft/world/level/block/state/properties/Property;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let property = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = property_key(&st, property);
        let found = st.block_states.block_states.get(&handle.0).is_some_and(|data| data.props.iter().any(|(k, _, _)| *k == key));
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "getProperties", "()Ljava/util/Collection;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let props: Vec<JValue> = lock(state).block_states.block_states.get(&handle.0).map(|data| data.props.iter().map(|(_, p, _)| *p).collect()).unwrap_or_default();
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).collections.lists.insert(list_handle.0, props);
        Ok(Some(JValue::Ref(list_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/state/BlockState", "getLightEmission", "(Lnet/minecraft/world/level/block/BlockGetter;Lnet/minecraft/core/BlockPos;)I", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "net/minecraft/world/level/block/entity/BlockEntity", "getBlockState", "()Lnet/minecraft/world/level/block/state/BlockState;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let supplied = object_prop_get(&st, handle, "block_entity_state");
        if !is_null_value(supplied) {
            return Ok(Some(supplied));
        }
        let pos = st.block_states.block_entity_positions.get(&handle.0).copied().unwrap_or(JValue::Null);
        st.block_states.block_states.entry(handle.0).or_insert_with(|| BlockStateData { block: pos, air: true, props: Vec::new() });
        Ok(Some(alloc_block_state(rt, &mut st, pos, true, Vec::new())))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/level/block/state/BlockBehaviour$Properties", "of", "()Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;", |loader, state, rt, _| {
        // The 1.21.1 factory constructs a new Properties. Compiled setters
        // access its real instance fields, including constructor defaults.
        let owner = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
        let handle = if loader.ensure_class_loaded(owner) {
            let instance = loader.new_instance(owner, rt)?;
            loader.invoke_constructor(instance, owner, "()V", &[], rt)?;
            instance
        } else {
            rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_BLOCK_PROPERTIES, 0)
        };
        lock(state).object_props.entry(handle.0).or_default();
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/minecraft/world/level/block/entity/BlockEntity", "<init>", "(Lnet/minecraft/world/level/block/entity/BlockEntityType;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(2).copied().unwrap_or(JValue::Null);
        let _ = rt;
        let mut st = lock(state);
        st.block_states.block_entity_positions.insert(handle.0, pos);
        set_object_prop(&mut st, handle, "block_entity_type", args.get(1).copied().unwrap_or(JValue::Null));
        set_object_prop(&mut st, handle, "block_entity_state", args.get(3).copied().unwrap_or(JValue::Null));
        Ok(None)
    });
    for field in [
        "WOOD", "GRAVEL", "GRASS", "STONE", "METAL", "GLASS", "WOOL", "SAND", "SNOW",
        "POWDER_SNOW", "LADDER", "ANVIL", "SLIME_BLOCK", "HONEY_BLOCK", "CROP",
        "HARD_CROP", "VINE", "NETHER_WART", "LANTERN", "STEM", "NYLIUM", "FUNGUS",
        "ROOTS", "SHROOMLIGHT", "WEEPING_VINES", "TWISTING_VINES", "SOUL_SAND",
        "SOUL_SOIL", "BASALT", "NETHERRACK", "NETHER_BRICKS", "NETHER_SPROUTS",
        "NETHER_ORE", "BONE_BLOCK", "NETHERITE_BLOCK", "ANCIENT_DEBRIS", "LODESTONE",
        "CHAIN", "NETHER_GOLD_ORE", "GILDED_BLACKSTONE", "CANDLE", "AMETHYST_BLOCK",
        "AMETHYST_CLUSTER", "TUFF", "CALCITE", "DRIPSTONE_BLOCK", "POINTED_DRIPSTONE",
        "COPPER", "COPPER_BULB", "COPPER_GRATE", "COPPER_DOOR", "COPPER_TRAPDOOR",
        "SPRUCE_WOOD", "INTENTIONALLY_EMPTY", "EMPTY",
    ] {
        let captured = state.clone();
        let field_owned = field.to_owned();
        loader.register_static_field_factory("net/minecraft/world/level/block/SoundType", field, "Lnet/minecraft/world/level/block/SoundType;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("name".to_owned(), JValue::Ref(rt.heap.alloc_string(field_owned.clone())));
            JValue::Ref(handle)
        }));
    }
    for (field, rgb) in [
        ("COLOR_WHITE", 0xFFFF_FFFF_u32 as i32),
        ("COLOR_LIGHT_GRAY", 0xFFA0_A0A0_u32 as i32),
        ("COLOR_GRAY", 0xFF80_8080_u32 as i32),
        ("COLOR_DARK_GRAY", 0xFF40_4040_u32 as i32),
        ("COLOR_BLACK", 0xFF00_0000_u32 as i32),
        ("COLOR_RED", 0xFFA0_2727_u32 as i32),
        ("COLOR_PINK", 0xFFD8_8C8C_u32 as i32),
        ("COLOR_ORANGE", 0xFFD8_7D33_u32 as i32),
        ("COLOR_YELLOW", 0xFFE5_E533_u32 as i32),
        ("COLOR_GREEN", 0xFF49_4959_u32 as i32),
        ("COLOR_LIME", 0xFF70_B919_u32 as i32),
        ("COLOR_CYAN", 0xFF4C_7F99_u32 as i32),
        ("COLOR_LIGHT_BLUE", 0xFF66_99D8_u32 as i32),
        ("COLOR_BLUE", 0xFF3C_44AA_u32 as i32),
        ("COLOR_PURPLE", 0xFF89_32B8_u32 as i32),
        ("COLOR_MAGENTA", 0xFFB0_4BCD_u32 as i32),
        ("COLOR_BROWN", 0xFF72_4729_u32 as i32),
        ("COLOR_LIGHT_GREEN", 0xFF80_B280_u32 as i32),
        ("COLOR_TERRACOTTA", 0xFF9C_6043_u32 as i32),
        ("COLOR_NONE", 0xFF00_0000_u32 as i32),
    ] {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/world/level/material/MapColor", field, "Lnet/minecraft/world/level/material/MapColor;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(&captured);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("rgb".to_owned(), JValue::I32(rgb));
            props.insert("col".to_owned(), JValue::I32(rgb));
            JValue::Ref(handle)
        }));
    }
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/world/level/block/Block", "stateDefinition", "Lnet/minecraft/world/level/block/state/StateDefinition;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(&captured);
            st.collections.maps.entry(handle.0).or_default();
            st.object_props.entry(handle.0).or_default();
            JValue::Ref(handle)
        }));
        let _ = captured;
    }
}

#[cfg(test)]
mod tests;
