//! Shims standing in for `CompletableFuture`.

use super::*;

pub(super) fn alloc_completed_future(
    rt: &mut McRuntime,
    state: &mut ShimState,
    result: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("completed".to_owned(), JValue::I32(1));
    props.insert("result".to_owned(), result);
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "thenAccept", "(Ljava/util/function/Consumer;)Ljava/util/concurrent/CompletableFuture;", |state, _rt, args| {
        let handle = recv_handle(args)?;
        let _ = state;
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "isDone", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(i32::from(object_prop_int(&lock(state), handle, "completed", 0) != 0))))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "isCompletedExceptionally", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "isCancelled", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "join", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(object_prop_get(&lock(state), handle, "result")))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "get", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(object_prop_get(&lock(state), handle, "result")))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "complete", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let result = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        let was_completed = props.get("completed").and_then(|value| value.as_i32()).unwrap_or(0) != 0;
        if !was_completed {
            props.insert("completed".to_owned(), JValue::I32(1));
            props.insert("result".to_owned(), result);
        }
        Ok(Some(JValue::I32(i32::from(!was_completed))))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "completedFuture", "(Ljava/lang/Object;)Ljava/util/concurrent/CompletableFuture;", |state, rt, args| {
        let result = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_completed_future(rt, &mut st, result)))
    });
}
