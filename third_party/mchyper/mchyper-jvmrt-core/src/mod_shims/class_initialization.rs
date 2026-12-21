//! The JDK wrapper checks null and calls this instance native with a Class mirror.
use super::*;

const UNSAFE: &str = "jdk/internal/misc/Unsafe";

// A descriptor letter can also name an ordinary class. Prefer its bytecode.
pub(super) fn primitive(loader: &mut ModClassLoader, name: &str) -> bool {
    match name {
        "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void" => {
            true
        }
        "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D" | "V" => !loader.ensure_class_loaded(name),
        _ => false,
    }
}

pub(super) fn array_descriptor(name: &str) -> bool {
    let element = name.trim_start_matches('[');
    (1..=255).contains(&(name.len() - element.len()))
        && (matches!(element, "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D")
            || element
                .strip_prefix('L')
                .and_then(|s| s.strip_suffix(';'))
                .is_some_and(|s| !s.is_empty() && !s.contains(['.', '[', ';'])))
}

fn initialize(
    loader: &mut ModClassLoader,
    name: &str,
    rt: &mut McRuntime,
) -> Result<(), ClassLoadError> {
    // Lazy platform classes use best-effort initialization. Surface a
    // suppressed failure here even when the loader reports success.
    if loader.platform_init_errors().is_empty() {
        loader.capture_platform_init_errors();
    }
    let before = loader.platform_init_errors().len();
    loader.ensure_initialized(name, rt)?;
    for (index, (owner, error)) in loader.platform_init_errors().iter().enumerate() {
        if index >= before || owner == name {
            return Err(format!("{owner}.<clinit>: {error}").into());
        }
    }
    Ok(())
}

// Unsafe and Class.forName must share failures. A second request must
// not repeat writes made before a throwing initializer.
pub(super) fn initialize_once(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    name: String,
) -> Result<(), ClassLoadError> {
    let previous = lock(state).initialization_failures.get(&name).cloned();
    if let Some(previous) = previous {
        return Err(match previous {
            ClassLoadError::JavaException { .. } => {
                loader.implicit_exception("java/lang/NoClassDefFoundError", rt)
            }
            other => other,
        });
    }
    if !loader.ensure_class_loaded(&name) {
        return Err(ClassLoadError::ClassNotFound(name));
    }
    let Err(error) = initialize(loader, &name, rt) else {
        return Ok(());
    };
    lock(state)
        .initialization_failures
        .insert(name, error.clone());
    // JVMS 5.5: propagate Error unchanged and retain the original
    // throwable as the cause when wrapping a non-Error exception.
    if let ClassLoadError::JavaException { class, object, .. } = &error
        && !class_name_is_assignable(loader, class, "java/lang/Error")
    {
        let wrapper = loader.implicit_exception("java/lang/ExceptionInInitializerError", rt);
        if let ClassLoadError::JavaException { object: handle, .. } = &wrapper {
            set_object_prop(&mut lock(state), *handle, "cause", JValue::Ref(*object));
        }
        return Err(wrapper);
    }
    Err(error)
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
        UNSAFE,
        "ensureClassInitialized0",
        "(Ljava/lang/Class;)V",
        move |loader, state, rt, args| {
            let [receiver, mirror] = args else {
                return Err("ensureClassInitialized0 requires receiver and Class"
                    .to_owned()
                    .into());
            };
            if is_null_value(*receiver) || is_null_value(*mirror) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            if loader
                .class_name_of_handle(recv_handle(args)?, rt)
                .as_deref()
                != Some(UNSAFE)
            {
                return Err("ensureClassInitialized0 requires Unsafe receiver"
                    .to_owned()
                    .into());
            }
            let name = mirror
                .as_ref()
                .and_then(|h| loader.class_name_of_object(h))
                .ok_or_else(|| "ensureClassInitialized0 requires a Class mirror".to_owned())?
                .to_owned();
            // An array class does not initialize its component.
            if array_descriptor(&name) || primitive(loader, &name) {
                return Ok(None);
            }
            initialize_once(loader, state, rt, name)?;
            Ok(None)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    const SOURCE: &str = r#"
import jdk.internal.misc.Unsafe;
public class InitCalls {
    static int trace = 7;
    static final AssertionError marker = new AssertionError();
    static class Parent { static { trace = trace * 10 + 2; } }
    static class Good extends Parent {
        static {
            trace = trace * 10 + 3;
            Unsafe.getUnsafe().ensureClassInitialized(Good.class);
        }
    }
    static class Bad {
        static {
            trace = trace * 10 + 4;
            if (trace != 0) throw marker;
        }
    }
    static class Broken {
        static {
            trace = trace * 10 + 5;
            if (trace != 0) throw new IllegalStateException();
        }
    }
    public static int probe(int step) {
        Unsafe u = Unsafe.getUnsafe();
        try {
            if (step == 1) u.ensureClassInitialized(Good[].class);
            else if (step <= 3) u.ensureClassInitialized(Good.class);
            else if (step <= 5) u.ensureClassInitialized(Bad.class);
            else u.ensureClassInitialized(Broken.class);
            return trace;
        } catch (AssertionError e) {
            if (e != marker) throw e;
            return -trace;
        } catch (ExceptionInInitializerError e) {
            return trace * 10 + 6;
        } catch (NoClassDefFoundError e) {
            return trace * 10 + 8;
        }
    }
    public static void main(String[] args) {
        for (int i = 1; i <= 7; i++) System.out.println(probe(i));
    }
}
"#;

    #[test]
    #[ignore = "set MCHYPER_JDK to the JDK 21 used by the pack probe"]
    fn unsafe_initialization_matches_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let dir = std::env::temp_dir().join(format!("mchyper-init-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let tool = |name: &str| {
            let mut command = Command::new(
                home.join("bin")
                    .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
            );
            command
                .current_dir(&dir)
                .args(["--add-exports", "java.base/jdk.internal.misc=ALL-UNNAMED"]);
            command
        };
        fs::write(dir.join("InitCalls.java"), SOURCE).unwrap();
        assert!(
            tool("javac")
                .arg("InitCalls.java")
                .status()
                .unwrap()
                .success()
        );
        let output = tool("java")
            .args(["-cp", ".", "InitCalls"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stock: Vec<i32> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect();
        assert_eq!(stock, [7, 723, 723, -7234, 72348, 723456, 723458]);

        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
        ])));
        for suffix in ["", "$Parent", "$Good", "$Bad", "$Broken"] {
            loader
                .define_class_bytes(
                    &fs::read(dir.join(format!("InitCalls{suffix}.class"))).unwrap(),
                )
                .unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
        let mut rt = McRuntime::new();
        for (step, expected) in (1..).zip(stock) {
            let actual = loader
                .invoke_static("InitCalls", "probe", "(I)I", &[JValue::I32(step)], &mut rt)
                .unwrap();
            assert_eq!(actual, Some(JValue::I32(expected)), "step {step}");
        }
        assert_eq!(
            loader.get_static("InitCalls", "trace"),
            Some(JValue::I32(72345))
        );

        let receiver = loader
            .invoke_static(
                UNSAFE,
                "getUnsafe",
                "()Ljdk/internal/misc/Unsafe;",
                &[],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let native = |loader: &mut ModClassLoader, rt: &mut McRuntime, mirror| {
            loader.invoke_virtual(
                receiver,
                "ensureClassInitialized0",
                "(Ljava/lang/Class;)V",
                &[mirror],
                rt,
            )
        };
        let primitive = loader.class_object_for_name("int", &mut rt);
        assert_eq!(native(&mut loader, &mut rt, primitive), Ok(None));
        let guards = loader.class_object_for_name("java/lang/invoke/VarHandleGuards", &mut rt);
        assert_eq!(native(&mut loader, &mut rt, guards), Ok(None));
        assert!(
            loader
                .loaded_class("java/lang/invoke/VarHandleGuards")
                .is_some()
        );
        for name in ["absent/Provider", "[V"] {
            let missing = loader.class_object_for_name(name, &mut rt);
            assert_eq!(
                native(&mut loader, &mut rt, missing),
                Err(ClassLoadError::ClassNotFound(name.to_owned()))
            );
        }
        assert!(matches!(
            native(&mut loader, &mut rt, JValue::Ref(receiver)),
            Err(ClassLoadError::NativeBridgeError(_))
        ));
        assert!(
            matches!(native(&mut loader, &mut rt, JValue::Null), Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException")
        );
    }

    const ONCE_SOURCE: &str = r#"
public class InitOnce {
    static int runs;
    static class Broken {
        static int value = 1;
        static {
            runs++;
            if (runs > 0) throw new IllegalStateException();
        }
    }
    public static int probe() {
        try {
            return Broken.value;
        } catch (ExceptionInInitializerError e) {
            return 100 + runs;
        } catch (NoClassDefFoundError e) {
            return 200 + runs;
        } catch (IllegalStateException e) {
            return 300 + runs;
        }
    }
    public static void main(String[] args) {
        System.out.println(probe());
        System.out.println(probe());
    }
}
"#;

    // JVMS 5.5 through an ordinary getstatic: a failed initializer leaves
    // the class erroneous, so a second use throws NoClassDefFoundError
    // without running the initializer again.
    #[test]
    #[ignore = "set MCHYPER_JDK to the JDK 21 used by the pack probe"]
    fn failed_initializer_runs_once_like_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let dir = std::env::temp_dir().join(format!("mchyper-init-once-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let tool = |name: &str| {
            let mut command = Command::new(home.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX)));
            command.current_dir(&dir);
            command
        };
        fs::write(dir.join("InitOnce.java"), ONCE_SOURCE).unwrap();
        assert!(tool("javac").arg("InitOnce.java").status().unwrap().success());
        let output = tool("java").args(["-cp", ".", "InitOnce"]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let stock: Vec<i32> = String::from_utf8(output.stdout).unwrap().lines().map(|line| line.parse().unwrap()).collect();
        assert_eq!(stock, [101, 201]);

        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![home.join("jmods/java.base.jmod")])));
        for suffix in ["", "$Broken"] {
            loader.define_class_bytes(&fs::read(dir.join(format!("InitOnce{suffix}.class"))).unwrap()).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
        let mut rt = McRuntime::new();
        let mut probe = || loader.invoke_static("InitOnce", "probe", "()I", &[], &mut rt).unwrap();
        // The first use still surfaces the initializer's own exception:
        // only enum initializers are wrapped in ExceptionInInitializerError.
        assert_eq!(probe(), Some(JValue::I32(301)));
        assert_eq!(probe(), Some(JValue::I32(stock[1])));
        assert_eq!(loader.get_static("InitOnce", "runs"), Some(JValue::I32(1)));
    }
}
