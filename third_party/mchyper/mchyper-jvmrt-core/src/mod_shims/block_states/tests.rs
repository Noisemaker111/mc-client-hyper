use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn block_state_and_level_state_mutate_and_read_back() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let block = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0));
    let state = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/block/Block",
        "defaultBlockState",
        "()Lnet/minecraft/world/level/block/state/BlockState;",
        &[block],
    )
    .expect("defaultBlockState");
    let lit_name = jstr(&mut rt, "lit");
    let property = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/block/state/properties/BooleanProperty",
        "create",
        "(Ljava/lang/String;)Lnet/minecraft/world/level/block/state/properties/BooleanProperty;",
        &[lit_name],
    )
    .expect("BooleanProperty.create");
    let lit_value = jstr(&mut rt, "true");
    let updated = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/block/state/BlockState",
        "setValue",
        "(Lnet/minecraft/world/level/block/state/properties/Property;Ljava/lang/Comparable;)Ljava/lang/Object;",
        &[state, property, lit_value],
    )
    .expect("setValue");
    let old_value = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/block/state/BlockState",
        "getValue",
        "(Lnet/minecraft/world/level/block/state/properties/Property;)Ljava/lang/Comparable;",
        &[state, property],
    );
    assert_eq!(old_value, Some(JValue::Null));
    let new_value = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/block/state/BlockState",
        "getValue",
        "(Lnet/minecraft/world/level/block/state/properties/Property;)Ljava/lang/Comparable;",
        &[updated, property],
    );
    assert_eq!(str_value(&rt, new_value), "true");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/block/state/BlockState",
            "getBlock",
            "()Lnet/minecraft/world/level/block/Block;",
            &[state],
        ),
        Some(block)
    );
    let level = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
    let pos = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BLOCK_POS, 3));
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/BlockPos",
        "<init>",
        "(III)V",
        &[pos, JValue::I32(1), JValue::I32(2), JValue::I32(3)],
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/Level",
        "setBlockAndUpdate",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z",
        &[level, pos, updated],
    );
    let got_state = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/Level",
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, pos],
    );
    assert_eq!(got_state, Some(updated));
    let be1 = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/Level",
        "getBlockEntity",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
        &[level, pos],
    );
    let be2 = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/level/Level",
        "getBlockEntity",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
        &[level, pos],
    );
    assert_eq!(be1, be2);
    assert!(be1.is_some());
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/Level",
            "isClientSide",
            "()Z",
            &[level],
        ),
        Some(JValue::I32(0))
    );
}
