//! CustomPacketPayload.Type is a one-component record. Its sole field keeps
//! the original ResourceLocation reference, including an explicit Java null.

use super::*;

const OWNER: &str = "net/minecraft/network/protocol/common/custom/CustomPacketPayload$Type";
const INIT: &str = "(Lnet/minecraft/resources/ResourceLocation;)V";
const ID: &str = "()Lnet/minecraft/resources/ResourceLocation;";

fn id(rt: &McRuntime, receiver: ObjHandle) -> Result<JValue, String> {
    rt.heap
        .get_field(receiver, 0)
        .map_err(|e| format!("cannot read payload type id: {e:?}"))
}

fn location(state: &ShimState, value: JValue) -> Result<Option<&(String, String)>, String> {
    if is_null_value(value) {
        return Ok(None);
    }
    value
        .as_ref()
        .and_then(|h| state.resource_location.locations.get(&h.0))
        .map(Some)
        .ok_or_else(|| "payload type id is not a ResourceLocation".to_owned())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(
        loader,
        state,
        count,
        OWNER,
        "<init>",
        INIT,
        |state, rt, args| {
            let [_, value] = args else {
                return Err("payload type constructor requires one id".to_owned());
            };
            let receiver = recv_handle(args)?;
            location(&lock(state), *value)?;
            rt.heap
                .set_field(receiver, 0, *value)
                .map_err(|e| format!("cannot write payload type id: {e:?}"))?;
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        OWNER,
        "equals",
        "(Ljava/lang/Object;)Z",
        |state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, other] = args else {
                return Err("payload type equals requires one argument".to_owned());
            };
            let equal = match other.as_ref() {
                Some(h) if rt.heap.class_id_of(h) == rt.heap.class_id_of(receiver) => {
                    let st = lock(state);
                    location(&st, id(rt, receiver)?)? == location(&st, id(rt, h)?)?
                }
                _ => false,
            };
            Ok(Some(JValue::I32(i32::from(equal))))
        },
    );
    reg(
        loader,
        state,
        count,
        OWNER,
        "hashCode",
        "()I",
        |state, rt, args| {
            let value = id(rt, recv_handle(args)?)?;
            // A single-component record hashes exactly like its component.
            let hash = match location(&lock(state), value)? {
                Some((ns, path)) => java_hash(ns).wrapping_mul(31).wrapping_add(java_hash(path)),
                None => 0,
            };
            Ok(Some(JValue::I32(hash)))
        },
    );
    reg(loader, state, count, OWNER, "id", ID, |_, rt, args| {
        Ok(Some(id(rt, recv_handle(args)?)?))
    });
    reg(
        loader,
        state,
        count,
        OWNER,
        "toString",
        "()Ljava/lang/String;",
        |state, rt, args| {
            let value = id(rt, recv_handle(args)?)?;
            let text = match location(&lock(state), value)? {
                Some((ns, path)) => format!("Type[id={ns}:{path}]"),
                None => "Type[id=null]".to_owned(),
            };
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (ModClassLoader, McRuntime) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        // An empty caller whose constant pool references Type at #6. Exercise
        // the loader's allocation path without defining the missing class.
        let mut bytes = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65, 0, 7];
        for (index, name) in [(1, "Caller"), (3, "java/lang/Object"), (5, OWNER)] {
            bytes.extend([1, 0, name.len() as u8]);
            bytes.extend(name.as_bytes());
            bytes.extend([7, 0, index]);
        }
        bytes.extend([0, 0x21, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
        loader.define_class_bytes(&bytes).unwrap();
        (loader, McRuntime::new())
    }

    fn make(loader: &mut ModClassLoader, rt: &mut McRuntime, value: JValue) -> ObjHandle {
        let object = ObjHandle(loader.native_new_obj("Caller", 6, rt).unwrap() as i32);
        loader
            .invoke_constructor(object, OWNER, INIT, &[value], rt)
            .unwrap();
        assert_eq!(
            loader.invoke_virtual(object, "id", ID, &[], rt).unwrap(),
            Some(value)
        );
        object
    }

    #[test]
    fn record_preserves_identity_but_compares_and_hashes_by_location() {
        let (mut loader, mut rt) = setup();
        let mut parse = |text: &str| {
            let arg = JValue::Ref(rt.heap.alloc_string(text));
            loader
                .invoke_static(
                    "net/minecraft/resources/ResourceLocation",
                    "parse",
                    "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;",
                    &[arg],
                    &mut rt,
                )
                .unwrap()
                .unwrap()
        };
        let first = parse("test:wire/a_2");
        let copy = parse("test:wire/a_2");
        let changed = parse("test:wire/a_3");
        assert_ne!(first, copy);
        let a = make(&mut loader, &mut rt, first);
        let b = make(&mut loader, &mut rt, copy);
        let c = make(&mut loader, &mut rt, changed);
        let empty = make(&mut loader, &mut rt, JValue::Null);
        let also_empty = make(&mut loader, &mut rt, JValue::Null);
        assert!(loader.invoke_equals(a, JValue::Ref(b), &mut rt).unwrap());
        assert!(
            loader
                .invoke_equals(empty, JValue::Ref(also_empty), &mut rt)
                .unwrap()
        );
        for other in [JValue::Ref(c), JValue::Ref(empty), first, JValue::Null] {
            assert!(!loader.invoke_equals(a, other, &mut rt).unwrap());
        }
        for (object, hash, text) in [
            (a, -891_614_984, "Type[id=test:wire/a_2]"),
            (empty, 0, "Type[id=null]"),
        ] {
            assert_eq!(
                loader
                    .invoke_virtual(object, "hashCode", "()I", &[], &mut rt)
                    .unwrap(),
                Some(JValue::I32(hash))
            );
            let rendered = loader
                .invoke_virtual(object, "toString", "()Ljava/lang/String;", &[], &mut rt)
                .unwrap()
                .unwrap();
            assert_eq!(heap_string(&rt, rendered).unwrap(), text);
        }
    }

    #[test]
    fn missing_or_unrelated_argument_is_not_an_explicit_null() {
        let (mut loader, mut rt) = setup();
        let object = ObjHandle(loader.native_new_obj("Caller", 6, &mut rt).unwrap() as i32);
        let wrong = JValue::Ref(rt.heap.alloc_string("test:wire/a_2"));
        for args in [&[][..], &[wrong]] {
            assert!(matches!(
                loader.invoke_constructor(object, OWNER, INIT, args, &mut rt),
                Err(ClassLoadError::NativeBridgeError(_))
            ));
        }
    }
}
