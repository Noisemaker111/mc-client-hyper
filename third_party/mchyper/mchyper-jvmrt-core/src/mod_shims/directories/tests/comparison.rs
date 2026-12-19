//! Runs the same callers on the pinned JDK against a real temporary folder
//! and in the interpreter against the in-memory namespace.
use super::*;
use crate::platform_loader::PlatformClassIndex;
use std::{env, fs, process::Command};

const SOURCES: [&str; 2] = ["ChannelCalls", "PinnedCalls"];

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

#[test]
#[ignore = "set MCHYPER_JDK and MCHYPER_CONSTRUCTOR_RUN to the pinned Windows JDK 21 run"]
fn isolated_channels_match_selected_jdk_and_pinned_callers() {
    let home = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
    let run = PathBuf::from(env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let rows = |name: &str| -> Vec<(String, PathBuf)> {
        fs::read_to_string(run.join(name))
            .unwrap()
            .lines()
            .map(|row| {
                let (key, rest) = row.split_once('\t').unwrap();
                (
                    key.to_owned(),
                    PathBuf::from(rest.rsplit('\t').next().unwrap()),
                )
            })
            .collect()
    };
    // TerraBlender configures itself in its static initializer. YungsApi's
    // JSON helper writes the configuration of YUNG's structure mods.
    let inputs = rows("inputs.tsv");
    let jars: Vec<_> = ["105", "111"]
        .map(|index| inputs.iter().find(|(i, _)| i == index).unwrap().1.clone())
        .into();
    assert!(jars[0].to_string_lossy().contains("TerraBlender"));
    assert!(jars[1].to_string_lossy().contains("YungsApi"));
    // The game jar resolves YungsApi's class constants.
    let libraries: Vec<_> = rows("libraries.tsv")
        .into_iter()
        .chain(rows("declarations.tsv"))
        .map(|(_, path)| path)
        .collect();
    let classpath = env::join_paths(
        jars.iter()
            .chain(&libraries)
            .filter(|path| path.extension().is_some_and(|e| e == "jar")),
    )
    .unwrap();
    let dir = env::temp_dir().join(format!("mchyper-channels-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let root = dir.join("root");
    fs::create_dir_all(root.join("config")).unwrap();
    fs::create_dir_all(root.join("mods")).unwrap();
    let tool = |name: &str| {
        let mut cmd = Command::new(
            home.join("bin")
                .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
        );
        cmd.current_dir(&dir);
        cmd
    };
    for class in SOURCES {
        fs::write(dir.join(format!("{class}.java")), oracle_source(class)).unwrap();
    }
    let compiled = tool("javac")
        .args(["-proc:none", "-cp"])
        .arg(&classpath)
        .args(SOURCES.map(|class| format!("{class}.java")))
        .status()
        .unwrap();
    assert!(compiled.success());
    let mut expected = Vec::new();
    let mut runtime_classpath = std::ffi::OsString::from(".");
    runtime_classpath.push(if cfg!(windows) { ";" } else { ":" });
    runtime_classpath.push(&classpath);
    for class in SOURCES {
        let output = tool("java")
            .args(["-Dstdout.encoding=UTF-8", "-cp"])
            .arg(&runtime_classpath)
            .arg(class)
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for line in String::from_utf8(output.stdout).unwrap().lines() {
            let (method, result) = line.split_once('\t').unwrap();
            expected.push((class, method.to_owned(), result.to_owned()));
        }
    }
    let stock = |method: &str| &expected.iter().find(|(_, m, _)| m == method).unwrap().2;
    // Failing controls in stock Java.
    assert!(stock("seeked").contains("NonWritableChannelException"));
    assert_eq!(
        stock("ordered"),
        "BBAaazfivesixfourone|writtenBBAaazfivesixfourone|writtenzBBaAaonefivefoursix|written"
    );
    assert!(stock("terrablender").contains("|WritingException<AccessDeniedException|"));
    assert!(stock("yungs").ends_with("|NoSuchFileException"));
    let classes: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "class"))
        .map(|path| fs::read(path).unwrap())
        .collect();
    // Remove the stock files so the interpreter cannot see any of them.
    fs::remove_dir_all(&dir).unwrap();

    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    loader.capture_platform_init_errors();
    loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(libraries)));
    loader.set_application_index(Arc::new(PlatformClassIndex::from_jars(jars)));
    for bytes in &classes {
        loader.define_class_bytes(bytes).unwrap();
    }
    loader.use_isolated_game_directory(root.clone());
    let mut rt = McRuntime::new();
    let mut failures = Vec::new();
    for (class, method, stock) in &expected {
        let arg = JValue::Ref(rt.heap.alloc_string(root.to_str().unwrap()));
        let result = loader.invoke_static(
            class,
            method,
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[arg],
            &mut rt,
        );
        match result {
            Ok(Some(value)) if heap_string(&rt, value).is_some() => {
                let actual = escape(&heap_string(&rt, value).unwrap());
                if &actual != stock {
                    failures.push(format!("{method}: {actual:?} expected {stock:?}"));
                }
            }
            other => failures.push(format!("{method}: {other:?}")),
        }
    }
    assert!(!dir.exists(), "the interpreter wrote to the host");
    assert!(
        failures.is_empty(),
        "{}\n{:?}",
        failures.join("\n"),
        loader.platform_init_errors()
    );
    let st = lock(&state);
    for name in [
        "terrablender.toml",
        "yungs.json",
        "written.toml",
        "seek.bin",
    ] {
        assert!(
            st.directories
                .size_of(&root.join("config").join(name))
                .is_some(),
            "{name}"
        );
    }
}
