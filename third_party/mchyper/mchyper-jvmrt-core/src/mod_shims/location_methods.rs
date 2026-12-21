//! ResourceLocation's nullable factories and immutable path edits.

use super::*;
use crate::mod_shims::resource_location::{alloc_location, parse_location, valid_location};

const OWNER: &str = "net/minecraft/resources/ResourceLocation";
const ONE_STRING: &str = "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;";
const TWO_STRINGS: &str =
    "(Ljava/lang/String;Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;";
const VALID_NAMESPACE: &str = "(Ljava/lang/String;)Z";
const LOCATION_EXCEPTION: &str = "net/minecraft/ResourceLocationException";

fn required_string(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    args: &[JValue],
    index: usize,
) -> Result<String, ClassLoadError> {
    if args.get(index).copied().is_some_and(is_null_value) {
        return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
    }
    Ok(str_arg(rt, args, index)?)
}

fn invalid_path(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    namespace: &str,
    path: &str,
) -> ClassLoadError {
    let error = loader.implicit_exception(LOCATION_EXCEPTION, rt);
    let ClassLoadError::JavaException { object, .. } = error else {
        return error;
    };
    let message = format!("Non [a-z0-9/._-] character in path of location: {namespace}:{path}");
    let text = rt.heap.alloc_string(message.clone());
    mirror_field(rt, object, 0, JValue::Ref(text));
    lock(state)
        .exceptions.exceptions
        .insert(object.0, (LOCATION_EXCEPTION.to_owned(), message));
    loader.thrown(object, rt)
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
        OWNER,
        "isValidNamespace",
        VALID_NAMESPACE,
        |loader, _, rt, args| {
            let ns = required_string(loader, rt, args, 0)?;
            Ok(Some(JValue::I32(i32::from(valid_location(&ns, "")))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "tryBuild",
        TWO_STRINGS,
        |loader, state, rt, args| {
            if args.len() != 2 {
                return Err("ResourceLocation.tryBuild requires namespace and path"
                    .to_owned()
                    .into());
            }
            // Java short-circuits before dereferencing a null path for a bad namespace.
            let ns = required_string(loader, rt, args, 0)?;
            if !valid_location(&ns, "") {
                return Ok(Some(JValue::Null));
            }
            let path = required_string(loader, rt, args, 1)?;
            if !valid_location("", &path) {
                return Ok(Some(JValue::Null));
            }
            Ok(Some(alloc_location(rt, &mut lock(state), ns, path)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "tryParse",
        ONE_STRING,
        |loader, state, rt, args| {
            let (ns, path) = parse_location(&required_string(loader, rt, args, 0)?);
            if !valid_location(&ns, &path) {
                return Ok(Some(JValue::Null));
            }
            Ok(Some(alloc_location(rt, &mut lock(state), ns, path)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "isValidPath",
        "(Ljava/lang/String;)Z",
        |loader, _, rt, args| {
            let path = required_string(loader, rt, args, 0)?;
            Ok(Some(JValue::I32(i32::from(valid_location("", &path)))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "withPath",
        "(Ljava/util/function/UnaryOperator;)Lnet/minecraft/resources/ResourceLocation;",
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let operator = args
                .get(1)
                .copied()
                .ok_or("missing path operator".to_owned())?;
            if is_null_value(operator) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let path = lock(state)
                .resource_location.locations
                .get(&receiver.0)
                .ok_or("withPath on non-ResourceLocation".to_owned())?
                .1
                .clone();
            let input = JValue::Ref(rt.heap.alloc_string(path));
            let result = invoke_function(loader, rt, operator, input)?;
            if !is_null_value(result) && heap_string(rt, result).is_none() {
                return Err(loader.implicit_exception("java/lang/ClassCastException", rt));
            }
            loader.invoke_virtual(receiver, "withPath", ONE_STRING, &[result], rt)
        },
    );
    for name in ["withPrefix", "withSuffix", "withPath"] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            name,
            ONE_STRING,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                let (ns, path) = lock(state)
                    .resource_location.locations
                    .get(&receiver.0)
                    .cloned()
                    .ok_or_else(|| format!("{name} on non-ResourceLocation"))?;
                // Java string concatenation renders an explicit null as "null".
                let affix = if name == "withPath" {
                    required_string(loader, rt, args, 1)?
                } else if args.get(1).copied().is_some_and(is_null_value) {
                    "null".to_owned()
                } else {
                    str_arg(rt, args, 1)?
                };
                let path = if name == "withPath" {
                    affix
                } else if name == "withPrefix" {
                    format!("{affix}{path}")
                } else {
                    format!("{path}{affix}")
                };
                if !valid_location("", &path) {
                    return Err(invalid_path(loader, state, rt, &ns, &path));
                }
                Ok(Some(alloc_location(rt, &mut lock(state), ns, path)))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (ModClassLoader, McRuntime) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        (loader, McRuntime::new())
    }

    fn string(rt: &mut McRuntime, text: &str) -> JValue {
        JValue::Ref(rt.heap.alloc_string(text))
    }

    fn rendered(loader: &mut ModClassLoader, rt: &mut McRuntime, value: JValue) -> String {
        let text = loader
            .invoke_virtual(
                value.as_ref().unwrap(),
                "toString",
                "()Ljava/lang/String;",
                &[],
                rt,
            )
            .unwrap()
            .unwrap();
        heap_string(rt, text).unwrap()
    }

    #[test]
    fn nullable_factories_distinguish_implicit_and_explicit_namespaces() {
        let (mut loader, mut rt) = setup();
        for (ns, valid) in [
            ("ore_2.x-y", 1),
            ("", 1),
            ("ore/rock", 0),
            ("Ore", 0),
            ("é", 0),
        ] {
            let arg = string(&mut rt, ns);
            let result =
                loader.invoke_static(OWNER, "isValidNamespace", VALID_NAMESPACE, &[arg], &mut rt);
            assert_eq!(result.unwrap(), Some(JValue::I32(valid)), "{ns:?}");
        }
        for (input, expected) in [
            ("rock", "minecraft:rock"),
            (":rock", "minecraft:rock"),
            ("", "minecraft:"),
            ("ore:", "ore:"),
            ("ore_2.x-y:rock/raw", "ore_2.x-y:rock/raw"),
        ] {
            let arg = string(&mut rt, input);
            let id = loader
                .invoke_static(OWNER, "tryParse", ONE_STRING, &[arg], &mut rt)
                .unwrap()
                .unwrap();
            assert_eq!(rendered(&mut loader, &mut rt, id), expected);
        }
        for input in ["ore:bad:rock", "Ore:rock", "ore:Rock"] {
            let arg = string(&mut rt, input);
            let result = loader.invoke_static(OWNER, "tryParse", ONE_STRING, &[arg], &mut rt);
            assert_eq!(result.unwrap(), Some(JValue::Null), "{input}");
        }
        let args = [string(&mut rt, ""), string(&mut rt, "rock")];
        let id = loader
            .invoke_static(OWNER, "tryBuild", TWO_STRINGS, &args, &mut rt)
            .unwrap()
            .unwrap();
        assert_eq!(rendered(&mut loader, &mut rt, id), ":rock");
    }

    #[test]
    fn nulls_short_circuit_only_after_an_invalid_namespace() {
        let (mut loader, mut rt) = setup();
        let valid = string(&mut rt, "ore");
        let invalid = string(&mut rt, "Ore");
        let bad_path = string(&mut rt, "bad:rock");
        for args in [[invalid, JValue::Null], [valid, bad_path]] {
            let result = loader.invoke_static(OWNER, "tryBuild", TWO_STRINGS, &args, &mut rt);
            assert_eq!(result.unwrap(), Some(JValue::Null));
        }
        for (method, desc, args) in [
            ("isValidNamespace", VALID_NAMESPACE, vec![JValue::Null]),
            ("tryParse", ONE_STRING, vec![JValue::Null]),
            ("tryBuild", TWO_STRINGS, vec![valid, JValue::Null]),
            ("tryBuild", TWO_STRINGS, vec![JValue::Null, valid]),
        ] {
            let error = loader
                .invoke_static(OWNER, method, desc, &args, &mut rt)
                .unwrap_err();
            assert!(
                matches!(error, ClassLoadError::JavaException { class, .. } if class == "java/lang/NullPointerException")
            );
        }
        assert!(matches!(
            loader.invoke_static(OWNER, "tryBuild", TWO_STRINGS, &[invalid], &mut rt),
            Err(ClassLoadError::NativeBridgeError(_))
        ));
    }

    #[test]
    fn affixes_create_new_locations_and_invalid_paths_preserve_the_receiver() {
        let (mut loader, mut rt) = setup();
        let args = [string(&mut rt, "ore_2.x-y"), string(&mut rt, "rock/raw")];
        let id = loader
            .invoke_static(OWNER, "tryBuild", TWO_STRINGS, &args, &mut rt)
            .unwrap()
            .unwrap();
        let original = id.as_ref().unwrap();
        let prefix = string(&mut rt, "textures/");
        let suffix = string(&mut rt, ".png");
        let first = loader
            .invoke_virtual(original, "withPrefix", ONE_STRING, &[prefix], &mut rt)
            .unwrap()
            .unwrap();
        let second = loader
            .invoke_virtual(
                first.as_ref().unwrap(),
                "withSuffix",
                ONE_STRING,
                &[suffix],
                &mut rt,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            rendered(&mut loader, &mut rt, second),
            "ore_2.x-y:textures/rock/raw.png"
        );
        assert_eq!(
            rendered(&mut loader, &mut rt, first),
            "ore_2.x-y:textures/rock/raw"
        );
        for (method, arg, expected) in [
            ("withSuffix", string(&mut rt, ""), "ore_2.x-y:rock/raw"),
            ("withPrefix", JValue::Null, "ore_2.x-y:nullrock/raw"),
            ("withSuffix", JValue::Null, "ore_2.x-y:rock/rawnull"),
        ] {
            let result = loader
                .invoke_virtual(original, method, ONE_STRING, &[arg], &mut rt)
                .unwrap()
                .unwrap();
            assert_ne!(result, id);
            assert_eq!(rendered(&mut loader, &mut rt, result), expected);
        }
        for (method, bad, path) in [
            ("withPrefix", "Bad/", "Bad/rock/raw"),
            ("withSuffix", ":bad", "rock/raw:bad"),
        ] {
            let arg = string(&mut rt, bad);
            let error = loader
                .invoke_virtual(original, method, ONE_STRING, &[arg], &mut rt)
                .unwrap_err();
            let ClassLoadError::JavaException {
                class, description, ..
            } = error
            else {
                panic!("expected ResourceLocationException, got {error}");
            };
            assert_eq!(class, LOCATION_EXCEPTION);
            assert_eq!(
                description,
                format!(
                    "{class}: Non [a-z0-9/._-] character in path of location: ore_2.x-y:{path}"
                )
            );
        }
        assert!(matches!(
            loader.invoke_virtual(original, "withSuffix", ONE_STRING, &[], &mut rt),
            Err(ClassLoadError::NativeBridgeError(_))
        ));
        assert_eq!(rendered(&mut loader, &mut rt, id), "ore_2.x-y:rock/raw");
    }
}
