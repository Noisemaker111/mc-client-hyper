//! Compare the same Java bytecode on Microsoft JDK 21 and the isolated loader.
use super::*;
use crate::platform_loader::PlatformClassIndex;
use std::{env, fs, path::PathBuf, process::Command};

#[test]
#[ignore = "set MCHYPER_JDK and MCHYPER_CONSTRUCTOR_RUN to the pinned Windows JDK 21 run"]
fn paths_match_windows_jdk_and_legacy_config_caller() {
    let home = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
    let run = PathBuf::from(env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let manifest = fs::read_to_string(run.join("inputs.tsv")).unwrap();
    let caller = manifest
        .lines()
        .find_map(|row| {
            row.strip_prefix(
                "301\t792672a26e6f301916d2e234ca90311a3d9bc4ca2681fb2e4b967b07a97f0554\t",
            )
        })
        .expect("expected the pinned LegacyConfigPaths caller");
    let base = home.join("jmods/java.base.jmod");
    assert!(
        fs::read_to_string(run.join("libraries.tsv"))
            .unwrap()
            .lines()
            .any(|row| row
                .strip_prefix("ac2ca58dc79698741816ed5db6ce50e489852c7d5d05cffcbfcf5315e029fb80\t")
                .is_some_and(|path| std::path::Path::new(path) == base))
    );
    let root = env::temp_dir().join(format!("mchyper-paths-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("config")).unwrap();
    fs::create_dir(root.join("mods")).unwrap();
    fs::write(root.join("PathCalls.java"), crate::mod_shims::oracle_source("PathCalls")).unwrap();
    let compile = Command::new(home.join("bin/javac"))
        .current_dir(&root)
        .args(["-proc:none", "-cp", caller, "PathCalls.java"])
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let stock = Command::new(home.join("bin/java"))
        .current_dir(&root)
        .args([
            "-Dstdout.encoding=UTF-8",
            "-cp",
            &format!(".;{caller}"),
            "PathCalls",
        ])
        .output()
        .unwrap();
    assert!(
        stock.status.success(),
        "{}",
        String::from_utf8_lossy(&stock.stderr)
    );
    let stdout = String::from_utf8(stock.stdout).unwrap();
    let expected: Vec<_> = stdout.lines().collect();
    assert_eq!(expected.len(), 4);
    assert!(expected[0].starts_with(":true:true|:false:true|"));
    assert_eq!(
        expected[1],
        root.join("config").join("test.ini").to_str().unwrap()
    );
    assert!(expected[2].contains(r"\config\Saved.txt|proof|false|"));
    assert!(expected[3].contains("NoSuchFileException:"));
    assert!(expected[3].contains("FileSystemException:"));
    assert!(expected[3].ends_with("null-array|null-option"));

    let mut loader = ModClassLoader::new();
    register_default_mod_shims_with_state(&mut loader);
    loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![base])));
    loader.set_application_index(Arc::new(PlatformClassIndex::from_jars(vec![caller.into()])));
    for class in ["PathCalls", "FileCalls"] {
        loader
            .define_class_bytes(&fs::read(root.join(format!("{class}.class"))).unwrap())
            .unwrap();
    }
    // Even a successful lookup must be independent of the stock files.
    fs::remove_dir_all(&root).unwrap();
    loader.use_isolated_game_directory(root.clone());
    let mut rt = McRuntime::new();
    let mut errors = Vec::new();
    for ((class, method), want) in [
        ("PathCalls", "lexical"),
        ("PathCalls", "legacy"),
        ("FileCalls", "lookup"),
        ("FileCalls", "failures"),
    ]
    .into_iter()
    .zip(expected)
    {
        let result = loader.invoke_static(class, method, "()Ljava/lang/String;", &[], &mut rt);
        match result {
            Ok(Some(v)) if heap_string(&rt, v).as_deref() == Some(want) => {}
            Ok(Some(v)) => errors.push(format!(
                "{method}: {:?} expected {want}",
                heap_string(&rt, v)
            )),
            other => errors.push(format!("{method}: {other:?}")),
        }
    }
    assert!(!root.exists(), "interpreter touched the host namespace");
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
