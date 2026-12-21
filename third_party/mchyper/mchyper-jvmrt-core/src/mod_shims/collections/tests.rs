use super::*;
use crate::mod_shims::test_support::*;
use crate::mod_shims::collections::immutable_map_entries;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn immutable_table_copy_uses_the_loaded_iteration_direction_and_checks_pairs() {
    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    let owner = "java/util/ImmutableCollections$MapN";
    let statics = "java/util/ImmutableCollections";
    let bytes = build_class(&mut CpBuilder::new(), owner, "java/lang/Object", vec![
        FieldSpec { access: 0x10, name: "size", descriptor: "I" },
        FieldSpec { access: 0x10, name: "table", descriptor: "[Ljava/lang/Object;" },
    ], vec![], vec![]);
    loader.define_class_bytes(&bytes).unwrap();
    let map = loader.new_instance(owner, &mut rt).unwrap();
    let x = jstr(&mut rt, "x");
    let y = jstr(&mut rt, "y");
    let empty = JValue::Null;
    let table = alloc_object_array(&mut rt, &[x, y, y, x, empty, empty, empty, empty]);
    assert!(loader.set_instance_field_by_name(map, "table", table, &mut rt));
    assert!(loader.set_instance_field_by_name(map, "size", JValue::I32(2), &mut rt));
    loader.set_static(statics, "SALT32L", JValue::I64(1 << 31));
    loader.set_static(statics, "REVERSE", JValue::I32(1));
    assert_eq!(immutable_map_entries(&loader, &rt, map).unwrap(), [(x, y), (y, x)]);
    loader.set_static(statics, "REVERSE", JValue::I32(0));
    assert_eq!(immutable_map_entries(&loader, &rt, map).unwrap(), [(y, x), (x, y)]);
    rt.heap.set_field(table.as_ref().unwrap(), 1, JValue::Null).unwrap();
    assert!(immutable_map_entries(&loader, &rt, map).is_err());
}
