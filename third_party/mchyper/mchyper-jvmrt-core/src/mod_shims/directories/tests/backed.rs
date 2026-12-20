use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "mchyper-dirs-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn mounted_backed(
    game_dir: &Path,
) -> (
    ModClassLoader,
    McRuntime,
    HostBoundaryProbe,
    Arc<Mutex<ShimState>>,
    ObjHandle,
) {
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let probe = HostBoundaryProbe {
        state: Arc::clone(&state),
    };
    probe.mount_game_directory(&mut loader, game_dir).unwrap();
    let mut rt = McRuntime::new();
    let provider = rt.heap.alloc_instance(SHIM_CLASS_DIRECTORY_PROVIDER, 0);
    (loader, rt, probe, state, provider)
}

#[test]
fn backed_listing_includes_overlay_entries_without_changing_disk() {
    let tmp = TempDir::new("list");
    let config = tmp.path.join("config");
    fs::create_dir(&config).unwrap();
    fs::write(config.join("stock.toml"), b"original").unwrap();
    let (loader, _, _, state, _) = mounted_backed(&tmp.path);
    let mut st = lock(&state);
    let dirs = &mut st.directories;
    let path = dirs.resolve(&loader, "config").unwrap();
    let overlay = path.join("generated.toml");
    assert_eq!(dirs.create_exclusively(overlay), Ok(true));
    assert_eq!(
        dirs.list_names(&path).unwrap(),
        Some(vec!["generated.toml".to_owned(), "stock.toml".to_owned()])
    );
    assert_eq!(dirs.list_names(&path.join("stock.toml")).unwrap(), None);
    assert_eq!(dirs.list_names(&path.join("missing")).unwrap(), None);
    assert!(!config.join("generated.toml").exists());
    assert_eq!(fs::read(config.join("stock.toml")).unwrap(), b"original");
}

#[test]
fn backed_mount_reads_config_lazily_and_exposes_real_tree_only() {
    let tmp = TempDir::new("lazy");
    let game = tmp.path.join("game");
    let config = game.join("config");
    fs::create_dir_all(&config).unwrap();
    let cfg_file = config.join("disenchanting_table.toml");
    fs::write(&cfg_file, b"xp_cost = 12\n").unwrap();
    // Deliberately omit `mods/` to confirm backed mounts do not fabricate it.

    let (mut loader, mut rt, probe, state, provider) = mounted_backed(&game);
    // Idempotent mount on the same root succeeds.
    probe.mount_game_directory(&mut loader, &game).unwrap();

    let empty = alloc_object_array(&mut rt, &[]);
    let cfg_path = path_operations::alloc_path(
        &mut lock(&state),
        &mut rt,
        "config/disenchanting_table.toml".into(),
    );
    let mods_path = path_operations::alloc_path(&mut lock(&state), &mut rt, "mods".into());
    let missing_path =
        path_operations::alloc_path(&mut lock(&state), &mut rt, "config/absent.toml".into());

    let exists = |loader: &mut ModClassLoader, rt: &mut McRuntime, path| {
        loader
            .invoke_virtual(
                provider,
                "exists",
                "(Ljava/nio/file/Path;[Ljava/nio/file/LinkOption;)Z",
                &[path, empty],
                rt,
            )
            .unwrap()
    };
    assert_eq!(exists(&mut loader, &mut rt, cfg_path), Some(JValue::I32(1)));
    assert_eq!(exists(&mut loader, &mut rt, mods_path), Some(JValue::I32(0)));
    assert_eq!(
        exists(&mut loader, &mut rt, missing_path),
        Some(JValue::I32(0))
    );

    // NIO readAttributes / readAttributesIfExists report backed size without copying.
    let attrs_class = loader.class_object_for_name(ATTRS, &mut rt);
    let read_attrs = |loader: &mut ModClassLoader, rt: &mut McRuntime, method, path| {
        loader.invoke_virtual(
            provider,
            method,
            "(Ljava/nio/file/Path;Ljava/lang/Class;[Ljava/nio/file/LinkOption;)Ljava/nio/file/attribute/BasicFileAttributes;",
            &[path, attrs_class, empty],
            rt,
        )
    };
    let cfg_attrs = read_attrs(&mut loader, &mut rt, "readAttributes", cfg_path)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_eq!(
        loader
            .invoke_virtual(cfg_attrs, "isRegularFile", "()Z", &[], &mut rt)
            .unwrap(),
        Some(JValue::I32(1))
    );
    assert_eq!(
        loader
            .invoke_virtual(cfg_attrs, "size", "()J", &[], &mut rt)
            .unwrap(),
        Some(JValue::I64(13))
    );
    assert_eq!(
        read_attrs(&mut loader, &mut rt, "readAttributesIfExists", missing_path).unwrap(),
        Some(JValue::Null)
    );
    thrown(
        read_attrs(&mut loader, &mut rt, "readAttributes", missing_path),
        MISSING,
    );

    // Probing attributes and size does not eagerly copy the file into overlay.
    let mut st = lock(&state);
    let resolved = st
        .directories
        .resolve(&loader, "config/disenchanting_table.toml")
        .unwrap();
    assert_eq!(st.directories.kind_checked(&resolved).unwrap(), Kind::File);
    assert_eq!(st.directories.size_of(&resolved), Some(13));
    assert!(st.directories.files.is_empty());

    // Windows canonicalization / case-insensitive lookup resolves to on-disk spelling.
    #[cfg(windows)]
    {
        let upper = st
            .directories
            .resolve(&loader, "config/DISENCHANTING_TABLE.TOML")
            .unwrap();
        assert_eq!(
            upper.file_name().and_then(|n| n.to_str()),
            Some("disenchanting_table.toml")
        );
    }

    // Read-only NIO channel reads backed bytes without copying into overlay.
    let ch = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let plan = st
        .directories
        .plan(resolved.clone(), Options::default())
        .unwrap();
    let channel = st.directories.apply_checked(plan).unwrap();
    st.directories.channels.insert(ch, channel);
    assert!(st.directories.files.is_empty());
    assert_eq!(st.directories.size(ch).unwrap(), Ok(13));
    assert_eq!(st.directories.read(ch, 5).unwrap(), Some(b"xp_co".to_vec()));
    assert_eq!(
        st.directories.read(ch, 32).unwrap(),
        Some(b"st = 12\n".to_vec())
    );
    assert_eq!(st.directories.read(ch, 4).unwrap(), None);
    assert_eq!(st.directories.check(ch, true).unwrap(), Err(NOT_WRITABLE));
    assert_eq!(st.directories.truncate(ch, 1).unwrap(), Err(NOT_WRITABLE));
    st.directories.close(ch).unwrap();

    // Read-only FileInputStream reads backed bytes and supports skip/available/EOF.
    let fd = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let host = st.directories.open_backed_read(&resolved).unwrap();
    assert!(host.is_some());
    st.directories
        .fis_open_with(fd, resolved.clone(), host)
        .unwrap();
    assert!(st.directories.files.is_empty());
    assert_eq!(st.directories.fis_length(fd).unwrap(), Ok(13));
    assert_eq!(st.directories.fis_available(fd).unwrap(), Ok(13));
    let mut buf = [0u8; 4];
    assert_eq!(st.directories.fis_read(fd, &mut buf).unwrap(), Ok(4));
    assert_eq!(&buf, b"xp_c");
    assert_eq!(st.directories.fis_skip(fd, 6).unwrap(), Ok(6));
    let mut tail = [0u8; 8];
    assert_eq!(st.directories.fis_read(fd, &mut tail).unwrap(), Ok(3));
    assert_eq!(&tail[..3], b"12\n");
    assert_eq!(st.directories.fis_read(fd, &mut tail).unwrap(), Ok(-1));
    assert_eq!(st.directories.fos_write(fd, b"!").unwrap(), Err(IOE));
    st.directories.fos_close(fd).unwrap();

    // Absent file and file-as-parent stay explicit.
    let absent = st.directories.resolve(&loader, "config/absent.toml").unwrap();
    assert_eq!(st.directories.kind_checked(&absent).unwrap(), Kind::Missing);
    assert_eq!(st.directories.size_of(&absent), None);
    assert_eq!(
        st.directories
            .plan(absent.clone(), Options::default())
            .err(),
        Some(MISSING)
    );
    let under_file = st
        .directories
        .resolve(&loader, "config/disenchanting_table.toml/child.txt")
        .unwrap();
    assert_eq!(
        st.directories.kind_checked(&under_file).unwrap(),
        Kind::Missing
    );
    assert_eq!(st.directories.create(under_file.clone()), Err(MISSING));
    assert_eq!(st.directories.create_exclusively(under_file), Err(IOE));
    drop(st);

    #[cfg(windows)]
    {
        let abs = game
            .join("config/disenchanting_table.toml/child.txt")
            .to_string_lossy()
            .into_owned();
        match real_path(&mut loader, &state, &mut rt, &abs) {
            Err(ClassLoadError::JavaException { class, .. }) => {
                assert_eq!(class, "java/nio/file/FileSystemException");
            }
            other => panic!("expected FileSystemException, got {other:?}"),
        }
    }

    // Host file remains untouched.
    assert_eq!(fs::read(&cfg_file).unwrap(), b"xp_cost = 12\n");
}

#[test]
fn backed_mount_isolates_writes_appends_truncates_and_creates_in_overlay() {
    let tmp = TempDir::new("overlay");
    let game = tmp.path.join("game");
    let config = game.join("config");
    fs::create_dir_all(&config).unwrap();
    let cfg_file = config.join("settings.toml");
    fs::write(&cfg_file, b"orig=1\n").unwrap();

    let (loader, mut rt, _probe, state, _provider) = mounted_backed(&game);
    let mut st = lock(&state);
    let dirs = &mut st.directories;
    let path = dirs.resolve(&loader, "config/settings.toml").unwrap();
    let config_dir = dirs.resolve(&loader, "config").unwrap();

    // Exclusive create fails against backed file and directory.
    assert_eq!(dirs.create_exclusively(path.clone()), Ok(false));
    assert_eq!(dirs.create_exclusively(config_dir.clone()), Ok(false));
    assert_eq!(dirs.create(path.clone()), Err(EXISTS));
    assert_eq!(dirs.create(config_dir), Err(EXISTS));
    let create_new = Options {
        write: true,
        create_new: true,
        ..Options::default()
    };
    assert_eq!(dirs.plan(path.clone(), create_new).err(), Some(EXISTS));

    // Open a reader before mutating to confirm overlay shadowing is shared.
    let reader = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let reader_host = dirs.open_backed_read(&path).unwrap();
    dirs.fis_open_with(reader, path.clone(), reader_host).unwrap();

    // Append via FileOutputStream materializes backed bytes into overlay.
    let appender = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    dirs.materialize_if_backed(&path).unwrap();
    dirs.fos_open(appender, path.clone(), true).unwrap();
    dirs.fos_write(appender, b"added=2\n").unwrap().unwrap();
    dirs.fos_close(appender).unwrap();

    let mut all = [0u8; 32];
    assert_eq!(dirs.fis_read(reader, &mut all).unwrap(), Ok(15));
    assert_eq!(&all[..15], b"orig=1\nadded=2\n");
    assert_eq!(fs::read(&cfg_file).unwrap(), b"orig=1\n");

    // Truncating via NIO channel clears overlay without touching disk.
    let writer = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let trunc = Options {
        write: true,
        truncate: true,
        ..Options::default()
    };
    let plan = dirs.plan(path.clone(), trunc).unwrap();
    let channel = dirs.apply_checked(plan).unwrap();
    dirs.channels.insert(writer, channel);
    dirs.write(writer, b"new=3\n").unwrap();
    dirs.close(writer).unwrap();
    assert_eq!(dirs.fis_length(reader).unwrap(), Ok(6));
    assert_eq!(dirs.fis_read(reader, &mut all).unwrap(), Ok(-1));
    assert_eq!(fs::read(&cfg_file).unwrap(), b"orig=1\n");
    dirs.fos_close(reader).unwrap();

    // New overlay directory and file never hit host disk.
    let new_dir = dirs.resolve(&loader, "config/nested").unwrap();
    dirs.create(new_dir).unwrap();
    let new_file = dirs.resolve(&loader, "config/nested/mod.toml").unwrap();
    assert_eq!(dirs.create_exclusively(new_file.clone()), Ok(true));
    let fos = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    dirs.fos_open(fos, new_file, false).unwrap();
    dirs.fos_write(fos, b"ok=true").unwrap().unwrap();
    dirs.fos_close(fos).unwrap();
    assert!(!config.join("nested").exists());

    // Direct write without truncate on a fresh backed file preserves un-overwritten tail.
    let second_file = config.join("second.toml");
    fs::write(&second_file, b"abcdef").unwrap();
    let second = dirs.resolve(&loader, "config/second.toml").unwrap();
    let ch = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let plan = dirs
        .plan(
            second.clone(),
            Options {
                read: true,
                write: true,
                ..Options::default()
            },
        )
        .unwrap();
    let channel = dirs.apply_checked(plan).unwrap();
    dirs.channels.insert(ch, channel);
    dirs.write(ch, b"XY").unwrap();
    dirs.position(ch, Some(0)).unwrap().unwrap();
    assert_eq!(dirs.read(ch, 10).unwrap(), Some(b"XYcdef".to_vec()));
    dirs.close(ch).unwrap();
    assert_eq!(fs::read(&second_file).unwrap(), b"abcdef");
}

#[test]
fn backed_mount_rejects_escapes_invalid_roots_and_unmounted_access() {
    let tmp = TempDir::new("escape");
    let game = tmp.path.join("game");
    let sibling = tmp.path.join("game-sibling");
    fs::create_dir_all(game.join("config")).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    let secret = sibling.join("secret.txt");
    fs::write(&secret, b"nope").unwrap();
    let not_a_dir = tmp.path.join("plain.txt");
    fs::write(&not_a_dir, b"x").unwrap();

    // Unmounted access stays an explicit error.
    let unmounted = ModClassLoader::new();
    assert_eq!(
        Directories::default().resolve(&unmounted, "config/a.toml"),
        Err("no isolated directory provider installed".into())
    );

    // Nonexistent and non-directory mount roots fail explicitly.
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let probe = HostBoundaryProbe { state };
    assert!(probe.mount_game_directory(&mut loader, &tmp.path.join("missing")).is_err());
    assert!(probe.mount_game_directory(&mut loader, &not_a_dir).is_err());

    // Mount valid directory, then confirm re-mounting a different root fails.
    probe.mount_game_directory(&mut loader, &game).unwrap();
    assert!(probe.mount_game_directory(&mut loader, &sibling).is_err());

    let mut st = lock(&probe.state);
    let dirs = &mut st.directories;
    assert!(dirs.resolve(&loader, "../game-sibling/secret.txt").is_err());
    assert!(dirs.resolve(&loader, "config/../../game-sibling/secret.txt").is_err());
    assert!(dirs.resolve(&loader, &secret.to_string_lossy()).is_err());

    // Try a symlink/junction escape when permitted by the host OS.
    let link = game.join("config").join("escape_link");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&sibling, &link).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&sibling, &link).is_ok()
        || std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&sibling)
            .output()
            .is_ok_and(|out| out.status.success());
    if linked {
        assert!(dirs.resolve(&loader, "config/escape_link").is_err());
        assert!(dirs.resolve(&loader, "config/escape_link/secret.txt").is_err());
        assert!(dirs.resolve(&loader, "config/escape_link/absent.txt").is_err());
    }
}

#[test]
fn backed_mount_does_not_open_mod_jars_when_probing() {
    let tmp = TempDir::new("jars");
    let game = tmp.path.join("game");
    fs::create_dir_all(game.join("mods")).unwrap();
    let bytes = b"PK\x03\x04fake-jar";
    fs::write(game.join("mods/example.jar"), bytes).unwrap();

    let (loader, _rt, _probe, state, _provider) = mounted_backed(&game);
    let mut st = lock(&state);
    let jar = st.directories.resolve(&loader, "mods/example.jar").unwrap();
    assert_eq!(st.directories.kind_checked(&jar).unwrap(), Kind::File);
    assert_eq!(st.directories.size_of(&jar), Some(bytes.len() as u64));
    assert!(st.directories.files.is_empty());
}

#[test]
fn backed_mount_rejects_broken_symlink_explicitly() {
    let tmp = TempDir::new("broken-link");
    let game = tmp.path.join("game");
    fs::create_dir_all(game.join("config")).unwrap();
    let missing_target = tmp.path.join("does-not-exist.toml");
    let link = game.join("config").join("dangling.toml");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&missing_target, &link).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&missing_target, &link).is_ok();
    if !linked {
        return;
    }

    let (loader, _rt, _probe, state, _provider) = mounted_backed(&game);
    let mut st = lock(&state);
    let err = st
        .directories
        .resolve(&loader, "config/dangling.toml")
        .unwrap_err();
    assert!(err.contains("broken symbolic link"), "{err}");
}
