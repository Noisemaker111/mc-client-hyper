use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

fn call_str(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    owner: &str,
    name: &str,
    descriptor: &str,
    args: &[JValue],
) -> String {
    let value = call_shim(loader, rt, owner, name, descriptor, args);
    str_value(rt, value)
}

#[test]
fn uuid_arrays_and_collections_are_stateful() {
    let mut loader = ModClassLoader::new();
    let (registered, _state) = register_default_mod_shims_with_state(&mut loader);
    assert!(registered > 1000);
    let mut rt = McRuntime::new();

    let text = "123e4567-e89b-12d3-a456-426614174000";
    let uuid_text = jstr(&mut rt, text);
    let uuid = call_shim(
        &mut loader,
        &mut rt,
        "java/util/UUID",
        "fromString",
        "(Ljava/lang/String;)Ljava/util/UUID;",
        &[uuid_text],
    )
    .expect("UUID.fromString");
    assert_eq!(
        call_str(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "toString",
            "()Ljava/lang/String;",
            &[uuid],
        ),
        text
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "getMostSignificantBits",
            "()J",
            &[uuid],
        ),
        Some(JValue::I64(0x123e_4567_e89b_12d3_u64 as i64))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "getLeastSignificantBits",
            "()J",
            &[uuid],
        ),
        Some(JValue::I64(0xa456_4266_1417_4000_u64 as i64))
    );
    let same_uuid = call_shim(
        &mut loader,
        &mut rt,
        "java/util/UUID",
        "fromString",
        "(Ljava/lang/String;)Ljava/util/UUID;",
        &[uuid_text],
    )
    .expect("UUID.fromString same");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "equals",
            "(Ljava/lang/Object;)Z",
            &[uuid, same_uuid],
        ),
        Some(JValue::I32(1))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "hashCode",
            "()I",
            &[uuid],
        ),
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "hashCode",
            "()I",
            &[same_uuid],
        )
    );
    let random_a = call_shim(&mut loader, &mut rt, "java/util/UUID", "randomUUID", "()Ljava/util/UUID;", &[])
        .expect("randomUUID");
    let random_b = call_shim(&mut loader, &mut rt, "java/util/UUID", "randomUUID", "()Ljava/util/UUID;", &[])
        .expect("randomUUID");
    assert_ne!(random_a, random_b);
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "equals",
            "(Ljava/lang/Object;)Z",
            &[random_a, random_b],
        ),
        Some(JValue::I32(0))
    );
    let name_bytes = alloc_object_array(
        &mut rt,
        &[JValue::I32(1), JValue::I32(2), JValue::I32(3)],
    );
    let named_a = call_shim(
        &mut loader,
        &mut rt,
        "java/util/UUID",
        "nameUUIDFromBytes",
        "([B)Ljava/util/UUID;",
        &[name_bytes],
    )
    .expect("nameUUIDFromBytes");
    let named_b = call_shim(
        &mut loader,
        &mut rt,
        "java/util/UUID",
        "nameUUIDFromBytes",
        "([B)Ljava/util/UUID;",
        &[name_bytes],
    )
    .expect("nameUUIDFromBytes repeat");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "equals",
            "(Ljava/lang/Object;)Z",
            &[named_a, named_b],
        ),
        Some(JValue::I32(1))
    );

    let array = rt.heap.alloc_int_array(5);
    for (index, value) in [5, 1, 4, 2, 3].into_iter().enumerate() {
        rt.heap.int_array_set(array, index, value).expect("set array");
    }
    let array_value = JValue::Ref(array);
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/Arrays",
        "sort",
        "([I)V",
        &[array_value],
    );
    let sorted: Vec<i32> = (0..5)
        .map(|index| rt.heap.int_array_get(array, index).expect("get sorted"))
        .collect();
    assert_eq!(sorted, vec![1, 2, 3, 4, 5]);
    assert_eq!(
        call_str(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "toString",
            "([I)Ljava/lang/String;",
            &[array_value],
        ),
        "[1, 2, 3, 4, 5]"
    );
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/Arrays",
        "fill",
        "([II)V",
        &[array_value, JValue::I32(7)],
    );
    assert_eq!(
        call_str(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "toString",
            "([I)Ljava/lang/String;",
            &[array_value],
        ),
        "[7, 7, 7, 7, 7]"
    );
    let other_array = rt.heap.alloc_int_array(5);
    for index in 0..5 {
        rt.heap.int_array_set(other_array, index, 7).expect("set other array");
    }
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "equals",
            "([I[I)Z",
            &[array_value, JValue::Ref(other_array)],
        ),
        Some(JValue::I32(1))
    );
    rt.heap.int_array_set(other_array, 2, 8).expect("change other array");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "equals",
            "([I[I)Z",
            &[array_value, JValue::Ref(other_array)],
        ),
        Some(JValue::I32(0))
    );
    let x_text = jstr(&mut rt, "x");
    let y_text = jstr(&mut rt, "y");
    let object_array = alloc_object_array(&mut rt, &[x_text, y_text]);
    let as_list = call_shim(
        &mut loader,
        &mut rt,
        "java/util/Arrays",
        "asList",
        "([Ljava/lang/Object;)Ljava/util/List;",
        &[object_array],
    )
    .expect("Arrays.asList");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[as_list, JValue::I32(1)],
        )
        .and_then(|value| heap_string(&rt, value)),
        Some("y".to_owned())
    );

    let list = JValue::Ref(rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0));
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/ArrayList",
        "<init>",
        "()V",
        &[list],
    );
    for value in [10, 2, 33] {
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list, JValue::I32(value)],
        );
    }
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "sort",
        "(Ljava/util/List;)V",
        &[list],
    );
    let first = call_shim(
        &mut loader,
        &mut rt,
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
        &[list, JValue::I32(0)],
    );
    assert_eq!(first, Some(JValue::I32(2)));
    let last = call_shim(
        &mut loader,
        &mut rt,
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
        &[list, JValue::I32(2)],
    );
    assert_eq!(last, Some(JValue::I32(33)));
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "max",
            "(Ljava/util/Collection;)Ljava/lang/Object;",
            &[list],
        ),
        Some(JValue::I32(33))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "min",
            "(Ljava/util/Collection;)Ljava/lang/Object;",
            &[list],
        ),
        Some(JValue::I32(2))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "reverse",
        "(Ljava/util/List;)V",
        &[list],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[list, JValue::I32(0)],
        ),
        Some(JValue::I32(33))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "swap",
        "(Ljava/util/List;II)V",
        &[list, JValue::I32(0), JValue::I32(2)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[list, JValue::I32(0)],
        ),
        Some(JValue::I32(2))
    );
    let snapshot = call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "unmodifiableList",
        "(Ljava/util/List;)Ljava/util/List;",
        &[list],
    )
    .expect("unmodifiableList");
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/ArrayList",
        "add",
        "(Ljava/lang/Object;)Z",
        &[list, JValue::I32(99)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "size",
            "()I",
            &[snapshot],
        ),
        Some(JValue::I32(3))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "size",
            "()I",
            &[list],
        ),
        Some(JValue::I32(4))
    );
    let only_text = jstr(&mut rt, "only");
    let singleton = call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "singletonList",
        "(Ljava/lang/Object;)Ljava/util/List;",
        &[only_text],
    )
    .expect("singletonList");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "size",
            "()I",
            &[singleton],
        ),
        Some(JValue::I32(1))
    );
    let empty = call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "emptyList",
        "()Ljava/util/List;",
        &[],
    )
    .expect("emptyList");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "isEmpty",
            "()Z",
            &[empty],
        ),
        Some(JValue::I32(1))
    );
    let set = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0));
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/HashSet",
        "<init>",
        "()V",
        &[set],
    );
    let set_a = jstr(&mut rt, "a");
    let set_b = jstr(&mut rt, "b");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/HashSet",
            "add",
            "(Ljava/lang/Object;)Z",
            &[set, set_a],
        ),
        Some(JValue::I32(1))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "java/util/HashSet",
        "add",
        "(Ljava/lang/Object;)Z",
        &[set, set_b],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/HashSet",
            "add",
            "(Ljava/lang/Object;)Z",
            &[set, set_a],
        ),
        Some(JValue::I32(0))
    );
    let unmodifiable_set = call_shim(
        &mut loader,
        &mut rt,
        "java/util/Collections",
        "unmodifiableSet",
        "(Ljava/util/Set;)Ljava/util/Set;",
        &[set],
    )
    .expect("unmodifiableSet");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Set",
            "size",
            "()I",
            &[unmodifiable_set],
        ),
        Some(JValue::I32(2))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Set",
            "contains",
            "(Ljava/lang/Object;)Z",
            &[unmodifiable_set, set_b],
        ),
        Some(JValue::I32(1))
    );
}
