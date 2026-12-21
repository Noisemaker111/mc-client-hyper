//! Shims standing in for enum constants and primitive `TYPE` fields shared across owners.

use super::*;

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (owner, field, name) in [
        ("net/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction", "EXECUTE", "EXECUTE"),
        ("net/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction", "SIMULATE", "SIMULATE"),
        ("net/minecraft/world/InteractionHand", "MAIN_HAND", "MAIN_HAND"),
        ("net/minecraft/world/InteractionHand", "OFF_HAND", "OFF_HAND"),
        ("net/minecraft/world/InteractionResult", "SUCCESS", "SUCCESS"),
        ("net/minecraft/world/InteractionResult", "CONSUME", "CONSUME"),
        ("net/minecraft/world/InteractionResult", "PASS", "PASS"),
        ("net/minecraft/world/InteractionResult", "FAIL", "FAIL"),
        ("net/minecraft/world/item/Rarity", "COMMON", "COMMON"),
        ("net/minecraft/world/item/Rarity", "UNCOMMON", "UNCOMMON"),
        ("net/minecraft/world/item/Rarity", "RARE", "RARE"),
        ("net/minecraft/world/item/Rarity", "EPIC", "EPIC"),
        ("net/minecraft/world/level/material/PushReaction", "NORMAL", "NORMAL"),
        ("net/minecraft/world/level/material/PushReaction", "DESTROY", "DESTROY"),
        ("net/minecraft/world/level/material/PushReaction", "BLOCK", "BLOCK"),
        ("net/minecraft/world/level/material/PushReaction", "IGNORE", "IGNORE"),
        ("net/minecraft/world/level/material/PushReaction", "PUSH_ONLY", "PUSH_ONLY"),
    ] {
        let captured = state.clone();
        let name_owned = name.to_owned();
        loader.register_static_field_factory(owner, field, "Ljava/lang/Object;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(&captured);
            st.objects.enums.insert(handle.0, (name_owned.clone(), 0));
            st.object_props.entry(handle.0).or_default().insert("enum_name".to_owned(), JValue::Ref(rt.heap.alloc_string(name_owned.clone())));
            JValue::Ref(handle)
        }));
    }
    // EquipmentSlot / InteractionHand enum values via shared static enums
    for (owner, names) in [
        ("net/minecraft/world/entity/EquipmentSlot", &["MAINHAND", "OFFHAND", "FEET", "LEGS", "CHEST", "HEAD", "BODY"][..]),
        ("net/minecraft/world/InteractionHand", &["MAIN_HAND", "OFF_HAND"][..]),
    ] {
        for field in names {
            let captured = state.clone();
            let field_owned = (*field).to_owned();
            loader.register_static_field_factory(owner, field, "Ljava/lang/Object;", Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                lock(&captured).objects.enums.insert(handle.0, (field_owned.clone(), 0));
                JValue::Ref(handle)
            }));
        }
        let count_len = names.len() as i32;
        reg(loader, state, count, owner, "values", &format!("()[L{owner};"), move |state, rt, _| {
            let handles: Vec<JValue> = (0..count_len).map(|_| JValue::Ref(alloc_bare_object(rt, state, ClassId::OBJECT))).collect();
            Ok(Some(alloc_object_array(rt, &handles)))
        });
    }
}
