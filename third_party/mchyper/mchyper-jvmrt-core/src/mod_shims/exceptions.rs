//! Shims standing in for `Throwable` and the JDK exception classes.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) exceptions: HashMap<i32, (String, String)>,
    pub(super) render_state: HashMap<String, JValue>,
    pub(super) suppressed: HashMap<i32, Vec<JValue>>,
}

pub(super) fn exception_message_arg(rt: &McRuntime, args: &[JValue], index: usize) -> String {
    if args.len() <= index {
        return String::new();
    }
    heap_string(rt, args[index]).unwrap_or_default()
}

pub(super) fn exception_display(rt: &McRuntime, state: &ShimState, value: JValue) -> String {
    if let Some(handle) = value.as_ref()
        && let Some((class_name, message)) = state.exceptions.exceptions.get(&handle.0)
    {
        let class_name = class_name.replace('/', ".");
        return if message.is_empty() {
            class_name
        } else {
            format!("{class_name}: {message}")
        };
    }
    stringify(rt, state, value)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #2: exceptions ----
    for (owner, _class_id, class_name) in [
        ("java/lang/IllegalArgumentException", SHIM_CLASS_ILLEGAL_ARGUMENT, "java/lang/IllegalArgumentException"),
        ("java/lang/IllegalStateException", SHIM_CLASS_ILLEGAL_STATE, "java/lang/IllegalStateException"),
        ("java/lang/RuntimeException", SHIM_CLASS_RUNTIME, "java/lang/RuntimeException"),
        ("java/lang/NullPointerException", SHIM_CLASS_NULL_POINTER, "java/lang/NullPointerException"),
    ] {
        reg(loader, state, count, owner, "<init>", "()V", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.exceptions.exceptions.insert(handle.0, (class_name.to_owned(), String::new()));
            set_object_prop(&mut st, handle, "detailMessage", JValue::Null);
            mirror_field(rt, handle, 0, JValue::Null);
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(Ljava/lang/String;)V", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let message = exception_message_arg(rt, args, 1);
            let mut st = lock(state);
            st.exceptions.exceptions.insert(handle.0, (class_name.to_owned(), message));
            let detail = args.get(1).copied().unwrap_or(JValue::Null);
            set_object_prop(&mut st, handle, "detailMessage", detail);
            mirror_field(rt, handle, 0, detail);
            Ok(None)
        });
    }
    reg(loader, state, count, "java/lang/Throwable", "fillInStackTrace", "(I)Ljava/lang/Throwable;", |_, _, args| {
        Ok(Some(args.first().copied().unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "java/lang/Exception", "printStackTrace", "()V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let message = {
            let st = lock(state);
            st.exceptions.exceptions.get(&handle.0).map(|(name, msg)| if msg.is_empty() { name.clone() } else { format!("{name}: {msg}") }).unwrap_or_default()
        };
        let _ = rt;
        lock(state).exceptions.render_state.insert("last_stack_trace".to_owned(), JValue::Ref(rt.heap.alloc_string(message)));
        Ok(None)
    });
    for owner in ["java/lang/IOException", "java/io/IOException"] {
        reg(loader, state, count, owner, "<init>", "(Ljava/lang/String;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let message = exception_message_arg(rt, args, 1);
            lock(state).exceptions.exceptions.insert(handle.0, ("java/io/IOException".to_owned(), message));
            Ok(None)
        });
    }

    reg(
        loader,
        state,
        count,
        "java/lang/MatchException",
        "<init>",
        "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let message = exception_message_arg(rt, args, 1);
            let cause = args.get(2).copied().unwrap_or(JValue::Null);
            let msg_handle = rt.heap.alloc_string(message.clone());
            let mut st = lock(state);
            st.exceptions.exceptions
                .insert(handle.0, ("java/lang/MatchException".to_owned(), message));
            if !is_null_value(cause) {
                st.object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("cause".to_owned(), cause);
            }
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/AssertionError",
        "<init>",
        "()V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let msg_handle = rt.heap.alloc_string(String::new());
            let mut st = lock(state);
            st.exceptions.exceptions
                .insert(handle.0, ("java/lang/AssertionError".to_owned(), String::new()));
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/AssertionError",
        "<init>",
        "(Ljava/lang/Object;)V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let detail = args.get(1).copied().unwrap_or(JValue::Null);
            let (message, cause) = {
                let st = lock(state);
                let is_exception = detail
                    .as_ref()
                    .is_some_and(|handle| st.exceptions.exceptions.contains_key(&handle.0));
                let message = if is_exception {
                    exception_display(rt, &st, detail)
                } else {
                    stringify(rt, &st, detail)
                };
                (message, if is_exception { Some(detail) } else { None })
            };
            let msg_handle = rt.heap.alloc_string(message.clone());
            let mut st = lock(state);
            st.exceptions.exceptions
                .insert(handle.0, ("java/lang/AssertionError".to_owned(), message));
            if let Some(cause) = cause {
                st.object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("cause".to_owned(), cause);
            }
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/RuntimeException",
        "<init>",
        "(Ljava/lang/Throwable;)V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let cause = args.get(1).copied().unwrap_or(JValue::Null);
            let message = {
                let st = lock(state);
                if is_null_value(cause) {
                    String::new()
                } else {
                    exception_display(rt, &st, cause)
                }
            };
            let msg_handle = rt.heap.alloc_string(message.clone());
            let mut st = lock(state);
            st.exceptions.exceptions
                .insert(handle.0, ("java/lang/RuntimeException".to_owned(), message));
            if !is_null_value(cause) {
                st.object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("cause".to_owned(), cause);
            }
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    for owner in ["java/lang/Throwable", "java/lang/Exception", "java/lang/RuntimeException", "java/lang/IllegalArgumentException", "java/lang/IllegalStateException"] {
        reg(loader, state, count, owner, "<init>", "(Ljava/lang/String;Ljava/lang/Throwable;)V", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.exceptions.exceptions.insert(handle.0, (owner.to_owned(), exception_message_arg(rt, args, 1)));
            set_object_prop(&mut st, handle, "detailMessage", args[1]);
            set_object_prop(&mut st, handle, "cause", args[2]);
            Ok(None)
        });
    }
    let init_error = "java/lang/ExceptionInInitializerError";
    reg(loader, state, count, init_error, "<init>", "(Ljava/lang/Throwable;)V", |state, _, args| {
        set_object_prop(&mut lock(state), recv_handle(args)?, "cause", args[1]);
        Ok(None)
    });
    reg(loader, state, count, init_error, "getException", "()Ljava/lang/Throwable;", |state, _, args| {
        Ok(Some(object_prop_get(&lock(state), recv_handle(args)?, "cause")))
    });
    for owner in [
        init_error,
        "java/lang/Throwable",
        "java/lang/Exception",
        "java/lang/RuntimeException",
        "java/lang/IllegalArgumentException",
        "java/lang/IllegalStateException",
        "java/lang/NullPointerException",
        "java/lang/AssertionError",
        "java/lang/MatchException",
    ] {
        reg_ctx(loader, state, count, owner, "getMessage", "()Ljava/lang/String;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            // A missing message is null. Preserve an explicitly supplied empty
            // string (and its identity) as well as real JDK throwable fields.
            if let Some(detail) = st.object_props.get(&handle.0).and_then(|p| p.get("detailMessage")) {
                return Ok(Some(*detail));
            }
            if let Some((_, message)) = st.exceptions.exceptions.get(&handle.0) {
                return Ok(Some(JValue::Ref(rt.heap.alloc_string(message.clone()))));
            }
            Ok(Some(loader.get_instance_field_by_name(handle, "detailMessage", rt).unwrap_or(JValue::Null)))
        });
        reg(
            loader,
            state,
            count,
            owner,
            "getCause",
            "()Ljava/lang/Throwable;",
            |state, _, args| {
                let handle = recv_handle(args)?;
                Ok(Some(object_prop_get(&lock(state), handle, "cause")))
            },
        );
    }

    for owner in [
        "java/lang/Throwable",
        "java/lang/Exception",
        "java/lang/RuntimeException",
        "java/lang/AssertionError",
        "java/lang/MatchException",
    ] {
        reg(
            loader,
            state,
            count,
            owner,
            "addSuppressed",
            "(Ljava/lang/Throwable;)V",
            |state, _, args| {
                let handle = recv_handle(args)?;
                let suppressed = args.get(1).copied().unwrap_or(JValue::Null);
                if suppressed.as_ref() == Some(handle) {
                    return Err("IllegalArgumentException: self-suppression not permitted".to_owned());
                }
                lock(state)
                    .exceptions.suppressed
                    .entry(handle.0)
                    .or_default()
                    .push(suppressed);
                Ok(None)
            },
        );
        reg(
            loader,
            state,
            count,
            owner,
            "getSuppressed",
            "()[Ljava/lang/Throwable;",
            |state, rt, args| {
                let handle = recv_handle(args)?;
                let items = lock(state)
                    .exceptions.suppressed
                    .get(&handle.0)
                    .cloned()
                    .unwrap_or_default();
                Ok(Some(alloc_object_array(rt, &items)))
            },
        );
    }
}
