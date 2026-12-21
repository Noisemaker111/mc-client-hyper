//! Shims standing in for FML / NeoForge mod containers, config, events, distribution and payload handling.

use super::*;
use crate::mod_shims::futures::alloc_completed_future;
use crate::mod_shims::item_stack::empty_item_stack;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) event_bus_listeners: HashMap<i32, Vec<JValue>>,
    pub(super) minecraft_objects: HashMap<String, JValue>,
    pub(super) mod_list: Option<JValue>,
    pub(super) distributions: [Option<ObjHandle>; 2],
}

pub(super) fn distribution(st: &mut ShimState, rt: &mut McRuntime, ordinal: usize) -> JValue {
    let handle = *st.mod_loading.distributions[ordinal].get_or_insert_with(|| {
        rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_DIST, 0)
    });
    st.objects.enums.entry(handle.0).or_insert_with(|| {
        (["CLIENT", "DEDICATED_SERVER"][ordinal].to_owned(), ordinal as i32)
    });
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, "net/neoforged/fml/ModList", "get", "()Lnet/neoforged/fml/ModList;", |state, rt, _| {
        let mut st = lock(state);
        if st.mod_loading.mod_list.is_none() {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_MOD_LIST, 0);
            st.mod_loading.mod_list = Some(JValue::Ref(handle));
        }
        Ok(Some(st.mod_loading.mod_list.unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "net/neoforged/fml/ModList", "getAllScanData", "()Ljava/util/List;", |state, rt, _| {
        let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).collections.lists.insert(list.0, Vec::new());
        Ok(Some(JValue::Ref(list)))
    });
    reg(loader, state, count, "net/neoforged/fml/ModList", "getModFileById", "(Ljava/lang/String;)Lnet/neoforged/neoforgespi/language/IModFileInfo;", |_, rt, _| {
        Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
    });
    reg(loader, state, count, "net/neoforged/neoforgespi/language/IModFileInfo", "getFile", "()Lnet/neoforged/neoforgespi/locating/IModFile;", |_, rt, _| {
        Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
    });
    reg(loader, state, count, "net/neoforged/neoforgespi/locating/IModFile", "getScanResult", "()Lnet/neoforged/neoforgespi/language/ModFileScanData;", |_, rt, _| {
        Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
    });
    reg(loader, state, count, "net/neoforged/neoforgespi/language/ModFileScanData", "getAnnotations", "()Ljava/util/Set;", |state, rt, _| {
        let set = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).collections.sets.insert(set.0, Vec::new());
        Ok(Some(JValue::Ref(set)))
    });
    for (field, relative) in [
        ("CONFIGDIR", "config"),
        ("DEFAULTCONFIGSDIR", "defaultconfigs"),
        ("FMLCONFIG", "config/fml.toml"),
        ("GAMEDIR", ""),
        ("MODSDIR", "mods"),
    ] {
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/neoforged/fml/loading/FMLPaths", field, "Lnet/neoforged/fml/loading/FMLPaths;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                set_object_prop(&mut lock(&captured), handle, "relative", JValue::Ref(rt.heap.alloc_string(relative)));
                JValue::Ref(handle)
            }),
        );
    }
    reg_ctx(loader, state, count, "net/neoforged/fml/loading/FMLPaths", "get", "()Ljava/nio/file/Path;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let cached = object_prop_get(&st, handle, "absolutePath");
        if !is_null_value(cached) { return Ok(Some(cached)); }
        let relative = heap_string(rt, object_prop_get(&st, handle, "relative")).ok_or_else(|| "unknown FML path".to_owned())?;
        let mut path = match &loader.isolated_root {
            Some(root) => root.clone(),
            None => std::env::current_dir().map_err(|err| err.to_string())?,
        };
        for component in relative.split('/').filter(|s| !s.is_empty()) { path.push(component); }
        let text = path.into_os_string().into_string().map_err(|_| "non-Unicode FML path".to_owned())?;
        let value = path_operations::alloc_path(&mut st, rt, text);
        set_object_prop(&mut st, handle, "absolutePath", value);
        Ok(Some(value))
    });
    loader.register_static_field(
        "net/neoforged/fml/loading/FMLEnvironment",
        "production",
        "Z",
        JValue::I32(1),
    );
    reg(loader, state, count, "net/neoforged/bus/api/IEventBus", "addListener", "(Ljava/util/function/Consumer;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let listener = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).mod_loading.event_bus_listeners.entry(handle.0).or_default().push(listener);
        Ok(None)
    });
    for (desc, idx) in [
        ("(Lnet/neoforged/bus/api/EventPriority;Ljava/util/function/Consumer;)V", 2_usize),
        ("(ZLjava/util/function/Consumer;)V", 2),
        ("(Ljava/lang/Class;Ljava/util/function/Consumer;)V", 2),
        ("(Lnet/neoforged/bus/api/EventPriority;ZLjava/util/function/Consumer;)V", 3),
        ("(Lnet/neoforged/bus/api/EventPriority;Ljava/lang/Class;Ljava/util/function/Consumer;)V", 3),
        ("(ZLjava/lang/Class;Ljava/util/function/Consumer;)V", 3),
        ("(Lnet/neoforged/bus/api/EventPriority;ZLjava/lang/Class;Ljava/util/function/Consumer;)V", 4),
    ] {
        reg(loader, state, count, "net/neoforged/bus/api/IEventBus", "addListener", desc, move |state, _, args| {
            let handle = recv_handle(args)?;
            let listener = args.get(idx).copied().unwrap_or(JValue::Null);
            lock(state).mod_loading.event_bus_listeners.entry(handle.0).or_default().push(listener);
            Ok(None)
        });
    }
    reg(loader, state, count, "net/neoforged/bus/api/IEventBus", "register", "(Ljava/lang/Object;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let listener = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).mod_loading.event_bus_listeners.entry(handle.0).or_default().push(listener);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/bus/api/IEventBus", "post", "(Lnet/neoforged/bus/api/Event;)Lnet/neoforged/bus/api/Event;", |_, _, args| {
        Ok(Some(args.get(1).copied().unwrap_or(JValue::Null)))
    });
    // Network payloads
    reg(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "player", "()Lnet/minecraft/world/entity/player/Player;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "player");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let player = rt.heap.alloc_instance(SHIM_CLASS_PLAYER, 0);
        let mut st = lock(state);
        st.object_props.entry(player.0).or_default();
        st.object_props.entry(handle.0).or_default().insert("player".to_owned(), JValue::Ref(player));
        Ok(Some(JValue::Ref(player)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "level", "()Lnet/minecraft/world/level/Level;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let level = st.mod_loading.minecraft_objects.get("player_level").copied().unwrap_or_else(|| { let h = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0); st.mod_loading.minecraft_objects.insert("player_level".to_owned(), JValue::Ref(h)); JValue::Ref(h) });
        st.object_props.entry(handle.0).or_default().insert("level".to_owned(), level);
        Ok(Some(level))
    });
    reg_ctx(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "enqueueWork", "(Ljava/lang/Runnable;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let runnable = args.get(1).copied().unwrap_or(JValue::Null);
        if let Some(runnable_handle) = runnable.as_ref() {
            if loader.lambda_of(runnable_handle).is_some() {
                invoke_object_method(loader, rt, runnable, "run", "()V", &[])?;
            } else {
                let count = object_prop_int(&lock(state), handle, "work_items", 0) + 1;
                lock(state).object_props.entry(handle.0).or_default().insert("work_items".to_owned(), JValue::I32(count));
            }
        }
        Ok(None)
    });
    // ModConfigSpec$Builder and ModConfigSpec$*Value are pure Java in
    // NeoForge's platform library jar and lift cleanly via PlatformClassIndex.
    // FML / mod loading / events
    for container_owner in [
        "net/neoforged/fml/ModContainer",
        "net/neoforged/fml/javafmlmod/FMLModContainer",
    ] {
        reg(loader, state, count, container_owner, "getEventBus", "()Lnet/neoforged/bus/api/IEventBus;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "event_bus");
            if !is_null_value(existing) { return Ok(Some(existing)); }
            let bus = rt.heap.alloc_instance(SHIM_CLASS_EVENT_BUS, 0);
            let mut st = lock(state);
            st.mod_loading.event_bus_listeners.entry(bus.0).or_default();
            st.object_props.entry(handle.0).or_default().insert("event_bus".to_owned(), JValue::Ref(bus));
            Ok(Some(JValue::Ref(bus)))
        });
        for ep_desc in [
            "(Ljava/lang/Class;Lnet/neoforged/fml/IExtensionPoint;)V",
            "(Ljava/lang/Class;Ljava/util/function/Supplier;)V",
        ] {
            reg(loader, state, count, container_owner, "registerExtensionPoint", ep_desc, |_, _, _| {
                Ok(None)
            });
        }
    }
    let config_type = "net/neoforged/fml/config/ModConfig$Type";
    let scopes = ["COMMON", "CLIENT", "SERVER", "STARTUP"];
    for (ordinal, field) in scopes.into_iter().enumerate() {
        let captured = state.clone();
        let field_owned = field.to_owned();
        loader.register_static_field_factory(
            config_type,
            field,
            "Lnet/neoforged/fml/config/ModConfig$Type;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_CONFIG_TYPE, 0);
                let mut st = lock(&captured);
                st.objects.enums.insert(handle.0, (field_owned.clone(), ordinal as i32));
                st.object_props.entry(handle.0).or_default().insert(
                    "enum_name".to_owned(),
                    JValue::Ref(rt.heap.alloc_string(field_owned.clone())),
                );
                JValue::Ref(handle)
            }),
        );
    }
    reg(loader, state, count, config_type, "ordinal", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let ordinal = lock(state).objects.enums.get(&handle.0).ok_or("unknown config type")?.1;
        Ok(Some(JValue::I32(ordinal)))
    });
    reg_ctx(loader, state, count, config_type, "values", "()[Lnet/neoforged/fml/config/ModConfig$Type;", move |loader, _, rt, _| {
        let values = scopes.map(|name| loader.resolve_static_field_shim(config_type, name, "Lnet/neoforged/fml/config/ModConfig$Type;", rt));
        let values = values.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| "missing config type".to_owned())?;
        Ok(Some(alloc_object_array(rt, &values)))
    });
    reg(loader, state, count, "net/neoforged/fml/ModContainer", "registerConfig", "(Lnet/neoforged/fml/config/ModConfig$Type;Lnet/neoforged/fml/config/IConfigSpec;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let config_type = args.get(1).copied().unwrap_or(JValue::Null);
        let spec = args.get(2).copied().unwrap_or(JValue::Null);
        let (mod_id, is_server) = {
            let st = lock(state);
            let mod_id = st
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("mod_id"))
                .copied()
                .and_then(|value| heap_string(rt, value))
                .or_else(|| rt.active_mod_id.clone())
                .unwrap_or_else(|| "mod".to_owned());
            let is_server = config_type
                .as_ref()
                .and_then(|config_handle| st.objects.enums.get(&config_handle.0).map(|(name, _)| name.clone()))
                .as_deref()
                == Some("SERVER");
            (mod_id, is_server)
        };
        if is_server {
            rt.record_server_config(format!("{mod_id}-server.toml"));
        }
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("config_type".to_owned(), config_type);
        props.insert("config_spec".to_owned(), spec);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/fml/ModContainer", "registerConfig", "(Lnet/neoforged/fml/config/ModConfig$Type;Lnet/neoforged/fml/config/IConfigSpec;Ljava/lang/String;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let config_type = args.get(1).copied().unwrap_or(JValue::Null);
        let spec = args.get(2).copied().unwrap_or(JValue::Null);
        let file_name = str_arg(rt, args, 3)?;
        let is_server = {
            let st = lock(state);
            config_type
                .as_ref()
                .and_then(|config_handle| st.objects.enums.get(&config_handle.0).map(|(name, _)| name.clone()))
                .as_deref()
                == Some("SERVER")
        };
        if is_server {
            rt.record_server_config(file_name);
        }
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("config_type".to_owned(), config_type);
        props.insert("config_spec".to_owned(), spec);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/fml/ModLoadingContext", "get", "()Lnet/neoforged/fml/ModLoadingContext;", |state, rt, _| {
        let mut st = lock(state);
        if let Some(existing) = st.object_props.get(&0).and_then(|p| p.get("mod_loading_context")).copied() {
            return Ok(Some(existing));
        }
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_MOD_CONTEXT, 0);
        st.object_props.entry(0).or_default().insert("mod_loading_context".to_owned(), JValue::Ref(handle));
        st.object_props.entry(handle.0).or_default();
        Ok(Some(JValue::Ref(handle)))
    });
    let dist = "net/neoforged/api/distmarker/Dist";
    for (owner, field, ordinal) in [
        (dist, "CLIENT", 0),
        (dist, "DEDICATED_SERVER", 1),
        ("net/neoforged/fml/loading/FMLEnvironment", "dist", 1),
    ] {
        let captured = state.clone();
        loader.register_static_field_factory(
            owner, field, "Lnet/neoforged/api/distmarker/Dist;",
            Arc::new(move |rt| distribution(&mut lock(&captured), rt, ordinal)),
        );
    }
    for (method, ordinal) in [("isClient", 0), ("isDedicatedServer", 1)] {
        reg(loader, state, count, dist, method, "()Z", move |state, _, args| {
            let handle = recv_handle(args)?;
            let matches = lock(state).mod_loading.distributions[ordinal] == Some(handle);
            Ok(Some(JValue::I32(i32::from(matches))))
        });
    }
    reg(loader, state, count, dist, "ordinal", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let ordinal = lock(state).objects.enums.get(&handle.0).ok_or("missing distribution".to_owned())?.1;
        Ok(Some(JValue::I32(ordinal)))
    });
    reg(loader, state, count, "net/neoforged/fml/loading/FMLLoader", "getDist", "()Lnet/neoforged/api/distmarker/Dist;", |state, rt, _| {
        Ok(Some(distribution(&mut lock(state), rt, 1)))
    });
    reg(loader, state, count, "net/neoforged/fml/loading/FMLLoader", "isProduction", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(1)))
    });
    for owner in ["net/neoforged/fml/config/ModConfig", "net/neoforged/fml/event/config/ModConfigEvent"] {
        reg(loader, state, count, owner, "getType", "()Lnet/neoforged/fml/config/ModConfig$Type;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "config_type")))
        });
    }
    // common NeoForge event/mod event objects
    for owner in [
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$LeftClickBlock",
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
    ] {
        for (method, desc) in [
            ("getPos", "()Lnet/minecraft/core/BlockPos;"),
            ("getFace", "()Lnet/minecraft/core/Direction;"),
            ("getLevel", "()Lnet/minecraft/world/level/Level;"),
            ("getEntity", "()Lnet/minecraft/world/entity/player/Player;"),
            ("getItemStack", "()Lnet/minecraft/world/item/ItemStack;"),
            ("getHand", "()Lnet/minecraft/world/InteractionHand;"),
            ("getUseBlock", "()Lnet/minecraft/world/InteractionResult;"),
            ("getUseItem", "()Lnet/minecraft/world/InteractionResult;"),
            ("setCanceled", "(Z)V"),
        ] {
            reg(loader, state, count, owner, method, desc, move |state, rt, args| {
                let handle = recv_handle(args)?;
                if method == "setCanceled" {
                    let canceled = bool_arg(args, 1);
                    lock(state).object_props.entry(handle.0).or_default().insert("canceled".to_owned(), JValue::I32(i32::from(canceled)));
                    return Ok(None);
                }
                let existing = object_prop_get(&lock(state), handle, "event_data");
                let map = existing.as_ref().and_then(|h| lock(state).collections.maps.get(&h.0).cloned()).unwrap_or_default();
                if let Some(value) = map.get(method).copied() {
                    return Ok(Some(value));
                }
                match method {
                    "getLevel" => {
                        let mut st = lock(state);
                        let level = st.mod_loading.minecraft_objects.get("player_level").copied().unwrap_or_else(|| { let h = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0); st.mod_loading.minecraft_objects.insert("player_level".to_owned(), JValue::Ref(h)); JValue::Ref(h) });
                        Ok(Some(level))
                    }
                    "getEntity" => {
                        let player = rt.heap.alloc_instance(SHIM_CLASS_PLAYER, 0);
                        lock(state).object_props.entry(player.0).or_default();
                        Ok(Some(JValue::Ref(player)))
                    }
                    "getItemStack" => {
                        let mut st = lock(state);
                        Ok(Some(empty_item_stack(rt, &mut st)))
                    }
                    _ => Ok(Some(JValue::Null)),
                }
            });
        }
        reg(loader, state, count, owner, "isCanceled", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(i32::from(object_prop_int(&lock(state), handle, "canceled", 0) != 0))))
        });
    }
    reg(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "flow", "()Lnet/minecraft/network/protocol/PacketFlow;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "flow");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).objects.enums.insert(out.0, ("CLIENTBOUND".to_owned(), 0));
        set_object_prop(&mut lock(state), handle, "flow", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    for (owner, method, desc) in [
        ("net/neoforged/neoforge/network/event/RegisterPayloadHandlersEvent", "registrar", "(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
        ("net/neoforged/neoforge/network/registration/PayloadRegistrar", "versioned", "(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
        ("net/neoforged/neoforge/network/registration/PayloadRegistrar", "playToClient", "(Lnet/minecraft/network/protocol/common/custom/CustomPacketPayload$Type;Lnet/minecraft/network/codec/StreamCodec;Lnet/neoforged/neoforge/network/handling/IPayloadHandler;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
        ("net/neoforged/neoforge/network/registration/PayloadRegistrar", "playToServer", "(Lnet/minecraft/network/protocol/common/custom/CustomPacketPayload$Type;Lnet/minecraft/network/codec/StreamCodec;Lnet/neoforged/neoforge/network/handling/IPayloadHandler;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
    ] {
        let method_owned = method.to_owned();
        reg(loader, state, count, owner, method, desc, move |state, rt, args| {
            if method_owned == "registrar" {
                let handle = recv_handle(args)?;
                let version = str_arg(rt, args, 1)?;
                let registrar = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                let mut st = lock(state);
                st.object_props.entry(registrar.0).or_default().insert("version".to_owned(), JValue::Ref(rt.heap.alloc_string(version)));
                st.object_props.entry(handle.0).or_default().insert("registrar".to_owned(), JValue::Ref(registrar));
                return Ok(Some(JValue::Ref(registrar)));
            }
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            if method_owned == "versioned" {
                props.insert("version".to_owned(), args.get(1).copied().unwrap_or(JValue::Null));
            } else {
                props.insert("payload_type".to_owned(), args.get(1).copied().unwrap_or(JValue::Null));
                props.insert("codec".to_owned(), args.get(2).copied().unwrap_or(JValue::Null));
                props.insert("handler".to_owned(), args.get(3).copied().unwrap_or(JValue::Null));
            }
            Ok(Some(JValue::Ref(handle)))
        });
    }
    for (owner, method, desc) in [
        ("net/neoforged/neoforge/event/entity/living/LivingDeathEvent", "getEntity", "()Lnet/minecraft/world/entity/LivingEntity;"),
        ("net/neoforged/neoforge/event/entity/living/LivingDropsEvent", "getEntity", "()Lnet/minecraft/world/entity/LivingEntity;"),
        ("net/neoforged/neoforge/event/entity/living/LivingDropsEvent", "getDrops", "()Ljava/util/Collection;"),
        ("net/neoforged/neoforge/event/entity/living/LivingDropsEvent", "getSource", "()Lnet/minecraft/world/damagesource/DamageSource;"),
        ("net/neoforged/neoforge/event/entity/player/ItemTooltipEvent", "getItemStack", "()Lnet/minecraft/world/item/ItemStack;"),
        ("net/neoforged/neoforge/event/entity/player/ItemTooltipEvent", "getToolTip", "()Ljava/util/List;"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$LeftClickBlock", "getSide", "()Lnet/neoforged/fml/LogicalSide;"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock", "getHitVec", "()Lnet/minecraft/world/phys/BlockHitResult;"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock", "setCancellationResult", "(Lnet/minecraft/world/InteractionResult;)V"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock", "setUseItem", "(Lnet/neoforged/neoforge/common/util/TriState;)V"),
        ("net/neoforged/neoforge/event/server/ServerAboutToStartEvent", "getServer", "()Lnet/minecraft/server/MinecraftServer;"),
    ] {
        let method_owned = method.to_owned();
        reg(loader, state, count, owner, method, desc, move |state, rt, args| {
            let handle = recv_handle(args)?;
            if method_owned.starts_with("set") {
                let value = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state).object_props.entry(handle.0).or_default().insert(method_owned.clone(), value);
                return Ok(None);
            }
            let existing = object_prop_get(&lock(state), handle, "event_data");
            let map = existing.as_ref().and_then(|h| lock(state).collections.maps.get(&h.0).cloned()).unwrap_or_default();
            if let Some(value) = map.get(&method_owned).copied() { return Ok(Some(value)); }
            let value = match method_owned.as_str() {
                "getDrops" | "getToolTip" => {
                    let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                    lock(state).collections.lists.insert(list.0, Vec::new());
                    JValue::Ref(list)
                }
                "getItemStack" => { let mut st = lock(state); empty_item_stack(rt, &mut st) }
                _ => {
                    let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                    lock(state).object_props.entry(out.0).or_default();
                    JValue::Ref(out)
                }
            };
            Ok(Some(value))
        });
    }
    for owner in [
        "net/neoforged/fml/event/lifecycle/FMLClientSetupEvent",
        "net/neoforged/fml/event/lifecycle/FMLCommonSetupEvent",
        "net/neoforged/fml/event/lifecycle/FMLDedicatedServerSetupEvent",
    ] {
        reg_ctx(loader, state, count, owner, "enqueueWork", "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let runnable = args.get(1).copied().unwrap_or(JValue::Null);
            if !is_null_value(runnable) {
                match invoke_object_method(loader, rt, runnable, "run", "()V", &[]) {
                    Ok(_) => {}
                    Err(err) => {
                        if runnable.as_ref().is_some_and(|handle| loader.lambda_of(handle).is_some()) {
                            return Err(err);
                        }
                        loader
                            .invoke_static("java/lang/Runnable", "run", "()V", &[runnable], rt)
                            .map_err(|err| err.to_string())?;
                    }
                }
            }
            let mut st = lock(state);
            let count = object_prop_int(&st, handle, "work_items", 0) + 1;
            st.object_props.entry(handle.0).or_default().insert("work_items".to_owned(), JValue::I32(count));
            let future = alloc_completed_future(rt, &mut st, JValue::Null);
            Ok(Some(future))
        });
    }
    // ---- Thin native host-boundary bridges ----
    reg_ctx(
        loader,
        state,
        count,
        "net/neoforged/neoforge/network/handling/IPayloadContext",
        "enqueueWork",
        "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let runnable = args.get(1).copied().unwrap_or(JValue::Null);
            if !is_null_value(runnable) {
                match invoke_object_method(loader, rt, runnable, "run", "()V", &[]) {
                    Ok(_) => {}
                    Err(err) => {
                        if runnable
                            .as_ref()
                            .is_some_and(|handle| loader.lambda_of(handle).is_some())
                        {
                            return Err(err);
                        }
                        loader
                            .invoke_static("java/lang/Runnable", "run", "()V", &[runnable], rt)
                            .map_err(|err| err.to_string())?;
                    }
                }
            }
            let mut st = lock(state);
            let work_items = object_prop_int(&st, handle, "work_items", 0) + 1;
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("work_items".to_owned(), JValue::I32(work_items));
            let future = alloc_completed_future(rt, &mut st, JValue::Null);
            Ok(Some(future))
        },
    );
}

#[cfg(test)]
mod tests;
