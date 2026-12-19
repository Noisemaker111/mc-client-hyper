//! Actual `BlockEntity` level binding: `getLevel` / `hasLevel` / `setLevel`.
//!
//! In the pinned named Minecraft jar, `BlockEntity` owns
//! `protected Level level` (initially null), `getLevel()` returns that
//! field, `setLevel(Level)` assigns it, and `hasLevel()` is
//! `level != null`. Real tickers guard on it: SecurityCraft's
//! `LinkableBlockEntity.tick(Level, BlockPos, BlockState)` returns
//! immediately unless `hasLevel()`, and defers linked-block loading
//! while detached. A shim that always returns null makes every such
//! tick a silent no-op while still reporting success.
//!
//! State is keyed by receiver handle in the shared shim object props
//! under [`LEVEL_PROP`]; when the receiver's loaded hierarchy carries a
//! real `level` field slot (named `BlockEntity` lifted from a platform
//! index) the heap field is mirrored and read preferentially, matching
//! the named-jar field semantics. A receiver with no binding is
//! detached: `getLevel()` is null and `hasLevel()` is false. Binding is
//! explicit: `setLevel` from bytecode, or the host-side
//! [`bind_live`] used by the live ticker at registration.

use super::*;

pub(super) const OWNER: &str = "net/minecraft/world/level/block/entity/BlockEntity";
pub const GET_LEVEL_DESC: &str = "()Lnet/minecraft/world/level/Level;";
pub const HAS_LEVEL_DESC: &str = "()Z";
pub const SET_LEVEL_DESC: &str = "(Lnet/minecraft/world/level/Level;)V";
/// Shim-state object-prop key holding a block entity's bound level.
pub const LEVEL_PROP: &str = "level";

// Never overwrite an unrelated ticker's field named "level". In particular a
// subclass can hide the field with another descriptor or another Level.
fn level_slot(loader: &ModClassLoader, rt: &McRuntime, receiver: ObjHandle) -> Option<usize> {
    let slot = loader.field_slot(OWNER, LEVEL_PROP, "Lnet/minecraft/world/level/Level;")?;
    loader
        .is_instance_of_name(receiver, OWNER, rt)
        .then_some(slot)
}

fn stored_level(
    loader: &ModClassLoader,
    state: &ShimState,
    rt: &McRuntime,
    receiver: ObjHandle,
) -> JValue {
    level_slot(loader, rt, receiver)
        .and_then(|slot| rt.heap.get_field(receiver, slot).ok())
        .unwrap_or_else(|| object_prop_get(state, receiver, LEVEL_PROP))
}

fn store_level(
    loader: &ModClassLoader,
    state: &mut ShimState,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    value: JValue,
) {
    set_object_prop(state, receiver, LEVEL_PROP, value);
    if let Some(slot) = level_slot(loader, rt, receiver) {
        let _ = rt.heap.set_field(receiver, slot, value);
    }
}

/// Attach or detach both the shim state and the loaded Java field, if present.
pub fn bind_live(
    loader: &ModClassLoader,
    probe: &HostBoundaryProbe,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    level: Option<ObjHandle>,
) {
    store_level(
        loader,
        &mut lock(&probe.state),
        rt,
        receiver,
        level.map_or(JValue::Null, JValue::Ref),
    );
}

fn block_entity_level(
    loader: &ModClassLoader,
    probe: &HostBoundaryProbe,
    rt: &McRuntime,
    receiver: ObjHandle,
) -> Option<ObjHandle> {
    stored_level(loader, &lock(&probe.state), rt, receiver)
        .as_ref()
        .filter(|h| !h.is_null())
}

/// Whether `receiver` currently has a bound level (`hasLevel()`).
pub fn block_entity_has_level(
    loader: &ModClassLoader,
    probe: &HostBoundaryProbe,
    rt: &McRuntime,
    receiver: ObjHandle,
) -> bool {
    block_entity_level(loader, probe, rt, receiver).is_some()
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "getLevel",
        GET_LEVEL_DESC,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let value = stored_level(loader, &lock(state), rt, receiver);
            Ok(Some(if is_null_value(value) {
                JValue::Null
            } else {
                value
            }))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "hasLevel",
        HAS_LEVEL_DESC,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let value = stored_level(loader, &lock(state), rt, receiver);
            Ok(Some(JValue::I32(i32::from(!is_null_value(value)))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "setLevel",
        SET_LEVEL_DESC,
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let value = args.get(1).copied().ok_or_else(|| {
                ClassLoadError::NativeBridgeError(
                    "BlockEntity.setLevel requires a Level argument".to_owned(),
                )
            })?;
            store_level(loader, &mut lock(state), rt, receiver, value);
            Ok(None)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classloader::SHIM_CLASS_BLOCK_ENTITY;

    fn setup() -> (ModClassLoader, McRuntime, HostBoundaryProbe) {
        let mut loader = ModClassLoader::new();
        let (_count, probe) = register_default_mod_shims_with_probe(&mut loader);
        (loader, McRuntime::new(), probe)
    }

    #[test]
    fn detached_receiver_has_no_level_until_bound_and_detaches_again() {
        let (mut loader, mut rt, probe) = setup();
        let entity = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_ENTITY, 0);
        let level = rt.heap.alloc_instance(ClassId::LEVEL, 0);

        // Detached by default: named-jar semantics start `level = null`.
        assert!(!block_entity_has_level(&loader, &probe, &rt, entity));
        assert_eq!(
            loader
                .invoke_virtual(entity, "hasLevel", HAS_LEVEL_DESC, &[], &mut rt)
                .unwrap(),
            Some(JValue::I32(0))
        );
        assert_eq!(
            loader
                .invoke_virtual(entity, "getLevel", GET_LEVEL_DESC, &[], &mut rt)
                .unwrap(),
            Some(JValue::Null)
        );

        // Bytecode-visible `setLevel` binds the exact level handle.
        loader
            .invoke_virtual(
                entity,
                "setLevel",
                SET_LEVEL_DESC,
                &[JValue::Ref(level)],
                &mut rt,
            )
            .unwrap();
        assert!(block_entity_has_level(&loader, &probe, &rt, entity));
        assert_eq!(
            block_entity_level(&loader, &probe, &rt, entity),
            Some(level)
        );
        assert_eq!(
            loader
                .invoke_virtual(entity, "hasLevel", HAS_LEVEL_DESC, &[], &mut rt)
                .unwrap(),
            Some(JValue::I32(1))
        );
        assert_eq!(
            loader
                .invoke_virtual(entity, "getLevel", GET_LEVEL_DESC, &[], &mut rt)
                .unwrap(),
            Some(JValue::Ref(level))
        );

        // Host-side detach (ticker removal) restores detached semantics.
        bind_live(&loader, &probe, &mut rt, entity, None);
        assert!(!block_entity_has_level(&loader, &probe, &rt, entity));
        assert_eq!(
            loader
                .invoke_virtual(entity, "getLevel", GET_LEVEL_DESC, &[], &mut rt)
                .unwrap(),
            Some(JValue::Null)
        );

        // `setLevel(null)` from bytecode also detaches.
        bind_live(&loader, &probe, &mut rt, entity, Some(level));
        loader
            .invoke_virtual(entity, "setLevel", SET_LEVEL_DESC, &[JValue::Null], &mut rt)
            .unwrap();
        assert!(!block_entity_has_level(&loader, &probe, &rt, entity));
    }
}
