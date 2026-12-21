//! Shims standing in for `System`, `Runtime`, `Thread` and `Properties`.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) system_properties: Option<ObjHandle>,
    pub(super) boot_properties: Option<ObjHandle>,
}

// FileSystem obtains its separators and working directory through getProperties,
// while mods often call getProperty directly. Both read one per-loader snapshot.
pub(super) fn system_properties(loader: &ModClassLoader, st: &mut ShimState, rt: &mut McRuntime) -> Result<ObjHandle, String> {
    if let Some(handle) = st.system.system_properties {
        return Ok(handle);
    }
    let mut values = HashMap::new();
    for (key, value) in platform_properties::snapshot(loader.java_home())? {
        values.insert(string_key(key), JValue::Ref(rt.heap.alloc_string(value)));
    }
    let handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
    // The JDK keeps a private startup copy even when code changes System
    // properties before the first lazy VM access.
    let saved = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
    st.collections.maps.insert(saved.0, values.clone());
    st.system.boot_properties = Some(saved);
    st.collections.maps.insert(handle.0, values);
    st.system.system_properties = Some(handle);
    Ok(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #3: math / creative tab / level resource / packets / reflection / loader misc ----
    reg(loader, state, count, "java/lang/System", "currentTimeMillis", "()J", |_, rt, _| {
        Ok(Some(JValue::I64(rt.world.current_tick().saturating_mul(50) as i64)))
    });
    reg(loader, state, count, "java/lang/System", "nanoTime", "()J", |_, rt, _| {
        Ok(Some(JValue::I64(rt.world.current_tick().saturating_mul(50_000_000) as i64)))
    });
    reg(loader, state, count, "java/lang/System", "identityHashCode", "(Ljava/lang/Object;)I", |_, _, args| {
        let code = match args.first().copied() {
            Some(JValue::Ref(h)) => h.0,
            _ => 0,
        };
        Ok(Some(JValue::I32(code)))
    });
    reg(loader, state, count, "java/lang/System", "registerNatives", "()V", |_, _, _| Ok(None));
    reg(loader, state, count, "java/lang/System", "arraycopy", "(Ljava/lang/Object;ILjava/lang/Object;II)V", |_, rt, args| {
        let src = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "System.arraycopy null src".to_owned())?;
        let src_pos = i32_arg(args, 1)?.max(0) as usize;
        let dst = args.get(2).and_then(|v| v.as_ref()).ok_or_else(|| "System.arraycopy null dst".to_owned())?;
        let dst_pos = i32_arg(args, 3)?.max(0) as usize;
        let len = i32_arg(args, 4)?.max(0) as usize;
        let mut copied = Vec::with_capacity(len);
        for offset in 0..len {
            copied.push(array_elem_of(rt, src, src_pos + offset).unwrap_or(JValue::Null));
        }
        for (offset, val) in copied.into_iter().enumerate() {
            set_array_elem(rt, dst, dst_pos + offset, val);
        }
        Ok(None)
    });
    // Java caches this at VM startup. Changing the public property must
    // not change a later Writer.newLine() or the identity of this String.
    reg_ctx(loader, state, count, "java/lang/System", "lineSeparator", "()Ljava/lang/String;", |loader, state, rt, _| {
        let mut st = lock(state);
        system_properties(loader, &mut st, rt)?;
        let separator = st.system.boot_properties.and_then(|saved| st.collections.maps.get(&saved.0))
            .and_then(|values| values.get(&string_key("line.separator"))).copied()
            .ok_or_else(|| "missing startup line separator".to_owned())?;
        Ok(Some(separator))
    });
    reg_ctx(loader, state, count, "java/lang/System", "setProperty", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", |loader, state, rt, args| {
        if is_null_value(args[0]) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let key = str_arg(rt, args, 0)?;
        if key.is_empty() {
            return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
        }
        if is_null_value(args[1]) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let mut st = lock(state);
        let handle = system_properties(loader, &mut st, rt)?;
        let map = st.collections.maps.get_mut(&handle.0).ok_or_else(|| "missing System properties".to_owned())?;
        Ok(Some(map.insert(string_key(&key), args[1]).unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, state, count, "java/lang/System", "getProperties", "()Ljava/util/Properties;", |loader, state, rt, _| {
        Ok(Some(JValue::Ref(system_properties(loader, &mut lock(state), rt)?)))
    });
    for descriptor in [
        "(Ljava/lang/String;)Ljava/lang/String;",
        "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
    ] {
        reg_ctx(loader, state, count, "java/lang/System", "getProperty", descriptor, |loader, state, rt, args| {
            if args.first().copied().is_some_and(is_null_value) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let key = str_arg(rt, args, 0)?;
            if key.is_empty() {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            let mut st = lock(state);
            let handle = system_properties(loader, &mut st, rt)?;
            let value = st.collections.maps[&handle.0].get(&string_key(&key)).copied();
            Ok(Some(value.or_else(|| args.get(1).copied()).unwrap_or(JValue::Null)))
        });
    }
    reg(loader, state, count, "java/util/Properties", "getProperty", "(Ljava/lang/String;)Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_default();
        let val = lock(state).collections.maps.get(&handle.0).and_then(|m| m.get(&string_key(&key)).copied());
        Ok(Some(val.unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "java/util/Properties", "getProperty", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_default();
        let default = args.get(2).copied().unwrap_or(JValue::Null);
        let val = lock(state).collections.maps.get(&handle.0).and_then(|m| m.get(&string_key(&key)).copied());
        Ok(Some(val.unwrap_or(default)))
    });
    reg(loader, state, count, "java/lang/Runtime", "availableProcessors", "()I", |_, _, _| {
        let cpus = std::thread::available_parallelism().map(std::num::NonZeroUsize::get).unwrap_or(4);
        Ok(Some(JValue::I32(i32::try_from(cpus).unwrap_or(4))))
    });
    reg(loader, state, count, "java/lang/Thread", "registerNatives", "()V", |_, _, _| {
        Ok(None)
    });
}
