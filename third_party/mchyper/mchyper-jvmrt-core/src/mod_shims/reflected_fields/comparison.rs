//! Replay the same compiled bytecode on stock Java and the interpreter.
use super::*;
use std::{env, fs, path::PathBuf, process::Command};

fn compare(
    main: &str,
    source: &str,
    classes: &[&str],
    probes: &[(&str, i32)],
    jar: Option<PathBuf>,
) {
    let home = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
    let dir = env::temp_dir().join(format!("mchyper-{main}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = |name: &str, args: &[&str]| {
        let output = Command::new(
            home.join("bin")
                .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
        )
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
    if let Some(jar) = jar {
        run(
            "jar",
            &[
                "xf",
                jar.to_str().unwrap(),
                "tschipp/carryon/config/PropertyData.class",
                "tschipp/carryon/config/AnnotationData.class",
            ],
        );
    }
    let file = format!("{main}.java");
    fs::write(dir.join(&file), source).unwrap();
    run("javac", &["-proc:none", "-cp", ".", &file]);
    let stock = run("java", &["-cp", ".", main]);
    let results: Vec<i32> = stock.lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(results, probes.iter().map(|(_, n)| *n).collect::<Vec<_>>());
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    loader.capture_platform_init_errors();
    for name in classes
        .iter()
        .copied()
        .chain(probes.iter().map(|(name, _)| *name))
    {
        loader
            .define_class_bytes(&fs::read(dir.join(format!("{name}.class"))).unwrap())
            .unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
    let mut rt = McRuntime::new();
    for ((caller, _), expected) in probes.iter().zip(results) {
        let result = loader.invoke_static(caller, "probe", "()I", &[], &mut rt);
        assert_eq!(result, Ok(Some(JValue::I32(expected))), "{caller}");
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }
}

#[test]
#[ignore = "requires MCHYPER_JDK pointing at the selected JDK 21"]
fn field_access_matches_selected_jdk() {
    compare(
        "FieldProbe",
        &crate::mod_shims::oracle_source("FieldProbe"),
        &["Limit", "Label", "Options", "Child", "Registry", "Locked"],
        &[
            ("ReadConfig", 99),
            ("WriteConfig", 59),
            ("BadWrites", 11),
            ("ScanConfig", 23),
        ],
        None,
    );
}

#[test]
#[ignore = "requires MCHYPER_JDK and MCHYPER_CARRYON (ocIasV archive 40)"]
fn property_data_matches_selected_jdk() {
    compare(
        "CarryProbe",
        &crate::mod_shims::oracle_source("CarryProbe"),
        &[
            "tschipp/carryon/config/AnnotationData",
            "tschipp/carryon/config/PropertyData",
        ],
        &[("CarryProbe", 37)],
        Some(env::var_os("MCHYPER_CARRYON").unwrap().into()),
    );
}
