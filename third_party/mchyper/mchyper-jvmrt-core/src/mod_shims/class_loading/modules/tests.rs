use super::*;
use crate::platform_loader::{PlatformClassIndex, discover_jmods_dir};
use std::{fs, process::Command};

#[test]
#[ignore = "compares the installed JDK 21 with the runtime"]
fn module_lookup_and_locale_match_java() {
    let jmods = discover_jmods_dir().expect("select the JDK 21 installation with JAVA_HOME");
    let bin = jmods.parent().unwrap().join("bin");
    let dir = std::env::temp_dir().join(format!("mchyper-modules-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("ModuleCalls.java"), oracle_source("ModuleCalls")).unwrap();
    let run = |tool, args: &[&str]| {
        let output = Command::new(bin.join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)))
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    run("javac", &["ModuleCalls.java"]);
    let stock = run("java", &["-cp", ".", "ModuleCalls"]);
    assert_eq!(
        stock.lines().collect::<Vec<_>>(),
        ["java.base", "1,234.50", "1,234.50", "ok", "ac"]
    );
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
        jmods.join("java.base.jmod"),
    ])));
    loader.capture_platform_init_errors();
    for name in [
        "ModuleCalls.class",
        "ModuleCalls$Contract.class",
        "ModuleCalls$Kind.class",
        "ModuleCalls$Kind$1.class",
        "ModuleCalls$Lazy.class",
    ] {
        loader
            .define_class_bytes(&fs::read(dir.join(name)).unwrap())
            .unwrap();
        fs::remove_file(dir.join(name)).unwrap();
    }
    fs::remove_file(dir.join("ModuleCalls.java")).unwrap();
    fs::remove_dir(dir).unwrap();
    let mut rt = McRuntime::new();
    for (method, expected) in ["lookup", "root", "english", "modifiers", "builder"]
        .into_iter()
        .zip(stock.lines())
    {
        let result =
            loader.invoke_static("ModuleCalls", method, "()Ljava/lang/String;", &[], &mut rt);
        let got = result
            .as_ref()
            .ok()
            .and_then(|v| v.and_then(JValue::as_ref))
            .and_then(|h| rt.heap.java_string(h).ok());
        assert_eq!(
            got,
            Some(expected),
            "{method}: {result:?} {:?}",
            loader.platform_init_errors()
        );
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }
}
