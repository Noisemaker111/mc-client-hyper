use super::*;
use crate::mod_shims::test_support::*;
use crate::mod_shims::registries::stock_blocks;
use crate::mod_shims::resource_location::{alloc_location, alloc_resource_key, parse_location};
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

fn counting_supplier_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let calls = cp.fieldref("demo/CountingSupplier", "CALLS", "I");
    let integer_value_of = cp.methodref(
        "java/lang/Integer",
        "valueOf",
        "(I)Ljava/lang/Integer;",
    );
    let get_code = cat(&[
        ref_code(0xB2, calls),
        vec![0x04, 0x60, 0x59],
        ref_code(0xB3, calls),
        ref_code(0xB8, integer_value_of),
        vec![0xB0],
    ]);
    build_class(
        &mut cp,
        "demo/CountingSupplier",
        "java/lang/Object",
        vec![FieldSpec {
            access: 0x0009,
            name: "CALLS",
            descriptor: "I",
        }],
        vec![
            MethodSpec {
                access: 0x0001,
                name: "<init>",
                descriptor: "()V",
                max_stack: 1,
                max_locals: 1,
                code: vec![0xB1],
            },
            MethodSpec {
                access: 0x0001,
                name: "get",
                descriptor: "()Ljava/lang/Object;",
                max_stack: 3,
                max_locals: 1,
                code: get_code,
            },
        ],
        Vec::new(),
    )
}

#[test]
fn registry_fields_preserve_aliases_paths_and_lookup_identity() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let mut keys = std::collections::BTreeMap::new();
    for row in include_str!("../../registry_keys_1_21_1.tsv").lines() {
        let (name, _) = row.split_once('\t').unwrap();
        let key = loader.resolve_static_field_shim(
            "net/minecraft/core/registries/Registries", name,
            "Lnet/minecraft/resources/ResourceKey;", &mut rt,
        ).unwrap();
        assert!(keys.insert(name, key).is_none());
    }
    assert_eq!(keys["DIMENSION"], keys["LEVEL_STEM"]);
    assert_ne!(keys["BIOME"], keys["BIOME_SOURCE"]);
    let biome = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceKey",
        "location", "()Lnet/minecraft/resources/ResourceLocation;", &[keys["BIOME"]]).unwrap();
    let text = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceLocation",
        "toString", "()Ljava/lang/String;", &[biome]).unwrap();
    assert_eq!(str_value(&rt, Some(text)), "minecraft:worldgen/biome");
    let restored = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceKey",
        "createRegistryKey", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[biome]).unwrap();
    assert_eq!(restored, keys["BIOME"]);
    assert_eq!(loader.resolve_static_field_shim(
        "net/minecraft/core/registries/Registries", "UNDECLARED_REGISTRY",
        "Lnet/minecraft/resources/ResourceKey;", &mut rt,
    ), None);
}

#[test]
fn stock_root_and_creative_tab_keys_share_the_published_identities() {
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    let owner = "net/minecraft/core/registries/BuiltInRegistries";
    let root = loader.resolve_static_field_shim(owner, "WRITABLE_REGISTRY",
        "Lnet/minecraft/core/WritableRegistry;", &mut rt).unwrap();
    assert_eq!(Some(root), loader.resolve_static_field_shim(owner, "REGISTRY",
        "Lnet/minecraft/core/Registry;", &mut rt));
    for row in include_str!("../../builtin_registries_1_21_1.tsv").lines() {
        let (field, rest) = row.split_once('\t').unwrap();
        let (desc, id) = rest.split_once('\t').unwrap();
        let value = loader.resolve_static_field_shim(owner, field, desc, &mut rt).unwrap();
        let st = lock(&state);
        let root = &st.registries.registries[&root.as_ref().unwrap().0];
        if id == "minecraft:root" {
            assert!(!root.entries.contains_key(id));
        } else {
            assert_eq!(root.entries[id], value);
            assert_eq!(root.by_value[&value.as_ref().unwrap().0], id);
        }
    }
    for row in include_str!("../../creative_tabs_1_21_1.tsv").lines() {
        let (field, rest) = row.split_once('\t').unwrap();
        let (desc, id) = rest.split_once('\t').unwrap();
        let key = loader.resolve_static_field_shim("net/minecraft/world/item/CreativeModeTabs",
            field, desc, &mut rt).unwrap();
        let (ns, path) = parse_location(id);
        let expected = alloc_resource_key(&mut rt, &mut lock(&state),
            "minecraft:creative_mode_tab".to_owned(), ns, path);
        assert_eq!(key, expected);
    }
}

#[test]
fn stock_block_fields_share_registry_order_and_reverse_lookup() {
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    let owner = "net/minecraft/world/level/block/Blocks";
    let registry = loader.resolve_static_field_shim("net/minecraft/core/registries/BuiltInRegistries",
        "BLOCK", "Lnet/minecraft/core/DefaultedRegistry;", &mut rt).unwrap().as_ref().unwrap();
    let mut handles = std::collections::HashSet::new();
    for (index, (field, descriptor, id, air)) in stock_blocks().enumerate() {
        let value = loader.resolve_static_field_shim(owner, field, descriptor, &mut rt).unwrap();
        let handle = value.as_ref().unwrap().0;
        assert!(handles.insert(handle));
        let st = lock(&state);
        let data = &st.registries.registries[&registry.0];
        assert_eq!(data.order[index], id);
        assert_eq!(data.entries[id], value);
        assert_eq!(data.by_value[&handle], id);
        assert_eq!(st.block_states.blocks_air[&handle], air);
    }
    assert_eq!(handles.len(), 1060);
    assert_eq!(loader.resolve_static_field_shim(owner, "WHEAT", "Ljava/lang/Object;", &mut rt), None);
    assert_eq!(loader.resolve_static_field_shim(owner, "UNDECLARED", "Lnet/minecraft/world/level/block/Block;", &mut rt), None);
    assert!(rt.registered_mod_entries.is_empty());
}

#[test]
fn stock_item_fields_are_distinct_and_stable() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let mut item = |name| loader.resolve_static_field_shim(
        "net/minecraft/world/item/Items",
        name,
        "Lnet/minecraft/world/item/Item;",
        &mut rt,
    );
    let mut identities = std::collections::HashSet::new();
    for field in include_str!("../../item_fields_1_21_1.txt").lines() {
        let value = item(field).unwrap();
        assert!(identities.insert(value.as_ref().unwrap().0), "{field}");
        assert_eq!(item(field), Some(value));
    }
    assert_ne!(item("BOOK"), item("ENCHANTED_BOOK"));
    assert_eq!(item("UNDECLARED_ITEM"), None);
}

#[test]
fn mapped_registry_retains_its_own_key_sync_and_entries() {
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    let mapped = "net/minecraft/core/MappedRegistry";
    let base = "net/neoforged/neoforge/registries/BaseMappedRegistry";
    let key = alloc_resource_key(&mut rt, &mut lock(&state),
        "minecraft:root".into(), "test".into(), "things".into());
    let first = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0));
    let other = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0));
    for receiver in [first, other] {
        call_shim(&mut loader, &mut rt, mapped, "<init>",
            "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;Z)V",
            &[receiver, key, JValue::Null, JValue::I32(0)]);
    }
    call_shim(&mut loader, &mut rt, base, "setSync", "(Z)V", &[first, JValue::I32(1)]);
    let id = alloc_location(&mut rt, &mut lock(&state), "demo".into(), "entry".into());
    let value = jstr(&mut rt, "unique");
    let saved = call_shim(&mut loader, &mut rt, "net/minecraft/core/Registry", "register",
        "(Lnet/minecraft/core/Registry;Lnet/minecraft/resources/ResourceLocation;Ljava/lang/Object;)Ljava/lang/Object;",
        &[first, id, value]);
    assert_eq!(saved, Some(value));
    assert_eq!(rt.registry_writes, vec![("test:things".to_owned(), "demo:entry".to_owned())]);
    for (receiver, sync, expected) in [(first, 1, value), (other, 0, JValue::Null)] {
        assert_eq!(call_shim(&mut loader, &mut rt, base, "doesSync", "()Z", &[receiver]),
            Some(JValue::I32(sync)));
        assert_eq!(call_shim(&mut loader, &mut rt, base, "key",
            "()Lnet/minecraft/resources/ResourceKey;", &[receiver]), Some(key));
        assert_eq!(call_shim(&mut loader, &mut rt, mapped, "get",
            "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;", &[receiver, id]), Some(expected));
    }
}

#[test]
fn deferred_register_and_holder_are_stateful() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    loader
        .define_class_bytes(&counting_supplier_bytes())
        .expect("define demo/CountingSupplier");
    let mut rt = McRuntime::new();
    let registry = loader
        .resolve_static_field_shim(
            "net/minecraft/core/registries/BuiltInRegistries",
            "ITEM",
            "Lnet/minecraft/core/DefaultedRegistry;",
            &mut rt,
        )
        .expect("BuiltInRegistries.ITEM");
    let mod_id = jstr(&mut rt, "demo");
    let register = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredRegister",
        "create",
        "(Lnet/minecraft/core/Registry;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;",
        &[registry, mod_id],
    )
    .expect("create register");
    let supplier = JValue::Ref(
        loader
            .new_instance("demo/CountingSupplier", &mut rt)
            .expect("new supplier"),
    );
    let thing = jstr(&mut rt, "thing");
    let holder = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredRegister",
        "register",
        "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
        &[register, thing, supplier],
    )
    .expect("register holder");
    assert_eq!(
        rt.registered_mod_entries,
        vec![(
            "minecraft:item".to_owned(),
            "demo".to_owned(),
            "thing".to_owned()
        )]
    );
    let bound = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredHolder",
        "isBound",
        "()Z",
        &[holder],
    );
    assert_eq!(bound, Some(JValue::I32(1)));
    let id = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredHolder",
        "getId",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[holder],
    )
    .expect("id handle");
    let id_text = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/resources/ResourceLocation",
        "toString",
        "()Ljava/lang/String;",
        &[id],
    );
    assert_eq!(str_value(&rt, id_text), "demo:thing");
    let first = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredHolder",
        "get",
        "()Ljava/lang/Object;",
        &[holder],
    );
    let second = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredHolder",
        "get",
        "()Ljava/lang/Object;",
        &[holder],
    );
    let mut value_of = |value: Option<JValue>| -> i32 {
        match value {
            Some(JValue::Ref(handle)) => call_shim(
                &mut loader,
                &mut rt,
                "java/lang/Integer",
                "intValue",
                "()I",
                &[JValue::Ref(handle)],
            )
            .and_then(|v| v.as_i32())
            .expect("intValue"),
            other => panic!("not boxed int: {other:?}"),
        }
    };
    let first_value = value_of(first);
    let second_value = value_of(second);
    assert_eq!((first_value, second_value), (1, 1));
    // Supplier invoked exactly once for two get() calls (cached).
    assert_eq!(
        loader.get_static("demo/CountingSupplier", "CALLS"),
        Some(JValue::I32(1))
    );
    let entries = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/registries/DeferredRegister",
        "getEntries",
        "()Ljava/util/Collection;",
        &[register],
    )
    .expect("getEntries");
    let entries_handle = entries.as_ref().expect("entries handle");
    let size = call_shim(
        &mut loader,
        &mut rt,
        "java/util/ArrayList",
        "size",
        "()I",
        &[JValue::Ref(entries_handle)],
    );
    assert_eq!(size, Some(JValue::I32(1)));
}
