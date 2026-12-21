//! Shims standing in for `Collection`, `List`, `Set`, `Map`, `Iterator` and their JDK implementations.

use super::*;
use crate::mod_shims::collection_utils::sort_values_by_comparator;
use crate::mod_shims::streams::alloc_stream;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) lists: HashMap<i32, Vec<JValue>>,
    pub(super) iterators: HashMap<i32, (Vec<JValue>, usize)>,
    pub(super) maps: HashMap<i32, HashMap<String, JValue>>,
    /// Preserves the exact original JVM `JValue` key object for every entry
    /// inserted into `maps[handle]`, so `keySet()`/`entrySet()`/`forEach()`
    /// maintain exact JVM reference identity (`==`) for enums, `Direction`,
    /// `Block`, `ResourceLocation`, etc.
    pub(super) map_keys: HashMap<i32, HashMap<String, JValue>>,
    pub(super) map_order: HashMap<i32, MapOrder>,
    pub(super) sets: HashMap<i32, Vec<JValue>>,
    pub(super) map_entries: HashMap<i32, (JValue, JValue)>,
    pub(super) iterator_sources: HashMap<i32, i32>,
}

pub(super) fn alloc_map_entry(
    rt: &mut McRuntime,
    state: &mut ShimState,
    key: JValue,
    value: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_MAP_ENTRY, 0);
    state.collections.map_entries.insert(handle.0, (key, value));
    JValue::Ref(handle)
}

pub(super) fn alloc_immutable_list(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_LIST, 0);
    state.collections.lists.insert(handle.0, items);
    JValue::Ref(handle)
}

pub(super) fn alloc_immutable_set(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_SET, 0);
    state.collections.sets.insert(handle.0, items);
    JValue::Ref(handle)
}

pub(super) fn alloc_hash_set(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    state.collections.sets.insert(handle.0, items);
    JValue::Ref(handle)
}

pub(super) fn extract_collection_items(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    source: JValue,
) -> Vec<JValue> {
    let Some(h) = source.as_ref() else {
        return Vec::new();
    };
    {
        let st = lock(state);
        if let Some(items) = st
            .collections.lists
            .get(&h.0)
            .or_else(|| st.collections.sets.get(&h.0))
            .or_else(|| st.entities.containers.get(&h.0))
        {
            return items.clone();
        }
    }
    if let Ok(Some(JValue::Ref(arr))) =
        invoke_object_method(loader, rt, source, "toArray", "()[Ljava/lang/Object;", &[])
        && let Some(len) = array_len_of(rt, arr)
    {
        let mut out = Vec::with_capacity(len);
        for idx in 0..len {
            out.push(array_elem_of(rt, arr, idx).unwrap_or(JValue::Null));
        }
        return out;
    }
    Vec::new()
}

pub(super) fn list_values(state: &ShimState, handle: ObjHandle) -> Vec<JValue> {
    state
        .collections.lists
        .get(&handle.0)
        .cloned()
        .or_else(|| state.entities.containers.get(&handle.0).cloned())
        .unwrap_or_default()
}

pub(super) fn set_values(state: &ShimState, handle: ObjHandle) -> Vec<JValue> {
    state.collections.sets.get(&handle.0).cloned().unwrap_or_default()
}

pub(super) fn map_string_values(state: &ShimState, handle: ObjHandle) -> HashMap<String, JValue> {
    state.collections.maps.get(&handle.0).cloned().unwrap_or_default()
}

// Sources initialized by library bytecode do not have a shim backing store.
// Visit the JDK 21 MapN table in MapNIterator order. The seed and direction
// belong to this loader. A missing table must not silently become an empty map.
pub(super) fn immutable_map_entries(
    loader: &ModClassLoader,
    rt: &McRuntime,
    source: ObjHandle,
) -> Result<Vec<(JValue, JValue)>, String> {
    let class = loader.class_name_of_handle(source, rt);
    let field = |handle, name| loader.get_instance_field_by_name(handle, name, rt)
        .ok_or_else(|| format!("missing immutable map field {name}"));
    match class.as_deref() {
        Some("java/util/ImmutableCollections$MapN") => {
            let size = field(source, "size")?.as_i32().ok_or("invalid MapN size")?;
            let table = field(source, "table")?.as_ref().ok_or("missing MapN table")?;
            let len = array_len_of(rt, table).ok_or("invalid MapN table")?;
            if size < 0 || len % 2 != 0 || size as usize > len / 2 {
                return Err("invalid MapN layout".into());
            }
            let mut pairs = Vec::new();
            if len != 0 {
                let owner = "java/util/ImmutableCollections";
                let Some(JValue::I64(salt)) = loader.get_static(owner, "SALT32L") else {
                    return Err("missing immutable map iteration salt".into());
                };
                let Some(JValue::I32(reverse)) = loader.get_static(owner, "REVERSE") else {
                    return Err("missing immutable map iteration direction".into());
                };
                let buckets = len / 2;
                let mut index = ((salt as u32 as u64 * buckets as u64) >> 32) as usize;
                for _ in 0..buckets {
                    index = (index + if reverse != 0 { 1 } else { buckets - 1 }) % buckets;
                    let key = array_elem_of(rt, table, index * 2).ok_or("missing MapN key")?;
                    let value = array_elem_of(rt, table, index * 2 + 1).ok_or("missing MapN value")?;
                    if is_null_value(key) != is_null_value(value) {
                        return Err("incomplete MapN entry".into());
                    }
                    if !is_null_value(key) { pairs.push((key, value)); }
                }
            }
            if pairs.len() != size as usize { return Err("incorrect MapN size".into()); }
            Ok(pairs)
        }
        Some("com/google/common/collect/RegularImmutableMap") => {
            let entries = field(source, "entries")?.as_ref().ok_or("missing immutable map entries")?;
            let len = array_len_of(rt, entries).ok_or("invalid immutable map entries")?;
            (0..len).map(|i| {
                let entry = array_elem_of(rt, entries, i).and_then(|e| e.as_ref())
                    .ok_or("missing immutable map entry")?;
                Ok((field(entry, "key")?, field(entry, "value")?))
            }).collect()
        }
        _ => Err(format!("unsupported map copy source {class:?}")),
    }
}

/// JDK HashMap visits buckets in index order, retaining insertion order
/// within ordinary chains. LinkedHashMap instead traverses its linked list.
/// Track default constructed maps separately from other Map implementations.
pub(super) struct MapOrder {
    pub(super) linked: bool,
    pub(super) capacity: usize,
    pub(super) entries: Vec<String>,
}

pub(super) fn note_key(st: &mut ShimState, handle: ObjHandle, key: &str) {
    if st.collections.maps.get(&handle.0).is_some_and(|m| m.contains_key(key)) { return; }
    if let Some(order) = st.collections.map_order.get_mut(&handle.0) {
        order.entries.push(key.to_owned());
        if order.entries.len() > order.capacity * 3 / 4 {
            order.capacity *= 2;
        }
    }
}

pub(super) fn ordered_keys(st: &ShimState, handle: ObjHandle, map: &HashMap<String, JValue>) -> Vec<String> {
    if let Some(order) = st.collections.map_order.get(&handle.0)
        && order.entries.len() == map.len()
        && order.entries.iter().all(|k| map.contains_key(k))
    {
        if order.linked {
            return order.entries.clone();
        }
        if order.entries.iter().all(|key| key.starts_with("s:")) {
            let mut keys = order.entries.clone();
            keys.sort_by_key(|key| {
                let h = java_hash(&key[2..]) as u32;
                (h ^ (h >> 16)) as usize & (order.capacity - 1)
            });
            return keys;
        }
    }
    let mut keys: Vec<_> = map.keys().cloned().collect();
    keys.sort();
    keys
}

pub(super) fn map_key_values_for(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
    map: &HashMap<String, JValue>,
) -> Vec<JValue> {
    let keys = ordered_keys(state, handle, map);
    let preserved = state.collections.map_keys.get(&handle.0).cloned();
    keys.iter()
        .map(|key| {
            preserved
                .as_ref()
                .and_then(|kmap| kmap.get(key).copied())
                .unwrap_or_else(|| decode_map_key(rt, state, key))
        })
        .collect()
}

pub(super) fn map_entry_values_for(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
    map: &HashMap<String, JValue>,
) -> Vec<JValue> {
    let pairs = ordered_keys(state, handle, map).into_iter().map(|k| (k.clone(), map[&k]));
    let preserved = state.collections.map_keys.get(&handle.0).cloned();
    let mut out = Vec::with_capacity(map.len());
    for (key, value) in pairs {
        let decoded = preserved
            .as_ref()
            .and_then(|kmap| kmap.get(&key).copied())
            .unwrap_or_else(|| decode_map_key(rt, state, &key));
        out.push(alloc_map_entry(rt, state, decoded, value));
    }
    out
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // Keep the host list and indexed writes in the same storage. The JDK
    // ArrayList bytecode expects elementData, which host lists do not have.
    for owner in ["java/util/ArrayList", "java/util/List"] {
        reg_ctx(loader, state, count, owner, "add", "(ILjava/lang/Object;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let value = *args.get(2).ok_or_else(|| "missing list element".to_owned())?;
            let mut st = lock(state);
            let list = st.collections.lists.get_mut(&handle.0).ok_or_else(|| "indexed add on non-list".to_owned())?;
            if index < 0 || index as usize > list.len() {
                drop(st);
                return Err(loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt));
            }
            list.insert(index as usize, value);
            Ok(None)
        });
    }

    // ---- java/util/ArrayList + java/util/List + ConcurrentLinkedQueue (VarHandle CAS native) ----
    for owner in [
        "java/util/ArrayList",
        "java/util/List",
        "java/util/concurrent/ConcurrentLinkedQueue",
    ] {
        reg(loader, state, count, owner, "<init>", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).collections.lists.insert(handle.0, Vec::new());
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(I)V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).collections.lists.insert(handle.0, Vec::new());
            Ok(None)
        });
        reg(loader, state, count, owner, "add", "(Ljava/lang/Object;)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = args.get(1).copied().unwrap_or(JValue::Null);
            lock(state).collections.lists.entry(handle.0).or_default().push(value);
            Ok(Some(JValue::I32(1)))
        });
        reg_ctx(loader, state, count, owner, "addAll", "(Ljava/util/Collection;)Z", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let source = args.get(1).copied().unwrap_or(JValue::Null);
            let additions = extract_collection_items(loader, state, rt, source);
            let changed = !additions.is_empty();
            lock(state).collections.lists.entry(handle.0).or_default().extend(additions);
            Ok(Some(JValue::I32(i32::from(changed))))
        });
        reg_ctx(loader, state, count, owner, "get", "(I)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let st = lock(state);
            let list = st.collections.lists.get(&handle.0).ok_or_else(|| "get on non-list".to_owned())?;
            usize::try_from(index).ok().and_then(|i| list.get(i))
                .copied()
                .ok_or_else(|| loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt))
                .map(Some)
        });
        reg_ctx(loader, state, count, owner, "set", "(ILjava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let list = st.collections.lists.get_mut(&handle.0).ok_or_else(|| "set on non-list".to_owned())?;
            let slot = usize::try_from(index).ok().and_then(|i| list.get_mut(i))
                .ok_or_else(|| loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt))?;
            let old = *slot;
            *slot = value;
            Ok(Some(old))
        });
        reg(loader, state, count, owner, "subList", "(II)Ljava/util/List;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let from = i32_arg(args, 1)?;
            let to = i32_arg(args, 2)?;
            let items = {
                let st = lock(state);
                let list = st.collections.lists.get(&handle.0).cloned().unwrap_or_default();
                let len = list.len();
                let lo = usize::try_from(from).unwrap_or(0).min(len);
                let hi = usize::try_from(to).unwrap_or(lo).clamp(lo, len);
                list[lo..hi].to_vec()
            };
            let out = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            lock(state).collections.lists.insert(out.0, items);
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "size", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let size = lock(state).collections.lists.get(&handle.0).map_or(0, Vec::len);
            Ok(Some(JValue::I32(size as i32)))
        });
        reg(loader, state, count, owner, "isEmpty", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let empty = lock(state).collections.lists.get(&handle.0).is_none_or(Vec::is_empty);
            Ok(Some(JValue::I32(i32::from(empty))))
        });
        reg(loader, state, count, owner, "contains", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.collections.lists.get(&handle.0).is_some_and(|list| {
                list.iter().any(|value| values_equal(rt, &st, *value, needle))
            });
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "clear", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(list) = st.collections.lists.get_mut(&handle.0) {
                list.clear();
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "remove", "(I)Ljava/lang/Object;", |state, _, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let mut st = lock(state);
            let list = st.collections.lists.get_mut(&handle.0).ok_or_else(|| "remove on non-list".to_owned())?;
            let idx = usize::try_from(index).map_err(|_| format!("list index {index} out of bounds"))?;
            if idx >= list.len() {
                return Err(format!("list index {index} out of bounds"));
            }
            Ok(Some(list.remove(idx)))
        });
        reg(loader, state, count, owner, "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let snapshot = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).collections.iterators.insert(iter_handle.0, (snapshot, 0));
            lock(state).collections.iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
        reg(loader, state, count, owner, "listIterator", "()Ljava/util/ListIterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let snapshot = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).collections.iterators.insert(iter_handle.0, (snapshot, 0));
            lock(state).collections.iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
        reg(loader, state, count, owner, "listIterator", "(I)Ljava/util/ListIterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let start = i32_arg(args, 1)?.max(0) as usize;
            let snapshot = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
            let cursor = start.min(snapshot.len());
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).collections.iterators.insert(iter_handle.0, (snapshot, cursor));
            lock(state).collections.iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
    }

    for owner in ["java/util/ArrayList", "java/util/List"] {
        reg_ctx(loader, state, count, owner, "indexOf", "(Ljava/lang/Object;)I", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = *args.get(1).ok_or_else(|| "indexOf missing argument".to_owned())?;
            let len = lock(state).collections.lists.get(&handle.0).ok_or_else(|| "indexOf on non-list".to_owned())?.len();
            for index in 0..len {
                // Release the lock before equals. It can re-enter the list and
                // replace a later element, which the next comparison must see.
                let item = lock(state).collections.lists.get(&handle.0)
                    .and_then(|list| list.get(index)).copied().unwrap_or(JValue::Null);
                let matched = if is_null_value(needle) {
                    is_null_value(item)
                } else {
                    let receiver = needle.as_ref().ok_or_else(|| "indexOf expected an object".to_owned())?;
                    loader.invoke_equals(receiver, item, rt)?
                };
                if matched {
                    return Ok(Some(JValue::I32(index as i32)));
                }
            }
            Ok(Some(JValue::I32(-1)))
        });
    }

    // ---- java/util/Iterator + java/util/ListIterator ----
    for iter_owner in ["java/util/Iterator", "java/util/ListIterator"] {
        reg(loader, state, count, iter_owner, "hasNext", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let has = st.collections.iterators.get(&handle.0).is_some_and(|(items, cursor)| *cursor < items.len());
            Ok(Some(JValue::I32(i32::from(has))))
        });
        reg_ctx(loader, state, count, iter_owner, "next", "()Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let entry = st.collections.iterators.get_mut(&handle.0).ok_or_else(|| "next on non-iterator".to_owned())?;
            let value = entry.0.get(entry.1).copied().ok_or_else(|| loader.implicit_exception("java/util/NoSuchElementException", rt))?;
            entry.1 += 1;
            if st.services.iterators.contains(&handle.0) {
                drop(st);
                return service_loader::cached(loader, state, rt, value).map(Some);
            }
            Ok(Some(value))
        });
    }
    reg(loader, state, count, "java/util/ListIterator", "hasPrevious", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let has = st.collections.iterators.get(&handle.0).is_some_and(|(_, cursor)| *cursor > 0);
        Ok(Some(JValue::I32(i32::from(has))))
    });
    reg_ctx(loader, state, count, "java/util/ListIterator", "previous", "()Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let entry = st.collections.iterators.get_mut(&handle.0).ok_or_else(|| "previous on non-iterator".to_owned())?;
        if entry.1 == 0 {
            return Err(loader.implicit_exception("java/util/NoSuchElementException", rt));
        }
        entry.1 -= 1;
        let value = entry.0.get(entry.1).copied().ok_or_else(|| loader.implicit_exception("java/util/NoSuchElementException", rt))?;
        Ok(Some(value))
    });
    reg(loader, state, count, "java/util/ListIterator", "nextIndex", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let idx = lock(state).collections.iterators.get(&handle.0).map_or(0, |(_, cursor)| *cursor as i32);
        Ok(Some(JValue::I32(idx)))
    });
    reg(loader, state, count, "java/util/ListIterator", "previousIndex", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let idx = lock(state).collections.iterators.get(&handle.0).map_or(-1, |(_, cursor)| *cursor as i32 - 1);
        Ok(Some(JValue::I32(idx)))
    });
    // ---- Shim Pack #2: java/util/HashSet & Set ----
    for owner in ["java/util/HashSet", "java/util/Set"] {
        reg(loader, state, count, owner, "<init>", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).collections.sets.insert(handle.0, Vec::new());
            Ok(None)
        });
        reg(loader, state, count, owner, "add", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let value = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let exists = st
                .collections.sets
                .get(&handle.0)
                .is_some_and(|set| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, value)));
            if exists {
                return Ok(Some(JValue::I32(0)));
            }
            st.collections.sets.entry(handle.0).or_default().push(value);
            Ok(Some(JValue::I32(1)))
        });
        reg(loader, state, count, owner, "contains", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.collections.sets.get(&handle.0).is_some_and(|set| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, needle)));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "remove", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let pos = st
                .collections.sets
                .get(&handle.0)
                .and_then(|set| set.iter().position(|v| item_stack_set::equals(rt, &st, handle, *v, needle)));
            match pos {
                Some(index) => {
                    if let Some(set) = st.collections.sets.get_mut(&handle.0) {
                        set.remove(index);
                    }
                    Ok(Some(JValue::I32(1)))
                }
                None => Ok(Some(JValue::I32(0))),
            }
        });
        reg(loader, state, count, owner, "size", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let size = lock(state).collections.sets.get(&handle.0).map_or(0, Vec::len);
            Ok(Some(JValue::I32(size as i32)))
        });
        reg(loader, state, count, owner, "isEmpty", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let empty = lock(state).collections.sets.get(&handle.0).is_none_or(Vec::is_empty);
            Ok(Some(JValue::I32(i32::from(empty))))
        });
        reg(loader, state, count, owner, "clear", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(set) = st.collections.sets.get_mut(&handle.0) {
                set.clear();
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let snapshot = lock(state).collections.sets.get(&handle.0).cloned().unwrap_or_default();
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).collections.iterators.insert(iter_handle.0, (snapshot, 0));
            lock(state).collections.iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
    }

    // ---- Shim Pack #3: java/util/stream + Collectors ----
    for owner in [
        "java/util/List",
        "java/util/Collection",
        "java/util/ArrayList",
        "java/util/concurrent/ConcurrentLinkedQueue",
        "java/lang/Iterable",
    ] {
        reg(loader, state, count, owner, "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let items = st
                .collections.lists
                .get(&handle.0)
                .or_else(|| st.collections.sets.get(&handle.0))
                .cloned()
                .unwrap_or_default();
            drop(st);
            let mut st = lock(state);
            Ok(Some(alloc_stream(rt, &mut st, items)))
        });
    }
    for owner in ["java/util/Set", "java/util/HashSet"] {
        reg(loader, state, count, owner, "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let items = lock(state).collections.sets.get(&handle.0).cloned().unwrap_or_default();
            let mut st = lock(state);
            Ok(Some(alloc_stream(rt, &mut st, items)))
        });
    }
    for owner in [
        "java/util/Collection",
        "java/util/AbstractCollection",
        "java/util/List",
        "java/util/ArrayList",
        "java/util/LinkedList",
        "java/util/concurrent/ConcurrentLinkedQueue",
        "java/util/Set",
        "java/util/HashSet",
        "java/util/LinkedHashSet",
        "net/minecraft/core/NonNullList",
    ] {
        reg(loader, state, count, owner, "toArray", "()[Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let items = st
                .collections.lists
                .get(&handle.0)
                .or_else(|| st.collections.sets.get(&handle.0))
                .cloned()
                .unwrap_or_default();
            drop(st);
            Ok(Some(alloc_object_array(rt, &items)))
        });
        reg(loader, state, count, owner, "toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let target = args.get(1).and_then(|v| v.as_ref());
            let st = lock(state);
            let items = st
                .collections.lists
                .get(&handle.0)
                .or_else(|| st.collections.sets.get(&handle.0))
                .cloned()
                .unwrap_or_default();
            drop(st);
            if let Some(arr) = target
                && array_len_of(rt, arr).unwrap_or(0) >= items.len()
            {
                for (i, item) in items.iter().enumerate() {
                    set_array_elem(rt, arr, i, *item);
                }
                if array_len_of(rt, arr).unwrap_or(0) > items.len() {
                    set_array_elem(rt, arr, items.len(), JValue::Null);
                }
                return Ok(Some(JValue::Ref(arr)));
            }
            Ok(Some(alloc_object_array(rt, &items)))
        });
    }
    reg(loader, state, count, "java/util/EnumSet", "of", "(Ljava/lang/Enum;)Ljava/util/EnumSet;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).collections.sets.insert(set_handle.0, vec![value]);
        Ok(Some(JValue::Ref(set_handle)))
    });
    reg(loader, state, count, "java/util/EnumSet", "of", "(Ljava/lang/Enum;[Ljava/lang/Enum;)Ljava/util/EnumSet;", |state, rt, args| {
        let mut values = vec![args.first().copied().unwrap_or(JValue::Null)];
        if let Some(array) = args.get(1).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                values.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
            }
        }
        let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).collections.sets.insert(set_handle.0, values);
        Ok(Some(JValue::Ref(set_handle)))
    });
    reg(loader, state, count, "java/util/EnumSet", "noneOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;", |state, rt, _| {
        let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).collections.sets.insert(set_handle.0, Vec::new());
        Ok(Some(JValue::Ref(set_handle)))
    });
    for (owner, desc) in [
        ("java/util/EnumSet", "()Ljava/util/EnumSet;"),
        ("java/util/HashSet", "()Ljava/util/EnumSet;"),
        ("java/util/HashSet", "()Ljava/lang/Object;"),
    ] {
        reg(loader, state, count, owner, "clone", desc, |state, rt, args| {
            let handle = recv_handle(args)?;
            let cloned = lock(state).collections.sets.get(&handle.0).cloned().unwrap_or_default();
            let out = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
            lock(state).collections.sets.insert(out.0, cloned);
            Ok(Some(JValue::Ref(out)))
        });
    }
    reg(loader, state, count, "java/util/concurrent/ConcurrentLinkedQueue", "offer", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).collections.lists.entry(handle.0).or_default().push(value);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, state, count, "java/util/concurrent/ConcurrentLinkedQueue", "poll", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let list = st.collections.lists.entry(handle.0).or_default();
        Ok(Some(if list.is_empty() { JValue::Null } else { list.remove(0) }))
    });
    reg(loader, state, count, "java/util/concurrent/ConcurrentLinkedQueue", "peek", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        Ok(Some(st.collections.lists.get(&handle.0).and_then(|l| l.first().copied()).unwrap_or(JValue::Null)))
    });

    for owner in [
        "java/util/List",
        "java/util/ArrayList",
        "java/util/concurrent/ConcurrentLinkedQueue",
        "java/util/Collection",
        "java/lang/Iterable",
    ] {
        reg_ctx(loader, state, count, owner, "forEach", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let consumer = args.get(1).copied().unwrap_or(JValue::Null);
            let items = {
                let st = lock(state);
                let mut items = st.collections.lists.get(&handle.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.collections.sets.get(&handle.0).cloned().unwrap_or_default();
                }
                items
            };
            for item in items {
                invoke_consumer(loader, rt, consumer, item)?;
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let items = {
                let st = lock(state);
                let mut items = st.collections.lists.get(&handle.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.collections.sets.get(&handle.0).cloned().unwrap_or_default();
                }
                items
            };
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).collections.iterators.insert(iter_handle.0, (items, 0));
            lock(state).collections.iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
    }
    // List.sort with comparator access through a context shim.
    reg_ctx(loader, state, count, "java/util/List", "sort", "(Ljava/util/Comparator;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let mut values = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
        sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
        lock(state).collections.lists.insert(handle.0, values);
        Ok(None)
    });
    {
        let owner = "java/util/ArrayList";
        reg_ctx(loader, state, count, owner, "sort", "(Ljava/util/Comparator;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let comparator = args.get(1).copied().unwrap_or(JValue::Null);
            let mut values = lock(state).collections.lists.get(&handle.0).cloned().unwrap_or_default();
            sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
            lock(state).collections.lists.insert(handle.0, values);
            Ok(None)
        });
    }
    // ---- Pack #4: java/util/Set extras ----
    for owner in ["java/util/Set", "java/util/HashSet"] {
        reg(loader, state, count, owner, "addAll", "(Ljava/util/Collection;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let additions = args.get(1).and_then(|v| v.as_ref()).map(|h| {
                let st = lock(state);
                let mut items = st.collections.lists.get(&h.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.collections.sets.get(&h.0).cloned().unwrap_or_default();
                }
                items
            }).unwrap_or_default();
            let mut st = lock(state);
            let mut changed = false;
            for item in additions {
                let exists = st.collections.sets.get(&handle.0).is_some_and(|set| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, item)));
                if !exists {
                    st.collections.sets.entry(handle.0).or_default().push(item);
                    changed = true;
                }
            }
            Ok(Some(JValue::I32(i32::from(changed))))
        });
        reg(loader, state, count, owner, "removeAll", "(Ljava/util/Collection;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let removals = args.get(1).and_then(|v| v.as_ref()).map(|h| {
                let st = lock(state);
                let mut items = st.collections.lists.get(&h.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.collections.sets.get(&h.0).cloned().unwrap_or_default();
                }
                items
            }).unwrap_or_default();
            let mut st = lock(state);
            let before_set = st.collections.sets.get(&handle.0).cloned().unwrap_or_default();
            let before = before_set.len();
            let kept: Vec<JValue> = before_set
                .into_iter()
                .filter(|item| !removals.iter().any(|r| item_stack_set::equals(rt, &st, handle, *item, *r)))
                .collect();
            let changed = kept.len() != before;
            st.collections.sets.insert(handle.0, kept);
            Ok(Some(JValue::I32(i32::from(changed))))
        });
        reg_ctx(loader, state, count, owner, "forEach", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let consumer = args.get(1).copied().unwrap_or(JValue::Null);
            let items = set_values(&lock(state), handle);
            for item in items {
                invoke_consumer(loader, rt, consumer, item)?;
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "toArray", "()[Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let items = set_values(&lock(state), handle);
            Ok(Some(alloc_object_array(rt, &items)))
        });
        reg(loader, state, count, owner, "containsAll", "(Ljava/util/Collection;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let other = args.get(1).and_then(|v| v.as_ref());
            let st = lock(state);
            let set = st.collections.sets.get(&handle.0).cloned().unwrap_or_default();
            let needle = other.map(|h| {
                let mut items = st.collections.lists.get(&h.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.collections.sets.get(&h.0).cloned().unwrap_or_default();
                }
                items
            }).unwrap_or_default();
            let all = needle.iter().all(|item| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, *item)));
            Ok(Some(JValue::I32(i32::from(all))))
        });
    }

    // ---- Pack #4: java/util/Map / HashMap / LinkedHashMap / EnumMap / TreeMap / IdentityHashMap / ConcurrentHashMap ----
    let map_owners = [
        "java/util/Map",
        "java/util/HashMap",
        "java/util/LinkedHashMap",
        "java/util/EnumMap",
        "java/util/TreeMap",
        "java/util/IdentityHashMap",
        "java/util/concurrent/ConcurrentHashMap",
    ];
    for owner in map_owners {
        if matches!(owner, "java/util/HashMap" | "java/util/LinkedHashMap") {
            // Keep construction and mutation on the same backing store.
            // JDK putMapEntries cannot use a shim-initialized loadFactor.
            reg_ctx(loader, state, count, owner, "<init>", "(Ljava/util/Map;)V", move |loader, state, rt, args| {
                let dest = recv_handle(args)?;
                let value = args.get(1).copied().ok_or("missing map source".to_owned())?;
                if is_null_value(value) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                let src = value.as_ref().ok_or("invalid map source".to_owned())?;
                // MapNIterator reads statics from the enclosing class, which
                // the JVM initializes lazily. Do this before taking the lock.
                if loader.class_name_of_handle(src, rt).as_deref() == Some("java/util/ImmutableCollections$MapN") {
                    loader.ensure_initialized("java/util/ImmutableCollections", rt)?;
                }
                let mut st = lock(state);
                let (entries, keys, order) = if let Some(entries) = st.collections.maps.get(&src.0) {
                    (entries.clone(), st.collections.map_keys.get(&src.0).cloned().unwrap_or_default(),
                        ordered_keys(&st, src, entries))
                } else {
                    let mut entries = HashMap::new();
                    let mut keys = HashMap::new();
                    let mut order = Vec::new();
                    for (key, value) in immutable_map_entries(loader, rt, src)? {
                        let id = key_of(rt, &st, key);
                        if entries.insert(id.clone(), value).is_some() {
                            return Err("ambiguous immutable map key".to_owned().into());
                        }
                        keys.insert(id.clone(), key);
                        order.push(id);
                    }
                    (entries, keys, order)
                };
                let capacity = (entries.len() * 4).div_ceil(3).max(1).next_power_of_two();
                st.collections.maps.insert(dest.0, entries);
                st.collections.map_keys.insert(dest.0, keys);
                st.collections.map_order.insert(dest.0, MapOrder {
                    linked: owner == "java/util/LinkedHashMap",
                    capacity: if order.is_empty() { 16 } else { capacity },
                    entries: order,
                });
                Ok(None)
            });
        }
        reg(loader, state, count, owner, "<init>", "()V", move |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.collections.maps.insert(handle.0, HashMap::new());
            if matches!(owner, "java/util/HashMap" | "java/util/LinkedHashMap" | "java/util/concurrent/ConcurrentHashMap") {
                st.collections.map_order.insert(handle.0, MapOrder {
                    linked: owner == "java/util/LinkedHashMap", capacity: 16, entries: Vec::new(),
                });
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(I)V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).collections.maps.insert(handle.0, HashMap::new());
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(Ljava/util/Comparator;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.collections.maps.insert(handle.0, HashMap::new());
            if let Some(cmp) = args.get(1).copied() {
                st.object_props.entry(handle.0).or_default().insert("comparator".to_owned(), cmp);
            }
            Ok(None)
        });
        if owner == "java/util/EnumMap" {
            reg(loader, state, count, owner, "<init>", "(Ljava/lang/Class;)V", |state, _, args| {
                let handle = recv_handle(args)?;
                lock(state).collections.maps.insert(handle.0, HashMap::new());
                Ok(None)
            });
            reg(loader, state, count, owner, "put", "(Ljava/lang/Enum;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
                let handle = recv_handle(args)?;
                let key_value = args.get(1).copied().unwrap_or(JValue::Null);
                let value = args.get(2).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let key = key_of(rt, &st, key_value);
                note_key(&mut st, handle, &key);
                st.collections.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                let old = st.collections.maps.entry(handle.0).or_default().insert(key, value);
                Ok(Some(old.unwrap_or(JValue::Null)))
            });
        }
        reg(loader, state, count, owner, "put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let key = key_of(rt, &st, key_value);
            note_key(&mut st, handle, &key);
            st.collections.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
            let old = st.collections.maps.entry(handle.0).or_default().insert(key, value);
            Ok(Some(old.unwrap_or(JValue::Null)))
        });
        reg(loader, state, count, owner, "get", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            let found = st.collections.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            Ok(Some(found.unwrap_or(JValue::Null)))
        });
        reg(loader, state, count, owner, "getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let fallback = args.get(2).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            let found = st.collections.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            Ok(Some(found.unwrap_or(fallback)))
        });
        reg(loader, state, count, owner, "containsKey", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            let found = st.collections.maps.get(&handle.0).is_some_and(|map| map.contains_key(&key));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "containsValue", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.collections.maps.get(&handle.0).is_some_and(|map| map.values().any(|v| values_equal(rt, &st, *v, needle)));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "remove", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            if let Some(kmap) = st.collections.map_keys.get_mut(&handle.0) {
                kmap.remove(&key);
            }
            if let Some(order) = st.collections.map_order.get_mut(&handle.0) { order.entries.retain(|k| k != &key); }
            let old = st.collections.maps.get_mut(&handle.0).and_then(|map| map.remove(&key));
            Ok(Some(old.unwrap_or(JValue::Null)))
        });
        reg_ctx(loader, state, count, owner, "putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            if owner == "java/util/concurrent/ConcurrentHashMap" && (is_null_value(key_value) || is_null_value(value)) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let mut st = lock(state);
            let key = key_of(rt, &st, key_value);
            let existing = st.collections.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            let old = match existing {
                Some(existing) if !is_null_value(existing) => existing,
                _ => {
                    note_key(&mut st, handle, &key);
                    st.collections.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                    st.collections.maps.entry(handle.0).or_default().insert(key, value);
                    JValue::Null
                }
            };
            Ok(Some(old))
        });
        reg(loader, state, count, owner, "putAll", "(Ljava/util/Map;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let (source, source_keys) = args
                .get(1)
                .and_then(|v| v.as_ref())
                .map(|h| {
                    let st = lock(state);
                    (
                        map_string_values(&st, h),
                        st.collections.map_keys.get(&h.0).cloned().unwrap_or_default(),
                    )
                })
                .unwrap_or_default();
            let mut st = lock(state);
            if let Some(src) = args[1].as_ref() {
                for key in ordered_keys(&st, src, &source) {
                    note_key(&mut st, handle, &key);
                }
            }
            st.collections.maps.entry(handle.0).or_default().extend(source);
            st.collections.map_keys.entry(handle.0).or_default().extend(source_keys);
            Ok(None)
        });
        reg(loader, state, count, owner, "size", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let size = lock(state).collections.maps.get(&handle.0).map_or(0, HashMap::len);
            Ok(Some(JValue::I32(size as i32)))
        });
        reg(loader, state, count, owner, "isEmpty", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let empty = lock(state).collections.maps.get(&handle.0).is_none_or(HashMap::is_empty);
            Ok(Some(JValue::I32(i32::from(empty))))
        });
        reg(loader, state, count, owner, "clear", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(map) = st.collections.maps.get_mut(&handle.0) {
                map.clear();
                if let Some(order) = st.collections.map_order.get_mut(&handle.0) { order.entries.clear(); }
            }
            if let Some(kmap) = st.collections.map_keys.get_mut(&handle.0) {
                kmap.clear();
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "entrySet", "()Ljava/util/Set;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let map = map_string_values(&lock(state), handle);
            let mut st = lock(state);
            let entries = map_entry_values_for(rt, &mut st, handle, &map);
            Ok(Some(alloc_hash_set(rt, &mut st, entries)))
        });
        reg(loader, state, count, owner, "keySet", "()Ljava/util/Set;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let map = map_string_values(&lock(state), handle);
            let mut st = lock(state);
            let keys = map_key_values_for(rt, &mut st, handle, &map);
            Ok(Some(alloc_hash_set(rt, &mut st, keys)))
        });
        reg(loader, state, count, owner, "values", "()Ljava/util/Collection;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let values: Vec<JValue> = {
                let map = st.collections.maps.get(&handle.0).cloned().unwrap_or_default();
                ordered_keys(&st, handle, &map).into_iter().map(|k| map[&k]).collect()
            };
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            st.collections.lists.insert(list_handle.0, values);
            Ok(Some(JValue::Ref(list_handle)))
        });
        reg_ctx(loader, state, count, owner, "forEach", "(Ljava/util/function/BiConsumer;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let consumer = args.get(1).copied().unwrap_or(JValue::Null);
            let (map, preserved) = {
                let st = lock(state);
                (
                    map_string_values(&st, handle),
                    st.collections.map_keys.get(&handle.0).cloned().unwrap_or_default(),
                )
            };
            let keys = ordered_keys(&lock(state), handle, &map);
            for key in keys {
                let value = map[&key];
                let key_value = preserved
                    .get(&key)
                    .copied()
                    .unwrap_or_else(|| decode_map_key(rt, &mut lock(state), &key));
                invoke_object_method(loader, rt, consumer, "accept", "(Ljava/lang/Object;Ljava/lang/Object;)V", &[key_value, value])?;
            }
            Ok(None)
        });
        reg_ctx(loader, state, count, owner, "computeIfAbsent", "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let function = args.get(2).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                key_of(rt, &st, key_value)
            };
            let existing = lock(state).collections.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            if let Some(value) = existing
                && !is_null_value(value)
            {
                return Ok(Some(value));
            }
            let computed = invoke_function(loader, rt, function, key_value)?;
            if !is_null_value(computed) {
                let mut st = lock(state);
                note_key(&mut st, handle, &key);
                st.collections.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                st.collections.maps.entry(handle.0).or_default().insert(key, computed);
            }
            Ok(Some(computed))
        });
        reg_ctx(loader, state, count, owner, "merge", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            let function = args.get(3).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                key_of(rt, &st, key_value)
            };
            let existing = lock(state).collections.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            let merged = match existing {
                Some(old) if !is_null_value(old) => invoke_bifunction(loader, rt, function, old, value)?,
                _ => value,
            };
            if is_null_value(merged) {
                let mut st = lock(state);
                if let Some(map) = st.collections.maps.get_mut(&handle.0) {
                    map.remove(&key);
                    if let Some(order) = st.collections.map_order.get_mut(&handle.0) { order.entries.retain(|k| k != &key); }
                }
                if let Some(kmap) = st.collections.map_keys.get_mut(&handle.0) {
                    kmap.remove(&key);
                }
            } else {
                let mut st = lock(state);
                note_key(&mut st, handle, &key);
                st.collections.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                st.collections.maps.entry(handle.0).or_default().insert(key, merged);
            }
            Ok(Some(merged))
        });
    }
    reg(loader, state, count, "java/util/Map", "of", "()Ljava/util/Map;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
        st.collections.maps.insert(handle.0, HashMap::new());
        Ok(Some(JValue::Ref(handle)))
    });
    for (params, desc) in [
        (1_usize, "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
        (2_usize, "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
        (3_usize, "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
    ] {
        reg(loader, state, count, "java/util/Map", "of", desc, move |state, rt, args| {
            let mut st = lock(state);
            let mut map = HashMap::new();
            let mut kmap = HashMap::new();
            for index in 0..params {
                let key_value = args.get(index * 2).copied().unwrap_or(JValue::Null);
                let key = key_of(rt, &st, key_value);
                let value = args.get(index * 2 + 1).copied().unwrap_or(JValue::Null);
                kmap.insert(key.clone(), key_value);
                map.insert(key, value);
            }
            let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
            st.collections.maps.insert(handle.0, map);
            st.collections.map_keys.insert(handle.0, kmap);
            Ok(Some(JValue::Ref(handle)))
        });
    }
    reg(loader, state, count, "java/util/Map", "of", "([Ljava/lang/Object;)Ljava/util/Map;", |state, rt, args| {
        let mut st = lock(state);
        let mut map = HashMap::new();
        let mut kmap = HashMap::new();
        if let Some(array) = args.first().and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            let mut index = 0;
            while index + 1 < len {
                let key_value = array_elem_of(rt, array, index).unwrap_or(JValue::Null);
                let key = key_of(rt, &st, key_value);
                let value = array_elem_of(rt, array, index + 1).unwrap_or(JValue::Null);
                kmap.insert(key.clone(), key_value);
                map.insert(key, value);
                index += 2;
            }
        }
        let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
        st.collections.maps.insert(handle.0, map);
        st.collections.map_keys.insert(handle.0, kmap);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Map$Entry", "getKey", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let key = lock(state).collections.map_entries.get(&handle.0).map(|(key, _)| *key).unwrap_or(JValue::Null);
        Ok(Some(key))
    });
    reg(loader, state, count, "java/util/Map$Entry", "getValue", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = lock(state).collections.map_entries.get(&handle.0).map(|(_, value)| *value).unwrap_or(JValue::Null);
        Ok(Some(value))
    });
    reg(loader, state, count, "java/util/Map$Entry", "setValue", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let entry = st.collections.map_entries.entry(handle.0).or_insert((JValue::Null, JValue::Null));
        let old = entry.1;
        entry.1 = value;
        Ok(Some(old))
    });
    reg(loader, state, count, "java/util/Map$Entry", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let equal = match (st.collections.map_entries.get(&handle.0), other.as_ref().and_then(|h| st.collections.map_entries.get(&h.0))) {
            (Some((ka, va)), Some((kb, vb))) => values_equal(rt, &st, *ka, *kb) && values_equal(rt, &st, *va, *vb),
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "java/util/Map$Entry", "hashCode", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let (key, value) = st.collections.map_entries.get(&handle.0).copied().unwrap_or((JValue::Null, JValue::Null));
        let hash = hash_of(rt, &st, key) ^ hash_of(rt, &st, value);
        Ok(Some(JValue::I32(hash)))
    });

    // ---- Core JDK intrinsics ----
    for owner in [
        "java/util/ArrayList",
        "java/util/concurrent/ConcurrentLinkedQueue",
    ] {
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "<init>",
            "(Ljava/util/Collection;)V",
            |loader, state, rt, args| {
                let handle = recv_handle(args)?;
                let source = args.get(1).copied().unwrap_or(JValue::Null);
                let items = extract_collection_items(loader, state, rt, source);
                lock(state).collections.lists.insert(handle.0, items);
                Ok(None)
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "()Ljava/util/Set;",
        |state, rt, _| {
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, Vec::new())))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let items = vec![args.first().copied().unwrap_or(JValue::Null)];
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let items = vec![
                args.first().copied().unwrap_or(JValue::Null),
                args.get(1).copied().unwrap_or(JValue::Null),
            ];
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let items = vec![
                args.first().copied().unwrap_or(JValue::Null),
                args.get(1).copied().unwrap_or(JValue::Null),
                args.get(2).copied().unwrap_or(JValue::Null),
            ];
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "([Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let mut items = Vec::new();
            if let Some(array) = args.first().and_then(|value| value.as_ref()) {
                let len = array_len_of(rt, array).unwrap_or(0);
                for index in 0..len {
                    items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
                }
            }
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );

    for owner in [
        "java/util/List",
        "java/util/ArrayList",
        "java/util/Collection",
        "java/util/AbstractList",
    ] {
        reg(
            loader,
            state,
            count,
            owner,
            "remove",
            "(Ljava/lang/Object;)Z",
            |state, rt, args| {
                let handle = recv_handle(args)?;
                let needle = args.get(1).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let position = {
                    let list = st
                        .collections.lists
                        .get(&handle.0)
                        .ok_or_else(|| "remove on non-list".to_owned())?;
                    list.iter()
                        .position(|value| values_equal(rt, &st, *value, needle))
                };
                match position {
                    Some(index) => {
                        if let Some(list) = st.collections.lists.get_mut(&handle.0) {
                            list.remove(index);
                        }
                        Ok(Some(JValue::I32(1)))
                    }
                    None => Ok(Some(JValue::I32(0))),
                }
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "java/util/Iterator",
        "remove",
        "()V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let source = st.collections.iterator_sources.get(&handle.0).copied();
            let removed = {
                let (items, cursor) = st
                    .collections.iterators
                    .get_mut(&handle.0)
                    .ok_or_else(|| "remove on non-iterator".to_owned())?;
                if *cursor == 0 {
                    return Err("IllegalStateException: remove before next".to_owned());
                }
                let index = *cursor - 1;
                let removed = items
                    .get(index)
                    .copied()
                    .ok_or_else(|| "IllegalStateException".to_owned())?;
                items.remove(index);
                *cursor = index;
                removed
            };
            if let Some(source) = source {
                let snapshot_list = st.collections.lists.get(&source).cloned();
                if let Some(list_snapshot) = snapshot_list {
                    let position = list_snapshot
                        .iter()
                        .position(|value| values_equal(rt, &st, *value, removed));
                    if let Some(position) = position
                        && let Some(list) = st.collections.lists.get_mut(&source)
                        && position < list.len()
                    {
                        list.remove(position);
                    }
                } else {
                    let snapshot_set = st.collections.sets.get(&source).cloned();
                    if let Some(set_snapshot) = snapshot_set {
                        let position = set_snapshot
                            .iter()
                            .position(|value| values_equal(rt, &st, *value, removed));
                        if let Some(position) = position
                            && let Some(set) = st.collections.sets.get_mut(&source)
                            && position < set.len()
                        {
                            set.remove(position);
                        }
                    }
                }
            }
            let props = st.object_props.entry(handle.0).or_default();
            let removed_count = props
                .get("removed_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("removed_count".to_owned(), JValue::I32(removed_count));
            Ok(None)
        },
    );
}

#[cfg(test)]
mod tests;
