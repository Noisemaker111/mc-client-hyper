//! Shims standing in for `ItemStack`, `Item`, `NonNullList` and item properties.

use super::*;
use crate::mod_shims::codecs::{StreamCodecData, alloc_stream_codec};
use crate::mod_shims::components::alloc_component;
use crate::mod_shims::streams::alloc_stream;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) air_item: Option<ObjHandle>,
    pub(super) empty_stack: Option<ObjHandle>,
    pub(super) item_stacks: HashMap<i32, i32>,
    pub(super) item_ids: HashMap<i32, JValue>,
    pub(super) item_components: HashMap<i32, HashMap<String, JValue>>,
    pub(super) component_patches: HashMap<i32, HashMap<String, JValue>>,
    pub(super) item_damage: HashMap<i32, i32>,
}

pub(super) fn air_item(rt: &mut McRuntime, state: &mut ShimState) -> JValue {
    let handle = *state.item_stack.air_item.get_or_insert_with(|| rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0));
    state.data_component_type.data_components.entry(handle.0).or_insert_with(|| "item:AIR".to_owned());
    JValue::Ref(handle)
}

pub(super) fn stack_item(rt: &mut McRuntime, state: &mut ShimState, handle: ObjHandle) -> JValue {
    if item_count(rt, state, handle) == 0 {
        return air_item(rt, state);
    }
    state.item_stack.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null)
}

pub(super) fn item_count(rt: &McRuntime, state: &ShimState, handle: ObjHandle) -> i32 {
    if state.item_stack.empty_stack == Some(handle)
        || state.item_stack.air_item.is_some_and(|air| state.item_stack.item_ids.get(&handle.0) == Some(&JValue::Ref(air)))
    {
        return 0;
    }
    if let Some(count) = state.item_stack.item_stacks.get(&handle.0) {
        return (*count).max(0);
    }
    rt.heap
        .get_field(handle, 1)
        .ok()
        .and_then(|value| value.as_i32())
        .unwrap_or(0)
}

pub(super) fn set_item_count(rt: &mut McRuntime, state: &mut ShimState, handle: ObjHandle, count: i32) {
    // Inventory limits constrain insertion. ItemStack itself stores the raw Java int.
    state.item_stack.item_stacks.insert(handle.0, count);
    mirror_field(rt, handle, 1, JValue::I32(count));
}

/// The shimmed ItemStack's save tag, built from real `net/minecraft/nbt`
/// objects. Component values that are already tags are stored as-is.
pub(super) fn nbt_tag_from_stack(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    stack: JValue,
) -> Result<JValue, ClassLoadError> {
    use nbt_bridge::SavedTag;
    let Some(handle) = stack.as_ref() else {
        return nbt_bridge::new_compound(loader, rt);
    };
    let (item_name, count, damage, components) = {
        let st = lock(state);
        let item = st.item_stack.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let item_name = item
            .as_ref()
            .and_then(|item_handle| st.data_component_type.data_components.get(&item_handle.0).cloned())
            .unwrap_or_else(|| "minecraft:air".to_owned());
        (
            item_name,
            st.item_stack.item_stacks.get(&handle.0).copied().unwrap_or(0),
            st.item_stack.item_damage.get(&handle.0).copied().unwrap_or(0),
            st.item_stack.item_components.get(&handle.0).cloned().unwrap_or_default(),
        )
    };
    let tag = nbt_bridge::java_tag(loader, rt, &SavedTag::Compound(vec![
        ("id".to_owned(), SavedTag::String(item_name)),
        ("count".to_owned(), SavedTag::Int(count)),
        ("Damage".to_owned(), SavedTag::Int(damage)),
    ]))?;
    if components.is_empty() {
        return Ok(tag);
    }
    let comp_tag = nbt_bridge::new_compound(loader, rt)?;
    let comp_handle = comp_tag.as_ref().expect("constructed compound");
    for (key, value) in components {
        let wrapped = if nbt_bridge::is_tag(loader, rt, value) {
            value
        } else if let Some(text) = heap_string(rt, value) {
            nbt_bridge::java_tag(loader, rt, &SavedTag::String(text))?
        } else {
            match value {
                JValue::I32(v) => nbt_bridge::java_tag(loader, rt, &SavedTag::Int(v))?,
                JValue::I64(v) => nbt_bridge::java_tag(loader, rt, &SavedTag::Long(v))?,
                JValue::F64(v) => nbt_bridge::java_tag(loader, rt, &SavedTag::Double(v))?,
                JValue::Null => continue,
                JValue::Ref(_) => {
                    return Err(format!("ItemStack component {key} has no NBT provider for its value").into());
                }
            }
        };
        let key = JValue::Ref(rt.heap.alloc_string(key));
        loader.invoke_virtual(comp_handle, "put", "(Ljava/lang/String;Lnet/minecraft/nbt/Tag;)Lnet/minecraft/nbt/Tag;", &[key, wrapped], rt)?;
    }
    let key = JValue::Ref(rt.heap.alloc_string("components"));
    let tag_handle = tag.as_ref().expect("constructed compound");
    loader.invoke_virtual(tag_handle, "put", "(Ljava/lang/String;Lnet/minecraft/nbt/Tag;)Lnet/minecraft/nbt/Tag;", &[key, comp_tag], rt)?;
    Ok(tag)
}

pub(super) fn item_identity(rt: &McRuntime, state: &ShimState, item: JValue) -> String {
    match item {
        JValue::Null => "null".to_owned(),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, item) {
                format!("s:{text}")
            } else {
                format!("ref:{}", handle.0)
            }
        }
        other => key_of(rt, state, other),
    }
}

pub(super) fn item_stack_copy(
    rt: &mut McRuntime,
    state: &mut ShimState,
    source: ObjHandle,
) -> JValue {
    let count = item_count(rt, state, source);
    if count == 0 {
        return empty_item_stack(rt, state);
    }
    let item = state.item_stack.item_ids.get(&source.0).copied().unwrap_or(JValue::Null);
    let components = state
        .item_stack.item_components
        .get(&source.0)
        .cloned()
        .unwrap_or_default();
    let handle = rt.heap.alloc_instance(crate::heap::CLASS_ITEM_STACK, 2);
    state.item_stack.item_stacks.insert(handle.0, count);
    state.item_stack.item_ids.insert(handle.0, item);
    state.item_stack.item_components.insert(handle.0, components);
    mirror_field(rt, handle, 0, item);
    mirror_field(rt, handle, 1, JValue::I32(count));
    JValue::Ref(handle)
}

pub(super) fn alloc_item_stack_with(
    rt: &mut McRuntime,
    state: &mut ShimState,
    item: JValue,
    count: i32,
) -> JValue {
    let handle = rt.heap.alloc_instance(crate::heap::CLASS_ITEM_STACK, 2);
    set_item_count(rt, state, handle, count);
    state.item_stack.item_ids.insert(handle.0, item);
    state.item_stack.item_components.insert(handle.0, HashMap::new());
    mirror_field(rt, handle, 0, item);
    JValue::Ref(handle)
}

pub(super) fn empty_item_stack(rt: &mut McRuntime, state: &mut ShimState) -> JValue {
    if let Some(handle) = state.item_stack.empty_stack {
        return JValue::Ref(handle);
    }
    let empty = alloc_item_stack_with(rt, state, JValue::Null, 0);
    state.item_stack.empty_stack = empty.as_ref();
    empty
}

pub(super) fn alloc_nonnull_list(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_NONNULL_LIST, 0);
    state.collections.lists.insert(handle.0, items);
    JValue::Ref(handle)
}

pub(super) fn register_component_key(
    rt: &McRuntime,
    state: &ShimState,
    component: JValue,
    fallback: Option<&str>,
) -> String {
    if let Some(handle) = component.as_ref() {
        if let Some(name) = state.data_component_type.data_components.get(&handle.0) {
            return format!("dc:{name}");
        }
        if let Some(name) = state.state_properties.properties.get(&handle.0) {
            return format!("prop:{name}");
        }
        if let Some(text) = heap_string(rt, component) {
            return string_key(&text);
        }
        if let Some(fallback) = fallback {
            return format!("{fallback}:{}", handle.0);
        }
        return format!("ref:{}", handle.0);
    }
    match component {
        JValue::Null => "null".to_owned(),
        other => key_of(rt, state, other),
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- net/minecraft/world/item/ItemStack ----
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "<init>", "()V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        set_item_count(rt, &mut st, handle, 0);
        st.item_stack.item_ids.insert(handle.0, JValue::Null);
        st.item_stack.item_components.insert(handle.0, HashMap::new());
        Ok(None)
    });
    for desc in [
        "(Lnet/minecraft/world/item/Item;)V",
        "(Lnet/minecraft/world/item/Item;I)V",
        "(Lnet/minecraft/world/level/ItemLike;)V",
        "(Lnet/minecraft/world/level/ItemLike;I)V",
        "(Lnet/minecraft/core/Holder;)V",
    ] {
        reg(loader, state, count, "net/minecraft/world/item/ItemStack", "<init>", desc, |state, rt, args| {
            let handle = recv_handle(args)?;
            let item = args.get(1).copied().unwrap_or(JValue::Null);
            let count = if args.len() > 2 { i32_arg(args, 2)? } else { 1 };
            let mut st = lock(state);
            set_item_count(rt, &mut st, handle, count);
            st.item_stack.item_ids.insert(handle.0, item);
            st.item_stack.item_components.insert(handle.0, HashMap::new());
            mirror_field(rt, handle, 0, item);
            Ok(None)
        });
    }
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "isEmpty", "()Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        Ok(Some(JValue::I32(i32::from(item_count(rt, &st, handle) == 0))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getCount", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        Ok(Some(JValue::I32(item_count(rt, &st, handle))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "setCount", "(I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let count_value = i32_arg(args, 1)?;
        let mut st = lock(state);
        set_item_count(rt, &mut st, handle, count_value);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "grow", "(I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        let mut st = lock(state);
        let current = item_count(rt, &st, handle);
        set_item_count(rt, &mut st, handle, current.wrapping_add(delta));
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "shrink", "(I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        let mut st = lock(state);
        let current = item_count(rt, &st, handle);
        set_item_count(rt, &mut st, handle, current.wrapping_sub(delta));
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getMaxStackSize", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let item = st.item_stack.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let max_stack = item
            .as_ref()
            .and_then(|h| st.object_props.get(&h.0))
            .and_then(|props| props.get("max_stack_size"))
            .and_then(|value| value.as_i32())
            .unwrap_or(64);
        Ok(Some(JValue::I32(max_stack)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getItem", "()Lnet/minecraft/world/item/Item;", |state, rt, args| {
        let handle = recv_handle(args)?;
        Ok(Some(stack_item(rt, &mut lock(state), handle)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "copy", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        Ok(Some(item_stack_copy(rt, &mut st, handle)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "copyWithCount", "(I)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let count_value = i32_arg(args, 1)?;
        let mut st = lock(state);
        let copied = item_stack_copy(rt, &mut st, handle);
        if let Some(copied_handle) = copied.as_ref()
            && Some(copied_handle) != st.item_stack.empty_stack
        {
            set_item_count(rt, &mut st, copied_handle, count_value);
        }
        Ok(Some(copied))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "is", "(Lnet/minecraft/world/item/Item;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let item = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let own = stack_item(rt, &mut st, handle);
        let equal = item_identity(rt, &st, own) == item_identity(rt, &st, item);
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "get", "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st
            .item_stack.item_components
            .get(&handle.0)
            .and_then(|map| map.get(&key))
            .copied()
            .or_else(|| {
                let item = st.item_stack.item_ids.get(&handle.0).copied()?;
                let item_handle = item.as_ref()?;
                let components = st.object_props.get(&item_handle.0)?.get("components").copied()?;
                let map_handle = components.as_ref()?;
                st.collections.maps.get(&map_handle.0)?.get(&key).copied()
            });
        Ok(Some(found.unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "set", "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let old = st.item_stack.item_components.entry(handle.0).or_default().insert(key, value);
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "has", "(Lnet/minecraft/core/component/DataComponentType;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_stack.item_components.get(&handle.0).is_some_and(|map| map.contains_key(&key))
            || (|| {
                let item = st.item_stack.item_ids.get(&handle.0).copied()?;
                let item_handle = item.as_ref()?;
                let components = st.object_props.get(&item_handle.0)?.get("components").copied()?;
                let map_handle = components.as_ref()?;
                Some(st.collections.maps.get(&map_handle.0)?.contains_key(&key))
            })()
            .unwrap_or(false);
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "remove", "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let old = st.item_stack.item_components.get_mut(&handle.0).and_then(|map| map.remove(&key));
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", "has", "(Ljava/util/function/Supplier;)Z", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_stack.item_components.get(&handle.0).is_some_and(|map| map.contains_key(&key));
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", "get", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_stack.item_components.get(&handle.0).and_then(|map| map.get(&key)).copied();
        Ok(Some(found.unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", "set", "(Ljava/util/function/Supplier;Ljava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let mut st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let old = st.item_stack.item_components.entry(handle.0).or_default().insert(key, value);
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", "getOrDefault", "(Ljava/util/function/Supplier;Ljava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let fallback = args.get(2).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_stack.item_components.get(&handle.0).and_then(|map| map.get(&key)).copied();
        Ok(Some(found.unwrap_or(fallback)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "isSameItemSameComponents", "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
        let lhs = args.first().and_then(|v| v.as_ref());
        let rhs = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let same = match (lhs, rhs) {
            (Some(a), Some(b)) => item_stack_set::same_stack(rt, &st, a, b),
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(same))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "isSameItem", "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
        let lhs = args.first().and_then(|v| v.as_ref());
        let rhs = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let same = match (lhs, rhs) {
            (Some(a), Some(b)) => {
                let item_a = st.item_stack.item_ids.get(&a.0).copied().unwrap_or(JValue::Null);
                let item_b = st.item_stack.item_ids.get(&b.0).copied().unwrap_or(JValue::Null);
                item_identity(rt, &st, item_a) == item_identity(rt, &st, item_b)
            }
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(same))))
    });
    reg_ctx(loader, state, count, "net/minecraft/core/NonNullList", "stream", "()Ljava/util/stream/Stream;", |_loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let items = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });

    // ---- Shim Pack #3: net/minecraft/core/NonNullList ----
    reg(loader, state, count, "net/minecraft/core/NonNullList", "withSize", "(ILjava/lang/Object;)Lnet/minecraft/core/NonNullList;", |state, rt, args| {
        let size = i32_arg(args, 0)?.max(0) as usize;
        let element = args.get(1).copied().unwrap_or(JValue::Null);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_NONNULL_LIST, 0);
        lock(state).collections.lists.insert(handle.0, vec![element; size]);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "create", "()Lnet/minecraft/core/NonNullList;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_nonnull_list(rt, &mut st, Vec::new())))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "of", "(Ljava/lang/Object;[Ljava/lang/Object;)Lnet/minecraft/core/NonNullList;", |state, rt, args| {
        let array = args.get(1).and_then(|v| v.as_ref());
        let mut items = Vec::new();
        if let Some(array) = array {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_nonnull_list(rt, &mut st, items)))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "get", "(I)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let st = lock(state);
        let value = st.collections.lists.get(&handle.0).and_then(|list| list.get(usize::try_from(index).ok()?)).copied().ok_or_else(|| format!("NonNullList index {index} out of bounds"))?;
        Ok(Some(value))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "set", "(ILjava/lang/Object;)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let slot = st.collections.lists.get_mut(&handle.0).and_then(|list| list.get_mut(usize::try_from(index).ok()?)).ok_or_else(|| format!("NonNullList index {index} out of bounds"))?;
        let old = *slot;
        *slot = value;
        Ok(Some(old))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "size", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let size = lock(state).collections.lists.get(&handle.0).map_or(0, Vec::len);
        Ok(Some(JValue::I32(size as i32)))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "clear", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        if let Some(list) = st.collections.lists.get_mut(&handle.0) {
            list.clear();
        }
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let snapshot = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
        let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
        lock(state).collections.iterators.insert(iter_handle.0, (snapshot, 0));
        lock(state).collections.iterator_sources.insert(iter_handle.0, handle.0);
        Ok(Some(JValue::Ref(iter_handle)))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let empty = lock(state).collections.lists.get(&handle.0).is_none_or(Vec::is_empty);
        Ok(Some(JValue::I32(i32::from(empty))))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "add", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).collections.lists.entry(handle.0).or_default().push(value);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, state, count, "net/minecraft/core/NonNullList", "addAll", "(Ljava/util/Collection;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let source = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "NonNullList.addAll source missing".to_owned())?;
        let mut st = lock(state);
        let additions = st.collections.lists.get(&source.0).cloned().unwrap_or_default();
        let list = st.collections.lists.entry(handle.0).or_default();
        let changed = !additions.is_empty();
        list.extend(additions);
        Ok(Some(JValue::I32(i32::from(changed))))
    });



    reg(loader, state, count, "net/minecraft/world/item/Item$Properties", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).object_props.entry(handle.0).or_default().insert("max_stack_size".to_owned(), JValue::I32(64));
        Ok(None)
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/Item", "<init>", "(Lnet/minecraft/world/item/Item$Properties;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        block_properties::initialize_item(loader, state, rt, handle, args.get(1))?;
        Ok(None)
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/BlockItem", "<init>", "(Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/item/Item$Properties;)V", |loader, state, rt, args| {
        let item = recv_handle(args)?;
        let block = args.get(1).and_then(|v| v.as_ref()).filter(|h| !h.is_null())
            .ok_or_else(|| "BlockItem requires a block".to_owned())?;
        block_properties::initialize_item(loader, state, rt, item, args.get(2))?;
        rt.block_item_targets.insert(item.0, block.0);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/BlockItem", "getBlock", "()Lnet/minecraft/world/level/block/Block;", |_, rt, args| {
        let item = recv_handle(args)?;
        let block = rt.block_item_targets.get(&item.0)
            .ok_or_else(|| "BlockItem has no block".to_owned())?;
        Ok(Some(JValue::Ref(ObjHandle(*block))))
    });
    // ItemStack extras
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getComponentsPatch", "()Lnet/minecraft/core/component/DataComponentPatch;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let components = lock(state).item_stack.item_components.get(&handle.0).cloned().unwrap_or_default();
        let patch = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.item_stack.component_patches.insert(patch.0, components.clone());
        st.collections.maps.insert(patch.0, components);
        Ok(Some(JValue::Ref(patch)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getHoverName", "()Lnet/minecraft/network/chat/Component;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = {
            let st = lock(state);
            st.item_stack.item_components.get(&handle.0).and_then(|c| c.get("dc:minecraft:custom_name").copied()).and_then(|v| heap_string(rt, v))
        };
        let text = name.unwrap_or_else(|| {
            let st = lock(state);
            st.item_stack.item_ids.get(&handle.0).and_then(|item| item.as_ref()).and_then(|h| st.data_component_type.data_components.get(&h.0).cloned()).unwrap_or_else(|| "item".to_owned())
        });
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "applyComponents", "(Lnet/minecraft/core/component/DataComponentPatch;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let patch = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "applyComponents patch missing".to_owned())?;
        let incoming = lock(state).collections.maps.get(&patch.0).cloned().unwrap_or_default();
        let mut st = lock(state);
        st.item_stack.component_patches.entry(patch.0).or_insert_with(|| incoming.clone());
        st.item_stack.item_components.entry(handle.0).or_default().extend(incoming);
        let _ = rt;
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getCapability", "(Lnet/neoforged/neoforge/capabilities/ItemCapability;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let capability = args.get(1).copied().unwrap_or(JValue::Null);
        let existing = object_prop_get(&lock(state), handle, "capability_item").as_ref().and_then(|h| lock(state).collections.maps.get(&h.0).and_then(|m| m.get("item_capability")).copied());
        if let Some(value) = existing { return Ok(Some(value)); }
        let cap_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.object_props.entry(cap_handle.0).or_default().insert("capability".to_owned(), capability);
        st.object_props.entry(cap_handle.0).or_default().insert("item_stack".to_owned(), JValue::Ref(handle));
        let map_handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
        let mut m = HashMap::new();
        m.insert("item_capability".to_owned(), JValue::Ref(cap_handle));
        st.collections.maps.insert(map_handle.0, m);
        st.object_props.entry(handle.0).or_default().insert("capability_item".to_owned(), JValue::Ref(map_handle));
        Ok(Some(JValue::Ref(cap_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getCapability", "(Lnet/neoforged/neoforge/capabilities/ItemCapability;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let capability = args.get(1).copied().unwrap_or(JValue::Null);
        let context = args.get(2).copied().unwrap_or(JValue::Null);
        let cap_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(cap_handle.0).or_default();
        props.insert("capability".to_owned(), capability);
        props.insert("context".to_owned(), context);
        props.insert("item_stack".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(cap_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getDamageValue", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(lock(state).item_stack.item_damage.get(&handle.0).copied().unwrap_or(0))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "setDamageValue", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).item_stack.item_damage.insert(handle.0, i32_arg(args, 1)?);
        Ok(None)
    });
    for (name, desc) in [
        ("save", "(Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/nbt/Tag;"),
        ("saveOptional", "(Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/nbt/Tag;"),
    ] {
        reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", name, desc, |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            Ok(Some(nbt_tag_from_stack(loader, state, rt, JValue::Ref(handle))?))
        });
    }
    reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", "save", "(Lnet/minecraft/core/HolderLookup$Provider;Lnet/minecraft/nbt/Tag;)Lnet/minecraft/nbt/Tag;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let source = nbt_tag_from_stack(loader, state, rt, JValue::Ref(handle))?;
        let Some(existing) = args.get(2).and_then(|v| v.as_ref()).filter(|h| !h.is_null()) else {
            return Ok(Some(source));
        };
        loader.invoke_virtual(existing, "merge", "(Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/nbt/CompoundTag;", &[source], rt)?;
        Ok(Some(JValue::Ref(existing)))
    });
    reg_ctx(loader, state, count, "net/minecraft/world/item/ItemStack", "parseOptional", "(Lnet/minecraft/core/HolderLookup$Provider;Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/world/item/ItemStack;", |loader, state, rt, args| {
        let count = match args.get(2).and_then(|v| v.as_ref()).filter(|h| !h.is_null()) {
            Some(tag) => {
                let key = JValue::Ref(rt.heap.alloc_string("count"));
                let numeric = loader.invoke_virtual(tag, "contains", "(Ljava/lang/String;I)Z", &[key, JValue::I32(99)], rt)?;
                if numeric.and_then(JValue::as_i32).unwrap_or(0) != 0 {
                    loader.invoke_virtual(tag, "getInt", "(Ljava/lang/String;)I", &[key], rt)?
                        .and_then(JValue::as_i32)
                        .unwrap_or(0)
                } else {
                    1
                }
            }
            None => 0,
        };
        let mut st = lock(state);
        Ok(Some(alloc_item_stack_with(rt, &mut st, JValue::Null, count)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "split", "(I)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let amount = i32_arg(args, 1)?.max(0);
        let mut st = lock(state);
        let current = st.item_stack.item_stacks.get(&handle.0).copied().unwrap_or(0);
        let take = amount.min(current);
        st.item_stack.item_stacks.insert(handle.0, current - take);
        if let Some(crate_count) = st.item_stack.item_stacks.get_mut(&handle.0) { let _ = crate_count; }
        let item = st.item_stack.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        Ok(Some(alloc_item_stack_with(rt, &mut st, item, take)))
    });
    for field in ["NONE", "THIRD_PERSON_LEFT_HAND", "THIRD_PERSON_RIGHT_HAND", "FIRST_PERSON_LEFT_HAND", "FIRST_PERSON_RIGHT_HAND", "HEAD", "GUI", "GROUND", "FIXED"] {
        let captured = state.clone();
        let field_owned = field.to_owned();
        loader.register_static_field_factory("net/minecraft/world/item/ItemDisplayContext", field, "Lnet/minecraft/world/item/ItemDisplayContext;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).objects.enums.insert(handle.0, (field_owned.clone(), 0));
            JValue::Ref(handle)
        }));
    }
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getDescriptionId", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let item = lock(state).item_stack.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let id = item.as_ref().and_then(|h| lock(state).data_component_type.data_components.get(&h.0).cloned()).unwrap_or_else(|| "item".to_owned());
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("item.{id}")))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getTooltipLines", "(Lnet/minecraft/world/item/Item$TooltipContext;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/item/TooltipFlag;)Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        let name = {
            let st = lock(state);
            st.item_stack.item_ids.get(&handle.0).and_then(|item| item.as_ref()).and_then(|h| st.data_component_type.data_components.get(&h.0).cloned()).unwrap_or_else(|| "item".to_owned())
        };
        let mut st = lock(state);
        let component = alloc_component(rt, name, &mut st);
        st.collections.lists.insert(list.0, vec![component]);
        Ok(Some(JValue::Ref(list)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "isDamageableItem", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let item = lock(state).item_stack.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let damage = {
            let st = lock(state);
            item.as_ref().and_then(|h| st.object_props.get(&h.0)).and_then(|p| p.get("max_damage")).and_then(|v| v.as_i32()).unwrap_or(0)
        };
        Ok(Some(JValue::I32(i32::from(damage > 0))))
    });
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/world/item/crafting/Ingredient", "CONTENTS_STREAM_CODEC", "Lnet/minecraft/network/codec/StreamCodec;", Arc::new(move |rt| {
            let mut st = lock(&captured);
            alloc_stream_codec(rt, &mut st, StreamCodecData::Unit(JValue::Null))
        }));
    }
}

#[cfg(test)]
mod tests;
