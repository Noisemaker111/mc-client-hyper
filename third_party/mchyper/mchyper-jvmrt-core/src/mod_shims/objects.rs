//! Shims standing in for `Object`, `Objects`, `Enum`, `Record`, `Comparable` and functional interfaces.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) enums: HashMap<i32, (String, i32)>,
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- java/lang/Object ----
    reg(loader, state, count, "java/lang/Object", "<init>", "()V", |_, _, _| {
        Ok(None)
    });
    reg(loader, state, count, "java/lang/Object", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let st = lock(state);
        let equal = values_equal(rt, &st, args.first().copied().unwrap_or(JValue::Null), args.get(1).copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "java/lang/Object", "hashCode", "()I", |state, rt, args| {
        let st = lock(state);
        Ok(Some(JValue::I32(hash_of(rt, &st, args.first().copied().unwrap_or(JValue::Null)))))
    });
    reg(loader, state, count, "java/lang/Object", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let st = lock(state);
        let text = stringify(rt, &st, args.first().copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });

    // ---- java/util/Objects ----
    reg_ctx(loader, state, count, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;)Ljava/lang/Object;", |loader, _, rt, args| {
        match args.first() {
            Some(JValue::Null) | None => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(JValue::Ref(handle)) if handle.is_null() => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(value) => Ok(Some(*value)),
        }
    });
    reg_ctx(loader, state, count, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;", |loader, _, rt, args| {
        match args.first() {
            Some(JValue::Null) | None => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(JValue::Ref(handle)) if handle.is_null() => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(value) => Ok(Some(*value)),
        }
    });
    reg(loader, state, count, "java/util/Objects", "hashCode", "(Ljava/lang/Object;)I", |state, rt, args| {
        let st = lock(state);
        Ok(Some(JValue::I32(hash_of(rt, &st, args.first().copied().unwrap_or(JValue::Null)))))
    });
    reg(loader, state, count, "java/util/Objects", "isNull", "(Ljava/lang/Object;)Z", |_, _, args| {
        let is_null = is_null_value(args.first().copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(is_null))))
    });
    reg(loader, state, count, "java/util/Objects", "nonNull", "(Ljava/lang/Object;)Z", |_, _, args| {
        let non_null = !is_null_value(args.first().copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(non_null))))
    });

    // ---- Shim Pack #2: java/lang/Enum ----
    reg(loader, state, count, "java/lang/Enum", "<init>", "(Ljava/lang/String;I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = str_arg(rt, args, 1)?;
        let ordinal = i32_arg(args, 2)?;
        lock(state).objects.enums.insert(handle.0, (name, ordinal));
        Ok(None)
    });
    reg(loader, state, count, "java/lang/Enum", "name", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = lock(state).objects.enums.get(&handle.0).map(|e| e.0.clone()).unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
    });
    reg(loader, state, count, "java/lang/Enum", "ordinal", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let ordinal = lock(state).objects.enums.get(&handle.0).map_or(0, |e| e.1);
        Ok(Some(JValue::I32(ordinal)))
    });
    reg(loader, state, count, "java/lang/Enum", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = lock(state).objects.enums.get(&handle.0).map(|e| e.0.clone()).unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
    });
    reg(loader, state, count, "java/lang/Enum", "equals", "(Ljava/lang/Object;)Z", |_, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|v| v.as_ref());
        Ok(Some(JValue::I32(i32::from(other == Some(handle)))))
    });

    // ---- Shim Pack #3: java/lang/Record / Character / Enum.valueOf ----
    reg(loader, state, count, "java/lang/Record", "<init>", "()V", |_, _, _| Ok(None));
    reg_ctx(loader, state, count, "java/lang/Enum", "valueOf", "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;", |loader, _state, rt, args| {
        if args.iter().any(|v| is_null_value(*v)) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let class_handle = recv_handle(args)?;
        let name = str_arg(rt, args, 1)?;
        let class_name = loader.class_name_of_object(class_handle).ok_or_else(|| "Enum.valueOf on non-Class".to_owned())?.to_owned();
        loader.ensure_initialized(&class_name, rt)?;
        let constant = loader.loaded_class(&class_name).is_some_and(|c| {
            c.super_name.as_deref() == Some("java/lang/Enum")
                && c.fields.iter().any(|f| f.name == name && f.is_static
                    && f.descriptor == format!("L{class_name};")
                    && (c.access_flags & 0x4000 == 0 || f.access_flags & 0x4000 != 0))
        });
        if constant && let Some(value) = loader.get_static(&class_name, &name) {
            return Ok(Some(value));
        }
        Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt))
    });

    // ---- Pack #4: Object.getClass / Comparable / Exception / Annotation / UnaryOperator ----
    reg_ctx(loader, state, count, "java/lang/Object", "getClass", "()Ljava/lang/Class;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let _ = state;
        let name = loader.class_name_of_handle(handle, rt).unwrap_or_else(|| "java/lang/Object".to_owned());
        Ok(Some(loader.class_object_for_name(&name, rt)))
    });
    reg(loader, state, count, "java/lang/Comparable", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let st = lock(state);
        let lhs = args.first().copied().unwrap_or(JValue::Null);
        let rhs = args.get(1).copied().unwrap_or(JValue::Null);
        Ok(Some(JValue::I32(i32::from(values_equal(rt, &st, lhs, rhs)))))
    });
    reg_ctx(loader, state, count, "java/lang/annotation/Annotation", "annotationType", "()Ljava/lang/Class;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let name = loader.class_name_of_handle(handle, rt).unwrap_or_else(|| "java/lang/annotation/Annotation".to_owned());
        let _ = state;
        Ok(Some(loader.class_object_for_name(&name, rt)))
    });
    reg(loader, state, count, "java/util/function/UnaryOperator", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;", |_, _, args| {
        Ok(Some(args.get(1).copied().unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "java/lang/Runnable", "run", "()V", |state, _, args| {
        if let Ok(handle) = recv_handle(args) {
            let mut st = lock(state);
            let runs = st.object_props.get(&handle.0).and_then(|p| p.get("runs")).and_then(|v| v.as_i32()).unwrap_or(0);
            st.object_props.entry(handle.0).or_default().insert("runs".to_owned(), JValue::I32(runs + 1));
        }
        Ok(None)
    });

    reg_ctx(
        loader,
        state,
        count,
        "java/util/function/BiConsumer",
        "accept",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let first = args.get(1).copied().unwrap_or(JValue::Null);
            let second = args.get(2).copied().unwrap_or(JValue::Null);
            let is_lambda = loader.lambda_of(handle).is_some();
            let is_loaded = loader
                .class_name_of_handle(handle, rt)
                .and_then(|name| loader.loaded_class(&name).map(|_| ()))
                .is_some();
            if is_lambda || is_loaded {
                match loader.invoke_virtual(
                    handle,
                    "accept",
                    "(Ljava/lang/Object;Ljava/lang/Object;)V",
                    &[first, second],
                    rt,
                ) {
                    Ok(_) => return Ok(None),
                    Err(err) if is_lambda => return Err(err),
                    Err(_) => {}
                }
            }
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("accepted_first".to_owned(), first);
            props.insert("accepted_second".to_owned(), second);
            let accepted = props
                .get("accept_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("accept_count".to_owned(), JValue::I32(accepted));
            Ok(None)
        },
    );
}

#[cfg(test)]
mod tests;
