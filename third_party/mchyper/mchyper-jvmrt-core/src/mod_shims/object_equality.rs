//! Dispatch the left receiver only after the JDK's identity and null checks.
//! ArrayList data lives in ShimState, so the JDK cannot read elementData.
use super::*;

fn equal(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    left: JValue,
    right: JValue,
) -> Result<bool, ClassLoadError> {
    if left == right {
        return Ok(true);
    }
    if is_null_value(left) {
        return Ok(is_null_value(right));
    }
    let receiver = left
        .as_ref()
        .ok_or_else(|| "Objects.equals expected a reference".to_owned())?;
    loader.invoke_equals(receiver, right, rt)
}

fn list_equals(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    lhs: ObjHandle,
    rhs: JValue,
) -> Result<bool, ClassLoadError> {
    let Some(other) = rhs.as_ref().filter(|h| !h.is_null()) else {
        return Ok(false);
    };
    if lhs == other {
        return Ok(true);
    }
    if !loader.is_instance_of_name(other, "java/util/List", rt) {
        return Ok(false);
    }
    let size = |h: ObjHandle| lock(state).collections.lists.get(&h.0).map(Vec::len);
    let len = size(lhs).ok_or_else(|| "ArrayList.equals missing storage".to_owned())?;
    let modified = |loader: &mut ModClassLoader, rt: &mut McRuntime| {
        loader.implicit_exception("java/util/ConcurrentModificationException", rt)
    };
    let element =
        |h: ObjHandle, i: usize| lock(state).collections.lists.get(&h.0).and_then(|v| v.get(i)).copied();
    // ArrayList.equalsArrayList compares sizes before invoking element equals.
    // For other implementations the JDK consumes their iterator in order.
    let iter = if let Some(n) = size(other) {
        if n != len {
            return Ok(false);
        }
        None
    } else {
        let it = loader
            .invoke_virtual(other, "iterator", "()Ljava/util/Iterator;", &[], rt)?
            .and_then(|v| v.as_ref())
            .ok_or_else(|| "List.iterator returned no receiver".to_owned())?;
        Some(it)
    };
    let has_next = |loader: &mut ModClassLoader,
                    rt: &mut McRuntime,
                    iter: ObjHandle|
     -> Result<bool, ClassLoadError> {
        let result = loader.invoke_virtual(iter, "hasNext", "()Z", &[], rt)?;
        Ok(result
            .and_then(|v| v.as_i32())
            .ok_or_else(|| "missing hasNext result".to_owned())?
            != 0)
    };
    for i in 0..len {
        let left = element(lhs, i).ok_or_else(|| modified(loader, rt))?;
        let right = if let Some(iter) = iter {
            if !has_next(loader, rt, iter)? {
                return Ok(false);
            }
            loader
                .invoke_virtual(iter, "next", "()Ljava/lang/Object;", &[], rt)?
                .ok_or_else(|| "missing Iterator.next result".to_owned())?
        } else {
            element(other, i).ok_or_else(|| modified(loader, rt))?
        };
        // Release the mutex before calling into user code. A set on a later
        // slot is observable, and a thrown comparison must never be retried.
        let same = equal(loader, rt, left, right)?;
        if size(lhs) != Some(len) || (iter.is_none() && size(other) != Some(len)) {
            return Err(modified(loader, rt));
        }
        if !same {
            return Ok(false);
        }
    }
    if let Some(iter) = iter {
        return Ok(!has_next(loader, rt, iter)?);
    }
    Ok(true)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        "java/util/Objects",
        "equals",
        "(Ljava/lang/Object;Ljava/lang/Object;)Z",
        |loader, _, rt, args| {
            let [left, right] = args else {
                return Err("Objects.equals expects two arguments".to_owned().into());
            };
            Ok(Some(JValue::I32(i32::from(equal(
                loader, rt, *left, *right,
            )?))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "java/util/ArrayList",
        "equals",
        "(Ljava/lang/Object;)Z",
        |loader, state, rt, args| {
            let other = *args
                .get(1)
                .ok_or_else(|| "ArrayList.equals missing argument".to_owned())?;
            Ok(Some(JValue::I32(i32::from(list_equals(
                loader,
                state,
                rt,
                recv_handle(args)?,
                other,
            )?))))
        },
    );
}
