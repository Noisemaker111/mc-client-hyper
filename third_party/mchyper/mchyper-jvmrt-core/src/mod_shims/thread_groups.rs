//! Attach the interpreter's execution thread using the JDK 21 bootstrap constructors.
//! The JDK owns the group hierarchy, access checks, priority inheritance and all getters.
use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    /// Singleton `Thread.currentThread()` handle so re-entrant locks
    /// (`AbstractQueuedSynchronizer` / `ReentrantLock`) recognize the
    /// owning thread via reference identity (`current == exclusiveOwnerThread`).
    pub(super) main_thread: Option<ObjHandle>,
    pub(super) next_thread_id: Option<i64>,
}

const THREAD: &str = "java/lang/Thread";
const GROUP: &str = "java/lang/ThreadGroup";

const CURRENT: &str = "()Ljava/lang/Thread;";
const GROUP_NAME: &str = "(Ljava/lang/ThreadGroup;Ljava/lang/String;)V";

// An opaque VM offset, never a native pointer or instance field slot.
// The original ThreadIdentifiers.next bytecode uses a null base and this offset.
// The attached thread already owns ID 1. Each runtime owns its own counter.
const THREAD_ID_OFFSET: i64 = i64::MIN;
pub(super) fn atomic_add(
    state: &Arc<Mutex<ShimState>>,
    offset: i64,
    delta: i64,
) -> Result<Option<JValue>, ClassLoadError> {
    if offset != THREAD_ID_OFFSET {
        return Err(ClassLoadError::NativeBridgeError(
            "unbound absolute atomic long".to_owned(),
        ));
    }
    let mut st = lock(state);
    let current = st.thread_groups.next_thread_id.get_or_insert(2);
    let old = *current;
    *current = old.wrapping_add(delta);
    Ok(Some(JValue::I64(old)))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // Only the attached platform thread executes here. Thread$Constants uses its
    // carrier to find the root group even when no virtual thread has been created.
    for method in ["currentCarrierThread", "currentThread"] {
        reg_ctx(loader, state, count, THREAD, method, CURRENT, current);
    }

    reg(
        loader,
        state,
        count,
        THREAD,
        "getNextThreadIdOffset",
        "()J",
        |_, _, _| Ok(Some(JValue::I64(THREAD_ID_OFFSET))),
    );
    reg_ctx(
        loader,
        state,
        count,
        THREAD,
        "setPriority0",
        "(I)V",
        set_priority0,
    );
}

fn current(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    _: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    if let Some(thread) = lock(state).thread_groups.main_thread {
        return Ok(Some(JValue::Ref(thread)));
    }

    let root = loader.new_instance(GROUP, rt)?;
    loader.invoke_constructor(root, GROUP, "()V", &[], rt)?;
    let main = loader.new_instance(GROUP, rt)?;
    let name = JValue::Ref(rt.heap.alloc_string("main"));
    loader.invoke_constructor(main, GROUP, GROUP_NAME, &[JValue::Ref(root), name], rt)?;

    let thread = loader.new_instance(THREAD, rt)?;
    // Thread.<init> recognizes attachment by currentThread() == this.
    // Publish before re-entry and release the state lock across Java calls.
    lock(state).thread_groups.main_thread = Some(thread);
    if let Err(error) = attach(loader, rt, thread, main) {
        lock(state).thread_groups.main_thread = None;
        return Err(error);
    }
    Ok(Some(JValue::Ref(thread)))
}

fn attach(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    thread: ObjHandle,
    main: ObjHandle,
) -> Result<(), ClassLoadError> {
    let name = JValue::Ref(rt.heap.alloc_string("main"));
    loader.invoke_constructor(thread, THREAD, GROUP_NAME, &[JValue::Ref(main), name], rt)?;

    // The VM publishes the running status after construction. Other instances
    // retain the JDK's NEW status until a real start operation is available.
    let slot = loader
        .field_slot(THREAD, "holder", "Ljava/lang/Thread$FieldHolder;")
        .ok_or_else(|| ClassLoadError::FieldNotFound("java/lang/Thread.holder".into()))?;
    let holder = rt
        .heap
        .get_field(thread, slot)
        .map_err(|e| ClassLoadError::NativeBridgeError(format!("reading Thread.holder: {e:?}")))?
        .as_ref()
        .ok_or_else(|| {
            ClassLoadError::NativeBridgeError("Thread constructor did not attach a holder".into())
        })?;
    let status = loader
        .field_slot("java/lang/Thread$FieldHolder", "threadStatus", "I")
        .ok_or_else(|| {
            ClassLoadError::FieldNotFound("java/lang/Thread$FieldHolder.threadStatus".into())
        })?;
    // jvmti.h: JVMTI_THREAD_STATE_ALIVE | JVMTI_THREAD_STATE_RUNNABLE
    rt.heap
        .set_field(holder, status, JValue::I32(1 | 4))
        .map_err(|e| ClassLoadError::NativeBridgeError(format!("setting threadStatus: {e:?}")))
}

// Java writes the clamped priority to FieldHolder first. Validate that
// publication. The single interpreter carrier has no separate scheduler.
fn set_priority0(
    loader: &mut ModClassLoader,
    _: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let recv = recv_handle(args)?;
    let priority = i32_arg(args, 1)?;
    let holder = loader
        .get_instance_field_by_name(recv, "holder", rt)
        .and_then(|v| v.as_ref());
    let saved = holder.and_then(|h| loader.get_instance_field_by_name(h, "priority", rt));
    if !(1..=10).contains(&priority) || saved != Some(JValue::I32(priority)) {
        return Err(ClassLoadError::NativeBridgeError(
            "thread priority was not published".into(),
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
