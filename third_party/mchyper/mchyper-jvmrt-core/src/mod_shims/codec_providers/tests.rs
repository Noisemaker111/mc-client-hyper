use super::*;
use crate::mod_shims::codecs::{StreamCodecData, alloc_stream_codec};
use crate::platform_loader::PlatformClassIndex;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const VECTOR: &str = "net/minecraft/world/phys/Vec3";
const TEXT: &str = "net/minecraft/network/chat/ComponentSerialization";

#[test]
fn missing_dfu_is_not_a_codec_provider() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    assert_eq!(
        bind_platform_codecs(&mut loader),
        Err(ClassLoadError::ClassNotFound(
            "com/mojang/serialization/Codec".into()
        ))
    );
}

fn paths(file: &Path) -> Vec<PathBuf> {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| PathBuf::from(line.split('\t').nth(1).unwrap()))
        .collect()
}

#[test]
#[ignore = "requires a verified MCHYPER_CONSTRUCTOR_RUN with named game, DFU and JDK"]
fn installed_codec_providers() {
    let run = PathBuf::from(env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let game = paths(&run.join("declarations.tsv")).remove(0);
    let libs = paths(&run.join("libraries.tsv"));
    let jdk = libs
        .iter()
        .find(|p| p.ends_with("java.base.jmod"))
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let dir = env::temp_dir().join(format!("mch-codecs-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();

    let named = PlatformClassIndex::from_jars(vec![game.clone()]);
    let mut methods = vec![
        "streamMap",
        "roundTrip",
        "decode",
        "shortList",
        "longList",
        "badType",
        "strings",
        "callbacks",
    ];
    let mut classes = vec![named.load_class_bytes(VECTOR).unwrap()];
    // Optional strict reproducer for the separate text initializer failure.
    // Overlay the producer and its nested implementations as one unit.
    if env::var_os("MCHYPER_PROBE_TEXT_CODEC").is_some() {
        let patch = run.join("patched-game.tsv");
        let source = if patch.exists() {
            PlatformClassIndex::from_jars(paths(&patch))
        } else {
            PlatformClassIndex::from_jars(vec![game.clone()])
        };
        for name in [
            TEXT,
            "net/minecraft/network/chat/ComponentSerialization$1",
            "net/minecraft/network/chat/ComponentSerialization$FuzzyCodec",
            "net/minecraft/network/chat/ComponentSerialization$StrictEither",
        ] {
            let bytes = source.load_class_bytes(name).unwrap();
            let target = dir.join(format!("{name}.class"));
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, &bytes).unwrap();
            classes.push(bytes);
        }
        methods.push("text");
        methods.push("jsonListDecode");
        methods.push("textNestedFieldDecode");
        methods.push("textRoundTrip");
    }

    // The named jar omits the language bundle and version.json. The stock
    // caller verifies the original resource archive before running bootstrap.
    let resources = methods.contains(&"textRoundTrip").then(|| {
        PathBuf::from(
            env::var_os("MCHYPER_STOCK_RESOURCES")
                .expect("original 1.21.1 client resource archive"),
        )
    });
    let cp = env::join_paths(
        [&dir, &game]
            .into_iter()
            .chain(
                libs.iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "jar")),
            )
            .chain(resources.iter()),
    )
    .unwrap();
    let cmd = |name: &str| {
        let mut cmd = Command::new(
            jdk.join("bin")
                .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
        );
        cmd.current_dir(&dir).arg("-cp").arg(&cp);
        cmd
    };
    fs::write(dir.join("CodecCalls.java"), crate::mod_shims::oracle_source("CodecCalls")).unwrap();
    assert!(
        cmd("javac")
            .args(["-proc:none", "CodecCalls.java"])
            .status()
            .unwrap()
            .success()
    );
    let stock = cmd("java")
        .args(["-Xmx512m", "CodecCalls"])
        .args(&methods)
        .output()
        .unwrap();
    let output = String::from_utf8(stock.stdout).unwrap();
    assert!(
        stock.status.success(),
        "{output} {}",
        String::from_utf8_lossy(&stock.stderr)
    );
    let bytes = fs::read(dir.join("CodecCalls.class")).unwrap();
    classes.push(fs::read(dir.join("CodecCalls$ThrowingList.class")).unwrap());
    fs::remove_dir_all(&dir).unwrap();

    let platform = Arc::new(PlatformClassIndex::from_jars(libs.clone()));
    // Fresh loaders matter. An earlier DFU call or List.size() otherwise
    // warms up the exact classes whose cold lookup is under test.
    for method in methods {
        assert!(
            output.lines().any(|line| line == format!("{method}=1")),
            "{output}"
        );
        let mut loader = ModClassLoader::new();
        let (mut count, state) = register_default_mod_shims_with_state(&mut loader);
        if method.starts_with("text") {
            // Construction-only trial. Real trusted stream accounting is still
            // missing, so these adapters must never enter regular dispatch.
            for (name, registries) in [
                ("fromCodecWithRegistriesTrusted", true),
                ("fromCodecTrusted", false),
            ] {
                reg(
                    &mut loader,
                    &state,
                    &mut count,
                    "net/minecraft/network/codec/ByteBufCodecs",
                    name,
                    "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/network/codec/StreamCodec;",
                    move |state, rt, args| {
                        let source = recv_handle(args)?;
                        let mut st = lock(state);
                        let codec =
                            alloc_stream_codec(rt, &mut st, StreamCodecData::FromCodec(source.0));
                        if registries {
                            st.object_props
                                .entry(codec.as_ref().unwrap().0)
                                .or_default()
                                .insert("with_registries".into(), JValue::I32(1));
                        }
                        Ok(Some(codec))
                    },
                );
            }
        }
        if method.starts_with("text") {
            let mut text_inputs = libs.clone();
            text_inputs.push(game.clone());
            loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(text_inputs)));
        } else {
            loader.set_platform_index(platform.clone());
        }
        loader.capture_platform_init_errors();
        bind_platform_codecs(&mut loader).unwrap();
        if method == "textRoundTrip" {
            // The stock text codec needs the complete component tree. A
            // flattened chat string cannot supply styles and siblings.
            for owner in [
                "net/minecraft/network/chat/Component",
                "net/minecraft/network/chat/MutableComponent",
            ] {
                loader
                    .define_class_bytes(&named.load_class_bytes(owner).unwrap())
                    .unwrap();
            }
        }
        for class in &classes {
            loader.define_class_bytes(class).unwrap();
        }
        loader.define_class_bytes(&bytes).unwrap();
        let mut rt = McRuntime::new();
        let result = loader.invoke_static("CodecCalls", method, "()I", &[], &mut rt);
        assert_eq!(
            result,
            Ok(Some(JValue::I32(1))),
            "{method}: {:?}",
            loader.platform_init_errors()
        );
        assert!(
            loader.platform_init_errors().is_empty(),
            "{method}: {:?}",
            loader.platform_init_errors()
        );
    }
}
