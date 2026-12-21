//! Shims standing in for registries, `DeferredRegister` and `DeferredHolder`.

use super::*;
use crate::mod_shims::optional::alloc_optional;
use crate::mod_shims::resource_location::{alloc_location, alloc_resource_key, parse_location, valid_location};
use crate::mod_shims::streams::alloc_stream;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) deferred_registers: HashMap<i32, DeferredRegisterData>,
    pub(super) deferred_holders: HashMap<i32, DeferredHolderData>,
    pub(super) registries: HashMap<i32, RegistryData>,
    pub(super) builtins: HashMap<&'static str, JValue>,
}

#[derive(Clone)]
pub(super) struct DeferredRegisterData {
    pub(super) namespace: String,
    pub(super) registry: String,
    pub(super) entries: Vec<ObjHandle>,
}

#[derive(Clone)]
pub(super) struct DeferredHolderData {
    pub(super) namespace: String,
    pub(super) path: String,
    pub(super) registry: String,
    pub(super) supplier: Option<JValue>,
    pub(super) value: Option<JValue>,
    pub(super) bound: bool,
}

#[derive(Default)]
pub(super) struct RegistryData {
    pub(super) id: String,
    pub(super) key: Option<JValue>,
    pub(super) sync: bool,
    // Java uses reference identity for the reverse lookup.
    pub(super) by_value: HashMap<i32, String>,
    pub(super) entries: HashMap<String, JValue>,
    pub(super) order: Vec<String>,
    pub(super) holders: registry_holders::Holders,
}

pub(super) fn builtin_id(id: &str) -> Option<&'static str> {
    include_str!("../builtin_registries_1_21_1.tsv").lines()
        .filter_map(|row| row.rsplit_once('\t').map(|(_, name)| name))
        .find(|name| *name == id)
}

// Generated in registry order by MMT StockRegistries after stock bootstrap.
pub(super) fn stock_blocks() -> impl Iterator<Item = (&'static str, &'static str, &'static str, bool)> {
    include_str!("../block_fields_1_21_1.tsv").lines().map(|row| {
        let (field, rest) = row.split_once('\t').expect("block field");
        let (descriptor, rest) = rest.split_once('\t').expect("block type");
        let (id, air) = rest.split_once('\t').expect("block id");
        (field, descriptor, id, air.parse().expect("block air flag"))
    })
}

pub(super) fn builtin_registry(rt: &mut McRuntime, st: &mut ShimState, id: &'static str) -> JValue {
    if let Some(value) = st.registries.builtins.get(id) {
        return *value;
    }
    let value = alloc_registry(rt, st, id.to_owned());
    st.registries.builtins.insert(id, value);
    if id != "minecraft:root" {
        let data = st.registries.registries.get_mut(&value.as_ref().unwrap().0).unwrap();
        // The stock BlockEntityType constructor runs as Java bytecode and
        // creates its reference before Registry.register binds it.
        data.holders = registry_holders::Holders::builtin(id, id == "minecraft:block_entity_type");
    }
    if id == sound_events::REGISTRY {
        sound_events::install(rt, st, value.as_ref().unwrap());
    }
    if id == "minecraft:block" {
        let data = st.registries.registries.get_mut(&value.as_ref().unwrap().0).unwrap();
        for (_, _, key, air) in stock_blocks() {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0);
            st.block_states.blocks_air.insert(handle.0, air);
            data.order.push(key.to_owned());
            data.entries.insert(key.to_owned(), JValue::Ref(handle));
            data.by_value.insert(handle.0, key.to_owned());
        }
    }
    if id == "minecraft:root" {
        // The two root fields alias one registry. Its entries are the very
        // same objects exposed by the remaining static fields.
        for row in include_str!("../builtin_registries_1_21_1.tsv").lines() {
            let (_, child) = row.rsplit_once('\t').expect("builtin id");
            if child == id {
                continue;
            }
            let entry = builtin_registry(rt, st, child);
            let root = st.registries.registries.get_mut(&value.as_ref().unwrap().0).unwrap();
            root.order.push(child.to_owned());
            root.entries.insert(child.to_owned(), entry);
            root.by_value.insert(entry.as_ref().unwrap().0, child.to_owned());
        }
    }
    value
}

pub(super) fn alloc_registry(
    rt: &mut McRuntime,
    state: &mut ShimState,
    id: String,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0);
    state.registries.registries.insert(
        handle.0,
        RegistryData {
            id,
            ..RegistryData::default()
        },
    );
    JValue::Ref(handle)
}

pub(super) fn alloc_deferred_register_handle(
    rt: &mut McRuntime,
    state: &mut ShimState,
    namespace: String,
    registry_id: String,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DEFERRED_REGISTER, 0);
    let namespace_value = JValue::Ref(rt.heap.alloc_string(namespace.clone()));
    let registry_value = JValue::Ref(rt.heap.alloc_string(registry_id.clone()));
    state.registries.deferred_registers.insert(
        handle.0,
        DeferredRegisterData {
            namespace,
            registry: registry_id,
            entries: Vec::new(),
        },
    );
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("namespace".to_owned(), namespace_value);
    props.insert("registry".to_owned(), registry_value);
    JValue::Ref(handle)
}

pub(super) fn register_deferred_holder(
    rt: &mut McRuntime,
    state: &mut ShimState,
    register: ObjHandle,
    path: String,
    supplier: Option<JValue>,
    value: Option<JValue>,
) -> Result<JValue, String> {
    let (namespace, registry_id) = state
        .registries.deferred_registers
        .get(&register.0)
        .map(|data| (data.namespace.clone(), data.registry.clone()))
        .ok_or_else(|| "DeferredRegister.register on non-register".to_owned())?;
    rt.record_mod_entry(registry_id.clone(), namespace.clone(), path.clone());
    let holder = rt.heap.alloc_instance(SHIM_CLASS_DEFERRED_HOLDER, 0);
    if matches!(registry_id.as_str(), "block" | "blocks" | "minecraft:block")
        && let Some(sup) = supplier
        && !is_null_value(sup)
    {
        rt.registered_block_suppliers
            .push((format!("{namespace}:{path}"), sup));
    }
    state.registries.deferred_holders.insert(
        holder.0,
        DeferredHolderData {
            namespace: namespace.clone(),
            path: path.clone(),
            registry: registry_id.clone(),
            supplier,
            value,
            bound: true,
        },
    );
    if let Some(data) = state.registries.deferred_registers.get_mut(&register.0) {
        data.entries.push(holder);
    }
    // DeferredRegister owns pending suppliers. They are observable via
    // getEntries, but do not become registry values before registration.
    Ok(JValue::Ref(holder))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for key_type in ["java/lang/String", "net/minecraft/resources/ResourceKey", "net/minecraft/resources/ResourceLocation"] {
        let descriptor = format!("(Lnet/minecraft/core/Registry;L{key_type};Ljava/lang/Object;)Ljava/lang/Object;");
        reg_ctx(loader, state, count, "net/minecraft/core/Registry", "register", &descriptor, move |loader, state, rt, args| {
            let [registry, key, value] = args else {
                return Err("Registry.register requires registry, key and value".to_owned().into());
            };
            let handle = |v: JValue| v.as_ref().filter(|h| !h.is_null());
            let Some((registry, key)) = handle(*registry).zip(handle(*key)) else {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            };
            let mut st = lock(state);
            let (ns, path) = match key_type {
                "java/lang/String" => parse_location(&str_arg(rt, args, 1)?),
                "net/minecraft/resources/ResourceKey" => {
                    let data = st.resource_location.resource_keys.get(&key.0).ok_or_else(|| "invalid registry key".to_owned())?;
                    (data.namespace.clone(), data.path.clone())
                }
                _ => st.resource_location.locations.get(&key.0).cloned().ok_or_else(|| "invalid registry location".to_owned())?,
            };
            if !valid_location(&ns, &path) {
                return Err(loader.implicit_exception("net/minecraft/ResourceLocationException", rt));
            }
            let Some(object) = handle(*value) else {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            };
            if !st.registries.registries.contains_key(&registry.0) {
                return Err("unbound registry".to_owned().into());
            }
            if let Err(refusal) = registry_holders::bind_registration(rt, &mut st, registry, &ns, &path, *value) {
                drop(st);
                return Err(registry_holders::refusal_error(loader, rt, refusal));
            }
            let data = st.registries.registries.get_mut(&registry.0).ok_or_else(|| "unbound registry".to_owned())?;
            let id = format!("{ns}:{path}");
            data.order.push(id.clone());
            data.by_value.insert(object.0, id.clone());
            data.entries.insert(id.clone(), *value);
            match data.id.as_str() {
                "minecraft:block" => {
                    rt.direct_blocks.insert(object.0, id.clone());
                    if let Some(builder) = rt.block_state_builders.get(&object.0)
                        && let Some(properties) = rt.state_def_builders.get(builder)
                    {
                        let defaults = rt.block_default_props.get(&object.0).cloned().unwrap_or_default();
                        rt.registered_block_states.insert(id.clone(), crate::mc_thunks::ModdedBlockStateLayout::from_properties(properties, &defaults));
                    }
                }
                "minecraft:item" => { rt.direct_items.insert(id.clone(), object.0); }
                _ => {}
            }
            rt.registry_writes.push((data.id.clone(), id));
            Ok(Some(*value))
        });
    }
    // NeoForge's RegistryBuilder constructs the receiver before setting sync
    // and tracking its key. Separate constructions can have the same key.
    let mapped = "net/minecraft/core/MappedRegistry";
    let base = "net/neoforged/neoforge/registries/BaseMappedRegistry";
    for descriptor in [
        "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;)V",
        "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;Z)V",
    ] {
        reg(loader, state, count, mapped, "<init>", descriptor, |state, _, args| {
            let receiver = recv_handle(args)?;
            let key = args.get(1).and_then(|value| value.as_ref())
                .ok_or_else(|| "MappedRegistry missing key".to_owned())?;
            let lifecycle = args.get(2).copied().ok_or_else(|| "MappedRegistry missing lifecycle".to_owned())?;
            let mut st = lock(state);
            let data = st.resource_location.resource_keys.get(&key.0)
                .ok_or_else(|| "MappedRegistry invalid key".to_owned())?;
            let id = format!("{}:{}", data.namespace, data.path);
            let intrusive = matches!(args.get(3), Some(JValue::I32(flag)) if *flag != 0);
            st.registries.registries.insert(receiver.0, RegistryData {
                id,
                key: Some(JValue::Ref(key)),
                holders: if intrusive {
                    registry_holders::Holders::intrusive()
                } else {
                    registry_holders::Holders::default()
                },
                ..RegistryData::default()
            });
            let props = st.object_props.entry(receiver.0).or_default();
            props.insert("registryLifecycle".to_owned(), lifecycle);
            props.insert("intrusiveHolders".to_owned(), args.get(3).copied().unwrap_or(JValue::I32(0)));
            Ok(None)
        });
    }
    for owner in [mapped, base] {
        reg(loader, state, count, owner, "setSync", "(Z)V", |state, _, args| {
            let receiver = recv_handle(args)?;
            let sync = i32_arg(args, 1)? != 0;
            lock(state).registries.registries.get_mut(&receiver.0)
                .ok_or_else(|| "setSync on unbound registry".to_owned())?.sync = sync;
            Ok(None)
        });
        reg(loader, state, count, owner, "doesSync", "()Z", |state, _, args| {
            let receiver = recv_handle(args)?;
            let sync = lock(state).registries.registries.get(&receiver.0)
                .ok_or_else(|| "doesSync on unbound registry".to_owned())?.sync;
            Ok(Some(JValue::I32(i32::from(sync))))
        });
    }
    for owner in [mapped, base, "net/minecraft/core/Registry", "net/minecraft/core/DefaultedRegistry"] {
        reg(loader, state, count, owner, "key", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let data = st.registries.registries.get(&handle.0).ok_or_else(|| "key on unbound registry".to_owned())?;
            if let Some(key) = data.key {
                return Ok(Some(key));
            }
            let (ns, path) = parse_location(&data.id);
            Ok(Some(alloc_resource_key(rt, &mut st, "minecraft:root".to_owned(), ns, path)))
        });
    }
    for owner in ["net/minecraft/core/Registry", "net/minecraft/core/DefaultedRegistry", mapped] {
        reg(loader, state, count, owner, "get", "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;", |state, _rt, args| {
            let registry = recv_handle(args)?;
            let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Registry.get location missing".to_owned())?;
            let st = lock(state);
            let key_text = st.resource_location.locations.get(&location.0).map(|(ns, path)| format!("{ns}:{path}")).ok_or_else(|| "Registry.get location not ResourceLocation".to_owned())?;
            let found = st.registries.registries.get(&registry.0).and_then(|reg| reg.entries.get(&key_text)).copied();
            Ok(Some(found.unwrap_or(JValue::Null)))
        });
        reg(loader, state, count, owner, "containsKey", "(Lnet/minecraft/resources/ResourceLocation;)Z", |state, _rt, args| {
            let registry = recv_handle(args)?;
            let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Registry.containsKey location missing".to_owned())?;
            let st = lock(state);
            let key_text = st.resource_location.locations.get(&location.0).map(|(ns, path)| format!("{ns}:{path}")).unwrap_or_default();
            let found = st.registries.registries.get(&registry.0).is_some_and(|reg| reg.entries.contains_key(&key_text));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "containsValue", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let registry = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.registries.registries.get(&registry.0).is_some_and(|reg| {
                reg.entries.values().any(|value| values_equal(rt, &st, *value, needle))
            });
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "getKey", "(Ljava/lang/Object;)Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
            let registry = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let key_text = st.registries.registries.get(&registry.0).and_then(|reg| {
                needle.as_ref().and_then(|h| reg.by_value.get(&h.0)).cloned().or_else(|| {
                    reg.order.iter().find(|key| reg.entries.get(*key) == Some(&needle)).cloned()
                })
            });
            match key_text {
                Some(text) => {
                    let (ns, path) = text.split_once(':').map(|(ns, path)| (ns.to_owned(), path.to_owned())).unwrap_or(("minecraft".to_owned(), text));
                    Ok(Some(alloc_location(rt, &mut st, ns, path)))
                }
                None => {
                    // Unregistered values still need a stable key; derive it
                    // from the object's own id/name properties when present.
                    let derived = needle
                        .as_ref()
                        .and_then(|h| st.object_props.get(&h.0))
                        .and_then(|props| props.get("id").or_else(|| props.get("registry_name")).or_else(|| props.get("name")))
                        .and_then(|value| heap_string(rt, *value));
                    let key = derived.unwrap_or_else(|| "minecraft:air".to_owned());
                    let (ns, path) = key
                        .split_once(':')
                        .map(|(ns, path)| (ns.to_owned(), path.to_owned()))
                        .unwrap_or(("minecraft".to_owned(), key));
                    Ok(Some(alloc_location(rt, &mut st, ns, path)))
                }
            }
        });
        reg(loader, state, count, owner, "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
            let registry = recv_handle(args)?;
            let items: Vec<JValue> = lock(state).registries.registries.get(&registry.0).map(|reg| reg.order.iter().filter_map(|key| reg.entries.get(key).copied()).collect()).unwrap_or_default();
            let mut st = lock(state);
            Ok(Some(alloc_stream(rt, &mut st, items)))
        });
        reg(loader, state, count, owner, "getTag", "(Lnet/minecraft/tags/TagKey;)Ljava/util/Optional;", |state, rt, _| {
            let mut st = lock(state);
            Ok(Some(alloc_optional(rt, &mut st, None)))
        });
        reg(loader, state, count, owner, "wrapAsHolder", "(Ljava/lang/Object;)Lnet/minecraft/core/Holder;", |_, _, args| {
            Ok(Some(args.get(1).copied().unwrap_or(JValue::Null)))
        });
    }
    reg(loader, state, count, "net/minecraft/core/DefaultedRegistry", "getTagOrEmpty", "(Lnet/minecraft/tags/TagKey;)Ljava/lang/Iterable;", |state, rt, _| {
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).collections.lists.insert(list_handle.0, Vec::new());
        Ok(Some(JValue::Ref(list_handle)))
    });

    for owner in [
        "net/minecraft/core/RegistryAccess",
        "net/minecraft/core/RegistryAccess$Frozen",
    ] {
        reg(loader, state, count, owner, "registryOrThrow", "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;", |state, rt, args| {
            let access = recv_handle(args)?;
            let key = args.get(1).and_then(|value| value.as_ref()).ok_or_else(|| "RegistryAccess.registryOrThrow key missing".to_owned())?;
            let mut st = lock(state);
            let key_data = st.resource_location.resource_keys.get(&key.0).cloned().ok_or_else(|| "RegistryAccess.registryOrThrow key not ResourceKey".to_owned())?;
            let registry_id = format!("{}:{}", key_data.namespace, key_data.path);
            let prop_key = format!("registry:{registry_id}");
            if let Some(existing) = st.object_props.get(&access.0).and_then(|props| props.get(&prop_key)).copied() {
                return Ok(Some(existing));
            }
            let value = if let Some(id) = builtin_id(&registry_id) {
                builtin_registry(rt, &mut st, id)
            } else {
                let existing_handle = st.registries.registries.iter().find(|(_, data)| data.id == registry_id).map(|(handle, _)| *handle);
                match existing_handle {
                    Some(handle) => JValue::Ref(ObjHandle(handle)),
                    None => alloc_registry(rt, &mut st, registry_id),
                }
            };
            st.object_props.entry(access.0).or_default().insert(prop_key, value);
            Ok(Some(value))
        });
    }

    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "create", "(Lnet/minecraft/core/Registry;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", |state, rt, args| {
        let registry = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "DeferredRegister.create registry missing".to_owned())?;
        let namespace = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let registry_id = st.registries.registries.get(&registry.0).map(|reg| reg.id.clone())
            .ok_or_else(|| "DeferredRegister.create unbound registry".to_owned())?;
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "create", "(Lnet/minecraft/resources/ResourceKey;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", |state, rt, args| {
        let resource_key = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "DeferredRegister.create key missing".to_owned())?;
        let namespace = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let registry_id = st.resource_location.resource_keys.get(&resource_key.0).map(|key| format!("{}:{}", key.namespace, key.path))
            .ok_or_else(|| "DeferredRegister.create invalid registry key".to_owned())?;
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "create", "(Lnet/minecraft/resources/ResourceLocation;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", |state, rt, args| {
        let loc = args.first().and_then(|v| v.as_ref());
        let namespace = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let registry_id = loc
            .and_then(|h| st.resource_location.locations.get(&h.0))
            .map(|(ns, p)| format!("{ns}:{p}"))
            .unwrap_or_else(|| "minecraft:registry".to_owned());
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id)))
    });
    for desc in [
        "(Lnet/minecraft/resources/ResourceKey;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$DataComponents;",
        "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$DataComponents;",
    ] {
        reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "createDataComponents", desc, |state, rt, args| {
            let namespace = if args.len() >= 2 {
                str_arg(rt, args, 1)?
            } else {
                str_arg(rt, args, 0)?
            };
            let mut st = lock(state);
            Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, "minecraft:data_component_type".to_owned())))
        });
    }
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "createEntities", "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Entities;", |state, rt, args| {
        let namespace = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, "minecraft:entity_type".to_owned())))
    });
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "makeRegistry", "(Ljava/util/function/Consumer;)Lnet/minecraft/core/Registry;", |state, rt, args| {
        let register = recv_handle(args)?;
        let mut st = lock(state);
        let reg_id = st
            .registries.deferred_registers
            .get(&register.0)
            .map(|d| d.registry.clone())
            .unwrap_or_else(|| "minecraft:registry".to_owned());
        Ok(Some(alloc_registry(rt, &mut st, reg_id)))
    });
    for (method, registry_id) in [("createBlocks", "minecraft:block"), ("createItems", "minecraft:item")] {
        reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", method, "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", move |state, rt, args| {
            let namespace = str_arg(rt, args, 0)?;
            let mut st = lock(state);
            Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id.to_owned())))
        });
        let desc = if method == "createBlocks" {
            "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Blocks;"
        } else {
            "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Items;"
        };
        reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", method, desc, move |state, rt, args| {
            let namespace = str_arg(rt, args, 0)?;
            let mut st = lock(state);
            Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id.to_owned())))
        });
    }
    for owner in [
        "net/neoforged/neoforge/registries/DeferredRegister",
        "net/neoforged/neoforge/registries/DeferredRegister$DataComponents",
        "net/neoforged/neoforge/registries/DeferredRegister$Entities",
    ] {
        for desc in [
            "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
            "(Ljava/lang/String;Ljava/util/function/Function;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
        ] {
            reg(loader, state, count, owner, "register", desc, |state, rt, args| {
                let register = recv_handle(args)?;
                let path = str_arg(rt, args, 1)?;
                let supplier = args.get(2).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let holder = register_deferred_holder(rt, &mut st, register, path, Some(supplier), None)?;
                Ok(Some(holder))
            });
        }
        reg(loader, state, count, owner, "register", "(Lnet/neoforged/bus/api/IEventBus;)V", |_, _, _| Ok(None));
    }
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister$DataComponents", "registerComponentType", "(Ljava/lang/String;Ljava/util/function/UnaryOperator;)Lnet/neoforged/neoforge/registries/DeferredHolder;", |state, rt, args| {
        let register = recv_handle(args)?;
        let path = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let val = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(val))?))
    });
    for (owner, holder_owner, simple_method, props_type, default_factory) in [
        (
            "net/neoforged/neoforge/registries/DeferredRegister$Items",
            "net/neoforged/neoforge/registries/DeferredItem",
            "registerSimpleItem",
            "Lnet/minecraft/world/item/Item$Properties;",
            "item",
        ),
        (
            "net/neoforged/neoforge/registries/DeferredRegister$Blocks",
            "net/neoforged/neoforge/registries/DeferredBlock",
            "registerSimpleBlock",
            "Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;",
            "block",
        ),
    ] {
        let register_desc = format!("(Ljava/lang/String;Ljava/util/function/Supplier;)L{holder_owner};");
        let simple_desc = format!("(Ljava/lang/String;)L{holder_owner};");
        let simple_props_desc = format!("(Ljava/lang/String;{props_type})L{holder_owner};");
        let simple_supplier_desc = format!("(Ljava/lang/String;Ljava/util/function/Supplier;)L{holder_owner};");
        reg(loader, state, count, owner, "register", &register_desc, move |state, rt, args| {
            let register = recv_handle(args)?;
            let path = str_arg(rt, args, 1)?;
            let supplier = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            Ok(Some(register_deferred_holder(rt, &mut st, register, path, Some(supplier), None)?))
        });
        for desc in [&simple_desc, &simple_props_desc] {
            reg(loader, state, count, owner, simple_method, desc, move |state, rt, args| {
                let register = recv_handle(args)?;
                let path = str_arg(rt, args, 1)?;
                let mut st = lock(state);
                let value = if default_factory == "item" {
                    JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0))
                } else {
                    let block_handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0);
                    st.block_states.blocks_air.insert(block_handle.0, false);
                    JValue::Ref(block_handle)
                };
                Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(value))?))
            });
        }
        reg(loader, state, count, owner, simple_method, &simple_supplier_desc, move |state, rt, args| {
            let register = recv_handle(args)?;
            let path = str_arg(rt, args, 1)?;
            let supplier = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            Ok(Some(register_deferred_holder(rt, &mut st, register, path, Some(supplier), None)?))
        });
        reg(loader, state, count, owner, "getEntries", "()Ljava/util/Collection;", |state, rt, args| {
            let register = recv_handle(args)?;
            let entries: Vec<JValue> = lock(state).registries.deferred_registers.get(&register.0).map(|data| data.entries.iter().map(|handle| JValue::Ref(*handle)).collect()).unwrap_or_default();
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            lock(state).collections.lists.insert(list_handle.0, entries);
            Ok(Some(JValue::Ref(list_handle)))
        });
        reg(loader, state, count, owner, "get", "()Ljava/util/function/Supplier;", |_, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "register", "(Lnet/neoforged/bus/api/IEventBus;)V", |_, _, _| Ok(None));
    }
    for owner in [
        "net/neoforged/neoforge/registries/DeferredRegister$Items",
        "net/neoforged/neoforge/registries/DeferredRegister",
    ] {
        for desc in [
            "(Ljava/lang/String;Ljava/util/function/Function;)Lnet/neoforged/neoforge/registries/DeferredItem;",
            "(Ljava/lang/String;Ljava/util/function/Function;Lnet/minecraft/world/item/Item$Properties;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        ] {
            reg(loader, state, count, owner, "registerItem", desc, |state, rt, args| {
                let register = recv_handle(args)?;
                let path = str_arg(rt, args, 1)?;
                let mut st = lock(state);
                let item_val = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0));
                Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(item_val))?))
            });
        }
        for desc in [
            "(Lnet/minecraft/core/Holder;)Lnet/neoforged/neoforge/registries/DeferredItem;",
            "(Lnet/minecraft/core/Holder;Lnet/minecraft/world/item/Item$Properties;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        ] {
            reg(loader, state, count, owner, "registerSimpleBlockItem", desc, |state, rt, args| {
                let register = recv_handle(args)?;
                let block_holder = args
                    .get(1)
                    .and_then(|v| v.as_ref())
                    .ok_or_else(|| "registerSimpleBlockItem block holder missing".to_owned())?;
                let mut st = lock(state);
                let path = st
                    .registries.deferred_holders
                    .get(&block_holder.0)
                    .map(|data| data.path.clone())
                    .ok_or_else(|| "registerSimpleBlockItem unknown block holder".to_owned())?;
                let item_val = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0));
                Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(item_val))?))
            });
        }
    }
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "register", "(Lnet/neoforged/bus/api/IEventBus;)V", |_, _, _| Ok(None));
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "getEntries", "()Ljava/util/Collection;", |state, rt, args| {
        let register = recv_handle(args)?;
        let entries: Vec<JValue> = lock(state).registries.deferred_registers.get(&register.0).map(|data| data.entries.iter().map(|handle| JValue::Ref(*handle)).collect()).unwrap_or_default();
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).collections.lists.insert(list_handle.0, entries);
        Ok(Some(JValue::Ref(list_handle)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/registries/DeferredRegister", "get", "()Ljava/util/function/Supplier;", |_, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::Ref(handle)))
    });
    for owner in [
        "net/neoforged/neoforge/registries/DeferredHolder",
        "net/neoforged/neoforge/registries/DeferredItem",
        "net/neoforged/neoforge/registries/DeferredBlock",
    ] {
        loader.restrict_shim_receiver(owner, &["get", "value", "isBound", "getId", "getKey"], SHIM_CLASS_DEFERRED_HOLDER);
        reg_ctx(loader, state, count, owner, "get", "()Ljava/lang/Object;", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let data = lock(state).registries.deferred_holders.get(&handle.0).cloned().ok_or_else(|| format!("{owner}.get on non-holder"))?;
            if let Some(value) = data.value {
                return Ok(Some(value));
            }
            if let Some(supplier) = data.supplier {
                let value = invoke_supplier(loader, rt, supplier)?;
                if let Some(holder) = lock(state).registries.deferred_holders.get_mut(&handle.0) {
                    holder.value = Some(value);
                }
                return Ok(Some(value));
            }
            Ok(Some(JValue::Null))
        });
        reg_ctx(loader, state, count, owner, "value", "()Ljava/lang/Object;", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let data = lock(state).registries.deferred_holders.get(&handle.0).cloned().ok_or_else(|| format!("{owner}.value on non-holder"))?;
            if let Some(value) = data.value {
                return Ok(Some(value));
            }
            if let Some(supplier) = data.supplier {
                let value = invoke_supplier(loader, rt, supplier)?;
                if let Some(holder) = lock(state).registries.deferred_holders.get_mut(&handle.0) {
                    holder.value = Some(value);
                }
                return Ok(Some(value));
            }
            Ok(Some(JValue::Null))
        });
        reg(loader, state, count, owner, "isBound", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let bound = lock(state).registries.deferred_holders.get(&handle.0).is_some_and(|data| data.bound || data.value.is_some());
            Ok(Some(JValue::I32(i32::from(bound))))
        });
        reg(loader, state, count, owner, "getId", "()Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (namespace, path) = lock(state).registries.deferred_holders.get(&handle.0).map(|data| (data.namespace.clone(), data.path.clone())).ok_or_else(|| "DeferredHolder.getId on non-holder".to_owned())?;
            let mut st = lock(state);
            Ok(Some(alloc_location(rt, &mut st, namespace, path)))
        });
        reg(loader, state, count, owner, "getKey", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let data = lock(state).registries.deferred_holders.get(&handle.0).cloned().ok_or_else(|| "DeferredHolder.getKey on non-holder".to_owned())?;
            let mut st = lock(state);
            Ok(Some(alloc_resource_key(rt, &mut st, data.registry, data.namespace, data.path)))
        });
    }
}

#[cfg(test)]
mod tests;
