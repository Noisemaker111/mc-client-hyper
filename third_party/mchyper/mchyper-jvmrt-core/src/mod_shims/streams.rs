//! Shims standing in for `Stream`, `IntStream` and `Collectors`.

use super::*;
use crate::mod_shims::collection_utils::sort_values_by_comparator;
use crate::mod_shims::optional::alloc_optional;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) streams: HashMap<i32, Vec<JValue>>,
    pub(super) int_streams: HashMap<i32, Vec<i32>>,
    pub(super) collectors: HashMap<i32, CollectorKind>,
}

#[derive(Clone)]
pub(super) enum CollectorKind {
    ToList,
    ToSet,
    Joining {
        delimiter: String,
        prefix: String,
        suffix: String,
    },
    Counting,
}

pub(super) fn alloc_stream(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_STREAM, 0);
    state.streams.streams.insert(handle.0, items);
    JValue::Ref(handle)
}

pub(super) fn alloc_collector(
    rt: &mut McRuntime,
    state: &mut ShimState,
    kind: CollectorKind,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_COLLECTOR, 0);
    state.streams.collectors.insert(handle.0, kind);
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, "java/util/stream/Stream", "empty", "()Ljava/util/stream/Stream;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, Vec::new())))
    });
    reg(loader, state, count, "java/util/stream/Stream", "of", "([Ljava/lang/Object;)Ljava/util/stream/Stream;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Stream.of arg not array".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut items = Vec::with_capacity(len);
        for index in 0..len {
            items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "of", "(Ljava/lang/Object;)Ljava/util/stream/Stream;", |state, rt, args| {
        let item = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, vec![item])))
    });
    reg(loader, state, count, "java/util/stream/Stream", "concat", "(Ljava/util/stream/Stream;Ljava/util/stream/Stream;)Ljava/util/stream/Stream;", |state, rt, args| {
        let first = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Stream.concat first not stream".to_owned())?;
        let second = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Stream.concat second not stream".to_owned())?;
        let mut st = lock(state);
        let mut items = st.streams.streams.get(&first.0).cloned().ok_or_else(|| "Stream.concat first not stream".to_owned())?;
        items.extend(st.streams.streams.get(&second.0).cloned().ok_or_else(|| "Stream.concat second not stream".to_owned())?);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "map", "(Ljava/util/function/Function;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.map receiver not stream".to_owned())?;
        let mut mapped = Vec::with_capacity(items.len());
        for item in items {
            mapped.push(invoke_function(loader, rt, function, item)?);
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, mapped)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "filter", "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.filter receiver not stream".to_owned())?;
        let mut kept = Vec::new();
        for item in items {
            if invoke_predicate(loader, rt, predicate, item)? {
                kept.push(item);
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, kept)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "forEach", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.forEach receiver not stream".to_owned())?;
        for item in items {
            invoke_consumer(loader, rt, consumer, item)?;
        }
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "peek", "(Ljava/util/function/Consumer;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.peek receiver not stream".to_owned())?;
        for item in &items {
            invoke_consumer(loader, rt, consumer, *item)?;
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    for (method, mode) in [("anyMatch", 0_u8), ("allMatch", 1_u8), ("noneMatch", 2_u8)] {
        reg_ctx(loader, state, count, "java/util/stream/Stream", method, "(Ljava/util/function/Predicate;)Z", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let predicate = args.get(1).copied().unwrap_or(JValue::Null);
            let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| format!("Stream.{method} receiver not stream"))?;
            let mut matched_any = false;
            let mut all = true;
            for item in items {
                let hit = invoke_predicate(loader, rt, predicate, item)?;
                matched_any |= hit;
                all &= hit;
            }
            let result = match mode {
                0 => matched_any,
                1 => all,
                _ => !matched_any,
            };
            Ok(Some(JValue::I32(i32::from(result))))
        });
    }
    reg_ctx(loader, state, count, "java/util/stream/Stream", "flatMap", "(Ljava/util/function/Function;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.flatMap receiver not stream".to_owned())?;
        let mut out = Vec::new();
        for item in items {
            let mapped = invoke_function(loader, rt, function, item)?;
            if let Some(mapped_handle) = mapped.as_ref() {
                let st = lock(state);
                if let Some(inner) = st.streams.streams.get(&mapped_handle.0) {
                    out.extend(inner.iter().copied());
                } else if let Some(inner) = st.collections.lists.get(&mapped_handle.0) {
                    out.extend(inner.iter().copied());
                }
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, out)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "mapToInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/stream/IntStream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.mapToInt receiver not stream".to_owned())?;
        let mut ints = Vec::with_capacity(items.len());
        for item in items {
            ints.push(invoke_to_int_function(loader, rt, function, item)?);
        }
        let int_handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).streams.int_streams.insert(int_handle.0, ints);
        Ok(Some(JValue::Ref(int_handle)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "reduce", "(Ljava/lang/Object;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut accumulator = args.get(1).copied().unwrap_or(JValue::Null);
        let function = args.get(2).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.reduce receiver not stream".to_owned())?;
        for item in items {
            accumulator = invoke_bifunction(loader, rt, function, accumulator, item)?;
        }
        Ok(Some(accumulator))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "reduce", "(Ljava/util/function/BinaryOperator;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().ok_or_else(|| "Stream.reduce receiver not stream".to_owned())?;
        let mut iter = items.into_iter();
        let mut accumulator = iter.next();
        if let Some(first) = accumulator {
            accumulator = Some(first);
            for item in iter {
                accumulator = Some(invoke_bifunction(loader, rt, function, accumulator.unwrap_or(JValue::Null), item)?);
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, accumulator)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "findFirst", "()Ljava/util/Optional;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let first = lock(state).streams.streams.get(&handle.0).and_then(|items| items.first().copied());
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, first)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "findAny", "()Ljava/util/Optional;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let first = lock(state).streams.streams.get(&handle.0).and_then(|items| items.first().copied());
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, first)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "count", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        let len = lock(state).streams.streams.get(&handle.0).map_or(0, Vec::len);
        Ok(Some(JValue::I64(len as i64)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "limit", "(J)Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let limit = i64_arg(args, 1)?.max(0) as usize;
        let mut items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        items.truncate(limit);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "skip", "(J)Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let skip = i64_arg(args, 1)?.max(0) as usize;
        let items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        let remaining = items.into_iter().skip(skip).collect();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, remaining)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "sorted", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let mut items = st.streams.streams.get(&handle.0).cloned().unwrap_or_default();
        items.sort_by_key(|value| stringify(rt, &st, *value));
        drop(st);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "sorted", "(Ljava/util/Comparator;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let mut items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        if let Err(err) = sort_values_by_comparator(loader, state, rt, &mut items, comparator) {
            if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                eprintln!("Stream.sorted failed: cmp={comparator:?} items={items:?} err={err}");
            }
            return Err(err.into());
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "distinct", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let items = st.streams.streams.get(&handle.0).cloned().unwrap_or_default();
        let mut unique: Vec<JValue> = Vec::new();
        for item in items {
            if !unique.iter().any(|existing| values_equal(rt, &st, *existing, item)) {
                unique.push(item);
            }
        }
        drop(st);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, unique)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "toList", "()Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).collections.lists.insert(list_handle.0, items);
        Ok(Some(JValue::Ref(list_handle)))
    });
    reg(loader, state, count, "java/util/stream/Stream", "toArray", "()[Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(alloc_object_array(rt, &items)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "toArray", "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let generator = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        if let Ok(result) = invoke_int_function(loader, rt, generator, items.len() as i32)
            && let Some(array_handle) = result.as_ref()
        {
            for (index, value) in items.iter().enumerate() {
                mirror_field(rt, array_handle, index, *value);
            }
            return Ok(Some(result));
        }
        Ok(Some(alloc_object_array(rt, &items)))
    });
    reg_ctx(loader, state, count, "java/util/stream/Stream", "collect", "(Ljava/util/stream/Collector;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let collector_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Stream.collect collector not ref".to_owned())?;
        let items = lock(state).streams.streams.get(&handle.0).cloned().unwrap_or_default();
        let kind_opt = lock(state).streams.collectors.get(&collector_handle.0).cloned();
        let Some(kind) = kind_opt else {
            // Generic Java Collector contract for any lifted JDK/Guava/mod Collector:
            // supplier().get() -> accumulator().accept(acc, elem) -> finisher().apply(acc)
            let supplier = loader
                .invoke_virtual(collector_handle, "supplier", "()Ljava/util/function/Supplier;", &[], rt)?
                .and_then(|v| v.as_ref())
                .ok_or_else(|| "Stream.collect unknown collector (null supplier)".to_owned())?;
            let accumulator = loader
                .invoke_virtual(collector_handle, "accumulator", "()Ljava/util/function/BiConsumer;", &[], rt)?
                .and_then(|v| v.as_ref())
                .ok_or_else(|| "Stream.collect null accumulator".to_owned())?;
            let finisher = loader
                .invoke_virtual(collector_handle, "finisher", "()Ljava/util/function/Function;", &[], rt)?
                .and_then(|v| v.as_ref());
            let acc = loader
                .invoke_virtual(supplier, "get", "()Ljava/lang/Object;", &[], rt)?
                .unwrap_or(JValue::Null);
            for item in items {
                loader
                    .invoke_virtual(
                        accumulator,
                        "accept",
                        "(Ljava/lang/Object;Ljava/lang/Object;)V",
                        &[acc, item],
                        rt,
                    )?;
            }
            let final_val = if let Some(fin_handle) = finisher {
                loader
                    .invoke_virtual(
                        fin_handle,
                        "apply",
                        "(Ljava/lang/Object;)Ljava/lang/Object;",
                        &[acc],
                        rt,
                    )?
                    .unwrap_or(acc)
            } else {
                acc
            };
            return Ok(Some(final_val));
        };
        let st = lock(state);
        let result = match kind {
            CollectorKind::ToList | CollectorKind::ToSet => {
                let to_set = matches!(kind, CollectorKind::ToSet);
                let values = if to_set {
                    let mut unique: Vec<JValue> = Vec::new();
                    for item in &items {
                        if !unique.iter().any(|existing| values_equal(rt, &st, *existing, *item)) {
                            unique.push(*item);
                        }
                    }
                    unique
                } else {
                    items
                };
                if to_set {
                    let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
                    drop(st);
                    let mut st = lock(state);
                    st.collections.sets.insert(set_handle.0, values);
                    JValue::Ref(set_handle)
                } else {
                    let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                    drop(st);
                    let mut st = lock(state);
                    st.collections.lists.insert(list_handle.0, values);
                    JValue::Ref(list_handle)
                }
            }
            CollectorKind::Joining { delimiter, prefix, suffix } => {
                let parts: Vec<String> = items
                    .iter()
                    .map(|item| stringify(rt, &st, *item))
                    .collect();
                drop(st);
                let text = format!("{prefix}{}{suffix}", parts.join(&delimiter));
                JValue::Ref(rt.heap.alloc_string(text))
            }
            CollectorKind::Counting => {
                drop(st);
                JValue::I64(items.len() as i64)
            }
        };
        Ok(Some(result))
    });

    // ---- java/util/stream/Collectors ----
    reg(loader, state, count, "java/util/stream/Collectors", "toList", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToList)))
    });
    reg(loader, state, count, "java/util/stream/Collectors", "toSet", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToSet)))
    });
    reg(loader, state, count, "java/util/stream/Collectors", "toUnmodifiableList", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToList)))
    });
    reg(loader, state, count, "java/util/stream/Collectors", "toUnmodifiableSet", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToSet)))
    });
    reg(loader, state, count, "java/util/stream/Collectors", "counting", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Counting)))
    });
    reg(loader, state, count, "java/util/stream/Collectors", "joining", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Joining {
            delimiter: String::new(),
            prefix: String::new(),
            suffix: String::new(),
        })))
    });
    // StringJoiner requires non-null CharSequences and stores their toString().
    let char_sequence = |loader: &mut ModClassLoader, rt: &mut McRuntime, value: JValue| -> Result<String, ClassLoadError> {
        if let Some(text) = heap_string(rt, value) {
            return Ok(text);
        }
        let handle = value.as_ref().filter(|h| !h.is_null())
            .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
        let text = loader.invoke_virtual(handle, "toString", "()Ljava/lang/String;", &[], rt)?.unwrap_or(JValue::Null);
        heap_string(rt, text).ok_or_else(|| "CharSequence.toString returned a non-string".to_owned().into())
    };
    reg_ctx(loader, state, count, "java/util/stream/Collectors", "joining", "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;", move |loader, state, rt, args| {
        let delimiter = char_sequence(loader, rt, args.first().copied().unwrap_or(JValue::Null))?;
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Joining {
            delimiter,
            prefix: String::new(),
            suffix: String::new(),
        })))
    });
    reg_ctx(loader, state, count, "java/util/stream/Collectors", "joining", "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/util/stream/Collector;", move |loader, state, rt, args| {
        let arg = |index: usize| args.get(index).copied().unwrap_or(JValue::Null);
        let delimiter = char_sequence(loader, rt, arg(0))?;
        let prefix = char_sequence(loader, rt, arg(1))?;
        let suffix = char_sequence(loader, rt, arg(2))?;
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Joining { delimiter, prefix, suffix })))
    });

    // ---- Shim Pack #3: java/util/stream/IntStream ----
    reg(loader, state, count, "java/util/stream/IntStream", "range", "(II)Ljava/util/stream/IntStream;", |state, rt, args| {
        let start = i32_arg(args, 0)?;
        let end = i32_arg(args, 1)?;
        let ints: Vec<i32> = if start < end { (start..end).collect() } else { Vec::new() };
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).streams.int_streams.insert(handle.0, ints);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/stream/IntStream", "rangeClosed", "(II)Ljava/util/stream/IntStream;", |state, rt, args| {
        let start = i32_arg(args, 0)?;
        let end = i32_arg(args, 1)?;
        let ints: Vec<i32> = if start <= end { (start..=end).collect() } else { Vec::new() };
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).streams.int_streams.insert(handle.0, ints);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/stream/IntStream", "toArray", "()[I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let ints = lock(state).streams.int_streams.get(&handle.0).cloned().unwrap_or_default();
        let array_handle = rt.heap.alloc_int_array(ints.len());
        for (index, value) in ints.iter().enumerate() {
            let _ = rt.heap.int_array_set(array_handle, index, *value);
        }
        Ok(Some(JValue::Ref(array_handle)))
    });
    reg(loader, state, count, "java/util/stream/IntStream", "limit", "(J)Ljava/util/stream/IntStream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let limit = i64_arg(args, 1)?.max(0) as usize;
        let mut ints = lock(state).streams.int_streams.get(&handle.0).cloned().unwrap_or_default();
        ints.truncate(limit);
        let out = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).streams.int_streams.insert(out.0, ints);
        Ok(Some(JValue::Ref(out)))
    });
    reg_ctx(loader, state, count, "java/util/stream/IntStream", "forEach", "(Ljava/util/function/IntConsumer;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let ints = lock(state).streams.int_streams.get(&handle.0).cloned().unwrap_or_default();
        for value in ints {
            invoke_object_method(loader, rt, consumer, "accept", "(I)V", &[JValue::I32(value)])?;
        }
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/stream/IntStream", "allMatch", "(Ljava/util/function/IntPredicate;)Z", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let ints = lock(state).streams.int_streams.get(&handle.0).cloned().unwrap_or_default();
        let mut all = true;
        for value in ints {
            let hit = invoke_object_method(loader, rt, predicate, "test", "(I)Z", &[JValue::I32(value)])?.unwrap_or(JValue::I32(0));
            all &= truthy(hit);
        }
        Ok(Some(JValue::I32(i32::from(all))))
    });
    reg_ctx(loader, state, count, "java/util/stream/IntStream", "mapToObj", "(Ljava/util/function/IntFunction;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let ints = lock(state).streams.int_streams.get(&handle.0).cloned().unwrap_or_default();
        let mut items = Vec::with_capacity(ints.len());
        for value in ints {
            items.push(invoke_int_function(loader, rt, function, value)?);
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
}

#[cfg(test)]
mod tests;
