use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn stock_tags_round_trip_through_registry_and_location_without_descriptor_fallback() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let mut fields = std::collections::BTreeSet::new();
    let mut identities = std::collections::BTreeMap::new();
    let ty = "net/minecraft/tags/TagKey";
    let desc = "Lnet/minecraft/tags/TagKey;";
    let create = "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/tags/TagKey;";
    for row in include_str!("../../tag_fields_1_21_1.tsv").lines() {
        let parts: Vec<_> = row.split('\t').collect();
        let &[owner, field, registry, id] = parts.as_slice() else { panic!("bad tag row") };
        assert!(fields.insert((owner, field)));
        let tag = loader.resolve_static_field_shim(owner, field, desc, &mut rt).unwrap();
        let key = call_shim(&mut loader, &mut rt, ty, "registry", "()Lnet/minecraft/resources/ResourceKey;", &[tag]).unwrap();
        let key_id = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceKey", "location", "()Lnet/minecraft/resources/ResourceLocation;", &[key]).unwrap();
        let location = call_shim(&mut loader, &mut rt, ty, "location", "()Lnet/minecraft/resources/ResourceLocation;", &[tag]).unwrap();
        for (value, expected) in [(location, id), (key_id, registry)] {
            let text = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceLocation", "toString", "()Ljava/lang/String;", &[value]);
            assert_eq!(str_value(&rt, text), expected);
        }
        assert_eq!(call_shim(&mut loader, &mut rt, ty, "create", create, &[key, location]), Some(tag));
        if let Some(previous) = identities.insert(tag.as_ref().unwrap().0, (registry, id)) {
            assert_eq!(previous, (registry, id));
        }
        assert!(loader.resolve_static_field_shim(owner, field, "Ljava/lang/Object;", &mut rt).is_none());
    }
    assert_eq!(fields.len(), 552);
    assert!(loader.resolve_static_field_shim("net/minecraft/tags/BlockTags", "NO_SUCH_TAG", desc, &mut rt).is_none());
    // This real loader field is c:nuggets/iron. Without a loader the
    // runtime cannot derive either the namespace or path from its name.
    assert!(loader.resolve_static_field_shim("net/neoforged/neoforge/common/Tags$Items", "NUGGETS_IRON", desc, &mut rt).is_none());
    let invalid = JValue::Ref(rt.heap.alloc_string("minecraft:block".to_owned()));
    assert!(loader.invoke_static(ty, "create", create, &[invalid, invalid], &mut rt).is_err());
}
