//! Shims standing in for `Level`, `ServerLevel` and `ClientLevel`.

use super::*;
use crate::mod_shims::block_pos::pos_of;
use crate::mod_shims::block_states::alloc_block_state;
use crate::mod_shims::resource_location::alloc_resource_key;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) levels: HashMap<i32, LevelData>,
}

#[derive(Default)]
pub(super) struct LevelData {
    pub(super) client_side: bool,
    pub(super) blocks: HashMap<(i32, i32, i32), JValue>,
    pub(super) block_entities: HashMap<(i32, i32, i32), JValue>,
    pub(super) entities: Vec<JValue>,
    pub(super) game_time: i64,
    pub(super) day_time: i64,
    pub(super) loaded_chunks: HashSet<(i32, i32)>,
}

pub(super) fn level_random_value(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
) -> JValue {
    let existing = object_prop_get(state, handle, "random");
    if !is_null_value(existing) {
        return existing;
    }
    let random = rt.heap.alloc_instance(SHIM_CLASS_RANDOM_SOURCE, 0);
    let seed = 0x9E37_79B9_7F4A_7C15_u64
        ^ (handle.0 as u32 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state.random.random_seed.insert(random.0, seed);
    let value = JValue::Ref(random);
    set_object_prop(state, handle, "random", value);
    set_object_prop(state, random, "level", JValue::Ref(handle));
    value
}

pub(super) fn level_chunk_source_value(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
) -> JValue {
    let existing = object_prop_get(state, handle, "chunk_source");
    if !is_null_value(existing) {
        return existing;
    }
    let source = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let value = JValue::Ref(source);
    set_object_prop(state, source, "level", JValue::Ref(handle));
    set_object_prop(state, handle, "chunk_source", value);
    value
}

pub(super) fn alloc_block_entity(
    rt: &mut McRuntime,
    state: &mut ShimState,
    pos: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_ENTITY, 0);
    state.block_states.block_entity_positions.insert(handle.0, pos);
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #3: Level / LevelAccessor / BlockEntity ----
    let level_state_getter = |state: &Arc<Mutex<ShimState>>, rt: &mut McRuntime, args: &[JValue]| -> ShimResult {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.getBlockState pos missing".to_owned())?;
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.getBlockState pos not BlockPos".to_owned())?;
        if let Some(value) = st.level.levels.get(&level_handle.0).and_then(|level| level.blocks.get(&coords)).copied() {
            return Ok(Some(value));
        }
        let air = alloc_block_state(rt, &mut st, JValue::Null, true, Vec::new());
        st.level.levels.entry(level_handle.0).or_default().blocks.insert(coords, air);
        Ok(Some(air))
    };
    let level_block_entity_getter = |state: &Arc<Mutex<ShimState>>, rt: &mut McRuntime, args: &[JValue]| -> ShimResult {
        let level_handle = recv_handle(args)?;
        let pos_value = args.get(1).copied().unwrap_or(JValue::Null);
        let pos_handle = pos_value.as_ref().ok_or_else(|| "Level.getBlockEntity pos missing".to_owned())?;
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.getBlockEntity pos not BlockPos".to_owned())?;
        if let Some(value) = st.level.levels.get(&level_handle.0).and_then(|level| level.block_entities.get(&coords)).copied() {
            return Ok(Some(value));
        }
        let entity = alloc_block_entity(rt, &mut st, pos_value);
        st.level.levels.entry(level_handle.0).or_default().block_entities.insert(coords, entity);
        Ok(Some(entity))
    };
    for owner in [
        "net/minecraft/world/level/Level",
        "net/minecraft/world/level/LevelAccessor",
        "net/minecraft/world/level/LevelReader",
        "net/minecraft/world/level/BlockGetter",
        "net/minecraft/server/level/ServerLevel",
        "net/minecraft/client/multiplayer/ClientLevel",
    ] {
        {
            let captured = state.clone();
            let f = level_state_getter;
            reg(loader, state, count, owner, "getBlockState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;", move |_state, rt, args| f(&captured, rt, args));
        }
        {
            let captured = state.clone();
            let f = level_block_entity_getter;
            reg(loader, state, count, owner, "getBlockEntity", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;", move |_state, rt, args| f(&captured, rt, args));
        }
    }
    reg(loader, state, count, "net/minecraft/world/level/Level", "isClientSide", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let client = lock(state).level.levels.get(&handle.0).is_some_and(|level| level.client_side);
        Ok(Some(JValue::I32(i32::from(client))))
    });
    for owner in [
        "net/minecraft/world/level/LevelAccessor",
        "net/minecraft/world/level/BlockGetter",
    ] {
        reg(loader, state, count, owner, "isClientSide", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let client = lock(state).level.levels.get(&handle.0).is_some_and(|level| level.client_side);
            Ok(Some(JValue::I32(i32::from(client))))
        });
    }
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "isClientSide", "()Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, state, count, "net/minecraft/world/level/Level", "getGameTime", "()J", |state, rt, args| {
        let handle = recv_handle(args)?;
        let tick = lock(state).level.levels.get(&handle.0).map_or_else(|| rt.world.current_tick() as i64, |level| level.game_time);
        Ok(Some(JValue::I64(tick)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "setBlockAndUpdate", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z", |state, rt, args| {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.setBlockAndUpdate pos missing".to_owned())?;
        let block_state = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.setBlockAndUpdate pos not BlockPos".to_owned())?;
        st.level.levels.entry(level_handle.0).or_default().blocks.insert(coords, block_state);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "setBlock", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;I)Z", |state, rt, args| {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.setBlock pos missing".to_owned())?;
        let block_state = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.setBlock pos not BlockPos".to_owned())?;
        st.level.levels.entry(level_handle.0).or_default().blocks.insert(coords, block_state);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "removeBlockEntity", "(Lnet/minecraft/core/BlockPos;)V", |state, rt, args| {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.removeBlockEntity pos missing".to_owned())?;
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.removeBlockEntity pos not BlockPos".to_owned())?;
        if let Some(level) = st.level.levels.get_mut(&level_handle.0) {
            level.block_entities.remove(&coords);
        }
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "isLoaded", "(Lnet/minecraft/core/BlockPos;)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, state, count, "net/minecraft/world/level/Level", "hasNeighborSignal", "(Lnet/minecraft/core/BlockPos;)Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "net/minecraft/world/level/Level", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "registry_access");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let access = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.object_props.entry(access.0).or_default().insert("level".to_owned(), JValue::Ref(handle));
        set_object_prop(&mut st, handle, "registry_access", JValue::Ref(access));
        Ok(Some(JValue::Ref(access)))
    });
    // Level / LevelReader / ServerLevel / ClientLevel extras
    reg(loader, state, count, "net/minecraft/world/level/Level", "getCapability", "(Lnet/neoforged/neoforge/capabilities/BlockCapability;Lnet/minecraft/core/BlockPos;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let cap = args.get(1).copied().unwrap_or(JValue::Null);
        let pos = args.get(2).copied().unwrap_or(JValue::Null);
        let _context = args.get(3).copied().unwrap_or(JValue::Null);
        let cap_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(cap_handle.0).or_default();
        props.insert("capability".to_owned(), cap);
        props.insert("pos".to_owned(), pos);
        props.insert("level".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(cap_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "dimension", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "dimension");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let mut st = lock(state);
        let key = alloc_resource_key(rt, &mut st, "minecraft:dimension".to_owned(), "minecraft".to_owned(), "overworld".to_owned());
        set_object_prop(&mut st, handle, "dimension", key);
        Ok(Some(key))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "getChunkAt", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/chunk/LevelChunk;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(1).copied().unwrap_or(JValue::Null);
        let existing = object_prop_get(&lock(state), handle, "chunk");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let chunk = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(chunk.0).or_default();
        props.insert("level".to_owned(), JValue::Ref(handle));
        props.insert("pos".to_owned(), pos);
        st.object_props.entry(handle.0).or_default().insert("chunk".to_owned(), JValue::Ref(chunk));
        Ok(Some(JValue::Ref(chunk)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "getChunkSource", "()Lnet/minecraft/world/level/chunk/ChunkSource;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "chunk_source");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let source = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        set_object_prop(&mut lock(state), handle, "chunk_source", JValue::Ref(source));
        Ok(Some(JValue::Ref(source)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "getFluidState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/material/FluidState;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(1).copied().unwrap_or(JValue::Null);
        let fluid_state = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STATE, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(fluid_state.0).or_default();
        props.insert("level".to_owned(), JValue::Ref(handle));
        props.insert("pos".to_owned(), pos);
        props.insert("amount".to_owned(), JValue::I32(0));
        Ok(Some(JValue::Ref(fluid_state)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "invalidateCapabilities", "(Lnet/minecraft/core/BlockPos;)V", |state, _rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let entry = st.object_props.entry(handle.0).or_default();
        entry.insert("last_invalidated".to_owned(), pos);
        Ok(None)
    });
    for owner in ["net/minecraft/world/level/Level", "net/minecraft/server/level/ServerLevel"] {
        reg(loader, state, count, owner, "playSound", "(Lnet/minecraft/world/entity/player/Player;DDDLnet/minecraft/sounds/SoundEvent;Lnet/minecraft/sounds/SoundSource;FF)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let sound = args.get(5).copied().unwrap_or(JValue::Null);
            let source = args.get(6).copied().unwrap_or(JValue::Null);
            let volume = args.get(7).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let pitch = args.get(8).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let x = args.get(2).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let y = args.get(3).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let z = args.get(4).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            let count = props.get("sound_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("last_sound".to_owned(), sound);
            props.insert("last_sound_source".to_owned(), source);
            props.insert("last_sound_volume".to_owned(), JValue::F64(volume));
            props.insert("last_sound_pitch".to_owned(), JValue::F64(pitch));
            props.insert("last_sound_x".to_owned(), JValue::F64(x));
            props.insert("last_sound_y".to_owned(), JValue::F64(y));
            props.insert("last_sound_z".to_owned(), JValue::F64(z));
            props.insert("sound_count".to_owned(), JValue::I32(count));
            Ok(None)
        });
        reg(loader, state, count, owner, "playSound", "(Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/core/BlockPos;Lnet/minecraft/sounds/SoundEvent;Lnet/minecraft/sounds/SoundSource;FF)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos = args.get(2).copied().unwrap_or(JValue::Null);
            let sound = args.get(3).copied().unwrap_or(JValue::Null);
            let source = args.get(4).copied().unwrap_or(JValue::Null);
            let volume = args.get(5).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let pitch = args.get(6).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let coords = pos.as_ref().and_then(|pos_handle| {
                let st = lock(state);
                pos_of(rt, &st, pos_handle)
            });
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            let count = props.get("sound_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("last_sound".to_owned(), sound);
            props.insert("last_sound_source".to_owned(), source);
            props.insert("last_sound_volume".to_owned(), JValue::F64(volume));
            props.insert("last_sound_pitch".to_owned(), JValue::F64(pitch));
            props.insert("last_sound_pos".to_owned(), pos);
            if let Some((x, y, z)) = coords {
                props.insert("last_sound_x".to_owned(), JValue::F64(f64::from(x)));
                props.insert("last_sound_y".to_owned(), JValue::F64(f64::from(y)));
                props.insert("last_sound_z".to_owned(), JValue::F64(f64::from(z)));
            }
            props.insert("sound_count".to_owned(), JValue::I32(count));
            Ok(None)
        });
        reg(loader, state, count, owner, "addFreshEntity", "(Lnet/minecraft/world/entity/Entity;)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let entity = args.get(1).copied().unwrap_or(JValue::Null);
            if is_null_value(entity) {
                return Ok(Some(JValue::I32(0)));
            }
            let mut st = lock(state);
            st.level.levels.entry(handle.0).or_default().entities.push(entity);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_entity".to_owned(), entity);
            let count = props.get("entity_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("entity_count".to_owned(), JValue::I32(count));
            Ok(Some(JValue::I32(1)))
        });
        reg(loader, state, count, owner, "addParticle", "(Lnet/minecraft/core/particles/ParticleOptions;DDDDDD)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let particle = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_particle".to_owned(), particle);
            let count = props.get("particle_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("particle_count".to_owned(), JValue::I32(count));
            for (index, key) in [(2_usize, "last_particle_x"), (3, "last_particle_y"), (4, "last_particle_z")] {
                if let Some(value) = args.get(index).and_then(|value| value.as_f64()) {
                    props.insert(key.to_owned(), JValue::F64(value));
                }
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "sendBlockUpdated", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/block/state/BlockState;I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos_handle = args.get(1).and_then(|value| value.as_ref()).ok_or_else(|| "Level.sendBlockUpdated pos missing".to_owned())?;
            let block_state = args.get(3).copied().unwrap_or(JValue::Null);
            let flags = args.get(4).and_then(|value| value.as_i32()).unwrap_or(0);
            let mut st = lock(state);
            let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.sendBlockUpdated pos not BlockPos".to_owned())?;
            let level = st.level.levels.entry(handle.0).or_default();
            level.blocks.insert(coords, block_state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_block_update_state".to_owned(), block_state);
            props.insert("last_block_update_flags".to_owned(), JValue::I32(flags));
            Ok(None)
        });
        reg(loader, state, count, owner, "getDayTime", "()J", |state, _, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let day_time = st.level.levels.get(&handle.0).map_or(0, |level| level.day_time);
            Ok(Some(JValue::I64(day_time)))
        });
        reg(loader, state, count, owner, "setDayTime", "(J)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let day_time = i64_arg(args, 1)?;
            let mut st = lock(state);
            st.level.levels.entry(handle.0).or_default().day_time = day_time;
            Ok(None)
        });
    }
    for (method, desc) in [
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDD)I"),
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDDDZ)I"),
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDD)Z"),
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDDDZ)Z"),
        ("sendParticles", "(Lnet/minecraft/server/level/ServerPlayer;Lnet/minecraft/core/particles/ParticleOptions;ZDDDIDDDD)I"),
        ("sendParticles", "(Lnet/minecraft/server/level/ServerPlayer;Lnet/minecraft/core/particles/ParticleOptions;ZDDDIDDDD)Z"),
    ] {
        reg(loader, state, count, "net/minecraft/server/level/ServerLevel", method, desc, |state, _, args| {
            let handle = recv_handle(args)?;
            let particle = args.get(1).filter(|value| value.as_ref().is_some_and(|h| !h.is_null())).copied()
                .or_else(|| args.get(2).copied())
                .unwrap_or(JValue::Null);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_particle".to_owned(), particle);
            let count = props.get("particle_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("particle_count".to_owned(), JValue::I32(count));
            Ok(Some(JValue::I32(1)))
        });
    }
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "isClientSide", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "getGameTime", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I64(lock(state).level.levels.get(&handle.0).map_or(0, |l| l.game_time))))
    });
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "isAreaLoaded", "(Lnet/minecraft/core/BlockPos;I)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "registry_access");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let mut st = lock(state);
        let obj = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(obj.0).or_default().insert("level".to_owned(), JValue::Ref(handle));
        set_object_prop(&mut st, handle, "registry_access", JValue::Ref(obj));
        Ok(Some(JValue::Ref(obj)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getGameTime", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I64(lock(state).level.levels.get(&handle.0).map_or(0, |l| l.game_time))))
    });
    // Level / server / player residuals
    reg(loader, state, count, "net/minecraft/world/level/Level", "getRecipeManager", "()Lnet/minecraft/world/item/crafting/RecipeManager;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "recipe_manager");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "recipe_manager", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "isOutsideBuildHeight", "(Lnet/minecraft/core/BlockPos;)Z", |state, rt, args| {
        let pos = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "isOutsideBuildHeight pos missing".to_owned())?;
        let y = { let st = lock(state); pos_of(rt, &st, pos).map(|c| c.1).unwrap_or(0) };
        Ok(Some(JValue::I32(i32::from(!(-64..320).contains(&y)))))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "updateNeighborsAt", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let count = st.object_props.entry(handle.0).or_default().get("neighbor_updates").and_then(|v| v.as_i32()).unwrap_or(0) + 1;
        st.object_props.entry(handle.0).or_default().insert("neighbor_updates".to_owned(), JValue::I32(count));
        let _ = (rt, args);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "updateNeighbourForOutputSignal", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let count = st.object_props.entry(handle.0).or_default().get("output_signal_updates").and_then(|v| v.as_i32()).unwrap_or(0) + 1;
        st.object_props.entry(handle.0).or_default().insert("output_signal_updates".to_owned(), JValue::I32(count));
        let _ = (rt, args);
        Ok(None)
    });
    for (method, desc) in [
        ("getOptionalParameter", "(Lnet/minecraft/world/level/storage/loot/parameters/LootContextParam;)Ljava/lang/Object;"),
        ("withLuck", "(F)Lnet/minecraft/world/level/storage/loot/LootParams$Builder;"),
        ("withParameter", "(Lnet/minecraft/world/level/storage/loot/parameters/LootContextParam;Ljava/lang/Object;)Lnet/minecraft/world/level/storage/loot/LootParams$Builder;"),
        ("create", "(Lnet/minecraft/world/level/storage/loot/parameters/LootContextParamSet;)Lnet/minecraft/world/level/storage/loot/LootParams;"),
    ] {
        // LootParams$Builder implemented below with both constructors
        let _ = (method, desc);
    }
    // Server infrastructure
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getDataStorage", "()Lnet/minecraft/world/level/storage/DimensionDataStorage;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "data_storage");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "data_storage", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getPlayers", "(Ljava/util/function/Predicate;)Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let existing = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
        let mut st = lock(state);
        let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.collections.lists.insert(list.0, existing);
        let _ = predicate;
        Ok(Some(JValue::Ref(list)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getServer", "()Lnet/minecraft/server/MinecraftServer;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "server");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "server", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "registry_access");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let mut st = lock(state);
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(out.0).or_default().insert("level".to_owned(), JValue::Ref(handle));
        set_object_prop(&mut st, handle, "registry_access", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });

    // World / chunk / random host boundary.
    for owner in [
        "net/minecraft/world/level/Level",
        "net/minecraft/server/level/ServerLevel",
    ] {
        reg(loader, state, count, owner, "getRandom", "()Lnet/minecraft/util/RandomSource;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(level_random_value(rt, &mut st, handle)))
        });
        reg(loader, state, count, owner, "isLoaded", "(Lnet/minecraft/core/BlockPos;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos_handle = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "Level.isLoaded pos missing".to_owned())?;
            let st = lock(state);
            let coords = pos_of(rt, &st, pos_handle)
                .ok_or_else(|| "Level.isLoaded pos not BlockPos".to_owned())?;
            let chunk = (coords.0.div_euclid(16), coords.2.div_euclid(16));
            let loaded = st
                .level.levels
                .get(&handle.0)
                .is_some_and(|level| level.loaded_chunks.contains(&chunk));
            Ok(Some(JValue::I32(i32::from(loaded))))
        });
        reg(loader, state, count, owner, "hasChunk", "(II)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let chunk_x = i32_arg(args, 1)?;
            let chunk_z = i32_arg(args, 2)?;
            let loaded = lock(state)
                .level.levels
                .get(&handle.0)
                .is_some_and(|level| level.loaded_chunks.contains(&(chunk_x, chunk_z)));
            Ok(Some(JValue::I32(i32::from(loaded))))
        });
        reg(loader, state, count, owner, "setBlockAndUpdate", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z", |state, rt, args| {
            let level_handle = recv_handle(args)?;
            let pos_handle = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "Level.setBlockAndUpdate pos missing".to_owned())?;
            let block_state = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let coords = pos_of(rt, &st, pos_handle)
                .ok_or_else(|| "Level.setBlockAndUpdate pos not BlockPos".to_owned())?;
            let level = st.level.levels.entry(level_handle.0).or_default();
            level.blocks.insert(coords, block_state);
            level
                .loaded_chunks
                .insert((coords.0.div_euclid(16), coords.2.div_euclid(16)));
            Ok(Some(JValue::I32(1)))
        });
        reg(loader, state, count, owner, "removeBlock", "(Lnet/minecraft/core/BlockPos;Z)Z", |state, rt, args| {
            let level_handle = recv_handle(args)?;
            let pos_handle = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "Level.removeBlock pos missing".to_owned())?;
            let mut st = lock(state);
            let coords = pos_of(rt, &st, pos_handle)
                .ok_or_else(|| "Level.removeBlock pos not BlockPos".to_owned())?;
            let removed = st
                .level.levels
                .get_mut(&level_handle.0)
                .and_then(|level| level.blocks.remove(&coords))
                .is_some();
            Ok(Some(JValue::I32(i32::from(removed))))
        });
    }
    reg(loader, state, count, "net/minecraft/world/level/Level", "getChunkSource", "()Lnet/minecraft/world/level/chunk/ChunkSource;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        Ok(Some(level_chunk_source_value(rt, &mut st, handle)))
    });
    for desc in [
        "()Lnet/minecraft/server/level/ServerChunkCache;",
        "()Lnet/minecraft/world/level/chunk/ChunkSource;",
    ] {
        reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getChunkSource", desc, |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(level_chunk_source_value(rt, &mut st, handle)))
        });
    }
}

#[cfg(test)]
mod tests;
