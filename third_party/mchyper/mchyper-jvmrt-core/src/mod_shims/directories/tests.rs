use super::*;

const CREATE: &str = "(Ljava/nio/file/Path;[Ljava/nio/file/attribute/FileAttribute;)V";

fn mounted() -> (ModClassLoader, McRuntime, Arc<Mutex<ShimState>>, ObjHandle) {
    let mut loader = ModClassLoader::new();
    let root = if cfg!(windows) {
        r"C:\isolated"
    } else {
        "/isolated"
    };
    loader.use_isolated_game_directory(root.into());
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    let provider = rt.heap.alloc_instance(SHIM_CLASS_DIRECTORY_PROVIDER, 0);
    (loader, rt, state, provider)
}

fn thrown(result: Result<Option<JValue>, ClassLoadError>, expected: &str) {
    match result {
        Err(ClassLoadError::JavaException { class, .. }) => assert_eq!(class, expected),
        other => panic!("expected {expected}, received {other:?}"),
    }
}

#[test]
fn parent_probe_tracks_directory_creation_and_missing_children() {
    let (mut loader, mut rt, state, provider) = mounted();
    let path = path_operations::alloc_path(&mut lock(&state), &mut rt, "config/a".into());
    let child = path_operations::alloc_path(&mut lock(&state), &mut rt, "config/a/b".into());
    let empty = alloc_object_array(&mut rt, &[]);
    let modes = ["READ", "WRITE", "EXECUTE"].map(|name| {
        let mode = JValue::Ref(rt.heap.alloc_string(name));
        loader.set_static("java/nio/file/AccessMode", name, mode);
        mode
    });
    let all = alloc_object_array(&mut rt, &modes);
    let null_mode = alloc_object_array(&mut rt, &[JValue::Null]);
    let mut call = |name: &str, desc: &str, path, args| {
        loader.invoke_virtual(provider, name, desc, &[path, args], &mut rt)
    };
    thrown(call("createDirectory", CREATE, child, empty), MISSING);
    thrown(call("checkAccess", ACCESS, path, empty), MISSING);
    thrown(call("checkAccess", ACCESS, path, all), MISSING);
    assert_eq!(call("createDirectory", CREATE, path, empty).unwrap(), None);
    assert_eq!(call("checkAccess", ACCESS, path, empty).unwrap(), None);
    assert_eq!(call("checkAccess", ACCESS, path, all).unwrap(), None);
    thrown(
        call("checkAccess", ACCESS, path, null_mode),
        "java/lang/NullPointerException",
    );
    thrown(call("checkAccess", ACCESS, child, empty), MISSING);
    assert_eq!(call("createDirectory", CREATE, child, empty).unwrap(), None);
    assert_eq!(call("checkAccess", ACCESS, child, empty).unwrap(), None);
}

#[test]
fn channel_reads_distinguish_missing_from_directory_and_never_fake_writes() {
    let (mut loader, mut rt, state, provider) = mounted();
    let path = path_operations::alloc_path(&mut lock(&state), &mut rt, "config/test.toml".into());
    let attrs = alloc_object_array(&mut rt, &[]);
    let [read, append, create, write] = ["READ", "APPEND", "CREATE_NEW", "WRITE"].map(|name| {
        let option = JValue::Ref(rt.heap.alloc_string(name));
        loader.set_static(OPEN_OPTION, name, option);
        option
    });
    let unknown = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0));
    // Use the JDK entry points selected by Files.readAllBytes and Files.createFile.
    let default = loader
        .invoke_static(
            "java/util/Collections",
            "emptySet",
            "()Ljava/util/Set;",
            &[],
            &mut rt,
        )
        .unwrap()
        .unwrap();
    let writable = loader
        .invoke_static(
            "java/util/Set",
            "of",
            "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
            &[create, write],
            &mut rt,
        )
        .unwrap()
        .unwrap();
    let mut set = |items| alloc_hash_set(&mut rt, &mut lock(&state), items);
    let explicit = set(vec![read]);
    let invalid = set(vec![read, append]);
    let mut open = |options| {
        loader.invoke_virtual(
            provider,
            "newByteChannel",
            CHANNEL,
            &[path, options, attrs],
            &mut rt,
        )
    };
    thrown(open(default), MISSING);
    thrown(open(explicit), MISSING);
    thrown(open(invalid), "java/lang/IllegalArgumentException");
    assert!(
        matches!(open(unknown), Err(ClassLoadError::NativeBridgeError(reason)) if reason.contains("untracked"))
    );
    assert!(
        matches!(open(writable), Err(ClassLoadError::NativeBridgeError(reason)) if reason.contains("writable"))
    );
    thrown(open(default), MISSING);
    loader
        .invoke_virtual(provider, "createDirectory", CREATE, &[path, attrs], &mut rt)
        .unwrap();
    thrown(
        loader.invoke_virtual(
            provider,
            "newByteChannel",
            CHANNEL,
            &[path, default, attrs],
            &mut rt,
        ),
        "java/nio/file/AccessDeniedException",
    );
}
