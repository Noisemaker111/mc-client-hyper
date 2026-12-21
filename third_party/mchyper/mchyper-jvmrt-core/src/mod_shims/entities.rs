//! Shims standing in for entities, players, inventories and the server player list.

use super::*;
use crate::mod_shims::block_pos::alloc_block_pos;
use crate::mod_shims::collections::alloc_immutable_list;
use crate::mod_shims::components::alloc_component;
use crate::mod_shims::item_stack::{empty_item_stack, item_count, item_stack_copy, set_item_count};
use crate::mod_shims::uuid::{alloc_uuid, next_uuid_bits};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) containers: HashMap<i32, Vec<JValue>>,
    pub(super) entity_data: HashMap<i32, HashMap<String, JValue>>,
    pub(super) entity_id_counter: i32,
}

pub(super) fn entity_level_value(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
) -> JValue {
    let existing = object_prop_get(state, handle, "level");
    if !is_null_value(existing) {
        return existing;
    }
    let level = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0);
    let value = JValue::Ref(level);
    set_object_prop(state, handle, "level", value);
    state.level.levels.entry(level.0).or_default();
    value
}

pub(super) fn entity_coord(state: &ShimState, handle: ObjHandle, axis: &str) -> f64 {
    let Some(props) = state.object_props.get(&handle.0) else {
        return 0.0;
    };
    let getter = match axis {
        "x" => "getX",
        "y" => "getY",
        _ => "getZ",
    };
    for key in [axis, getter] {
        if let Some(value) = props.get(key) {
            if let Some(coord) = value.as_f64() {
                return coord;
            }
            if let Some(coord) = value.as_i32() {
                return f64::from(coord);
            }
        }
    }
    0.0
}

pub(super) fn entity_id_value(state: &mut ShimState, handle: ObjHandle) -> i32 {
    if let Some(id) = state
        .object_props
        .get(&handle.0)
        .and_then(|props| props.get("id"))
        .and_then(|value| value.as_i32())
    {
        return id;
    }
    state.entities.entity_id_counter = state.entities.entity_id_counter.wrapping_add(1).max(1);
    let id = state.entities.entity_id_counter;
    set_object_prop(state, handle, "id", JValue::I32(id));
    id
}

pub(super) fn interaction_hand_key(state: &ShimState, hand: JValue) -> String {
    hand.as_ref()
        .and_then(|handle| state.objects.enums.get(&handle.0))
        .map(|entry| entry.0.clone())
        .unwrap_or_else(|| "MAIN_HAND".to_owned())
}

pub(super) fn entity_hand_stack(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
    hand_key: &str,
) -> JValue {
    let stored = object_prop_get(state, handle, &format!("hand:{hand_key}"));
    if !is_null_value(stored) {
        stored
    } else {
        empty_item_stack(rt, state)
    }
}

pub(super) fn player_flag(state: &ShimState, handle: ObjHandle, key: &str) -> bool {
    let Some(props) = state.object_props.get(&handle.0) else {
        return false;
    };
    if let Some(value) = props.get(key) {
        return truthy(*value);
    }
    if let Some(abilities) = props.get("abilities").and_then(|value| value.as_ref())
        && let Some(ability_props) = state.object_props.get(&abilities.0)
    {
        let ability_key = if key == "creative" {
            "instabuild"
        } else {
            "spectator"
        };
        if let Some(value) = ability_props.get(ability_key) {
            return truthy(*value);
        }
        if let Some(value) = ability_props.get(key) {
            return truthy(*value);
        }
    }
    false
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        reg(loader, state, count, owner, "level", "()Lnet/minecraft/world/level/Level;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(entity_level_value(rt, &mut st, handle)))
        });
    }
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getItemInHand", "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let _ = recv_handle(args)?;
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    // Player / Inventory / Container / Slot / Menu
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getInventory", "()Lnet/minecraft/world/entity/player/Inventory;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "inventory");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let inv_handle = rt.heap.alloc_instance(SHIM_CLASS_CONTAINER, 0);
        let mut st = lock(state);
        let slots = vec![empty_item_stack(rt, &mut st); 36];
        st.entities.containers.insert(inv_handle.0, slots);
        st.object_props.entry(handle.0).or_default().insert("inventory".to_owned(), JValue::Ref(inv_handle));
        Ok(Some(JValue::Ref(inv_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getAbilities", "()Lnet/minecraft/world/entity/player/Abilities;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "abilities");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let abilities = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.object_props.entry(abilities.0).or_default();
        st.object_props.entry(handle.0).or_default().insert("abilities".to_owned(), JValue::Ref(abilities));
        Ok(Some(JValue::Ref(abilities)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getUUID", "()Ljava/util/UUID;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "uuid");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let mut st = lock(state);
        let (msb, lsb) = next_uuid_bits(&mut st);
        let uuid = alloc_uuid(rt, &mut st, msb, lsb);
        st.object_props.entry(handle.0).or_default().insert("uuid".to_owned(), uuid);
        Ok(Some(uuid))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "setItemInHand", "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let hand = args.get(1).and_then(|v| v.as_ref()).map(|h| lock(state).objects.enums.get(&h.0).map(|e| e.0.clone()).unwrap_or_else(|| "MAIN_HAND".to_owned())).unwrap_or_else(|| "MAIN_HAND".to_owned());
        let stack = args.get(2).copied().unwrap_or(JValue::Null);
        lock(state).object_props.entry(handle.0).or_default().insert(format!("hand:{hand}"), stack);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "displayClientMessage", "(Lnet/minecraft/network/chat/Component;Z)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let message = args.get(1).copied().unwrap_or(JValue::Null);
        let action_bar = bool_arg(args, 2);
        lock(state).object_props.entry(handle.0).or_default().insert(if action_bar { "action_bar_message".to_owned() } else { "chat_message".to_owned() }, message);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getEntityData", "()Lnet/minecraft/network/syncher/SynchedEntityData;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "entity_data");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let data = rt.heap.alloc_instance(SHIM_CLASS_SYNCED_DATA, 0);
        let mut st = lock(state);
        st.object_props.entry(data.0).or_default().insert("player".to_owned(), JValue::Ref(handle));
        st.entities.entity_data.entry(data.0).or_default().insert("player".to_owned(), JValue::Ref(handle));
        st.object_props.entry(handle.0).or_default().insert("entity_data".to_owned(), JValue::Ref(data));
        Ok(Some(JValue::Ref(data)))
    });
    for (method, desc, value) in [
        ("getLuck", "()F", JValue::F64(0.0)),
        ("isShiftKeyDown", "()Z", JValue::I32(0)),
    ] {
        reg(loader, state, count, "net/minecraft/world/entity/player/Player", method, desc, move |state, _, args| {
            let handle = recv_handle(args)?;
            let stored = object_prop_get(&lock(state), handle, method);
            Ok(Some(if is_null_value(stored) { value } else { stored }))
        });
    }
    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        for (method, axis) in [("getX", "x"), ("getY", "y"), ("getZ", "z")] {
            reg(loader, state, count, owner, method, "()D", move |state, _, args| {
                let handle = recv_handle(args)?;
                let value = entity_coord(&lock(state), handle, axis);
                Ok(Some(JValue::F64(value)))
            });
        }
    }
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "position", "()Lnet/minecraft/world/phys/Vec3;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let x = entity_coord(&st, handle, "x");
        let y = entity_coord(&st, handle, "y");
        let z = entity_coord(&st, handle, "z");
        drop(st);
        let pos = rt.heap.alloc_instance(SHIM_CLASS_VEC3, 0);
        lock(state).vec3.vec3s.insert(pos.0, (x, y, z));
        Ok(Some(JValue::Ref(pos)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getName", "()Lnet/minecraft/network/chat/Component;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = object_prop_get(&lock(state), handle, "name_component");
        if !is_null_value(name) { return Ok(Some(name)); }
        let mut st = lock(state);
        let component = alloc_component(rt, "Player".to_owned(), &mut st);
        st.object_props.entry(handle.0).or_default().insert("name_component".to_owned(), component);
        Ok(Some(component))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getGameProfile", "()Lcom/mojang/authlib/GameProfile;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "profile");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let profile = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let st_lock = lock(state);
        let uuid = st_lock.object_props.get(&handle.0).and_then(|p| p.get("uuid")).copied().unwrap_or(JValue::Null);
        drop(st_lock);
        let mut st = lock(state);
        let props = st.object_props.entry(profile.0).or_default();
        props.insert("uuid".to_owned(), uuid);
        props.insert("name".to_owned(), JValue::Ref(rt.heap.alloc_string("Player".to_owned())));
        st.object_props.entry(handle.0).or_default().insert("profile".to_owned(), JValue::Ref(profile));
        Ok(Some(JValue::Ref(profile)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getMainHandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = object_prop_get(&lock(state), handle, "hand:MAIN_HAND");
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/Entity", "getXRot", "()F", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::F64(lock(state).object_props.get(&handle.0).and_then(|p| p.get("x_rot")).and_then(|v| v.as_f64()).unwrap_or(0.0))))
    });
    // Player / entities
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "distanceToSqr", "(DDD)D", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let x = entity_coord(&st, handle, "x");
        let y = entity_coord(&st, handle, "y");
        let z = entity_coord(&st, handle, "z");
        let (tx, ty, tz) = (f64_arg(args, 1)?, f64_arg(args, 2)?, f64_arg(args, 3)?);
        Ok(Some(JValue::F64((x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2))))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "distanceToSqr", "(DDD)D", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let x = entity_coord(&st, handle, "x");
        let y = entity_coord(&st, handle, "y");
        let z = entity_coord(&st, handle, "z");
        let (tx, ty, tz) = (f64_arg(args, 1)?, f64_arg(args, 2)?, f64_arg(args, 3)?);
        Ok(Some(JValue::F64((x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2))))
    });
    for owner in [
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "isCreative", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let creative = player_flag(&lock(state), handle, "creative");
            Ok(Some(JValue::I32(i32::from(creative))))
        });
        reg(loader, state, count, owner, "isSpectator", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let spectator = player_flag(&lock(state), handle, "spectator");
            Ok(Some(JValue::I32(i32::from(spectator))))
        });
    }
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "drop", "(Lnet/minecraft/world/item/ItemStack;Z)Lnet/minecraft/world/entity/item/ItemEntity;", |state, rt, args| {
        let player_level = args.first().and_then(|value| value.as_ref()).and_then(|handle| {
            let existing = object_prop_get(&lock(state), handle, "level");
            if is_null_value(existing) { None } else { Some(existing) }
        });
        let stack = args.get(1).copied().unwrap_or(JValue::Null);
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(out.0).or_default();
        props.insert("item".to_owned(), stack);
        if let Some(level) = player_level {
            props.insert("level".to_owned(), level);
        }
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getCapability", "(Lnet/neoforged/neoforge/capabilities/EntityCapability;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let cap = args.get(1).copied().unwrap_or(JValue::Null);
        let out = alloc_bare_object(rt, state, ClassId::OBJECT);
        let mut st = lock(state);
        let props = st.object_props.entry(out.0).or_default();
        props.insert("capability".to_owned(), cap);
        props.insert("player".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getHandSlots", "()Ljava/lang/Iterable;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let main = object_prop_get(&lock(state), handle, "hand:MAIN_HAND");
        let off = object_prop_get(&lock(state), handle, "hand:OFF_HAND");
        let mut st = lock(state);
        let main = if is_null_value(main) { empty_item_stack(rt, &mut st) } else { main };
        let off = if is_null_value(off) { empty_item_stack(rt, &mut st) } else { off };
        Ok(Some(alloc_immutable_list(rt, &mut st, vec![main, off])))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getItemBySlot", "(Lnet/minecraft/world/entity/EquipmentSlot;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let slot = args.get(1).and_then(|v| v.as_ref()).map(|h| lock(state).objects.enums.get(&h.0).map(|e| e.0.clone()).unwrap_or_default()).unwrap_or_default();
        let key = format!("equip:{slot}");
        let stack = object_prop_get(&lock(state), handle, &key);
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getServer", "()Lnet/minecraft/server/MinecraftServer;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "server");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "server", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "isCrouching", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "playSound", "(Lnet/minecraft/sounds/SoundEvent;FF)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let sound = args.first().copied().unwrap_or(JValue::Null);
        lock(state).object_props.entry(handle.0).or_default().insert("last_sound".to_owned(), sound);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/LivingEntity", "getOffhandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = object_prop_get(&lock(state), handle, "hand:OFF_HAND");
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "<init>", "(Lnet/minecraft/world/level/Level;DDDLnet/minecraft/world/item/ItemStack;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let level = args.get(1).copied().unwrap_or(JValue::Null);
        let x = f64_arg(args, 2)?;
        let y = f64_arg(args, 3)?;
        let z = f64_arg(args, 4)?;
        let item = args.get(5).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("level".to_owned(), level);
        props.insert("x".to_owned(), JValue::F64(x));
        props.insert("y".to_owned(), JValue::F64(y));
        props.insert("z".to_owned(), JValue::F64(z));
        props.insert("item".to_owned(), item);
        props.insert("pickup_delay".to_owned(), JValue::I32(0));
        drop(st);
        mirror_field(rt, handle, 0, level);
        mirror_field(rt, handle, 1, JValue::F64(x));
        mirror_field(rt, handle, 2, JValue::F64(y));
        mirror_field(rt, handle, 3, JValue::F64(z));
        mirror_field(rt, handle, 4, item);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "getItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = object_prop_get(&lock(state), handle, "item");
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "setDefaultPickUpDelay", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).object_props.entry(handle.0).or_default().insert("pickup_delay".to_owned(), JValue::I32(10));
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "getPickUpDelay", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(object_prop_int(&lock(state), handle, "pickup_delay", 0))))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "add", "(Lnet/minecraft/world/item/ItemStack;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let stack = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let items = st.entities.containers.entry(handle.0).or_default();
        items.push(stack);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "getUUID", "()Ljava/util/UUID;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "uuid");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let mut st = lock(state);
        let (msb, lsb) = next_uuid_bits(&mut st);
        let uuid = alloc_uuid(rt, &mut st, msb, lsb);
        st.object_props.entry(handle.0).or_default().insert("uuid".to_owned(), uuid);
        Ok(Some(uuid))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "openMenu", "(Lnet/minecraft/world/MenuProvider;Ljava/util/function/Consumer;)Ljava/util/OptionalInt;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let provider = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        st.object_props.entry(handle.0).or_default().insert("open_menu".to_owned(), provider);
        let id = st.object_props.get(&handle.0).and_then(|p| p.get("menu_id")).and_then(|v| v.as_i32()).unwrap_or(0) + 1;
        st.object_props.entry(handle.0).or_default().insert("menu_id".to_owned(), JValue::I32(id));
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(out.0).or_default();
        props.insert("present".to_owned(), JValue::I32(1));
        props.insert("value".to_owned(), JValue::I32(id));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default().insert("player".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "serverLevel", "()Lnet/minecraft/server/level/ServerLevel;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "server_level");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "server_level", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "getLevel", "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/server/level/ServerLevel;", |state, rt, args| {
        let key = args.get(1).copied().unwrap_or(JValue::Null);
        let out = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0);
        lock(state).object_props.entry(out.0).or_default().insert("dimension".to_owned(), key);
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "getWorldPath", "(Lnet/minecraft/world/level/storage/LevelResource;)Ljava/nio/file/Path;", |state, rt, args| {
        let resource = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).state_properties.properties.get(&h.0).cloned()).unwrap_or_else(|| "world".to_owned());
        let path = rt.heap.alloc_instance(SHIM_CLASS_PATH, 0);
        lock(state).filesystem.files.insert(path.0, format!("world:{resource}"));
        Ok(Some(JValue::Ref(path)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "registryAccess", "()Lnet/minecraft/core/RegistryAccess$Frozen;", |state, rt, _| {
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "reloadableRegistries", "()Lnet/minecraft/server/ReloadableServerRegistries$Holder;", |state, rt, _| {
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "getPlayerList", "()Lnet/minecraft/server/players/PlayerList;", |state, rt, args| {
        let server = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), server, "player_list");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let player_list = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let players = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        let mut st = lock(state);
        st.collections.lists.insert(players.0, Vec::new());
        let props = st.object_props.entry(player_list.0).or_default();
        props.insert("players".to_owned(), JValue::Ref(players));
        set_object_prop(&mut st, server, "player_list", JValue::Ref(player_list));
        Ok(Some(JValue::Ref(player_list)))
    });
    reg(loader, state, count, "net/minecraft/server/players/PlayerList", "getPlayers", "()Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "players");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let players = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        let mut st = lock(state);
        st.collections.lists.insert(players.0, Vec::new());
        set_object_prop(&mut st, handle, "players", JValue::Ref(players));
        Ok(Some(JValue::Ref(players)))
    });
    reg(loader, state, count, "net/minecraft/server/players/PlayerList", "getPlayerCount", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let count = object_prop_get(&st, handle, "players")
            .as_ref()
            .and_then(|players| st.collections.lists.get(&players.0))
            .map_or(0, |list| list.len() as i32);
        Ok(Some(JValue::I32(count)))
    });

    // Player / Entity / LivingEntity / Inventory host boundary.
    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        reg(loader, state, count, owner, "blockPosition", "()Lnet/minecraft/core/BlockPos;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let coords = (
                entity_coord(&st, handle, "x").floor() as i32,
                entity_coord(&st, handle, "y").floor() as i32,
                entity_coord(&st, handle, "z").floor() as i32,
            );
            drop(st);
            let mut st = lock(state);
            Ok(Some(JValue::Ref(alloc_block_pos(rt, &mut st, coords))))
        });
        reg(loader, state, count, owner, "position", "()Lnet/minecraft/world/phys/Vec3;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (x, y, z) = {
                let st = lock(state);
                (
                    entity_coord(&st, handle, "x"),
                    entity_coord(&st, handle, "y"),
                    entity_coord(&st, handle, "z"),
                )
            };
            let pos = rt.heap.alloc_instance(SHIM_CLASS_VEC3, 0);
            lock(state).vec3.vec3s.insert(pos.0, (x, y, z));
            Ok(Some(JValue::Ref(pos)))
        });
        reg(loader, state, count, owner, "isRemoved", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let removed = object_prop_int(&lock(state), handle, "removed", 0) != 0;
            Ok(Some(JValue::I32(i32::from(removed))))
        });
        reg(loader, state, count, owner, "discard", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            set_object_prop(&mut lock(state), handle, "removed", JValue::I32(1));
            Ok(None)
        });
        reg(loader, state, count, owner, "getUUID", "()Ljava/util/UUID;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "uuid");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let mut st = lock(state);
            let (msb, lsb) = next_uuid_bits(&mut st);
            let uuid = alloc_uuid(rt, &mut st, msb, lsb);
            set_object_prop(&mut st, handle, "uuid", uuid);
            Ok(Some(uuid))
        });
        reg(loader, state, count, owner, "getId", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let id = entity_id_value(&mut st, handle);
            Ok(Some(JValue::I32(id)))
        });
    }

    for owner in [
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "getItemInHand", "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let hand = args.get(1).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                interaction_hand_key(&st, hand)
            };
            let stored = {
                let st = lock(state);
                object_prop_get(&st, handle, &format!("hand:{key}"))
            };
            if !is_null_value(stored) {
                return Ok(Some(stored));
            }
            let mut st = lock(state);
            Ok(Some(empty_item_stack(rt, &mut st)))
        });
        reg(loader, state, count, owner, "setItemInHand", "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let hand = args.get(1).copied().unwrap_or(JValue::Null);
            let stack = args.get(2).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                interaction_hand_key(&st, hand)
            };
            lock(state)
                .object_props
                .entry(handle.0)
                .or_default()
                .insert(format!("hand:{key}"), stack);
            Ok(None)
        });
        reg(loader, state, count, owner, "getMainHandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(entity_hand_stack(rt, &mut st, handle, "MAIN_HAND")))
        });
        reg(loader, state, count, owner, "getOffhandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(entity_hand_stack(rt, &mut st, handle, "OFF_HAND")))
        });
    }

    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "getItem", "(I)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?.max(0) as usize;
        let existing = lock(state)
            .entities.containers
            .get(&handle.0)
            .and_then(|slots| slots.get(index))
            .copied();
        if let Some(stack) = existing
            && !is_null_value(stack)
        {
            return Ok(Some(stack));
        }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "setItem", "(ILnet/minecraft/world/item/ItemStack;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?.max(0) as usize;
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let mut slots = st.entities.containers.get(&handle.0).cloned().unwrap_or_default();
        if slots.len() <= index {
            let empty = empty_item_stack(rt, &mut st);
            slots.resize(index + 1, empty);
        }
        slots[index] = value;
        st.entities.containers.insert(handle.0, slots);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "getContainerSize", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let size = lock(state).entities.containers.get(&handle.0).map_or(0, |slots| slots.len() as i32);
        Ok(Some(JValue::I32(size)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "add", "(Lnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = args.get(1).copied().unwrap_or(JValue::Null);
        let Some(stack_handle) = stack.as_ref().filter(|handle| !handle.is_null()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let mut st = lock(state);
        if item_count(rt, &st, stack_handle) <= 0 {
            return Ok(Some(JValue::I32(0)));
        }
        let mut slots = st.entities.containers.get(&handle.0).cloned().unwrap_or_default();
        let mut placed = false;
        for slot in slots.iter_mut() {
            let empty = slot.as_ref().is_none_or(|handle| {
                st.item_stack.item_stacks.get(&handle.0).copied().unwrap_or(0) <= 0
            });
            if empty {
                *slot = stack;
                placed = true;
                break;
            }
        }
        if !placed && slots.len() < 36 {
            slots.push(stack);
            placed = true;
        }
        st.entities.containers.insert(handle.0, slots);
        Ok(Some(JValue::I32(i32::from(placed))))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "removeItem", "(II)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?.max(0) as usize;
        let amount = i32_arg(args, 2)?.max(0);
        let mut st = lock(state);
        let existing = st
            .entities.containers
            .get(&handle.0)
            .and_then(|slots| slots.get(index))
            .copied();
        let Some(existing_handle) = existing
            .and_then(|value| value.as_ref())
            .filter(|handle| !handle.is_null())
        else {
            return Ok(Some(empty_item_stack(rt, &mut st)));
        };
        let count = item_count(rt, &st, existing_handle);
        let removed = count.min(amount);
        if removed <= 0 {
            return Ok(Some(empty_item_stack(rt, &mut st)));
        }
        let copy = item_stack_copy(rt, &mut st, existing_handle);
        if let Some(copy_handle) = copy.as_ref() {
            set_item_count(rt, &mut st, copy_handle, removed);
        }
        let remaining = count - removed;
        if remaining <= 0 {
            let empty = empty_item_stack(rt, &mut st);
            if let Some(slots) = st.entities.containers.get_mut(&handle.0)
                && index < slots.len()
            {
                slots[index] = empty;
            }
        } else {
            set_item_count(rt, &mut st, existing_handle, remaining);
        }
        Ok(Some(copy))
    });

    for owner in [
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "getHealth", "()F", |state, _, args| {
            let handle = recv_handle(args)?;
            let health = lock(state)
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("health"))
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            Ok(Some(JValue::F64(health)))
        });
        reg(loader, state, count, owner, "setHealth", "(F)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = f64::from(f32_arg(args, 1)?);
            let mut st = lock(state);
            let max_health = st
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("max_health"))
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            let clamped = value.clamp(0.0, max_health);
            set_object_prop(&mut st, handle, "health", JValue::F64(clamped));
            Ok(None)
        });
        reg(loader, state, count, owner, "heal", "(F)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let amount = f64::from(f32_arg(args, 1)?);
            let mut st = lock(state);
            let props = st.object_props.get(&handle.0).cloned().unwrap_or_default();
            let current = props
                .get("health")
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            let max_health = props
                .get("max_health")
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            if current > 0.0 {
                let healed = (current + amount).min(max_health);
                set_object_prop(&mut st, handle, "health", JValue::F64(healed));
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "hurt", "(Lnet/minecraft/world/damagesource/DamageSource;F)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let source = args.get(1).copied().unwrap_or(JValue::Null);
            let amount = f64::from(f32_arg(args, 2)?);
            let mut st = lock(state);
            let current = st
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("health"))
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            if current <= 0.0 || amount <= 0.0 {
                return Ok(Some(JValue::I32(0)));
            }
            let new_health = (current - amount).max(0.0);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("health".to_owned(), JValue::F64(new_health));
            props.insert("last_damage_source".to_owned(), source);
            props.insert("last_damage".to_owned(), JValue::F64(amount));
            Ok(Some(JValue::I32(1)))
        });
    }

    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "sendSystemMessage", "(Lnet/minecraft/network/chat/Component;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let message = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("chat_message".to_owned(), message);
        let count = props
            .get("chat_message_count")
            .and_then(|value| value.as_i32())
            .unwrap_or(0)
            + 1;
        props.insert("chat_message_count".to_owned(), JValue::I32(count));
        Ok(None)
    });
    for owner in [
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "displayClientMessage", "(Lnet/minecraft/network/chat/Component;Z)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let message = args.get(1).copied().unwrap_or(JValue::Null);
            let action_bar = bool_arg(args, 2);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            if action_bar {
                props.insert("action_bar_message".to_owned(), message);
                let count = props
                    .get("action_bar_count")
                    .and_then(|value| value.as_i32())
                    .unwrap_or(0)
                    + 1;
                props.insert("action_bar_count".to_owned(), JValue::I32(count));
            } else {
                props.insert("chat_message".to_owned(), message);
                let count = props
                    .get("chat_message_count")
                    .and_then(|value| value.as_i32())
                    .unwrap_or(0)
                    + 1;
                props.insert("chat_message_count".to_owned(), JValue::I32(count));
            }
            Ok(None)
        });
    }

    reg(loader, state, count, "net/minecraft/world/entity/EntityType", "create", "(Lnet/minecraft/world/level/Level;)Lnet/minecraft/world/entity/Entity;", |state, rt, args| {
        let entity_type = recv_handle(args)?;
        let level = args.get(1).copied().unwrap_or(JValue::Null);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let _ = entity_id_value(&mut st, handle);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("level".to_owned(), level);
        props.insert("entityType".to_owned(), JValue::Ref(entity_type));
        props.insert("entity_type".to_owned(), JValue::Ref(entity_type));
        props.insert("removed".to_owned(), JValue::I32(0));
        props.insert("x".to_owned(), JValue::F64(0.0));
        props.insert("y".to_owned(), JValue::F64(0.0));
        props.insert("z".to_owned(), JValue::F64(0.0));
        Ok(Some(JValue::Ref(handle)))
    });

    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        reg(
            loader,
            state,
            count,
            owner,
            "getType",
            "()Lnet/minecraft/world/entity/EntityType;",
            |state, rt, args| {
                let handle = recv_handle(args)?;
                let existing = {
                    let st = lock(state);
                    let direct = object_prop_get(&st, handle, "entityType");
                    if !is_null_value(direct) {
                        direct
                    } else {
                        object_prop_get(&st, handle, "entity_type")
                    }
                };
                if !is_null_value(existing) {
                    let mut st = lock(state);
                    set_object_prop(&mut st, handle, "entityType", existing);
                    mirror_field(rt, handle, 0, existing);
                    return Ok(Some(existing));
                }
                let entity_type = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                let value = JValue::Ref(entity_type);
                let marker = JValue::Ref(rt.heap.alloc_string("EntityType".to_owned()));
                let mut st = lock(state);
                st.object_props
                    .entry(entity_type.0)
                    .or_default()
                    .insert("kind".to_owned(), marker);
                set_object_prop(&mut st, handle, "entityType", value);
                set_object_prop(&mut st, handle, "entity_type", value);
                mirror_field(rt, handle, 0, value);
                Ok(Some(value))
            },
        );
    }
}
