use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn game_queries_require_the_provider_and_preserve_its_answer() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let stack = "net/minecraft/world/item/ItemStack";
    let entities = "(Ljava/lang/Class;Lnet/minecraft/world/phys/AABB;)Ljava/util/List;";
    // The default table is consulted even before lazy platform loading.
    for (owner, name, desc) in [
        (stack, "hasFoil", "()Z"),
        (stack, "isEnchantable", "()Z"),
        ("net/minecraft/world/level/chunk/ChunkSource", "getChunkNow", "(II)Lnet/minecraft/world/level/chunk/LevelChunk;"),
        ("net/minecraft/world/level/Level", "getEntitiesOfClass", entities),
        ("net/minecraft/server/level/ServerLevel", "getEntitiesOfClass", entities),
    ] {
        assert!(!loader.registered_shim_keys().contains(&(owner.into(), name.into(), desc.into())));
        assert!(matches!(loader.new_instance(owner, &mut rt), Err(ClassLoadError::ClassNotFound(_))));
    }
    let mut cp = CpBuilder::new();
    let bytes = build_class(&mut cp, stack, "java/lang/Object", vec![], vec![
        MethodSpec { access: 1, name: "hasFoil", descriptor: "()Z", max_stack: 1,
            max_locals: 1, code: vec![0x04, 0xac] },
        MethodSpec { access: 1, name: "isEnchantable", descriptor: "()Z", max_stack: 1,
            max_locals: 1, code: vec![0x03, 0xac] },
    ], vec![]);
    loader.define_class_bytes(&bytes).unwrap();
    let handle = loader.new_instance(stack, &mut rt).unwrap();
    for (method, expected) in [("hasFoil", 1), ("isEnchantable", 0)] {
        assert_eq!(loader.invoke_virtual(handle, method, "()Z", &[], &mut rt).unwrap(),
            Some(JValue::I32(expected)));
    }
}
