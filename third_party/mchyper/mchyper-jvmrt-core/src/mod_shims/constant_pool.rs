//! JDK 21 Class.getConstantPool and the scalar reads used by AnnotationParser.
//! Keep the declaring mirror in constantPoolOop. Never initialize the owner,
//! copy its pool, or resolve indices against the currently executing frame.
use super::*;
use crate::classloader::{CpEntry, SHIM_CLASS_CONSTANT_POOL};

const POOL: &str = "jdk/internal/reflect/ConstantPool";
const GET_POOL: &str = "()Ljdk/internal/reflect/ConstantPool;";

fn owner(loader: &ModClassLoader, mirror: ObjHandle) -> Result<String, ClassLoadError> {
    loader
        .class_name_of_object(mirror)
        .map(str::to_owned)
        .ok_or_else(|| "constant pool requires a Class mirror".to_owned().into())
}

fn open(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let mirror = recv_handle(args)?;
    let name = owner(loader, mirror)?;
    if class_initialization::array_descriptor(&name)
        || matches!(
            name.as_str(),
            "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void"
        )
    {
        return Ok(Some(JValue::Null));
    }
    // A single descriptor letter may itself be the name of a real class.
    if loader.declared_class(&name).is_none() {
        if matches!(
            name.as_str(),
            "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D" | "V"
        ) {
            return Ok(Some(JValue::Null));
        }
        return Err(ClassLoadError::ClassNotFound(name));
    }
    let handle = rt.heap.alloc_instance(SHIM_CLASS_CONSTANT_POOL, 1);
    rt.heap
        .set_field(handle, 0, JValue::Ref(mirror))
        .map_err(|e| format!("constantPoolOop: {e:?}"))?;
    Ok(Some(JValue::Ref(handle)))
}

fn read(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    method: &str,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let handle = recv_handle(args)?;
    if rt.heap.class_id_of(handle) != Some(SHIM_CLASS_CONSTANT_POOL) {
        return Err("invalid ConstantPool receiver".to_owned().into());
    }
    let mirror = rt
        .heap
        .get_field(handle, 0)
        .ok()
        .and_then(|v| v.as_ref())
        .ok_or_else(|| "missing constantPoolOop".to_owned())?;
    let name = owner(loader, mirror)?;
    let cp = &loader
        .declared_class(&name)
        .ok_or(ClassLoadError::ClassNotFound(name))?
        .const_pool;
    if method == "getSize" {
        return Ok(Some(JValue::I32(cp.len() as i32)));
    }
    let [_, JValue::I32(index)] = args else {
        return Err("constant pool read requires an int index".to_owned().into());
    };
    // Do not truncate to u16. Zero and wide-entry tails are in bounds,
    // but have no readable type, which HotSpot reports separately.
    let entry = usize::try_from(*index).ok().and_then(|i| cp.get(i));
    let value = match (method, entry) {
        ("getUTF8At", Some(CpEntry::Utf8(s))) => JValue::Ref(rt.heap.alloc_string(s.clone())),
        ("getIntAt", Some(CpEntry::Integer(v))) => JValue::I32(*v),
        ("getLongAt", Some(CpEntry::Long(v))) => JValue::I64(*v),
        ("getFloatAt", Some(CpEntry::Float(v))) => JValue::F64(f64::from(*v)),
        ("getDoubleAt", Some(CpEntry::Double(v))) => JValue::F64(*v),
        _ => {
            let message = if entry.is_none() {
                "Constant pool index out of bounds"
            } else {
                "Wrong type at constant pool index"
            };
            return Err(reflected_fields::exception(
                loader,
                state,
                rt,
                "java/lang/IllegalArgumentException",
                message,
            ));
        }
    };
    Ok(Some(value))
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
        "java/lang/Class",
        "getConstantPool",
        GET_POOL,
        |loader, _, rt, args| open(loader, rt, args),
    );
    for method in ["getRawAnnotations", "getRawTypeAnnotations"] {
        reg_ctx(
            loader,
            state,
            count,
            "java/lang/Class",
            method,
            "()[B",
            move |loader, _, rt, args| {
                let name = owner(loader, recv_handle(args)?)?;
                if class_initialization::array_descriptor(&name)
                    || class_initialization::primitive(loader, &name)
                {
                    return Ok(Some(JValue::Null));
                }
                let class = loader
                    .declared_class(&name)
                    .ok_or(ClassLoadError::ClassNotFound(name))?;
                let bytes = if method == "getRawAnnotations" {
                    &class.visible_annotations
                } else {
                    &class.visible_type_annotations
                };
                if bytes.is_empty() {
                    return Ok(Some(JValue::Null));
                }
                let array = rt
                    .heap
                    .alloc_instance(crate::classloader::CLASS_ARRAY_BYTE, bytes.len());
                for (i, &byte) in bytes.iter().enumerate() {
                    rt.heap
                        .set_field(array, i, JValue::I32(i32::from(byte as i8)))
                        .map_err(|e| format!("raw annotations: {e:?}"))?;
                }
                Ok(Some(JValue::Ref(array)))
            },
        );
    }
    for (method, descriptor) in [
        ("getDoubleAt", "(I)D"),
        ("getFloatAt", "(I)F"),
        ("getIntAt", "(I)I"),
        ("getLongAt", "(I)J"),
        ("getSize", "()I"),
        ("getUTF8At", "(I)Ljava/lang/String;"),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            POOL,
            method,
            descriptor,
            move |loader, state, rt, args| read(loader, state, rt, method, args),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(loader: &mut ModClassLoader, rt: &mut McRuntime, name: &str) -> JValue {
        let mirror = loader.class_object_for_name(name, rt).as_ref().unwrap();
        loader
            .invoke_virtual(mirror, "getConstantPool", GET_POOL, &[], rt)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn typed_reads_preserve_wide_slots_and_reject_invalid_indices() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        // Class I extends Object, followed by int, float, long and double.
        let mut bytes = b"\xca\xfe\xba\xbe\0\0\0\x41\0\x0b\x01\0\x01I\x07\0\x01\x01\0\x10java/lang/Object\x07\0\x03".to_vec();
        bytes.push(3);
        bytes.extend((-37i32).to_be_bytes());
        bytes.push(4);
        bytes.extend(3.25f32.to_be_bytes());
        bytes.push(5);
        bytes.extend(9000000001i64.to_be_bytes());
        bytes.push(6);
        bytes.extend((-1.125f64).to_be_bytes());
        bytes.extend([0, 33, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
        loader.define_class_bytes(&bytes).unwrap();
        let handle = pool(&mut loader, &mut rt, "I").as_ref().unwrap();
        for (method, desc, i, expected) in [
            ("getIntAt", "(I)I", 5, JValue::I32(-37)),
            ("getFloatAt", "(I)F", 6, JValue::F64(3.25)),
            ("getLongAt", "(I)J", 7, JValue::I64(9000000001)),
            ("getDoubleAt", "(I)D", 9, JValue::F64(-1.125)),
        ] {
            assert_eq!(
                loader.invoke_virtual(handle, method, desc, &[JValue::I32(i)], &mut rt),
                Ok(Some(expected))
            );
        }
        for i in [-1, 0, 1, 8, 10, 11, 65541] {
            let err = loader
                .invoke_virtual(handle, "getIntAt", "(I)I", &[JValue::I32(i)], &mut rt)
                .unwrap_err();
            let message = if (0..11).contains(&i) {
                "Wrong type at constant pool index"
            } else {
                "Constant pool index out of bounds"
            };
            assert!(
                matches!(err, ClassLoadError::JavaException { class,description,.. }
                if class == "java/lang/IllegalArgumentException" && description == format!("{class}: {message}"))
            );
        }
        for name in ["int", "void", "[Ljava/lang/String;"] {
            assert_eq!(pool(&mut loader, &mut rt, name), JValue::Null);
        }
        let absent = loader
            .class_object_for_name("missing/Owner", &mut rt)
            .as_ref()
            .unwrap();
        assert_eq!(
            loader.invoke_virtual(absent, "getConstantPool", GET_POOL, &[], &mut rt),
            Err(ClassLoadError::ClassNotFound("missing/Owner".to_owned()))
        );
    }

    // JDK 21 Class.getConstantPool, JavaLangAccess and getDeclaredAnnotations
    // on the original class files. Indices are from javap -v, not a pool scan.
    #[test]
    #[ignore = "set MCHYPER_CONSTRUCTOR_RUN to constructors-oestxt"]
    fn original_annotation_entries_match_jdk21() {
        use crate::platform_loader::PlatformClassIndex;
        use std::{fs, path::PathBuf};
        let dir = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let inputs = fs::read_to_string(dir.join("inputs.tsv")).unwrap();
        let attempts = fs::read_to_string(dir.join("attempts.tsv")).unwrap();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let cases = [("95", 720, 605, 4), ("360", 25, 6, 8), ("494", 78, 55, 57)];
        let jars = cases
            .iter()
            .map(|&(id, ..)| {
                let row = inputs
                    .lines()
                    .find(|row| row.split('\t').next() == Some(id))
                    .unwrap();
                PathBuf::from(row.split('\t').nth(2).unwrap())
            })
            .collect();
        loader.set_application_index(Arc::new(PlatformClassIndex::from_jars(jars)));
        // JDK 21 Class.getRawAnnotations bytes from the same compiled inputs.
        for ((id, size, kind, index), raw) in cases.into_iter().zip([
            "0001025d0001025e730004",
            "0001000600010007730008",
            "0001003700010038730039",
        ]) {
            let row = attempts
                .lines()
                .find(|row| {
                    row.split('\t').next() == Some(id)
                        && row.split('\t').nth(2).is_some_and(|v| !v.is_empty())
                })
                .unwrap();
            let mut fields = row.split('\t').skip(1);
            let name = fields.next().unwrap();
            let value = fields.next().unwrap();
            let mirror = loader
                .class_object_for_name(name, &mut rt)
                .as_ref()
                .unwrap();
            for _ in 0..2 {
                let data = loader
                    .invoke_virtual(mirror, "getRawAnnotations", "()[B", &[], &mut rt)
                    .unwrap()
                    .unwrap()
                    .as_ref()
                    .unwrap();
                let bytes: String = (0..array_len_of(&rt, data).unwrap())
                    .map(|i| {
                        format!(
                            "{:02x}",
                            rt.heap.get_field(data, i).unwrap().as_i32().unwrap() as u8
                        )
                    })
                    .collect();
                assert_eq!(bytes, raw);
                rt.heap.set_field(data, 0, JValue::I32(1)).unwrap();
            }
            assert_eq!(
                loader.invoke_virtual(mirror, "getRawTypeAnnotations", "()[B", &[], &mut rt),
                Ok(Some(JValue::Null))
            );
            let first = pool(&mut loader, &mut rt, name);
            assert_ne!(first, pool(&mut loader, &mut rt, name));
            let handle = first.as_ref().unwrap();
            assert_eq!(
                loader.invoke_virtual(handle, "getSize", "()I", &[], &mut rt),
                Ok(Some(JValue::I32(size)))
            );
            for (i, expected) in [(kind, "Lnet/neoforged/fml/common/Mod;"), (index, value)] {
                let actual = loader
                    .invoke_virtual(
                        handle,
                        "getUTF8At",
                        "(I)Ljava/lang/String;",
                        &[JValue::I32(i)],
                        &mut rt,
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(heap_string(&rt, actual).as_deref(), Some(expected));
            }
        }
    }
}
