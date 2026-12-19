use horizon_mmt_runtime::dispatch::{ClassLoadError, ClientMethods, JValue};
use std::path::Path;
use std::process::Command;

const CLIENT: &str =
    r#"{"entrypoints":{"client":[{"adapter":"default","value":"probe.Dispatch"}]}}"#;
const COMMON: &str = r#"{"entrypoints":{"main":["probe.Dispatch$Common"]}}"#;

fn command(dir: &Path, tool: &str, args: &[&str]) -> String {
    let out = Command::new(tool)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{tool}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn snapshot(methods: &mut ClientMethods) -> i32 {
    match methods.invoke_static("probe/Dispatch", "snapshot", "()I", &[]) {
        Ok(Some(JValue::I32(n))) => n,
        other => panic!("unexpected snapshot: {other:?}"),
    }
}

#[test]
fn reject_unavailable_adapters_before_initialization() {
    fn assert_send<T: Send>() {}
    assert_send::<ClientMethods>();
    let metadata = r#"{"entrypoints":{"main":["missing.First"],"client":[{"adapter":"unknown","value":"x"}]}}"#;
    let result = ClientMethods::start("fabric", [(Path::new("missing.jar"), Some(metadata))]);
    assert!(matches!(result, Err(e) if e.contains("adapter unknown")));
}

#[test]
fn mixed_frames_follow_java_across_two_jars() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-dispatch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("Dispatch.java"), include_str!("Dispatch.java")).unwrap();
    command(&dir, "javac", &["-d", ".", "Dispatch.java"]);
    command(&dir, "jar", &["cf", "client.jar", "probe/Dispatch.class"]);
    command(
        &dir,
        "jar",
        &[
            "cf",
            "common.jar",
            "probe/Dispatch$Common.class",
            "probe/Provider.class",
        ],
    );
    let oracle = command(&dir, "java", &["-cp", ".", "probe.Dispatch"]);
    let client = dir.join("client.jar");
    let common = dir.join("common.jar");
    let jars = [
        (client.as_path(), Some(CLIENT)),
        (common.as_path(), Some(COMMON)),
    ];
    let mut methods = ClientMethods::start("fabric", jars).unwrap();
    let first = snapshot(&mut methods);
    assert_eq!(first, 31 * 22 + 11 + 13);
    let mut observed = vec![first.to_string()];
    let receiver = methods.construct("probe/Dispatch", "()V", &[]).unwrap();
    for x in [7, 0, -1, 0, i32::MIN] {
        let args = [JValue::I32(x)];
        let caught = methods
            .invoke_virtual(receiver, "update", "(I)I", &args)
            .unwrap();
        let Some(JValue::I32(n)) = caught else {
            panic!("missing return")
        };
        observed.push(format!("{n} {}", snapshot(&mut methods)));
        let raw = match methods.invoke_static("probe/Provider", "write", "(I)I", &args) {
            Ok(Some(JValue::I32(n))) => n.to_string(),
            Err(ClassLoadError::JavaException { class, .. }) => class,
            other => panic!("unexpected result: {other:?}"),
        };
        observed.push(format!("{raw} {}", snapshot(&mut methods)));
    }
    assert_eq!(observed, oracle.lines().collect::<Vec<_>>());
    let (_, hits, misses) = methods.stats();
    assert_eq!(
        methods.invoke_static("probe/Provider", "safe", "(I)I", &[JValue::I32(9)]),
        Ok(Some(JValue::I32(28)))
    );
    assert_eq!(methods.stats().1, hits + 1);
    let thrown = methods.invoke_static("probe/Provider", "divide", "(I)I", &[JValue::I32(0)]);
    assert!(matches!(
        thrown,
        Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/ArithmeticException"
    ));
    assert_eq!(methods.stats().2, misses + 1);
    assert_eq!(
        snapshot(&mut ClientMethods::start("fabric", jars).unwrap()),
        first
    );

    // Same directory, but the provider was excluded from the session.
    let missing = ClientMethods::start("fabric", [jars[0]]);
    assert!(matches!(missing, Err(e) if e.contains("probe/Provider")));
    let server = r#"{"environment":"server","entrypoints":{"main":["missing.First"]}}"#;
    let excluded = ClientMethods::start("fabric", [jars[0], (common.as_path(), Some(server))]);
    assert!(matches!(excluded, Err(e) if e.contains("probe/Provider")));
    std::fs::remove_dir_all(dir).unwrap();
}
