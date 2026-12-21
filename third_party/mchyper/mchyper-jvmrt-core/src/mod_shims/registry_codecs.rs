//! Name-based registry codecs. DFU owns the actual codec, ops, compression
//! and result propagation. The host supplies the registry identity lookups.
use super::*;
use crate::mod_shims::resource_location::{parse_location, valid_location};
use crate::classloader::{CapturedLambda, SHIM_CLASS_HOLDER};

const CODEC: &str = "com/mojang/serialization/Codec";
const RESULT: &str = "com/mojang/serialization/DataResult";
const ADAPTER: &str = "mchyper/runtime/RegistryNames";
const CONVERT: &str = "(Ljava/lang/Object;Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;";
const MESSAGE: &str = "(Ljava/lang/String;)Ljava/lang/String;";
const GET: &str = "()Lcom/mojang/serialization/Codec;";

fn capture(loader: &mut ModClassLoader, rt: &mut McRuntime, method: &str, bound: JValue) -> JValue {
    let (desc, interface, sam, signature) = if method == "message" {
        (MESSAGE, "Supplier", "get", "()Ljava/lang/Object;")
    } else {
        (
            CONVERT,
            "Function",
            "apply",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
        )
    };
    JValue::Ref(loader.capture_lambda(
        CapturedLambda {
            owner: ADAPTER.into(),
            name: method.into(),
            descriptor: desc.into(),
            ref_kind: 6,
            interface_name: format!("java/util/function/{interface}"),
            sam_name: sam.into(),
            sam_descriptor: signature.into(),
            captured: vec![bound],
        },
        rt,
    ))
}

fn project(
    rt: &mut McRuntime,
    st: &mut ShimState,
    registry: ObjHandle,
    input: JValue,
    decode: bool,
    holder: bool,
) -> Result<Result<JValue, String>, String> {
    let data = st
        .registries.registries
        .get(&registry.0)
        .ok_or_else(|| "unbound registry codec".to_owned())?;
    if decode {
        let text =
            heap_string(rt, input).ok_or_else(|| "registry key must be a string".to_owned())?;
        let (ns, path) = parse_location(&text);
        if !valid_location(&ns, &path) {
            let which = if !valid_location(&ns, "") {
                "[a-z0-9_.-] character in namespace"
            } else {
                "[a-z0-9/._-] character in path"
            };
            return Ok(Err(format!(
                "Not a valid resource location: {text} Non {which} of location: {ns}:{path}"
            )));
        }
        let id = data.id.clone();
        let Some(reference) = registry_holders::lookup(rt, st, registry, &ns, &path)? else {
            return Ok(Err(format!(
                "Unknown registry key in ResourceKey[minecraft:root / {id}]: {ns}:{path}"
            )));
        };
        if holder {
            return Ok(Ok(JValue::Ref(reference)));
        }
        let (_, _, _, value) = registry_holders::holder_slots(rt, &[JValue::Ref(reference)])?;
        if is_null_value(value) {
            return Err(format!("unbound registry value {ns}:{path}"));
        }
        return Ok(Ok(value));
    }
    // Registry.safeCastToReference checks the holder kind, not the owner.
    // For a raw value wrapAsHolder only produces a reference in this registry.
    let id = if holder {
        if input.as_ref().and_then(|h| rt.heap.class_id_of(h)) != Some(SHIM_CLASS_HOLDER) {
            return Ok(Err(format!("Unregistered holder in {}", data.id)));
        }
        let (_, _, key, _) = registry_holders::holder_slots(rt, &[input])?;
        let key = key
            .as_ref()
            .and_then(|h| st.resource_location.resource_keys.get(&h.0))
            .ok_or_else(|| "unbound holder key".to_owned())?;
        format!("{}:{}", key.namespace, key.path)
    } else {
        let Some(id) = input.as_ref().and_then(|h| data.by_value.get(&h.0)) else {
            return Ok(Err(format!("Unregistered value in {}", data.id)));
        };
        id.clone()
    };
    Ok(Ok(JValue::Ref(rt.heap.alloc_string(id))))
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
        ADAPTER,
        "message",
        MESSAGE,
        |_, _, args| Ok(Some(args[0])),
    );
    for (name, decode, holder) in [
        ("readValue", true, false),
        ("writeValue", false, false),
        ("readHolder", true, true),
        ("writeHolder", false, true),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            ADAPTER,
            name,
            CONVERT,
            move |loader, state, rt, args| {
                let registry = recv_handle(args)?;
                let projected = project(rt, &mut lock(state), registry, args[1], decode, holder)?;
                match projected {
                    Ok(value) if decode => {
                        let lifecycle = loader
                            .invoke_static(
                                "com/mojang/serialization/Lifecycle",
                                "stable",
                                "()Lcom/mojang/serialization/Lifecycle;",
                                &[],
                                rt,
                            )?
                            .ok_or_else(|| "missing registration lifecycle".to_owned())?;
                        loader.invoke_static(RESULT,"success",
                            "(Ljava/lang/Object;Lcom/mojang/serialization/Lifecycle;)Lcom/mojang/serialization/DataResult;",
                            &[value,lifecycle],rt)
                    }
                    Ok(value) => loader.invoke_static(
                        RESULT,
                        "success",
                        "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
                        &[value],
                        rt,
                    ),
                    Err(message) => {
                        let text = JValue::Ref(rt.heap.alloc_string(message));
                        let supplier = capture(loader, rt, "message", text);
                        loader.invoke_static(
                            RESULT,
                            "error",
                            "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/DataResult;",
                            &[supplier],
                            rt,
                        )
                    }
                }
            },
        );
    }
    for owner in [
        "net/minecraft/core/Registry",
        "net/minecraft/core/MappedRegistry",
        "net/minecraft/core/DefaultedRegistry",
        "net/minecraft/core/DefaultedMappedRegistry",
    ] {
        for (method, read, write) in [
            ("byNameCodec", "readValue", "writeValue"),
            ("holderByNameCodec", "readHolder", "writeHolder"),
        ] {
            reg_ctx(
                loader,
                state,
                count,
                owner,
                method,
                GET,
                move |loader, state, rt, args| {
                    let registry = recv_handle(args)?;
                    if !lock(state).registries.registries.contains_key(&registry.0) {
                        return Err("unbound registry codec".to_owned().into());
                    }
                    loader.ensure_initialized(CODEC, rt)?;
                    let string = loader
                        .get_static(CODEC, "STRING")
                        .and_then(|v| v.as_ref())
                        .filter(|h| !h.is_null())
                        .ok_or_else(|| "DFU Codec.STRING unavailable".to_owned())?;
                    let string = loader
                        .invoke_virtual(string, "stable", GET, &[], rt)?
                        .and_then(|v| v.as_ref())
                        .ok_or_else(|| "missing stable string codec".to_owned())?;
                    let decode = capture(loader, rt, read, args[0]);
                    let encode = capture(loader, rt, write, args[0]);
                    loader.invoke_virtual(string,"flatXmap",
                    "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;",
                    &[decode,encode],rt)
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{env, fs, path::PathBuf, process::Command};

    #[test]
    #[ignore = "requires MCHYPER_CONSTRUCTOR_RUN, MCHYPER_MAPPED_SERVER_JAR and MCHYPER_JDK"]
    fn installed_registry_values_and_holders_match_stock() {
        let run = PathBuf::from(env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let game = PathBuf::from(env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap());
        let resources = game.with_file_name("client.jar");
        let jdk = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
        let libs: Vec<_> = fs::read_to_string(run.join("libraries.tsv"))
            .unwrap()
            .lines()
            .map(|l| PathBuf::from(l.split_once('\t').unwrap().1))
            .collect();
        let dir = env::temp_dir().join(format!("mc-registry-names-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let cp = env::join_paths([&dir, &game, &resources].into_iter().chain(libs.iter())).unwrap();
        let cmd = |name: &str| {
            let mut cmd = Command::new(
                jdk.join("bin")
                    .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
            );
            cmd.current_dir(&dir).arg("-cp").arg(&cp);
            cmd
        };
        fs::write(
            dir.join("RegistryNameCalls.java"),
            oracle_source("RegistryNameCalls"),
        )
        .unwrap();
        assert!(
            cmd("javac")
                .args(["-proc:none", "RegistryNameCalls.java"])
                .status()
                .unwrap()
                .success()
        );
        let stock = cmd("java")
            .args(["-Xmx512m", "RegistryNameCalls"])
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&stock.stdout);
        assert!(
            stock.status.success() && output.lines().any(|s| s.ends_with("registry-name-calls=2")),
            "{output} {}",
            String::from_utf8_lossy(&stock.stderr)
        );
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(libs)));
        loader.capture_platform_init_errors();
        loader
            .define_class_bytes(&fs::read(dir.join("RegistryNameCalls.class")).unwrap())
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let mut rt = McRuntime::new();
        let result = loader.invoke_static("RegistryNameCalls", "test", "()I", &[], &mut rt);
        assert_eq!(
            result,
            Ok(Some(JValue::I32(2))),
            "{:?}",
            loader.platform_init_errors()
        );
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }
}
