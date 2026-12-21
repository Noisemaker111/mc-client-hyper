//! Shims standing in for `Optional`.

use super::*;
use crate::mod_shims::streams::alloc_stream;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) optionals: HashMap<i32, Option<JValue>>,
}

pub(super) fn alloc_optional(
    rt: &mut McRuntime,
    state: &mut ShimState,
    value: Option<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_OPTIONAL, 1);
    state.optional.optionals.insert(handle.0, value);
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- java/util/Optional ----
    reg(loader, state, count, "java/util/Optional", "empty", "()Ljava/util/Optional;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, None)))
    });
    reg_ctx(loader, state, count, "java/util/Optional", "of", "(Ljava/lang/Object;)Ljava/util/Optional;", |loader, state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        if is_null_value(value) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, Some(value))))
    });
    reg(loader, state, count, "java/util/Optional", "ofNullable", "(Ljava/lang/Object;)Ljava/util/Optional;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let stored = if is_null_value(value) {
            None
        } else {
            Some(value)
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, stored)))
    });
    reg(loader, state, count, "java/util/Optional", "isPresent", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let present = matches!(lock(state).optional.optionals.get(&handle.0), Some(Some(_)));
        Ok(Some(JValue::I32(i32::from(present))))
    });
    reg(loader, state, count, "java/util/Optional", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let present = matches!(lock(state).optional.optionals.get(&handle.0), Some(Some(_)));
        Ok(Some(JValue::I32(i32::from(!present))))
    });
    reg_ctx(loader, state, count, "java/util/Optional", "get", "()Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        match lock(state).optional.optionals.get(&handle.0) {
            Some(Some(value)) => Ok(Some(*value)),
            _ => Err(loader.implicit_exception("java/util/NoSuchElementException", rt)),
        }
    });
    reg(loader, state, count, "java/util/Optional", "orElse", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        match lock(state).optional.optionals.get(&handle.0) {
            Some(Some(value)) => Ok(Some(*value)),
            _ => Ok(args.get(1).copied()),
        }
    });

    // ---- Shim Pack #3: Optional higher-order methods ----
    reg_ctx(loader, state, count, "java/util/Optional", "map", "(Ljava/util/function/Function;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        let mapped = match inner {
            Some(value) => Some(invoke_function(loader, rt, function, value)?),
            None => None,
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, mapped)))
    });
    reg_ctx(loader, state, count, "java/util/Optional", "filter", "(Ljava/util/function/Predicate;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        let kept = match inner {
            Some(value) if invoke_predicate(loader, rt, predicate, value)? => Some(value),
            _ => None,
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, kept)))
    });
    reg_ctx(loader, state, count, "java/util/Optional", "ifPresent", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        if let Some(value) = inner {
            invoke_consumer(loader, rt, consumer, value)?;
        }
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/Optional", "flatMap", "(Ljava/util/function/Function;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        let mapped = match inner {
            Some(value) => {
                let result = invoke_function(loader, rt, function, value)?;
                result.as_ref().and_then(|h| lock(state).optional.optionals.get(&h.0).copied().flatten())
            }
            None => None,
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, mapped)))
    });
    reg_ctx(loader, state, count, "java/util/Optional", "orElseGet", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        match inner {
            Some(value) => Ok(Some(value)),
            None => Ok(Some(invoke_supplier(loader, rt, supplier)?)),
        }
    });
    reg_ctx(loader, state, count, "java/util/Optional", "orElseThrow", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        match inner {
            Some(value) => Ok(Some(value)),
            None => {
                let supplied = invoke_supplier(loader, rt, supplier)?;
                match supplied.as_ref().filter(|h| !h.is_null()) {
                    Some(object) => Err(loader.thrown(object, rt)),
                    None => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
                }
            }
        }
    });
    reg_ctx(loader, state, count, "java/util/Optional", "orElseThrow", "()Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        match lock(state).optional.optionals.get(&handle.0).copied().flatten() {
            Some(value) => Ok(Some(value)),
            None => Err(loader.implicit_exception("java/util/NoSuchElementException", rt)),
        }
    });
    reg(loader, state, count, "java/util/Optional", "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items: Vec<JValue> = lock(state).optional.optionals.get(&handle.0).copied().flatten().into_iter().collect();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, state, count, "java/util/Optional", "or", "(Ljava/util/function/Supplier;)Ljava/util/Optional;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optional.optionals.get(&handle.0).copied().flatten();
        let mut st = lock(state);
        if inner.is_some() {
            return Ok(Some(alloc_optional(rt, &mut st, inner)));
        }
        let _ = supplier;
        Ok(Some(alloc_optional(rt, &mut st, None)))
    });
}
