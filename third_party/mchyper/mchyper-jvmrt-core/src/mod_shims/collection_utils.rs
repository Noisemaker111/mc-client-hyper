//! Shims standing in for `java.util.Arrays`, `Collections` and `Comparator`.

use super::*;
use crate::mod_shims::collections::{alloc_immutable_set, list_values, map_string_values, set_values};
use crate::mod_shims::streams::alloc_stream;

pub(super) fn default_value_cmp(
    rt: &McRuntime,
    state: &ShimState,
    lhs: JValue,
    rhs: JValue,
) -> std::cmp::Ordering {
    let unbox = |value: JValue| -> JValue {
        if let Some(handle) = value.as_ref()
            && let Some(inner) = state.boxed_numbers.boxed.get(&handle.0)
        {
            return *inner;
        }
        value
    };
    match (unbox(lhs), unbox(rhs)) {
        (JValue::I32(a), JValue::I32(b)) => a.cmp(&b),
        (JValue::I64(a), JValue::I64(b)) => a.cmp(&b),
        (JValue::I32(a), JValue::I64(b)) => i64::from(a).cmp(&b),
        (JValue::I64(a), JValue::I32(b)) => a.cmp(&i64::from(b)),
        (JValue::F64(a), JValue::F64(b)) => a.total_cmp(&b),
        (JValue::F64(a), JValue::I32(b)) => a.total_cmp(&f64::from(b)),
        (JValue::I32(a), JValue::F64(b)) => f64::from(a).total_cmp(&b),
        (JValue::F64(a), JValue::I64(b)) => a.total_cmp(&(b as f64)),
        (JValue::I64(a), JValue::F64(b)) => (a as f64).total_cmp(&b),
        (a, b) => stringify(rt, state, a).cmp(&stringify(rt, state, b)),
    }
}

pub(super) fn sort_values_by_comparator(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    values: &mut [JValue],
    comparator: JValue,
) -> Result<(), String> {
    if values.len() < 2 {
        return Ok(());
    }
    if is_null_value(comparator) {
        let st = lock(state);
        values.sort_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        return Ok(());
    }
    // Stable insertion sort invoking the comparator shim through the loader.
    for i in 1..values.len() {
        let mut j = i;
        while j > 0 {
            let cmp = match invoke_object_method(
                loader,
                rt,
                comparator,
                "compare",
                "(Ljava/lang/Object;Ljava/lang/Object;)I",
                &[values[j - 1], values[j]],
            ) {
                Ok(value) => value.unwrap_or(JValue::I32(0)),
                Err(_) => loader
                    .invoke_static(
                        "java/util/Comparator",
                        "compare",
                        "(Ljava/lang/Object;Ljava/lang/Object;)I",
                        &[comparator, values[j - 1], values[j]],
                        rt,
                    )
                    .map_err(|err| err.to_string())?
                    .unwrap_or(JValue::I32(0)),
            };
            let greater = matches!(cmp, JValue::I32(v) if v > 0);
            if !greater {
                break;
            }
            values.swap(j - 1, j);
            j -= 1;
        }
    }
    Ok(())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #2: java/util/Arrays ----
    reg(loader, state, count, "java/util/Arrays", "asList", "([Ljava/lang/Object;)Ljava/util/List;", |state, rt, args| {
        let arr = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "asList arg not array".to_owned())?;
        let len = array_len_of(rt, arr).ok_or_else(|| "asList on non-array".to_owned())?;
        let mut elems = Vec::with_capacity(len);
        for i in 0..len {
            elems.push(array_elem_of(rt, arr, i).unwrap_or(JValue::Null));
        }
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).collections.lists.insert(handle.0, elems);
        Ok(Some(JValue::Ref(handle)))
    });
    for desc in ["([Ljava/lang/Object;I)[Ljava/lang/Object;", "([II)[I"] {
        reg(loader, state, count, "java/util/Arrays", "copyOf", desc, |_, rt, args| {
            let arr = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "copyOf arg not array".to_owned())?;
            let new_len = i32_arg(args, 1)?;
            if new_len < 0 {
                return Err("copyOf negative length".to_owned());
            }
            let old_len = array_len_of(rt, arr).unwrap_or(0);
            let mut elems = Vec::with_capacity(new_len as usize);
            for i in 0..new_len as usize {
                elems.push(if i < old_len { array_elem_of(rt, arr, i).unwrap_or(JValue::Null) } else { JValue::Null });
            }
            Ok(Some(alloc_object_array(rt, &elems)))
        });
    }

    // ---- Shim Pack #2: java/util/Collections ----
    reg(loader, state, count, "java/util/Collections", "emptyList", "()Ljava/util/List;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.collections.lists.insert(handle.0, Vec::new());
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Collections", "emptyMap", "()Ljava/util/Map;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
        st.collections.maps.insert(handle.0, HashMap::new());
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Collections", "emptySet", "()Ljava/util/Set;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        st.collections.sets.insert(handle.0, Vec::new());
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Collections", "singletonList", "(Ljava/lang/Object;)Ljava/util/List;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.collections.lists.insert(handle.0, vec![value]);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Collections", "unmodifiableList", "(Ljava/util/List;)Ljava/util/List;", |state, rt, args| {
        let src = args.first().and_then(|v| v.as_ref());
        let snapshot = src.and_then(|h| lock(state).collections.lists.get(&h.0).cloned()).unwrap_or_default();
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.collections.lists.insert(handle.0, snapshot);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Arrays", "stream", "([Ljava/lang/Object;)Ljava/util/stream/Stream;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.stream arg not array".to_owned())?;
        let len = array_len_of(rt, array).ok_or_else(|| "Arrays.stream on non-array".to_owned())?;
        let mut items = Vec::with_capacity(len);
        for index in 0..len {
            items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });

    // ---- Pack #4: java/util/Arrays extras ----
    reg(loader, state, count, "java/util/Arrays", "fill", "([II)V", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.fill array missing".to_owned())?;
        let value = i32_arg(args, 1)?;
        let len = array_len_of(rt, array).unwrap_or(0);
        for index in 0..len {
            set_array_elem(rt, array, index, JValue::I32(value));
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "fill", "([Ljava/lang/Object;Ljava/lang/Object;)V", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.fill array missing".to_owned())?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        let len = array_len_of(rt, array).unwrap_or(0);
        for index in 0..len {
            set_array_elem(rt, array, index, value);
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "sort", "([I)V", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.sort array missing".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut values: Vec<i32> = (0..len).map(|i| array_elem_of(rt, array, i).and_then(|v| v.as_i32()).unwrap_or(0)).collect();
        values.sort_unstable();
        for (index, value) in values.into_iter().enumerate() {
            set_array_elem(rt, array, index, JValue::I32(value));
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "sort", "([Ljava/lang/Object;)V", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.sort array missing".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let st = lock(state);
        let mut values: Vec<JValue> = (0..len).map(|i| array_elem_of(rt, array, i).unwrap_or(JValue::Null)).collect();
        values.sort_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        drop(st);
        for (index, value) in values.into_iter().enumerate() {
            set_array_elem(rt, array, index, value);
        }
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/Arrays", "sort", "([Ljava/lang/Object;Ljava/util/Comparator;)V", |loader, state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.sort array missing".to_owned())?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut values: Vec<JValue> = (0..len).map(|i| array_elem_of(rt, array, i).unwrap_or(JValue::Null)).collect();
        sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
        for (index, value) in values.into_iter().enumerate() {
            set_array_elem(rt, array, index, value);
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "toString", "([I)Ljava/lang/String;", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref());
        let len = array.and_then(|a| array_len_of(rt, a)).unwrap_or(0);
        let parts: Vec<String> = (0..len).map(|i| array_elem_of(rt, array.unwrap(), i).and_then(|v| v.as_i32()).unwrap_or(0).to_string()).collect();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("[{}]", parts.join(", "))))))
    });
    reg(loader, state, count, "java/util/Arrays", "toString", "([Ljava/lang/Object;)Ljava/lang/String;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref());
        let len = array.and_then(|a| array_len_of(rt, a)).unwrap_or(0);
        let st = lock(state);
        let parts: Vec<String> = (0..len).map(|i| stringify(rt, &st, array.and_then(|a| array_elem_of(rt, a, i)).unwrap_or(JValue::Null))).collect();
        drop(st);
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("[{}]", parts.join(", "))))))
    });
    reg(loader, state, count, "java/util/Arrays", "equals", "([I[I)Z", |_, rt, args| {
        let a = args.first().and_then(|v| v.as_ref());
        let b = args.get(1).and_then(|v| v.as_ref());
        let same = match (a, b) {
            (Some(a), Some(b)) => {
                let len = array_len_of(rt, a).unwrap_or(0);
                len == array_len_of(rt, b).unwrap_or(usize::MAX)
                    && (0..len).all(|i| {
                        array_elem_of(rt, a, i).and_then(|v| v.as_i32())
                            == array_elem_of(rt, b, i).and_then(|v| v.as_i32())
                    })
            }
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(same))))
    });
    reg(loader, state, count, "java/util/Arrays", "stream", "([I)Ljava/util/stream/IntStream;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.stream array missing".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let values: Vec<i32> = (0..len).map(|i| array_elem_of(rt, array, i).and_then(|v| v.as_i32()).unwrap_or(0)).collect();
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).streams.int_streams.insert(handle.0, values);
        Ok(Some(JValue::Ref(handle)))
    });

    // ---- Pack #4: java/util/Collections extras ----
    reg(loader, state, count, "java/util/Collections", "shuffle", "(Ljava/util/List;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        st.uuid.uuid_counter = st.uuid.uuid_counter.wrapping_add(0x9E37_79B9);
        let seed = st.uuid.uuid_counter;
        let mut rng = seed | 1;
        if let Some(list) = st.collections.lists.get_mut(&handle.0) {
            for i in (1..list.len()).rev() {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let j = (rng % (i as u64 + 1)) as usize;
                list.swap(i, j);
            }
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "unmodifiableSet", "(Ljava/util/Set;)Ljava/util/Set;", |state, rt, args| {
        let src = args.first().and_then(|v| v.as_ref()).map(|h| set_values(&lock(state), h)).unwrap_or_default();
        let mut st = lock(state);
        Ok(Some(alloc_immutable_set(rt, &mut st, src)))
    });
    reg(loader, state, count, "java/util/Collections", "unmodifiableMap", "(Ljava/util/Map;)Ljava/util/Map;", |state, rt, args| {
        let src = args.first().and_then(|v| v.as_ref()).map(|h| map_string_values(&lock(state), h)).unwrap_or_default();
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
        st.collections.maps.insert(handle.0, src);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Collections", "max", "(Ljava/util/Collection;)Ljava/lang/Object;", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collections.max collection missing".to_owned())?;
        let items = list_values(&lock(state), handle);
        let st = lock(state);
        let max = items.into_iter().max_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        match max {
            Some(value) => Ok(Some(value)),
            None => Err("NoSuchElementException".to_owned()),
        }
    });
    reg(loader, state, count, "java/util/Collections", "min", "(Ljava/util/Collection;)Ljava/lang/Object;", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collections.min collection missing".to_owned())?;
        let items = list_values(&lock(state), handle);
        let st = lock(state);
        let min = items.into_iter().min_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        match min {
            Some(value) => Ok(Some(value)),
            None => Err("NoSuchElementException".to_owned()),
        }
    });
    reg_ctx(loader, state, count, "java/util/Collections", "sort", "(Ljava/util/List;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut values = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
        sort_values_by_comparator(loader, state, rt, &mut values, JValue::Null)?;
        lock(state).collections.lists.insert(handle.0, values);
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/Collections", "sort", "(Ljava/util/List;Ljava/util/Comparator;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let mut values = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
        sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
        lock(state).collections.lists.insert(handle.0, values);
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "reverse", "(Ljava/util/List;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        if let Some(list) = lock(state).collections.lists.get_mut(&handle.0) {
            list.reverse();
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "swap", "(Ljava/util/List;II)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let i = i32_arg(args, 1)?;
        let j = i32_arg(args, 2)?;
        if let Some(list) = lock(state).collections.lists.get_mut(&handle.0) {
            let (Ok(i), Ok(j)) = (usize::try_from(i), usize::try_from(j)) else { return Err("swap index out of bounds".to_owned()); };
            if i >= list.len() || j >= list.len() {
                return Err("swap index out of bounds".to_owned());
            }
            list.swap(i, j);
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "addAll", "(Ljava/util/Collection;[Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collections.addAll target missing".to_owned())?;
        let mut additions = Vec::new();
        if let Some(array) = args.get(1).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                additions.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
            }
        }
        let mut st = lock(state);
        let mut changed = false;
        if st.collections.sets.contains_key(&handle.0) {
            for value in additions {
                if !st.collections.sets[&handle.0].iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, value)) {
                    st.collections.sets.entry(handle.0).or_default().push(value);
                    changed = true;
                }
            }
        } else {
            changed = !additions.is_empty();
            st.collections.lists.entry(handle.0).or_default().extend(additions);
        }
        Ok(Some(JValue::I32(i32::from(changed))))
    });

    // ---- Pack #4: java/util/Comparator ----
    reg(loader, state, count, "java/util/Comparator", "comparingInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;", |state, rt, args| {
        let f = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("comparingInt".to_owned())));
        props.insert("fn".to_owned(), f);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "comparingLong", "(Ljava/util/function/ToLongFunction;)Ljava/util/Comparator;", |state, rt, args| {
        let f = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("comparingLong".to_owned())));
        props.insert("fn".to_owned(), f);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "comparingDouble", "(Ljava/util/function/ToDoubleFunction;)Ljava/util/Comparator;", |state, rt, args| {
        let f = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("comparingDouble".to_owned())));
        props.insert("fn".to_owned(), f);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "naturalOrder", "()Ljava/util/Comparator;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("natural".to_owned())));
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "reverseOrder", "()Ljava/util/Comparator;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("reverse".to_owned())));
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "reversed", "()Ljava/util/Comparator;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let existing = st.object_props.get(&handle.0).cloned().unwrap_or_default();
        let new_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let new_props = st.object_props.entry(new_handle.0).or_default();
        for (key, value) in existing {
            new_props.insert(key, value);
        }
        let reversed = new_props.get("reversed").and_then(|v| v.as_i32()).unwrap_or(0) == 0;
        new_props.insert("reversed".to_owned(), JValue::I32(i32::from(reversed)));
        Ok(Some(JValue::Ref(new_handle)))
    });
    reg_ctx(loader, state, count, "java/util/Comparator", "thenComparingDouble", "(Ljava/util/function/ToDoubleFunction;)Ljava/util/Comparator;", |_, state, rt, args| {
        let handle = recv_handle(args)?;
        let f = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let existing = st.object_props.get(&handle.0).cloned().unwrap_or_default();
        let new_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let new_props = st.object_props.entry(new_handle.0).or_default();
        for (key, value) in existing {
            new_props.insert(key, value);
        }
        new_props.insert("then_double".to_owned(), f);
        Ok(Some(JValue::Ref(new_handle)))
    });
    reg_ctx(loader, state, count, "java/util/Comparator", "compare", "(Ljava/lang/Object;Ljava/lang/Object;)I", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let lhs = args.get(1).copied().unwrap_or(JValue::Null);
        let rhs = args.get(2).copied().unwrap_or(JValue::Null);
        let props = lock(state).object_props.get(&handle.0).cloned().unwrap_or_default();
        let kind = props.get("kind").copied().map(|value| {
            heap_string(rt, value).unwrap_or_else(|| "natural".to_owned())
        }).unwrap_or_else(|| "natural".to_owned());
        let fn_value = props.get("fn").copied().unwrap_or(JValue::Null);
        let mut ordering = match kind.as_str() {
            "comparingInt" => {
                let a = invoke_object_method(loader, rt, fn_value, "applyAsInt", "(Ljava/lang/Object;)I", &[lhs])?.unwrap_or(JValue::I32(0));
                let b = invoke_object_method(loader, rt, fn_value, "applyAsInt", "(Ljava/lang/Object;)I", &[rhs])?.unwrap_or(JValue::I32(0));
                a.as_i32().unwrap_or(0).cmp(&b.as_i32().unwrap_or(0))
            }
            "comparingLong" => {
                let a = invoke_object_method(loader, rt, fn_value, "applyAsLong", "(Ljava/lang/Object;)J", &[lhs])?.unwrap_or(JValue::I64(0));
                let b = invoke_object_method(loader, rt, fn_value, "applyAsLong", "(Ljava/lang/Object;)J", &[rhs])?.unwrap_or(JValue::I64(0));
                a.as_i64().unwrap_or(0).cmp(&b.as_i64().unwrap_or(0))
            }
            "comparingDouble" => {
                let a = invoke_object_method(loader, rt, fn_value, "applyAsDouble", "(Ljava/lang/Object;)D", &[lhs])?.unwrap_or(JValue::F64(0.0));
                let b = invoke_object_method(loader, rt, fn_value, "applyAsDouble", "(Ljava/lang/Object;)D", &[rhs])?.unwrap_or(JValue::F64(0.0));
                match (a, b) {
                    (JValue::F64(a), JValue::F64(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
                    _ => std::cmp::Ordering::Equal,
                }
            }
            "comparing" => {
                let a = invoke_function(loader, rt, fn_value, lhs)?;
                let b = invoke_function(loader, rt, fn_value, rhs)?;
                let st = lock(state);
                default_value_cmp(rt, &st, a, b)
            }
            "reverse" => std::cmp::Ordering::Equal,
            _ => {
                let st = lock(state);
                let a = stringify(rt, &st, lhs);
                let b = stringify(rt, &st, rhs);
                if kind == "reverse" { b.cmp(&a) } else { a.cmp(&b) }
            }
        };
        if let Some(then_fn) = props.get("then_double").copied()
            && ordering == std::cmp::Ordering::Equal
        {
            let a = invoke_object_method(loader, rt, then_fn, "applyAsDouble", "(Ljava/lang/Object;)D", &[lhs])?.unwrap_or(JValue::F64(0.0));
            let b = invoke_object_method(loader, rt, then_fn, "applyAsDouble", "(Ljava/lang/Object;)D", &[rhs])?.unwrap_or(JValue::F64(0.0));
            if let (JValue::F64(a), JValue::F64(b)) = (a, b) {
                ordering = a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
            }
        }
        if props.get("reversed").and_then(|v| v.as_i32()).unwrap_or(0) != 0 {
            ordering = ordering.reverse();
        }
        let result = match ordering {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
        Ok(Some(JValue::I32(result)))
    });

    reg(
        loader,
        state,
        count,
        "java/util/Comparator",
        "comparing",
        "(Ljava/util/function/Function;)Ljava/util/Comparator;",
        |state, rt, args| {
            let function = args.first().copied().unwrap_or(JValue::Null);
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert(
                "kind".to_owned(),
                JValue::Ref(rt.heap.alloc_string("comparing".to_owned())),
            );
            props.insert("fn".to_owned(), function);
            Ok(Some(JValue::Ref(handle)))
        },
    );
}
