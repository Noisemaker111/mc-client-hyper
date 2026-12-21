//! Field access uses the declaring class's storage, even for a hidden field.
use super::*;
use crate::mod_shims::boxed_numbers::boxed_inner;

const BAD_ARGUMENT: &str = "java/lang/IllegalArgumentException";
const DENIED: &str = "java/lang/IllegalAccessException";
const OBJECT: &str = "Ljava/lang/Object;";

#[derive(Clone, Copy)]
enum Operation {
    CanAccess,
    Read(&'static str),
    Write(&'static str),
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (suffix, ty) in [
        ("", OBJECT),
        ("Boolean", "Z"),
        ("Byte", "B"),
        ("Char", "C"),
        ("Double", "D"),
        ("Float", "F"),
        ("Int", "I"),
        ("Long", "J"),
        ("Short", "S"),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            FIELD,
            &format!("get{suffix}"),
            &format!("({OBJECT}){ty}"),
            move |l, s, rt, args| access(l, s, rt, args, Operation::Read(ty)),
        );
        reg_ctx(
            loader,
            state,
            count,
            FIELD,
            &format!("set{suffix}"),
            &format!("({OBJECT}{ty})V"),
            move |l, s, rt, args| access(l, s, rt, args, Operation::Write(ty)),
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        FIELD,
        "canAccess",
        "(Ljava/lang/Object;)Z",
        |l, s, rt, args| access(l, s, rt, args, Operation::CanAccess),
    );
}

// The descriptor matters even for values that share an operand stack type.
// In particular char is unsigned, and neither char nor boolean is a short.
fn widens(from: &str, to: &str) -> bool {
    match from {
        "Z" => to == "Z",
        "B" => matches!(to, "B" | "S" | "I" | "J" | "F" | "D"),
        "C" | "S" => from == to || matches!(to, "I" | "J" | "F" | "D"),
        "I" => matches!(to, "I" | "J" | "F" | "D"),
        "J" => matches!(to, "J" | "F" | "D"),
        "F" => matches!(to, "F" | "D"),
        "D" => to == "D",
        _ => false,
    }
}

fn widen(from: &str, to: &str, value: JValue) -> Option<JValue> {
    if !widens(from, to) {
        return None;
    }
    let v = match (from, value) {
        ("Z", JValue::I32(v)) => return Some(JValue::I32(v & 1)),
        ("B", JValue::I32(v)) => i64::from(v as i8),
        ("S", JValue::I32(v)) => i64::from(v as i16),
        ("C", JValue::I32(v)) => i64::from(v as u16),
        ("I", JValue::I32(v)) => i64::from(v),
        ("J", JValue::I64(v)) => v,
        ("F", JValue::F64(v)) => return Some(JValue::F64(f64::from(v as f32))),
        ("D", JValue::F64(_)) => return Some(value),
        _ => return None,
    };
    Some(match to {
        "J" => JValue::I64(v),
        "F" => JValue::F64(f64::from(v as f32)),
        "D" => JValue::F64(v as f64),
        _ => JValue::I32(v as i32),
    })
}

fn object_assignment(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &McRuntime,
    desc: &str,
    value: JValue,
) -> Result<Option<JValue>, ClassLoadError> {
    if desc.starts_with(['L', '[']) {
        if is_null_value(value) {
            return Ok(Some(JValue::Null));
        }
        let Some(h) = value.as_ref() else {
            return Ok(None);
        };
        let (target, _) = field_type(desc)?;
        if loader.is_instance_of_name(h, target, rt) {
            return Ok(Some(value));
        }
        // anewarray currently preserves only the fact that this is an object
        // array. Do not infer a narrower component type from its elements.
        if matches!(rt.heap.object(h), Ok(crate::heap::HeapObject::Instance {class_id, ..})
            if matches!(*class_id, ClassId(8) | crate::classloader::SHIM_CLASS_OBJECT_ARRAY))
        {
            if target.starts_with('[') && target != "[Ljava/lang/Object;" {
                return Err(format!("missing runtime array component for Field.set {desc}").into());
            }
            return Ok(matches!(
                target,
                "[Ljava/lang/Object;" | "java/lang/Cloneable" | "java/io/Serializable"
            )
            .then_some(value));
        }
        let Some(actual) = loader.class_name_of_handle(h, rt) else {
            return Err(format!("unknown runtime class for Field.set {desc}").into());
        };
        return Ok(loader.is_assignable_from(target, &actual).then_some(value));
    }
    let Some(h) = value.as_ref().filter(|h| !h.is_null()) else {
        return Ok(None);
    };
    let from = match loader.class_name_of_handle(h, rt).as_deref() {
        Some("java/lang/Boolean") => "Z",
        Some("java/lang/Byte") => "B",
        Some("java/lang/Character") => "C",
        Some("java/lang/Short") => "S",
        Some("java/lang/Integer") => "I",
        Some("java/lang/Long") => "J",
        Some("java/lang/Float") => "F",
        Some("java/lang/Double") => "D",
        _ => return Ok(None),
    };
    Ok(widen(from, desc, boxed_inner(rt, &lock(state), value)?))
}

fn permitted(
    loader: &ModClassLoader,
    owner: &str,
    public_class: bool,
    field: &FieldMeta,
    receiver: Option<ObjHandle>,
    rt: &McRuntime,
) -> bool {
    let caller = loader.caller_class();
    if caller == Some(owner) {
        return true;
    }
    fn package(name: &str) -> &str {
        name.rsplit_once('/').map_or("", |p| p.0)
    }
    let same_package = caller.is_some_and(|c| {
        package(c) == package(owner) && loader.jdk_module(c) == loader.jdk_module(owner)
    });
    if !public_class && !same_package {
        return false;
    }
    match field.access_flags & 7 {
        1 => true,
        2 => false,
        4 if !same_package => caller.is_some_and(|c| {
            class_name_is_assignable(loader, c, owner)
                && (field.is_static
                    || receiver.is_some_and(|h| loader.is_instance_of_name(h, c, rt)))
        }),
        _ => same_package,
    }
}

fn access(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    args: &[JValue],
    op: Operation,
) -> Result<Option<JValue>, ClassLoadError> {
    let mirror = recv_handle(args)?;
    let (owner, name) = identity(loader, rt, mirror)?;
    let field = metadata(loader, rt, mirror, &owner, &name)?;
    let class = loader
        .loaded_class(&owner)
        .ok_or_else(|| ClassLoadError::ClassNotFound(owner.clone()))?;
    let record = class.super_name.as_deref() == Some("java/lang/Record");
    let target = *args
        .get(1)
        .ok_or_else(|| "missing Field target".to_owned())?;
    let receiver = target.as_ref().filter(|h| !h.is_null());
    let override_access = object_prop_int(&lock(state), mirror, "accessible", 0) != 0;
    let allowed = override_access
        || permitted(
            loader,
            &owner,
            class.access_flags & 1 != 0,
            &field,
            receiver,
            rt,
        );
    let valid_receiver = receiver.is_some_and(|h| loader.is_instance_of_name(h, &owner, rt));
    if matches!(op, Operation::CanAccess) {
        if (field.is_static && !is_null_value(target)) || (!field.is_static && !valid_receiver) {
            return Err(loader.implicit_exception(BAD_ARGUMENT, rt));
        }
        return Ok(Some(JValue::I32(i32::from(allowed))));
    }
    if !field.is_static && is_null_value(target) && !override_access {
        return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
    }
    if !allowed {
        return Err(loader.implicit_exception(DENIED, rt));
    }
    if field.is_static {
        loader.ensure_initialized(&owner, rt)?;
        if matches!(op, Operation::Write(_)) && loader.get_static(&owner, &name).is_none() {
            return Err(ClassLoadError::FieldNotFound(format!("{owner}.{name}")));
        }
    }
    let desc = field.descriptor.as_str();
    // Incompatible typed accessors throw before checking finality.
    match op {
        Operation::Write(ty) if ty != OBJECT && !widens(ty, desc) => {
            return Err(loader.implicit_exception(BAD_ARGUMENT, rt));
        }
        Operation::Read(ty) if ty != OBJECT && !widens(desc, ty) => {
            return Err(loader.implicit_exception(BAD_ARGUMENT, rt));
        }
        _ => {}
    }
    let location = if field.is_static {
        None
    } else {
        let h = receiver
            .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
        if !valid_receiver {
            return Err(loader.implicit_exception(BAD_ARGUMENT, rt));
        }
        let slot = loader
            .field_slot(&owner, &name, desc)
            .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{owner}.{name}:{desc}")))?;
        Some((h, slot))
    };
    match op {
        Operation::Read(ty) => {
            let v = if let Some((h, slot)) = location {
                rt.heap
                    .get_field(h, slot)
                    .map_err(|e| format!("Field.get {owner}.{name}: {e:?}"))?
            } else {
                loader
                    .get_static(&owner, &name)
                    .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{owner}.{name}")))?
            };
            if ty == OBJECT {
                return loader.box_primitive(desc, v, rt).map(Some);
            }
            widen(desc, ty, v)
                .map(Some)
                .ok_or_else(|| format!("invalid storage for {owner}.{name}:{desc}").into())
        }
        Operation::Write(ty) => {
            if field.access_flags & 0x10 != 0 && (!override_access || field.is_static || record) {
                return Err(loader.implicit_exception(DENIED, rt));
            }
            let value = *args
                .get(2)
                .ok_or_else(|| "missing Field value".to_owned())?;
            let converted = if ty == OBJECT {
                object_assignment(loader, state, rt, desc, value)?
            } else {
                widen(ty, desc, value)
            }
            .ok_or_else(|| loader.implicit_exception(BAD_ARGUMENT, rt))?;
            if let Some((h, slot)) = location {
                rt.heap
                    .set_field(h, slot, converted)
                    .map_err(|e| format!("Field.set {owner}.{name}: {e:?}"))?;
            } else {
                loader.set_static(&owner, &name, converted);
            }
            Ok(None)
        }
        Operation::CanAccess => unreachable!(),
    }
}
