//! Keep the real DataFixerUpper codec and its dynamic operations. Only the
//! functions which convert an element to/from its integer ID are host-backed.
use super::*;
use crate::mod_shims::boxed_numbers::{alloc_boxed, boxed_inner};
use crate::classloader::CapturedLambda;

const EXTRA: &str = "net/minecraft/util/ExtraCodecs";
const CODEC: &str = "com/mojang/serialization/Codec";
const RESULT: &str = "com/mojang/serialization/DataResult";
const ADAPTER: &str = "mchyper/runtime/IdResolver";
const TO_ID: &str =
    "(Ljava/util/function/ToIntFunction;ILjava/lang/Object;)Lcom/mojang/serialization/DataResult;";
const FROM_ID: &str =
    "(Ljava/util/function/IntFunction;Ljava/lang/Integer;)Lcom/mojang/serialization/DataResult;";
const MESSAGE: &str = "(Ljava/lang/Object;)Ljava/lang/String;";

fn callback(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    name: &str,
    desc: &str,
    captured: Vec<JValue>,
) -> JValue {
    let (interface, method, sam) = if desc == MESSAGE {
        ("Supplier", "get", "()Ljava/lang/Object;")
    } else {
        (
            "Function",
            "apply",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
        )
    };
    JValue::Ref(loader.capture_lambda(
        CapturedLambda {
            owner: ADAPTER.into(),
            name: name.into(),
            descriptor: desc.into(),
            sam_name: method.into(),
            sam_descriptor: sam.into(),
            interface_name: format!("java/util/function/{interface}"),
            ref_kind: 6,
            captured,
        },
        rt,
    ))
}

fn result(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    value: JValue,
    error: Option<&str>,
) -> Result<Option<JValue>, ClassLoadError> {
    if let Some(name) = error {
        let supplier = callback(loader, rt, name, MESSAGE, vec![value]);
        loader.invoke_static(
            RESULT,
            "error",
            "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/DataResult;",
            &[supplier],
            rt,
        )
    } else {
        loader.invoke_static(
            RESULT,
            "success",
            "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
            &[value],
            rt,
        )
    }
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
        ADAPTER,
        "indexOf",
        "(Ljava/util/List;Ljava/lang/Object;)I",
        |loader, _, rt, args| {
            invoke_object_method(
                loader,
                rt,
                args[0],
                "indexOf",
                "(Ljava/lang/Object;)I",
                &args[1..],
            )
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "net/minecraft/Util",
        "createIndexLookup",
        "(Ljava/util/List;)Ljava/util/function/ToIntFunction;",
        |loader, _, rt, args| {
            let list = args[0]
                .as_ref()
                .filter(|h| !h.is_null())
                .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let len = loader
                .invoke_virtual(list, "size", "()I", &[], rt)?
                .and_then(JValue::as_i32)
                .ok_or_else(|| "missing list size".to_owned())?;
            // The mapped implementation keeps a live List::indexOf below 8.
            // Larger lists snapshot into fastutil, where the last duplicate wins.
            if len < 8 {
                return Ok(Some(JValue::Ref(loader.capture_lambda(
                    CapturedLambda {
                        owner: ADAPTER.into(),
                        name: "indexOf".into(),
                        descriptor: "(Ljava/util/List;Ljava/lang/Object;)I".into(),
                        sam_name: "applyAsInt".into(),
                        sam_descriptor: "(Ljava/lang/Object;)I".into(),
                        interface_name: "java/util/function/ToIntFunction".into(),
                        ref_kind: 6,
                        captured: vec![args[0]],
                    },
                    rt,
                ))));
            }
            let owner = "it/unimi/dsi/fastutil/objects/Object2IntOpenHashMap";
            let map = loader.new_instance(owner, rt)?;
            loader.invoke_constructor(map, owner, "(I)V", &[JValue::I32(len)], rt)?;
            loader.invoke_virtual(map, "defaultReturnValue", "(I)V", &[JValue::I32(-1)], rt)?;
            for index in 0..len {
                let value = loader
                    .invoke_virtual(
                        list,
                        "get",
                        "(I)Ljava/lang/Object;",
                        &[JValue::I32(index)],
                        rt,
                    )?
                    .ok_or_else(|| "missing list element".to_owned())?;
                loader.invoke_virtual(
                    map,
                    "put",
                    "(Ljava/lang/Object;I)I",
                    &[value, JValue::I32(index)],
                    rt,
                )?;
            }
            Ok(Some(JValue::Ref(map)))
        },
    );
    for (name, prefix) in [
        ("invalidElement", "Element with unknown id: "),
        ("invalidId", "Unknown element id: "),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            ADAPTER,
            name,
            MESSAGE,
            move |loader, _, rt, args| {
                let text = loader
                    .invoke_static(
                        "java/lang/String",
                        "valueOf",
                        "(Ljava/lang/Object;)Ljava/lang/String;",
                        args,
                        rt,
                    )?
                    .and_then(|v| heap_string(rt, v))
                    .ok_or_else(|| "missing ID error text".to_owned())?;
                Ok(Some(JValue::Ref(
                    rt.heap.alloc_string(format!("{prefix}{text}")),
                )))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        ADAPTER,
        "toId",
        TO_ID,
        |loader, state, rt, args| {
            let id = invoke_to_int_function(loader, rt, args[0], args[2])?;
            if id == i32_arg(args, 1)? {
                return result(loader, rt, args[2], Some("invalidElement"));
            }
            let value = alloc_boxed(rt, &mut lock(state), SHIM_CLASS_INTEGER, JValue::I32(id));
            result(loader, rt, value, None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        ADAPTER,
        "fromId",
        FROM_ID,
        |loader, state, rt, args| {
            let id = boxed_inner(rt, &lock(state), args[1])?
                .as_i32()
                .ok_or_else(|| "expected integer ID".to_owned())?;
            let value = invoke_int_function(loader, rt, args[0], id)?;
            if is_null_value(value) {
                return result(loader, rt, args[1], Some("invalidId"));
            }
            result(loader, rt, value, None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        EXTRA,
        "idResolverCodec",
        "(Ljava/util/function/ToIntFunction;Ljava/util/function/IntFunction;I)Lcom/mojang/serialization/Codec;",
        |loader, _, rt, args| {
            loader.ensure_initialized(CODEC, rt)?;
            let int = loader
                .get_static(CODEC, "INT")
                .and_then(|v| v.as_ref())
                .filter(|h| !h.is_null())
                .ok_or_else(|| "DataFixerUpper Codec.INT is not initialized".to_owned())?;
            let from = callback(loader, rt, "fromId", FROM_ID, vec![args[1]]);
            let to = callback(loader, rt, "toId", TO_ID, vec![args[0], args[2]]);
            loader.invoke_virtual(int, "flatXmap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;",
                &[from, to], rt)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        EXTRA,
        "orCompressed",
        "(Lcom/mojang/serialization/Codec;Lcom/mojang/serialization/Codec;)Lcom/mojang/serialization/Codec;",
        |loader, _, rt, args| {
            // The 1.21.1 implementation captures compressed first, normal second.
            // Require its real implementation for both encode and decode.
            let owner = "net/minecraft/util/ExtraCodecs$2";
            let instance = loader.new_instance(owner, rt)?;
            loader.invoke_constructor(
                instance,
                owner,
                "(Lcom/mojang/serialization/Codec;Lcom/mojang/serialization/Codec;)V",
                &[args[1], args[0]],
                rt,
            )?;
            Ok(Some(JValue::Ref(instance)))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{env, fs, path::PathBuf, process::Command};

    #[test]
    #[ignore = "requires the constructor run's mapped game, libraries and JDK"]
    fn id_resolver_matches_selected_game() {
        let run = PathBuf::from(env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let game = PathBuf::from(env::var_os("MCHYPER_ENUM_GAME").unwrap());
        let jdk = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
        let libs: Vec<_> = fs::read_to_string(run.join("libraries.tsv"))
            .unwrap()
            .lines()
            .map(|l| PathBuf::from(l.split_once('\t').unwrap().1))
            .collect();
        let temp = env::temp_dir().join(format!("mc-id-codecs-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let cp = env::join_paths([&temp, &game].into_iter().chain(libs.iter())).unwrap();
        let cmd = |name: &str| {
            let mut cmd = Command::new(
                jdk.join("bin")
                    .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
            );
            cmd.current_dir(&temp).arg("-cp").arg(&cp);
            cmd
        };
        fs::write(temp.join("IdCalls.java"), oracle_source("IdCalls")).unwrap();
        assert!(
            cmd("javac")
                .args(["-proc:none", "IdCalls.java"])
                .status()
                .unwrap()
                .success()
        );
        let stock = cmd("java").arg("IdCalls").output().unwrap();
        assert!(
            stock.status.success(),
            "{}",
            String::from_utf8_lossy(&stock.stderr)
        );
        let expected = String::from_utf8(stock.stdout)
            .unwrap()
            .lines()
            .last()
            .unwrap()
            .parse::<i32>()
            .unwrap();
        assert_eq!(expected, 6);
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(libs)));
        let game = Arc::new(PlatformClassIndex::from_jars(vec![game]));
        loader.set_enum_index(game.clone());
        loader.set_declaration_index(game.clone());
        for name in [
            "net/minecraft/network/chat/Style",
            "net/minecraft/network/chat/Style$1",
            "net/minecraft/network/chat/TextColor",
            "net/minecraft/util/ByIdMap",
            "net/minecraft/util/ExtraCodecs$2",
            "net/minecraft/util/FastColor$ARGB32",
            "net/minecraft/util/StringRepresentable",
            "net/minecraft/util/StringRepresentable$EnumCodec",
            "net/minecraft/util/StringRepresentable$StringRepresentableCodec",
        ] {
            loader
                .define_class_bytes(&game.load_class_bytes(name).unwrap())
                .unwrap();
        }
        loader
            .define_class_bytes(&fs::read(temp.join("IdCalls.class")).unwrap())
            .unwrap();
        fs::remove_dir_all(&temp).unwrap();
        let mut rt = McRuntime::new();
        assert_eq!(
            loader.invoke_static("IdCalls", "test", "()I", &[], &mut rt),
            Ok(Some(JValue::I32(expected))),
            "callback writes: {:?}",
            loader.get_static("IdCalls", "writes")
        );
    }
}
