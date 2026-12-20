use super::*;
use crate::platform_loader::PlatformClassIndex;
use std::{fs, path::PathBuf, process::Command};

#[test]
fn preview_requires_a_valid_explicit_release() {
    assert!(!ModClassLoader::new().preview_enabled());
    assert!(ModClassLoader::with_preview(11).is_err());
    assert!(ModClassLoader::with_preview(u16::MAX).is_err());
    assert!(ModClassLoader::with_preview(21).unwrap().preview_enabled());
}

#[test]
#[ignore = "requires the pinned Microsoft JDK 21 and MMT_ROOT"]
fn preview_matches_selected_jdk() {
    let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
    let dir = std::env::temp_dir().join(format!(
        "mchyper-preview-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let run = |tool: &str, args: &[&str]| {
        Command::new(
            home.join("bin")
                .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)),
        )
        .current_dir(&dir)
        .arg("--add-exports=java.base/jdk.internal.misc=ALL-UNNAMED")
        .args(args)
        .output()
        .unwrap()
    };
    fs::write(dir.join("PreviewCalls.java"), oracle_source("PreviewCalls")).unwrap();
    let compiler = run("javac", &["-proc:none", "PreviewCalls.java"]);
    assert!(
        compiler.status.success(),
        "{}",
        String::from_utf8_lossy(&compiler.stderr)
    );
    let file = dir.join("PreviewCalls.class");
    let mut bytes = fs::read(&file).unwrap();
    assert_eq!(&bytes[4..8], &[0, 0, 0, 65]);
    let platform = Arc::new(PlatformClassIndex::from_jars(vec![
        home.join("jmods/java.base.jmod"),
    ]));
    for enabled in [false, true] {
        let mut loader = if enabled {
            ModClassLoader::with_preview(21).unwrap()
        } else {
            ModClassLoader::new()
        };
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(platform.clone());
        loader.define_class_bytes(&bytes).unwrap();
        let stock = run(
            "java",
            if enabled {
                &["--enable-preview", "-cp", ".", "PreviewCalls"]
            } else {
                &["-cp", ".", "PreviewCalls"]
            },
        );
        assert!(
            stock.status.success(),
            "{}",
            String::from_utf8_lossy(&stock.stderr)
        );
        let result: i32 = String::from_utf8(stock.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(result, i32::from(enabled));
        let mut rt = McRuntime::new();
        assert_eq!(
            loader
                .invoke_static("PreviewCalls", "check", "()I", &[], &mut rt)
                .unwrap(),
            Some(JValue::I32(result))
        );
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }
    // Mark exactly the same compiled caller as using a preview feature.
    bytes[4..6].copy_from_slice(&u16::MAX.to_be_bytes());
    fs::write(&file, &bytes).unwrap();
    let denied = run("java", &["-cp", ".", "PreviewCalls"]);
    assert!(
        !denied.status.success()
            && String::from_utf8_lossy(&denied.stderr).contains("UnsupportedClassVersionError")
    );
    assert!(ModClassLoader::new().define_class_bytes(&bytes).is_err());
    assert!(
        run("java", &["--enable-preview", "-cp", ".", "PreviewCalls"])
            .status
            .success()
    );
    assert_eq!(
        ModClassLoader::with_preview(21)
            .unwrap()
            .define_class_bytes(&bytes)
            .unwrap(),
        "PreviewCalls"
    );
    bytes[7] -= 1;
    fs::write(&file, &bytes).unwrap();
    let wrong_release = run("java", &["--enable-preview", "-cp", ".", "PreviewCalls"]);
    assert!(
        !wrong_release.status.success()
            && String::from_utf8_lossy(&wrong_release.stderr)
                .contains("UnsupportedClassVersionError")
    );
    assert!(
        ModClassLoader::with_preview(21)
            .unwrap()
            .define_class_bytes(&bytes)
            .is_err()
    );
    fs::remove_dir_all(&dir).unwrap();
}
