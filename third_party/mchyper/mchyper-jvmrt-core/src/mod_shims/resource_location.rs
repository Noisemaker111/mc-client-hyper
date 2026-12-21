//! Shims standing in for `ResourceLocation`, `ResourceKey` and `TagKey`.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) locations: HashMap<i32, (String, String)>,
    pub(super) resource_keys: HashMap<i32, ResourceKeyData>,
    pub(super) interned_keys: HashMap<ResourceKeyData, ObjHandle>,
    pub(super) tag_keys: HashMap<i32, (ObjHandle, ObjHandle)>,
    pub(super) interned_tags: HashMap<(ObjHandle, String, String), ObjHandle>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct ResourceKeyData {
    pub(super) registry: String,
    pub(super) namespace: String,
    pub(super) path: String,
}

pub(super) fn parse_location(text: &str) -> (String, String) {
    let (ns, path) = text.split_once(':').unwrap_or(("minecraft", text));
    (if ns.is_empty() { "minecraft" } else { ns }.to_owned(), path.to_owned())
}

pub(super) fn valid_location(ns: &str, path: &str) -> bool {
    let valid = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-');
    ns.bytes().all(valid) && path.bytes().all(|c| c == b'/' || valid(c))
}

pub(super) fn alloc_location(
    rt: &mut McRuntime,
    state: &mut ShimState,
    namespace: String,
    path: String,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_LOCATION, 2);
    state.resource_location.locations.insert(handle.0, (namespace, path));
    JValue::Ref(handle)
}

pub(super) fn alloc_resource_key(
    rt: &mut McRuntime,
    state: &mut ShimState,
    registry: String,
    namespace: String,
    path: String,
) -> JValue {
    let key = ResourceKeyData { registry, namespace, path };
    if let Some(&handle) = state.resource_location.interned_keys.get(&key) {
        return JValue::Ref(handle);
    }
    let handle = rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_KEY, 0);
    state.resource_location.interned_keys.insert(key.clone(), handle);
    state.resource_location.resource_keys.insert(handle.0, key);
    JValue::Ref(handle)
}

pub(super) fn tag_key(
    rt: &mut McRuntime,
    state: &mut ShimState,
    registry: ObjHandle,
    location: ObjHandle,
) -> Result<JValue, String> {
    if !state.resource_location.resource_keys.contains_key(&registry.0) {
        return Err("TagKey.create expected ResourceKey".to_owned());
    }
    let (namespace, path) = state.resource_location.locations.get(&location.0).cloned()
        .ok_or_else(|| "TagKey.create expected ResourceLocation".to_owned())?;
    let key = (registry, namespace, path);
    let handle = *state.resource_location.interned_tags.entry(key).or_insert_with(|| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_TAG_KEY, 0);
        state.resource_location.tag_keys.insert(handle.0, (registry, location));
        handle
    });
    Ok(JValue::Ref(handle))
}

pub(super) fn tag_registry(rt: &mut McRuntime, state: &mut ShimState, id: &str) -> ObjHandle {
    let (ns, path) = parse_location(id);
    alloc_resource_key(rt, state, "minecraft:root".to_owned(), ns, path).as_ref().unwrap()
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(loader, state, count, "net/minecraft/resources/ResourceLocation", "fromNamespaceAndPath", "(Ljava/lang/String;Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;", |loader, state, rt, args| {
        let namespace = str_arg(rt, args, 0)?;
        let path = str_arg(rt, args, 1)?;
        if !valid_location(&namespace, &path) {
            return Err(loader.implicit_exception("net/minecraft/ResourceLocationException", rt));
        }
        let mut st = lock(state);
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg_ctx(loader, state, count, "net/minecraft/resources/ResourceLocation", "parse", "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;", |loader, state, rt, args| {
        let (namespace, path) = parse_location(&str_arg(rt, args, 0)?);
        if !valid_location(&namespace, &path) {
            return Err(loader.implicit_exception("net/minecraft/ResourceLocationException", rt));
        }
        let mut st = lock(state);
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceLocation", "withDefaultNamespace", "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
        let path = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_location(rt, &mut st, "minecraft".to_owned(), path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceLocation", "getNamespace", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let ns = lock(state).resource_location.locations.get(&handle.0).map(|loc| loc.0.clone())
            .ok_or_else(|| "getNamespace on non-ResourceLocation".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(ns))))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceLocation", "getPath", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let path = lock(state).resource_location.locations.get(&handle.0).map(|loc| loc.1.clone())
            .ok_or_else(|| "getPath on non-ResourceLocation".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(path))))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceLocation", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).resource_location.locations.get(&handle.0)
            .map(|loc| format!("{}:{}", loc.0, loc.1))
            .ok_or_else(|| "toString on non-ResourceLocation".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceLocation", "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|value| value.as_ref());
        let st = lock(state);
        let equal = match (st.resource_location.locations.get(&handle.0), other.and_then(|h| st.resource_location.locations.get(&h.0))) {
            (Some(a), Some(b)) => a == b,
            _ => other == Some(handle),
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    // ---- Shim Pack #3: ResourceKey / Registry / DeferredRegister / DeferredHolder ----
    reg(loader, state, count, "net/minecraft/resources/ResourceKey", "createRegistryKey", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let location = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "createRegistryKey location missing".to_owned())?;
        let mut st = lock(state);
        let (namespace, path) = st.resource_location.locations.get(&location.0).cloned().ok_or_else(|| "createRegistryKey on non-ResourceLocation".to_owned())?;
        Ok(Some(alloc_resource_key(rt, &mut st, "minecraft:root".to_owned(), namespace, path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceKey", "create", "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let registry_key = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "ResourceKey.create registry key missing".to_owned())?;
        let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "ResourceKey.create location missing".to_owned())?;
        let mut st = lock(state);
        let registry = st.resource_location.resource_keys.get(&registry_key.0).map(|key| format!("{}:{}", key.namespace, key.path))
            .ok_or_else(|| "ResourceKey.create on non-ResourceKey".to_owned())?;
        let (namespace, path) = st.resource_location.locations.get(&location.0).cloned().ok_or_else(|| "ResourceKey.create location not ResourceLocation".to_owned())?;
        Ok(Some(alloc_resource_key(rt, &mut st, registry, namespace, path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceKey", "location", "()Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let (namespace, path) = st.resource_location.resource_keys.get(&handle.0).map(|key| (key.namespace.clone(), key.path.clone())).ok_or_else(|| "location on non-ResourceKey".to_owned())?;
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceKey", "registry", "()Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let key = st.resource_location.resource_keys.get(&handle.0).ok_or_else(|| "registry on non-ResourceKey".to_owned())?;
        let (namespace, path) = parse_location(&key.registry);
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceKey", "registryKey", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let key = st.resource_location.resource_keys.get(&handle.0).ok_or_else(|| "registryKey on non-ResourceKey".to_owned())?;
        let (namespace, path) = parse_location(&key.registry);
        Ok(Some(alloc_resource_key(rt, &mut st, "minecraft:root".to_owned(), namespace, path)))
    });
    reg(loader, state, count, "net/minecraft/resources/ResourceKey", "isFor", "(Lnet/minecraft/resources/ResourceKey;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let key = st.resource_location.resource_keys.get(&handle.0).ok_or_else(|| "isFor on non-ResourceKey".to_owned())?;
        let other = args.get(1).and_then(|v| v.as_ref()).and_then(|h| st.resource_location.resource_keys.get(&h.0))
            .ok_or_else(|| "isFor missing registry key".to_owned())?;
        Ok(Some(JValue::I32(i32::from(key.registry == format!("{}:{}", other.namespace, other.path)))))
    });

    // ---- Shim Pack #3: DataComponentType builder / TagKey / tags ----
    reg(loader, state, count, "net/minecraft/tags/TagKey", "create", "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/tags/TagKey;", |state, rt, args| {
        let registry_key = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "TagKey.create registry key missing".to_owned())?;
        let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "TagKey.create location missing".to_owned())?;
        tag_key(rt, &mut lock(state), registry_key, location).map(Some)
    });
    reg(loader, state, count, "net/minecraft/tags/TagKey", "location", "()Lnet/minecraft/resources/ResourceLocation;", |state, _, args| {
        let handle = recv_handle(args)?;
        let location = lock(state).resource_location.tag_keys.get(&handle.0).map(|t| t.1).ok_or_else(|| "TagKey.location on non-TagKey".to_owned())?;
        Ok(Some(JValue::Ref(location)))
    });
    reg(loader, state, count, "net/minecraft/tags/TagKey", "registry", "()Lnet/minecraft/resources/ResourceKey;", |state, _, args| {
        let handle = recv_handle(args)?;
        let registry = lock(state).resource_location.tag_keys.get(&handle.0).map(|t| t.0).ok_or_else(|| "TagKey registry unavailable".to_owned())?;
        Ok(Some(JValue::Ref(registry)))
    });
    for (owner, id) in [
        ("net/minecraft/tags/ItemTags", "minecraft:item"),
        ("net/minecraft/tags/BlockTags", "minecraft:block"),
        ("net/minecraft/tags/FluidTags", "minecraft:fluid"),
    ] {
        reg(loader, state, count, owner, "create", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/tags/TagKey;", move |state, rt, args| {
            let location = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "TagKey.create location missing".to_owned())?;
            let mut st = lock(state);
            let registry = tag_registry(rt, &mut st, id);
            tag_key(rt, &mut st, registry, location).map(Some)
        });
    }
}

#[cfg(test)]
mod tests;
