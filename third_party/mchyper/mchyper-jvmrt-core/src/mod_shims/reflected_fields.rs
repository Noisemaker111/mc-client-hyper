//! Declared field mirrors use class-file order, never inherited layout slots.
//! Each lookup makes a fresh Field so accessibility changes stay local to it.
use super::*;
use crate::classloader::{FieldMeta, SHIM_CLASS_FIELD};

mod access;
mod annotations;
#[cfg(test)]
mod comparison;

const CLASS: &str = "java/lang/Class";
const FIELD: &str = "java/lang/reflect/Field";
const LOOKUP: &str = "(Ljava/lang/String;)Ljava/lang/reflect/Field;";
const ALL: &str = "()[Ljava/lang/reflect/Field;";
const MISSING: &str = "java/lang/NoSuchFieldException";

pub(crate) fn field_type(desc: &str) -> Result<(&str, Option<&str>), ClassLoadError> {
    let component = desc.trim_start_matches('[');
    let name = match component {
        "Z" => "boolean",
        "B" => "byte",
        "C" => "char",
        "S" => "short",
        "I" => "int",
        "J" => "long",
        "F" => "float",
        "D" => "double",
        _ => component
            .strip_prefix('L')
            .and_then(|s| s.strip_suffix(';'))
            .filter(|s| !s.is_empty() && !s.contains([';', '[', '.']))
            .ok_or_else(|| ClassLoadError::InvalidBytecode(format!("invalid field type {desc}")))?,
    };
    let ty = if component == desc { name } else { desc };
    Ok((ty, component.starts_with('L').then_some(name)))
}

pub(super) fn exception(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    class: &str,
    message: &str,
) -> ClassLoadError {
    let error = loader.implicit_exception(class, rt);
    let ClassLoadError::JavaException { object, .. } = error else {
        return error;
    };
    let text = rt.heap.alloc_string(message.to_owned());
    mirror_field(rt, object, 0, JValue::Ref(text));
    lock(state)
        .exceptions.exceptions
        .insert(object.0, (class.to_owned(), message.to_owned()));
    loader.thrown(object, rt)
}

pub(super) fn declared(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    owner: ObjHandle,
    public_only: bool,
) -> Result<Vec<(FieldMeta, JValue)>, ClassLoadError> {
    let name = loader
        .class_name_of_object(owner)
        .ok_or_else(|| "field lookup requires a class mirror".to_owned())?
        .to_owned();
    if name.starts_with('[')
        || matches!(
            name.as_str(),
            "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void"
        )
    {
        return Ok(Vec::new());
    }
    let fields: Vec<_> = loader
        .declared_class(&name)
        .ok_or(ClassLoadError::ClassNotFound(name))?
        .fields
        .iter()
        .filter(|f| !public_only || f.access_flags & 1 != 0)
        .cloned()
        .collect();
    // Class.getDeclaredField searches the complete declared table. A missing
    // type on another field fails even a lookup of an existing primitive.
    fields
        .into_iter()
        .map(|field| {
            let (ty, reference) = field_type(&field.descriptor)?;
            if let Some(component) = reference
                && !matches!(component, "java/lang/Object" | "java/lang/String" | CLASS)
                && loader.declared_class(component).is_none()
            {
                return Err(exception(
                    loader,
                    state,
                    rt,
                    "java/lang/NoClassDefFoundError",
                    ty,
                ));
            }
            let ty = loader.class_object_for_name(ty, rt);
            Ok((field, ty))
        })
        .collect()
}

// Keep the immutable identity on the heap. The first three slots together
// identify a field, even if a class file reuses a name with another descriptor.
const OWNER: usize = 0;
const NAME: usize = 1;
const TYPE: usize = 2;
const MODIFIERS: usize = 3;

pub(super) fn mirror(
    _state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    owner: ObjHandle,
    (field, ty): (FieldMeta, JValue),
) -> Result<JValue, ClassLoadError> {
    let name = rt.heap.intern_string(field.name, None);
    let values = [
        JValue::Ref(owner),
        JValue::Ref(name),
        ty,
        JValue::I32(i32::from(field.access_flags)),
    ];
    let handle = rt.heap.alloc_instance(SHIM_CLASS_FIELD, values.len());
    for (i, value) in values.into_iter().enumerate() {
        rt.heap
            .set_field(handle, i, value)
            .map_err(|e| format!("Field mirror: {e:?}"))?;
    }
    Ok(JValue::Ref(handle))
}

fn slots(rt: &McRuntime, handle: ObjHandle) -> Result<&[JValue], String> {
    match rt.heap.object(handle) {
        Ok(crate::heap::HeapObject::Instance { class_id, fields })
            if *class_id == SHIM_CLASS_FIELD && fields.len() == 4 =>
        {
            Ok(fields)
        }
        _ => Err("invalid Field mirror".to_owned()),
    }
}

pub(super) fn identity(
    loader: &ModClassLoader,
    rt: &McRuntime,
    field: ObjHandle,
) -> Result<(String, String), String> {
    let values = slots(rt, field)?;
    let owner = values[OWNER]
        .as_ref()
        .and_then(|h| loader.class_name_of_object(h))
        .ok_or_else(|| "missing field owner".to_owned())?;
    Ok((owner.to_owned(), str_arg(rt, values, NAME)?))
}

fn metadata(
    loader: &mut ModClassLoader,
    rt: &McRuntime,
    mirror: ObjHandle,
    owner: &str,
    name: &str,
) -> Result<FieldMeta, ClassLoadError> {
    let ty = slots(rt, mirror)?[TYPE]
        .as_ref()
        .and_then(|h| loader.class_name_of_object(h))
        .ok_or_else(|| "missing reflected field type".to_owned())?
        .to_owned();
    let class = loader
        .declared_class(owner)
        .ok_or_else(|| ClassLoadError::ClassNotFound(owner.to_owned()))?;
    let mut fields = class.fields.iter().filter(|f| f.name == name);
    let field = fields
        .find(|f| field_type(&f.descriptor).is_ok_and(|(t, _)| t == ty))
        .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{owner}.{name}:{ty}")))?;
    if field.is_static
        && class.fields.iter().any(|other| {
            other.is_static && other.name == name && other.descriptor != field.descriptor
        })
    {
        return Err(format!("ambiguous static storage for {owner}.{name}").into());
    }
    Ok(field.clone())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    access::register(loader, state, count);
    annotations::register(loader, state, count);
    for (method, desc) in [
        ("getDeclaredFields", ALL),
        ("getDeclaredFields0", "(Z)[Ljava/lang/reflect/Field;"),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            CLASS,
            method,
            desc,
            |loader, state, rt, args| {
                let owner = recv_handle(args)?;
                let public_only = bool_arg(args, 1);
                let values = declared(loader, state, rt, owner, public_only)?
                    .into_iter()
                    .map(|f| mirror(state, rt, owner, f))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Some(alloc_object_array(rt, &values)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        CLASS,
        "getDeclaredField",
        LOOKUP,
        |loader, state, rt, args| {
            let owner = recv_handle(args)?;
            if args.get(1).copied().is_some_and(is_null_value) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let name = str_arg(rt, args, 1)?;
            let Some(field) = declared(loader, state, rt, owner, false)?
                .into_iter()
                .find(|(f, _)| f.name == name)
            else {
                return Err(exception(loader, state, rt, MISSING, &name));
            };
            Ok(Some(mirror(state, rt, owner, field)?))
        },
    );
    for (method, desc, slot) in [
        ("getDeclaringClass", "()Ljava/lang/Class;", OWNER),
        ("getName", "()Ljava/lang/String;", NAME),
        ("getType", "()Ljava/lang/Class;", TYPE),
        ("getModifiers", "()I", MODIFIERS),
    ] {
        reg(
            loader,
            state,
            count,
            FIELD,
            method,
            desc,
            move |_, rt, args| Ok(Some(slots(rt, recv_handle(args)?)?[slot])),
        );
    }
    reg(
        loader,
        state,
        count,
        FIELD,
        "equals",
        "(Ljava/lang/Object;)Z",
        |_, rt, args| {
            let lhs = slots(rt, recv_handle(args)?)?;
            let rhs = args
                .get(1)
                .and_then(|v| v.as_ref())
                .and_then(|h| slots(rt, h).ok());
            Ok(Some(JValue::I32(i32::from(
                rhs.is_some_and(|r| lhs[..MODIFIERS] == r[..MODIFIERS]),
            ))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FIELD,
        "hashCode",
        "()I",
        |loader, _, rt, args| {
            let (owner, name) = identity(loader, rt, recv_handle(args)?)?;
            Ok(Some(JValue::I32(
                java_hash(&owner.replace('/', ".")) ^ java_hash(&name),
            )))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // Field-only Java 21 classes. No javac or external class path in unit tests.
    fn class_bytes(name: &str, parent: &str, fields: &[(&str, &str, u16)]) -> Vec<u8> {
        let mut out = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65];
        let n = u16::try_from(fields.len()).unwrap();
        out.extend((5 + 2 * n).to_be_bytes());
        for s in [name, parent]
            .into_iter()
            .chain(fields.iter().flat_map(|&(name, desc, _)| [name, desc]))
        {
            out.push(1);
            out.extend(u16::try_from(s.len()).unwrap().to_be_bytes());
            out.extend(s.as_bytes());
        }
        out.extend([7, 0, 1, 7, 0, 2]); // Class(name), Class(parent)
        for word in [0x21, 3 + 2 * n, 4 + 2 * n, 0, n] {
            out.extend(word.to_be_bytes());
        }
        for (index, &(_, _, flags)) in (3_u16..).step_by(2).zip(fields) {
            for word in [flags, index, index + 1, 0] {
                out.extend(word.to_be_bytes());
            }
        }
        out.extend([0; 4]); // no methods or class attributes
        out
    }

    fn fixture() -> (ModClassLoader, McRuntime, ObjHandle) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        loader
            .define_class_bytes(&class_bytes(
                "probe/Parent",
                "java/lang/Object",
                &[("inherited", "I", 1)],
            ))
            .unwrap();
        loader
            .define_class_bytes(&class_bytes(
                "probe/Mixed",
                "probe/Parent",
                &[
                    ("count", "I", 66),
                    ("names", "[Ljava/lang/String;", 25),
                    ("owner", "Ljava/lang/Object;", 128),
                ],
            ))
            .unwrap();
        let class = loader
            .class_object_for_name("probe/Mixed", &mut rt)
            .as_ref()
            .unwrap();
        (loader, rt, class)
    }

    #[test]
    fn declared_fields_survive_array_mutation_and_match_named_copies() {
        let (mut loader, mut rt, class) = fixture();
        let first = loader
            .invoke_virtual(class, "getDeclaredFields", ALL, &[], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let old = array_elem_of(&rt, first, 0).unwrap();
        rt.heap.set_field(first, 0, JValue::Null).unwrap();
        assert_eq!(array_elem_of(&rt, first, 0), Some(JValue::Null));
        let fresh = loader
            .invoke_virtual(class, "getDeclaredFields", ALL, &[], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let fields = array_values(&rt, fresh);
        assert_eq!(fields.len(), 3);
        assert_ne!(fields[0], old);
        for (value, (name, ty, flags)) in fields.into_iter().zip([
            ("count", "int", 66),
            ("names", "[Ljava/lang/String;", 25),
            ("owner", "java/lang/Object", 128),
        ]) {
            let field = value.as_ref().unwrap();
            let key = JValue::Ref(rt.heap.alloc_string(name.to_owned()));
            let copy = loader
                .invoke_virtual(class, "getDeclaredField", LOOKUP, &[key], &mut rt)
                .unwrap()
                .unwrap();
            assert_ne!(value, copy);
            assert_eq!(
                loader.invoke_virtual(field, "equals", "(Ljava/lang/Object;)Z", &[copy], &mut rt),
                Ok(Some(JValue::I32(1)))
            );
            let expected_type = loader.class_object_for_name(ty, &mut rt);
            for h in [field, copy.as_ref().unwrap()] {
                let actual = loader
                    .invoke_virtual(h, "getName", "()Ljava/lang/String;", &[], &mut rt)
                    .unwrap()
                    .unwrap();
                assert_eq!(heap_string(&rt, actual).as_deref(), Some(name));
                for (method, desc, expected) in [
                    (
                        "getDeclaringClass",
                        "()Ljava/lang/Class;",
                        JValue::Ref(class),
                    ),
                    ("getType", "()Ljava/lang/Class;", expected_type),
                    ("getModifiers", "()I", JValue::I32(flags)),
                    (
                        "hashCode",
                        "()I",
                        JValue::I32(java_hash("probe.Mixed") ^ java_hash(name)),
                    ),
                ] {
                    assert_eq!(
                        loader.invoke_virtual(h, method, desc, &[], &mut rt),
                        Ok(Some(expected))
                    );
                }
            }
        }
    }

    #[test]
    fn missing_component_prevents_partial_results_until_loaded() {
        let (mut loader, mut rt, _) = fixture();
        loader
            .define_class_bytes(&class_bytes(
                "probe/Unlinked",
                "java/lang/Object",
                &[("present", "I", 1), ("absent", "[Lprobe/Absent;", 1)],
            ))
            .unwrap();
        let class = loader
            .class_object_for_name("probe/Unlinked", &mut rt)
            .as_ref()
            .unwrap();
        let key = JValue::Ref(rt.heap.alloc_string("present".to_owned()));
        for (method, desc, args) in [
            ("getDeclaredFields", ALL, &[][..]),
            ("getDeclaredField", LOOKUP, &[key][..]),
        ] {
            assert!(matches!(
                loader.invoke_virtual(class, method, desc, args, &mut rt),
                Err(ClassLoadError::JavaException { description, .. })
                    if description == "java/lang/NoClassDefFoundError: [Lprobe/Absent;"
            ));
        }
        loader
            .define_class_bytes(&class_bytes("probe/Absent", "java/lang/Object", &[]))
            .unwrap();
        let field = loader
            .invoke_virtual(class, "getDeclaredField", LOOKUP, &[key], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let ty = loader.class_object_for_name("int", &mut rt);
        assert_eq!(
            loader.invoke_virtual(field, "getType", "()Ljava/lang/Class;", &[], &mut rt),
            Ok(Some(ty))
        );
    }

    #[test]
    fn inherited_and_null_lookups_throw_before_public_only_enumeration() {
        let (mut loader, mut rt, class) = fixture();
        let inherited = JValue::Ref(rt.heap.alloc_string("inherited".to_owned()));
        assert!(matches!(
            loader.invoke_virtual(class, "getDeclaredField", LOOKUP, &[inherited], &mut rt),
            Err(ClassLoadError::JavaException { class, description, .. })
                if class == MISSING && description == "java/lang/NoSuchFieldException: inherited"
        ));
        assert!(matches!(
            loader.invoke_virtual(class, "getDeclaredField", LOOKUP, &[JValue::Null], &mut rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException"
        ));
        let public = loader
            .invoke_virtual(
                class,
                "getDeclaredFields0",
                "(Z)[Ljava/lang/reflect/Field;",
                &[JValue::I32(1)],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let fields = array_values(&rt, public);
        assert_eq!(fields.len(), 1);
        assert_eq!(
            identity(&loader, &rt, fields[0].as_ref().unwrap()).unwrap(),
            ("probe/Mixed".to_owned(), "names".to_owned())
        );
    }
}
