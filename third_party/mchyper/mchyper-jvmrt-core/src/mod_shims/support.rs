//! Helpers every shim family reads: registration, argument decoding,
//! heap strings and arrays, host-object properties and Java callbacks.

use super::*;

#[cfg(test)]
pub(super) fn oracle_source(name: &str) -> String {
    let mmt = std::env::var_os("MMT_ROOT").map(std::path::PathBuf::from).or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors()
            .map(|dir| dir.join("modding-accelerator"))
            .find(|path| path.join("bench/oracle/parity").is_dir())
    }).expect("set MMT_ROOT to a checkout containing bench/oracle/parity");
    let path = mmt.join("bench/oracle/parity").join(format!("{name}.java"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

pub(super) type ShimResult = Result<Option<JValue>, String>;

pub(super) fn lock(state: &Arc<Mutex<ShimState>>) -> MutexGuard<'_, ShimState> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn is_null_value(value: JValue) -> bool {
    matches!(value, JValue::Null) || matches!(value, JValue::Ref(handle) if handle.is_null())
}

pub(super) fn recv_handle(args: &[JValue]) -> Result<ObjHandle, String> {
    args.first()
        .and_then(|value| value.as_ref())
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| "missing receiver".to_owned())
}

pub(super) fn i32_arg(args: &[JValue], index: usize) -> Result<i32, String> {
    match args.get(index) {
        Some(JValue::I32(value)) => Ok(*value),
        Some(JValue::I64(value)) => Ok(*value as i32),
        slot => Err(format!("arg {index} not i32: {slot:?}")),
    }
}

pub(super) fn i64_arg(args: &[JValue], index: usize) -> Result<i64, String> {
    match args.get(index) {
        Some(JValue::I64(value)) => Ok(*value),
        Some(JValue::I32(value)) => Ok(i64::from(*value)),
        slot => Err(format!("arg {index} not i64: {slot:?}")),
    }
}

pub(super) fn heap_string(rt: &McRuntime, value: JValue) -> Option<String> {
    let handle = value.as_ref()?;
    rt.heap.java_string(handle).ok().map(ToOwned::to_owned)
}

pub(super) fn str_arg(rt: &McRuntime, args: &[JValue], index: usize) -> Result<String, String> {
    let value = args
        .get(index)
        .copied()
        .ok_or_else(|| format!("arg {index} missing"))?;
    heap_string(rt, value).ok_or_else(|| format!("arg {index} not a string: {value:?}"))
}

/// Exact Java `String.hashCode` over UTF-16 code units.
pub(super) fn java_hash(text: &str) -> i32 {
    let mut hash: i32 = 0;
    for unit in text.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    hash
}

pub(super) fn string_key(text: &str) -> String {
    format!("s:{text}")
}

/// Mirrors a value into a heap field slot on a best-effort basis:
/// handles that are not heap instances keep their authoritative
/// state in [`ShimState`] instead.
pub(super) fn mirror_field(rt: &mut McRuntime, handle: ObjHandle, slot: usize, value: JValue) {
    if rt.heap.set_field(handle, slot, value).is_err() {
        // State map remains authoritative for this handle.
    }
}

pub(super) fn alloc_object_array(rt: &mut McRuntime, elements: &[JValue]) -> JValue {
    let handle = rt
        .heap
        .alloc_instance(SHIM_CLASS_OBJECT_ARRAY, elements.len());
    for (slot, value) in elements.iter().enumerate() {
        mirror_field(rt, handle, slot, *value);
    }
    JValue::Ref(handle)
}

pub(super) fn array_len_of(rt: &McRuntime, handle: ObjHandle) -> Option<usize> {
    if let Ok(crate::heap::HeapObject::Instance { fields, .. }) = rt.heap.object(handle) {
        return Some(fields.len());
    }
    rt.heap.int_array_len(handle).ok()
}

pub(super) fn array_elem_of(rt: &McRuntime, handle: ObjHandle, index: usize) -> Option<JValue> {
    if let Ok(value) = rt.heap.get_field(handle, index) {
        return Some(value);
    }
    rt.heap.int_array_get(handle, index).ok().map(JValue::I32)
}

pub(super) fn object_prop_int(state: &ShimState, handle: ObjHandle, key: &str, default: i32) -> i32 {
    state
        .object_props
        .get(&handle.0)
        .and_then(|props| props.get(key))
        .and_then(|value| value.as_i32())
        .unwrap_or(default)
}

pub(super) fn object_prop_get(state: &ShimState, handle: ObjHandle, key: &str) -> JValue {
    state
        .object_props
        .get(&handle.0)
        .and_then(|props| props.get(key))
        .copied()
        .unwrap_or(JValue::Null)
}

pub(super) fn set_object_prop(state: &mut ShimState, handle: ObjHandle, key: &str, value: JValue) {
    state
        .object_props
        .entry(handle.0)
        .or_default()
        .insert(key.to_owned(), value);
}

pub(super) fn f32_arg(args: &[JValue], index: usize) -> Result<f32, String> {
    match args.get(index) {
        Some(JValue::F64(value)) => Ok(*value as f32),
        Some(JValue::I32(value)) => Ok(*value as f32),
        Some(JValue::I64(value)) => Ok(*value as f32),
        slot => Err(format!("arg {index} not float: {slot:?}")),
    }
}

pub(super) fn f64_arg(args: &[JValue], index: usize) -> Result<f64, String> {
    match args.get(index) {
        Some(JValue::F64(value)) => Ok(*value),
        Some(JValue::I32(value)) => Ok(f64::from(*value)),
        Some(JValue::I64(value)) => Ok(*value as f64),
        slot => Err(format!("arg {index} not double: {slot:?}")),
    }
}

pub(super) fn bool_arg(args: &[JValue], index: usize) -> bool {
    match args.get(index) {
        Some(JValue::I32(v)) => *v != 0,
        Some(JValue::I64(v)) => *v != 0,
        Some(JValue::F64(v)) => *v != 0.0,
        Some(JValue::Ref(handle)) => !handle.is_null(),
        _ => false,
    }
}

pub(super) fn set_array_elem(rt: &mut McRuntime, handle: ObjHandle, index: usize, value: JValue) {
    if rt.heap.set_field(handle, index, value).is_ok() {
        return;
    }
    if let Some(int_value) = value.as_i32() {
        let _ = rt.heap.int_array_set(handle, index, int_value);
    }
}

pub(super) fn alloc_bare_object(
    rt: &mut McRuntime,
    state: &Arc<Mutex<ShimState>>,
    class_id: ClassId,
) -> ObjHandle {
    let handle = rt.heap.alloc_instance(class_id, 0);
    lock(state).object_props.entry(handle.0).or_default();
    handle
}

pub(super) fn array_values(rt: &McRuntime, handle: ObjHandle) -> Vec<JValue> {
    let len = array_len_of(rt, handle).unwrap_or(0);
    (0..len)
        .filter_map(|index| array_elem_of(rt, handle, index))
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reg<F>(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
    owner: &str,
    name: &str,
    descriptor: &str,
    shim: F,
) where
    F: Fn(&Arc<Mutex<ShimState>>, &mut McRuntime, &[JValue]) -> ShimResult + Send + Sync + 'static,
{
    let captured = state.clone();
    loader.register_native_shim(
        owner,
        name,
        descriptor,
        Arc::new(move |rt, args| shim(&captured, rt, args)),
    );
    *count += 1;
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reg_ctx<F>(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
    owner: &str,
    name: &str,
    descriptor: &str,
    shim: F,
) where
    F: Fn(&mut ModClassLoader, &Arc<Mutex<ShimState>>, &mut McRuntime, &[JValue]) -> Result<Option<JValue>, ClassLoadError>
        + Send
        + Sync
        + 'static,
{
    let captured = state.clone();
    let function: ContextShimFn = Arc::new(move |loader, rt, args| {
        shim(loader, &captured, rt, args)
    });
    loader.register_context_shim(owner, name, descriptor, function);
    *count += 1;
}

pub(super) fn truthy(value: JValue) -> bool {
    match value {
        JValue::Null => false,
        JValue::I32(v) => v != 0,
        JValue::I64(v) => v != 0,
        JValue::F64(v) => v != 0.0,
        JValue::Ref(handle) => !handle.is_null(),
    }
}

pub(super) fn invoke_object_method(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    target: JValue,
    method: &str,
    descriptor: &str,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let handle = target
        .as_ref()
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| format!("{method} target is not an object: {target:?}"))?;
    if loader.lambda_of(handle).is_some() {
        return loader
            .invoke_virtual(handle, method, descriptor, args, rt);
    }
    match loader.invoke_virtual(handle, method, descriptor, args, rt) {
        Ok(value) => Ok(value),
        Err(err) => {
            if matches!(err, ClassLoadError::MethodNotFound(_))
                && method == "get"
                && descriptor == "()Ljava/lang/Object;"
                && let Ok(value) = loader.invoke_static(
                    "net/neoforged/neoforge/registries/DeferredHolder",
                    "get",
                    "()Ljava/lang/Object;",
                    &[JValue::Ref(handle)],
                    rt,
                )
            {
                return Ok(value);
            }
            Err(err)
        }
    }
}

pub(super) fn invoke_function(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    value: JValue,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            function,
            "apply",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[value],
        )?
        .unwrap_or(JValue::Null),
    )
}

pub(super) fn invoke_bifunction(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    lhs: JValue,
    rhs: JValue,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            function,
            "apply",
            "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
            &[lhs, rhs],
        )?
        .unwrap_or(JValue::Null),
    )
}

pub(super) fn invoke_predicate(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    predicate: JValue,
    value: JValue,
) -> Result<bool, ClassLoadError> {
    let result = invoke_object_method(
        loader,
        rt,
        predicate,
        "test",
        "(Ljava/lang/Object;)Z",
        &[value],
    )?
    .unwrap_or(JValue::I32(0));
    Ok(truthy(result))
}

pub(super) fn invoke_consumer(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    consumer: JValue,
    value: JValue,
) -> Result<(), ClassLoadError> {
    invoke_object_method(
        loader,
        rt,
        consumer,
        "accept",
        "(Ljava/lang/Object;)V",
        &[value],
    )?;
    Ok(())
}

pub(super) fn invoke_int_function(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    value: i32,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            function,
            "apply",
            "(I)Ljava/lang/Object;",
            &[JValue::I32(value)],
        )?
        .unwrap_or(JValue::Null),
    )
}

pub(super) fn invoke_to_int_function(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    value: JValue,
) -> Result<i32, ClassLoadError> {
    let result = invoke_object_method(
        loader,
        rt,
        function,
        "applyAsInt",
        "(Ljava/lang/Object;)I",
        &[value],
    )?
    .unwrap_or(JValue::I32(0));
    match result {
        JValue::I32(v) => Ok(v),
        JValue::I64(v) => Ok(v as i32),
        other => Err(format!("ToIntFunction returned {other:?}").into()),
    }
}

pub(super) fn invoke_supplier(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    supplier: JValue,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            supplier,
            "get",
            "()Ljava/lang/Object;",
            &[],
        )?
        .unwrap_or(JValue::Null),
    )
}
