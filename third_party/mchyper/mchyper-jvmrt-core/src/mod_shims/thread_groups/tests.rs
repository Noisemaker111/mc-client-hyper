use super::*;
use crate::platform_loader::PlatformClassIndex;
use std::{fs, path::PathBuf, process::Command};

#[test]
fn no_jdk_no_current_thread() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    assert!(matches!(
        loader.invoke_static(THREAD, "currentThread", CURRENT, &[], &mut rt),
        Err(ClassLoadError::ClassNotFound(class)) if class == GROUP
    ));
}

const SOURCE: &str = r#"
import net.neoforged.fml.util.thread.SidedThreadGroups;

public class GroupCalls {
    static int attached() {
        Thread t = Thread.currentThread();
        ThreadGroup g = t.getThreadGroup(), root = g.getParent();
        if (Thread.currentThread() != t || t.getThreadGroup() != g || root.getParent() != null
            || !t.getName().equals("main") || !g.getName().equals("main") || t.getName() == g.getName()
            || !root.getName().equals("system") || t.isDaemon() || t.isVirtual()
            || t.getState() != Thread.State.RUNNABLE || t.threadId() != 1) return -1;
        return 10000 * t.getPriority() + 100 * g.getMaxPriority() + root.getMaxPriority();
    }
    static int sided() {
        ThreadGroup main = Thread.currentThread().getThreadGroup();
        ThreadGroup a = SidedThreadGroups.CLIENT, b = SidedThreadGroups.SERVER;
        if (a == b || a.getParent() != main || b.getParent() != main
            || !a.getName().equals("CLIENT") || !b.getName().equals("SERVER")) return -1;
        return 100 * a.getMaxPriority() + b.getMaxPriority();
    }
    static int capped() {
        ThreadGroup parent = new ThreadGroup("outer");
        parent.setMaxPriority(3);
        ThreadGroup child = new ThreadGroup(parent, "inner");
        if (child.getParent() != parent || !parent.parentOf(child)) return -1;
        return 100 * child.getMaxPriority() + parent.getParent().getMaxPriority();
    }
    public static void main(String[] args) {
        System.out.println(attached());
        System.out.println(sided());
        System.out.println(capped());
    }
}
"#;

#[test]
#[ignore = "requires MCHYPER_CONSTRUCTOR_RUN with verified JDK 21 and FML"]
fn groups_match_selected_jdk() {
    let run = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let manifest = fs::read_to_string(run.join("libraries.tsv")).unwrap();
    let library = |hashes: &[&str]| {
        manifest
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find_map(|(sha, path)| hashes.contains(&sha).then(|| PathBuf::from(path)))
            .unwrap()
    };
    let base = library(&["ac2ca58dc79698741816ed5db6ce50e489852c7d5d05cffcbfcf5315e029fb80"]);
    let fml = library(&[
        "8390398e67df23e72d85ed809685be2752c8ec545b7cbb6ad4b70fdc81e4dcd4",
        "182fcee7ed6e2be4c815bd08d2c766d355c58ab1e227b6ffd84ed26a0f71b6d6",
    ]);
    let bin = base.parent().unwrap().parent().unwrap().join("bin");
    let dir = std::env::temp_dir().join(format!("mchyper-groups-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("GroupCalls.java"), SOURCE).unwrap();
    let cp = std::env::join_paths([&dir, &fml]).unwrap();
    let run = |tool: &str, arg: &str| {
        let out = Command::new(bin.join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)))
            .current_dir(&dir)
            .arg("-cp")
            .arg(&cp)
            .arg(arg)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    run("javac", "GroupCalls.java");
    let stock: Vec<i32> = run("java", "GroupCalls")
        .lines()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(stock, [51010, 1010, 310]);
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let index = Arc::new(PlatformClassIndex::from_jars(vec![base, fml]));
    loader.set_platform_index(index.clone());
    loader.capture_platform_init_errors();
    loader
        .define_class_bytes(&fs::read(dir.join("GroupCalls.class")).unwrap())
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    let mut rt = McRuntime::new();
    for (method, expected) in ["attached", "sided", "capped"].into_iter().zip(stock) {
        let result = loader.invoke_static("GroupCalls", method, "()I", &[], &mut rt);
        assert_eq!(
            result,
            Ok(Some(JValue::I32(expected))),
            "{method} {:?}",
            loader.platform_init_errors()
        );
        assert_eq!(loader.platform_init_errors(), &[]);
    }

    const INNOCUOUS: &str = "jdk/internal/misc/InnocuousThread";
    loader.ensure_initialized(INNOCUOUS, &mut rt).unwrap();
    assert_eq!(loader.platform_init_errors(), &[]);
    let innocuous = loader
        .get_static(INNOCUOUS, "INNOCUOUSTHREADGROUP")
        .unwrap()
        .as_ref()
        .unwrap();
    let thread = loader
        .invoke_static(THREAD, "currentThread", CURRENT, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    let mut group = |obj, method| {
        loader
            .invoke_virtual(obj, method, "()Ljava/lang/ThreadGroup;", &[], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap()
    };
    let main = group(thread, "getThreadGroup");
    let root = group(main, "getParent");
    assert_ne!(innocuous, main);
    assert_eq!(group(innocuous, "getParent"), root);
    assert_eq!(loader.platform_init_errors(), &[]);

    let unrelated = loader.new_instance("java/lang/Object", &mut rt).unwrap();
    for (name, desc) in [("checkAccess", "()V"), ("getMaxPriority", "()I")] {
        assert!(matches!(
            loader.invoke_virtual(unrelated, name, desc, &[], &mut rt),
            Err(ClassLoadError::MethodNotFound(_))
        ));
    }

    // Fail during attachment, after publication for the recursive currentThread call.
    // Both calls must surface the original exception, never a half-built thread.
    let mut broken = ModClassLoader::new();
    register_default_mod_shims(&mut broken);
    broken.set_platform_index(index);
    let mut rt = McRuntime::new();
    let exception = broken.implicit_exception("java/lang/SecurityException", &mut rt);
    let error = exception.clone();
    broken.register_context_shim(
        THREAD,
        "<init>",
        GROUP_NAME,
        Arc::new(move |_, _, _| Err(error.clone())),
    );
    for method in ["currentThread", "currentCarrierThread"] {
        assert_eq!(
            broken.invoke_static(THREAD, method, CURRENT, &[], &mut rt),
            Err(exception.clone())
        );
    }
}

#[test]
#[ignore = "requires MCHYPER_CONSTRUCTOR_RUN with verified JDK 21 and FML"]
fn priority_and_tid_match_selected_jdk() {
    let run = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let manifest = fs::read_to_string(run.join("libraries.tsv")).unwrap();
    let library = |hashes: &[&str]| {
        manifest
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find_map(|(sha, path)| hashes.contains(&sha).then(|| PathBuf::from(path)))
            .unwrap()
    };
    let base = library(&["ac2ca58dc79698741816ed5db6ce50e489852c7d5d05cffcbfcf5315e029fb80"]);
    let fml = library(&[
        "8390398e67df23e72d85ed809685be2752c8ec545b7cbb6ad4b70fdc81e4dcd4",
        "182fcee7ed6e2be4c815bd08d2c766d355c58ab1e227b6ffd84ed26a0f71b6d6",
    ]);
    let bin = base.parent().unwrap().parent().unwrap().join("bin");
    let dir = std::env::temp_dir().join(format!("mchyper-threadprio-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    const SRC: &str = r#"
public class ThreadCalls {
    static int carrier() {
        Thread t = Thread.currentThread();
        int before = t.getPriority();
        t.setPriority(7);
        int raised = t.getPriority();
        t.setPriority(5);
        return before * 100 + raised * 10 + t.getPriority();
    }
    static int ids() {
        Thread a = new Thread();
        Thread b = new Thread();
        if (a.getName().startsWith("Thread-") && b.getName().startsWith("Thread-")
            && a.threadId() != b.threadId() && a.threadId() > 1 && b.threadId() > a.threadId()) return 1;
        return 0;
    }
    static int inherited() {
        ThreadGroup g = new ThreadGroup("prio");
        g.setMaxPriority(3);
        Thread t = new Thread(g, "worker");
        return t.getPriority() * 100 + g.getMaxPriority() * 10 + (t.isAlive() ? 1 : 0);
    }
    public static void main(String[] args) {
        System.out.println(carrier());
        System.out.println(ids());
        System.out.println(inherited());
    }
}
"#;
    fs::write(dir.join("ThreadCalls.java"), SRC).unwrap();
    let cp = std::env::join_paths([&dir, &fml]).unwrap();
    let run_cmd = |tool: &str, arg: &str| {
        let mut cmd = Command::new(bin.join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)));
        cmd.current_dir(&dir).arg("-cp").arg(&cp);
        cmd.arg(arg);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{tool} failed\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    run_cmd("javac", "ThreadCalls.java");
    let stock: Vec<i32> = run_cmd("java", "ThreadCalls")
        .lines()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(stock, [575, 1, 330]);

    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let index = Arc::new(PlatformClassIndex::from_jars(vec![base.clone(), fml]));
    loader.set_platform_index(index.clone());
    loader.capture_platform_init_errors();
    loader
        .define_class_bytes(&fs::read(dir.join("ThreadCalls.class")).unwrap())
        .unwrap();
    let mut rt = McRuntime::new();
    for (method, expected) in ["carrier", "ids", "inherited"]
        .into_iter()
        .zip(stock.clone())
    {
        let result = loader.invoke_static("ThreadCalls", method, "()I", &[], &mut rt);
        assert_eq!(
            result,
            Ok(Some(JValue::I32(expected))),
            "{method} {:?}",
            loader.platform_init_errors()
        );
    }

    // CleanerFactory path: InnocuousThread.newSystemThread sets priority via setPriority0.
    const INNOCUOUS: &str = "jdk/internal/misc/InnocuousThread";
    loader.ensure_initialized(INNOCUOUS, &mut rt).unwrap();
    let innocuous_group = loader
        .get_static(INNOCUOUS, "INNOCUOUSTHREADGROUP")
        .unwrap()
        .as_ref()
        .unwrap();
    let thread = loader
        .invoke_static(THREAD, "currentThread", CURRENT, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    fn group_of(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        obj: ObjHandle,
        method: &str,
    ) -> ObjHandle {
        loader
            .invoke_virtual(obj, method, "()Ljava/lang/ThreadGroup;", &[], rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap()
    }
    let main_group = group_of(&mut loader, &mut rt, thread, "getThreadGroup");
    let root = group_of(&mut loader, &mut rt, main_group, "getParent");
    let innocuous_parent = group_of(&mut loader, &mut rt, innocuous_group, "getParent");
    assert_eq!(innocuous_parent, root);

    let name = JValue::Ref(rt.heap.alloc_string("probe".to_owned()));
    let probe = loader
        .invoke_static(
            INNOCUOUS,
            "newSystemThread",
            "(Ljava/lang/String;Ljava/lang/Runnable;I)Ljava/lang/Thread;",
            &[name, JValue::Null, JValue::I32(7)],
            &mut rt,
        )
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    let probe_priority = loader
        .invoke_virtual(probe, "getPriority", "()I", &[], &mut rt)
        .unwrap();
    assert_eq!(probe_priority, Some(JValue::I32(7)));
    let probe_name = loader
        .invoke_virtual(probe, "getName", "()Ljava/lang/String;", &[], &mut rt)
        .unwrap()
        .unwrap();
    let probe_name = match probe_name {
        JValue::Ref(h) => rt.heap.java_string(h).ok().map(str::to_owned),
        _ => None,
    };
    assert_eq!(probe_name.as_deref(), Some("probe"));
    let probe_alive = loader
        .invoke_virtual(probe, "isAlive", "()Z", &[], &mut rt)
        .unwrap();
    assert_eq!(probe_alive, Some(JValue::I32(0)));
    let probe_group = group_of(&mut loader, &mut rt, probe, "getThreadGroup");
    assert_eq!(probe_group, innocuous_group);

    // Negative control: object methods do not leak through virtual dispatch.
    let unrelated = loader.new_instance("java/lang/Object", &mut rt).unwrap();
    assert!(matches!(
        loader.invoke_virtual(
            unrelated,
            "setPriority0",
            "(I)V",
            &[JValue::I32(5)],
            &mut rt
        ),
        Err(ClassLoadError::MethodNotFound(_))
    ));

    let blocking = loader
        .platform_init_errors()
        .iter()
        .filter(|(class, message)| {
            matches!(
                class.as_str(),
                "java/lang/Thread$ThreadIdentifiers" | "jdk/internal/ref/CleanerFactory"
            ) || message.contains("setPriority0")
                || message.contains("getNextThreadIdOffset")
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        blocking,
        Vec::<(String, String)>::new(),
        "all init errors: {:?}",
        loader.platform_init_errors()
    );

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn isolated_thread_counters_refuse_unknown_addresses() {
    for _ in 0..2 {
        let state = Arc::new(Mutex::new(ShimState::default()));
        assert!(atomic_add(&state, 0, 1).is_err());
        assert_eq!(
            atomic_add(&state, THREAD_ID_OFFSET, 1).unwrap(),
            Some(JValue::I64(2))
        );
        assert_eq!(
            atomic_add(&state, THREAD_ID_OFFSET, 1).unwrap(),
            Some(JValue::I64(3))
        );
    }
}
