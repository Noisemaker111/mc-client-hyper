use super::*;
use crate::mod_shims::collections::alloc_hash_set;
use channels::Options;

const CREATE: &str = "(Ljava/nio/file/Path;[Ljava/nio/file/attribute/FileAttribute;)V";
const NOT_WRITABLE: &str = "java/nio/channels/NonWritableChannelException";
const NOT_READABLE: &str = "java/nio/channels/NonReadableChannelException";
const CLOSED: &str = "java/nio/channels/ClosedChannelException";
const ILLEGAL: &str = "java/lang/IllegalArgumentException";

mod backed;
mod comparison;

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

fn bridge(result: Result<Option<JValue>, ClassLoadError>, expected: &str) {
    match result {
        Err(ClassLoadError::NativeBridgeError(reason)) => {
            assert!(reason.contains(expected), "{reason}");
        }
        other => panic!("expected bridge error {expected}, received {other:?}"),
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

// Expected values are the JDK 21 Windows results recorded by comparison.rs.
#[test]
fn channels_create_write_truncate_append_and_reopen_one_file() {
    let (loader, mut rt, ..) = mounted();
    let mut dirs = Directories::default();
    let path = dirs.resolve(&loader, "config/seek.bin").unwrap();
    let mut open = |dirs: &mut Directories, o: Options| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        let channel = dirs.open(path.clone(), o)?;
        dirs.channels.insert(handle, channel);
        Ok::<_, &str>(handle)
    };
    let rw = Options {
        read: true,
        write: true,
        create_new: true,
        ..Options::default()
    };
    let ch = open(&mut dirs, rw).unwrap();
    assert_eq!(dirs.kind(&path), Kind::File);
    assert_eq!(dirs.write(ch, &[1, 2, 3, 4, 5]).unwrap(), 5);
    assert_eq!(dirs.position(ch, None).unwrap(), Ok(5));
    dirs.position(ch, Some(i64::MAX)).unwrap().unwrap();
    assert_eq!(dirs.write(ch, &[]).unwrap(), 0);
    assert!(dirs.write(ch, &[9]).is_err());
    assert_eq!(dirs.position(ch, None).unwrap(), Ok(i64::MAX as u64));
    assert_eq!(dirs.size(ch).unwrap(), Ok(5));
    assert_eq!(dirs.position(ch, Some(8)).unwrap(), Ok(8));
    dirs.write(ch, &[9]).unwrap();
    assert_eq!(dirs.size(ch).unwrap(), Ok(9));
    dirs.position(ch, Some(1)).unwrap().unwrap();
    assert_eq!(dirs.read(ch, 4).unwrap(), Some(vec![2, 3, 4, 5]));
    assert_eq!(dirs.truncate(ch, 3).unwrap(), Ok(()));
    assert_eq!(
        (dirs.size(ch).unwrap(), dirs.position(ch, None).unwrap()),
        (Ok(3), Ok(3))
    );
    assert_eq!(dirs.truncate(ch, 10).unwrap(), Ok(()));
    assert_eq!(dirs.size(ch).unwrap(), Ok(3));
    dirs.position(ch, Some(7)).unwrap().unwrap();
    dirs.truncate(ch, 5).unwrap().unwrap();
    assert_eq!(dirs.position(ch, None).unwrap(), Ok(5));
    dirs.position(ch, Some(20)).unwrap().unwrap();
    assert_eq!(dirs.read(ch, 2).unwrap(), None);
    dirs.position(ch, Some(0)).unwrap().unwrap();
    dirs.write(ch, &[8, 9]).unwrap();
    assert_eq!(dirs.position(ch, Some(-1)).unwrap(), Err(ILLEGAL));
    assert_eq!(dirs.truncate(ch, -1).unwrap(), Err(ILLEGAL));
    dirs.close(ch).unwrap();
    dirs.close(ch).unwrap();
    assert!(!dirs.is_open(ch).unwrap());
    assert_eq!(dirs.size(ch).unwrap(), Err(CLOSED));
    assert_eq!(dirs.check(ch, true).unwrap(), Err(CLOSED));
    assert_eq!(dirs.position(ch, None).unwrap(), Err(CLOSED));

    let reader = open(&mut dirs, Options::default()).unwrap();
    assert_eq!(dirs.read(reader, 8).unwrap(), Some(vec![8, 9, 3]));
    assert_eq!(dirs.check(reader, true).unwrap(), Err(NOT_WRITABLE));
    assert_eq!(dirs.truncate(reader, 1).unwrap(), Err(NOT_WRITABLE));
    let append = Options {
        append: true,
        ..Options::default()
    };
    let appender = open(&mut dirs, append).unwrap();
    assert_eq!(dirs.position(appender, None).unwrap(), Ok(3));
    dirs.position(appender, Some(1)).unwrap().unwrap();
    dirs.write(appender, &[6]).unwrap();
    assert_eq!(dirs.position(appender, None).unwrap(), Ok(4));
    assert_eq!(dirs.check(appender, false).unwrap(), Err(NOT_READABLE));
    // The earlier reader shares the file and sees the appended byte.
    assert_eq!(dirs.read(reader, 8).unwrap(), Some(vec![6]));
    let truncating = Options {
        write: true,
        create: true,
        truncate: true,
        ..Options::default()
    };
    let writer = open(&mut dirs, truncating).unwrap();
    assert_eq!(dirs.size(writer).unwrap(), Ok(0));
    assert_eq!(dirs.size_of(&path), Some(0));
}

#[test]
fn channel_opens_reject_directories_duplicates_and_invalid_combinations() {
    let (loader, ..) = mounted();
    let mut dirs = Directories::default();
    let file = dirs.resolve(&loader, "config/a.txt").unwrap();
    let config = dirs.resolve(&loader, "config").unwrap();
    let opts = |read, write, append, truncate, create, create_new| Options {
        read,
        write,
        append,
        truncate,
        create,
        create_new,
    };
    let fail = |dirs: &mut Directories, path: &PathBuf, o| dirs.open(path.clone(), o).unwrap_err();
    assert_eq!(
        fail(
            &mut dirs,
            &file,
            opts(false, false, false, false, false, false)
        ),
        MISSING
    );
    // CREATE only applies to writers.
    assert_eq!(
        fail(
            &mut dirs,
            &file,
            opts(true, false, false, false, true, false)
        ),
        MISSING
    );
    assert_eq!(
        fail(
            &mut dirs,
            &file,
            opts(false, true, false, false, false, false)
        ),
        MISSING
    );
    assert_eq!(dirs.kind(&file), Kind::Missing);
    let nested = dirs.resolve(&loader, "config/none/x.txt").unwrap();
    assert_eq!(
        fail(
            &mut dirs,
            &nested,
            opts(false, true, false, true, true, false)
        ),
        MISSING
    );
    for o in [
        opts(true, false, true, false, false, false),
        opts(false, false, true, true, false, false),
    ] {
        assert_eq!(fail(&mut dirs, &file, o), ILLEGAL);
    }
    for o in [
        opts(false, false, false, false, false, false),
        opts(false, true, false, false, true, false),
        opts(false, true, false, false, false, true),
    ] {
        assert_eq!(fail(&mut dirs, &config, o), channels::DENIED);
    }
    dirs.open(file.clone(), opts(false, true, false, false, false, true))
        .unwrap();
    assert_eq!(
        fail(
            &mut dirs,
            &file,
            opts(false, true, false, false, false, true)
        ),
        EXISTS
    );
    // A file blocks a directory of the same name and children below it.
    assert_eq!(dirs.create(file.clone()), Err(EXISTS));
    let child = dirs.resolve(&loader, "config/a.txt/child.txt").unwrap();
    assert_eq!(
        fail(
            &mut dirs,
            &child,
            opts(false, true, false, false, false, true)
        ),
        MISSING
    );
    assert_eq!(dirs.create(child), Err(MISSING));
}

#[test]
fn channel_provider_reports_failures_before_creating_anything() {
    let (mut loader, mut rt, state, provider) = mounted();
    let path = path_operations::alloc_path(&mut lock(&state), &mut rt, "config/test.toml".into());
    let attrs = alloc_object_array(&mut rt, &[]);
    let names = [
        "READ",
        "WRITE",
        "APPEND",
        "CREATE",
        "TRUNCATE_EXISTING",
        "DELETE_ON_CLOSE",
    ];
    let [read, write, append, create, truncate, delete] = names.map(|name| {
        let option = JValue::Ref(rt.heap.alloc_string(name));
        loader.set_static(OPEN_OPTION, name, option);
        option
    });
    let foreign = JValue::Ref(rt.heap.alloc_string("NOFOLLOW_LINKS"));
    let untracked = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0));
    // Files.readAllBytes passes Collections.emptySet().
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
    let mut set = |items| alloc_hash_set(&mut rt, &mut lock(&state), items);
    let explicit = set(vec![read]);
    let read_append = set(vec![read, append]);
    let append_truncate = set(vec![append, truncate]);
    let nulls = set(vec![write, JValue::Null]);
    let deleting = set(vec![write, create, delete]);
    let linked = set(vec![read, foreign]);
    let writer = set(vec![write, create, truncate]);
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
    thrown(open(read_append), ILLEGAL);
    thrown(open(append_truncate), ILLEGAL);
    thrown(open(nulls), "java/lang/NullPointerException");
    bridge(open(untracked), "untracked");
    bridge(open(deleting), "DELETE_ON_CLOSE");
    bridge(open(linked), "unsupported isolated channel option");
    // Without an indexed JDK there is no FileChannel to return. The open
    // must fail before the namespace changes.
    bridge(open(writer), "indexed JDK");
    let exists = loader
        .invoke_virtual(
            provider,
            "exists",
            "(Ljava/nio/file/Path;[Ljava/nio/file/LinkOption;)Z",
            &[path, attrs],
            &mut rt,
        )
        .unwrap();
    assert_eq!(exists, Some(JValue::I32(0)));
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
        channels::DENIED,
    );
}

const FNF: &str = "java/io/FileNotFoundException";
const IOE: &str = "java/io/IOException";

// Expected values are the JDK 21.0.13 Windows results recorded by the
// comparison harness (see tests/comparison.rs LegacyFileCalls).
#[test]
fn legacy_create_exclusively_matches_windows_dispositions() {
    let (loader, ..) = mounted();
    let mut dirs = Directories::default();
    let file = dirs.resolve(&loader, "config/created.txt").unwrap();
    assert_eq!(dirs.create_exclusively(file.clone()), Ok(true));
    assert_eq!(dirs.kind(&file), Kind::File);
    assert_eq!(dirs.size_of(&file), Some(0));
    // Duplicate creation and a directory path both report false.
    assert_eq!(dirs.create_exclusively(file.clone()), Ok(false));
    let config = dirs.resolve(&loader, "config").unwrap();
    assert_eq!(dirs.create_exclusively(config), Ok(false));
    // Missing parent and a regular file as parent throw IOException
    // and create nothing.
    let nested = dirs.resolve(&loader, "config/none/child.txt").unwrap();
    assert_eq!(dirs.create_exclusively(nested), Err(IOE));
    let under_file = dirs
        .resolve(&loader, "config/created.txt/child.txt")
        .unwrap();
    assert_eq!(dirs.create_exclusively(under_file.clone()), Err(IOE));
    assert_eq!(dirs.kind(&under_file), Kind::Missing);
}

#[test]
fn legacy_streams_truncate_append_write_close_and_reopen() {
    let (loader, mut rt, ..) = mounted();
    let mut dirs = Directories::default();
    let fd = |rt: &mut McRuntime| rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let path = dirs.resolve(&loader, "config/out.txt").unwrap();
    let data = |dirs: &Directories| dirs.files.get(&key(&path)).map(|file| file.data.clone());
    // CREATE_ALWAYS on a missing file, sequential writes, int masking is
    // the shim's job; here whole bytes land in order.
    let first = fd(&mut rt);
    dirs.fos_open(first, path.clone(), false).unwrap();
    assert_eq!(dirs.fos_write(first, b"XBC"), Ok(Ok(())));
    assert_eq!(dirs.fos_is_open(first), Ok(true));
    assert_eq!(dirs.fos_sync(first), Ok(true));
    dirs.fos_close(first).unwrap();
    dirs.fos_close(first).unwrap();
    assert_eq!(dirs.fos_is_open(first), Ok(false));
    assert_eq!(dirs.fos_sync(first), Ok(false));
    assert_eq!(data(&dirs), Some(b"XBC".to_vec()));
    // Writes after close throw IOException, except the empty write the
    // JDK native accepts before checking the handle.
    assert_eq!(dirs.fos_write(first, b"?"), Ok(Err(IOE)));
    assert_eq!(dirs.fos_write(first, &[]), Ok(Ok(())));
    assert_eq!(data(&dirs), Some(b"XBC".to_vec()));
    // Reopen without append truncates at open; append preserves and
    // always lands at the end, through an independent stream position.
    let second = fd(&mut rt);
    dirs.fos_open(second, path.clone(), false).unwrap();
    assert_eq!(dirs.size_of(&path), Some(0));
    dirs.fos_write(second, b"ab").unwrap().unwrap();
    let appender = fd(&mut rt);
    dirs.fos_open(appender, path.clone(), true).unwrap();
    dirs.fos_write(appender, b"c").unwrap().unwrap();
    dirs.fos_write(second, b"Z").unwrap().unwrap();
    assert_eq!(data(&dirs), Some(b"abZ".to_vec()));
    // An untracked descriptor stays a visible bridge failure.
    let foreign = fd(&mut rt);
    assert!(dirs.fos_write(foreign, &[1]).is_err());
    assert!(dirs.fos_close(foreign).is_err());
    assert!(dirs.fos_sync(foreign).is_err());
}

// Expected values are the JDK 21.0.13 Windows results recorded by the
// comparison harness (see tests/comparison.rs LegacyFileCalls read cases).
#[test]
fn legacy_input_streams_read_partial_eof_skip_and_shared_descriptors() {
    let (loader, mut rt, ..) = mounted();
    let mut dirs = Directories::default();
    let fd = |rt: &mut McRuntime| rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let path = dirs.resolve(&loader, "config/in.txt").unwrap();
    // Out-of-isolation writes never create the file an input needs.
    assert_eq!(dirs.fis_open(fd(&mut rt), path.clone()), Err(FNF));
    let config = dirs.resolve(&loader, "config").unwrap();
    assert_eq!(dirs.fis_open(fd(&mut rt), config), Err(FNF));
    // Seed the file through an output stream, then read it back through
    // an independent descriptor.
    let writer = fd(&mut rt);
    dirs.fos_open(writer, path.clone(), false).unwrap();
    dirs.fos_write(writer, b"ABCDE").unwrap().unwrap();
    dirs.fos_close(writer).unwrap();

    let reader = fd(&mut rt);
    dirs.fis_open(reader, path.clone()).unwrap();
    assert_eq!(dirs.fis_length(reader), Ok(Ok(5)));
    assert_eq!(dirs.fis_position(reader), Ok(Ok(0)));
    assert_eq!(dirs.fis_available(reader), Ok(Ok(5)));
    let mut one = [0u8; 1];
    assert_eq!(dirs.fis_read(reader, &mut one), Ok(Ok(1)));
    assert_eq!(one, [65]);
    let mut three = [0u8; 3];
    assert_eq!(dirs.fis_read(reader, &mut three), Ok(Ok(3)));
    assert_eq!(&three, b"BCD");
    assert_eq!(dirs.fis_available(reader), Ok(Ok(1)));
    // Partial bulk read at the tail, then repeated EOF.
    let mut ten = [0u8; 10];
    assert_eq!(dirs.fis_read(reader, &mut ten), Ok(Ok(1)));
    assert_eq!(ten[0], b'E');
    assert_eq!(dirs.fis_read(reader, &mut ten), Ok(Ok(-1)));
    assert_eq!(dirs.fis_read(reader, &mut one), Ok(Ok(-1)));
    // A zero-length read succeeds even at EOF and moves nothing.
    assert_eq!(dirs.fis_read(reader, &mut []), Ok(Ok(0)));
    assert_eq!(dirs.fis_available(reader), Ok(Ok(0)));
    dirs.fos_close(reader).unwrap();
    dirs.fos_close(reader).unwrap();
    assert_eq!(dirs.fos_is_open(reader), Ok(false));
    assert_eq!(dirs.fis_read(reader, &mut one), Ok(Err(IOE)));
    assert_eq!(dirs.fis_read(reader, &mut []), Ok(Ok(0)));
    assert_eq!(dirs.fis_available(reader), Ok(Err(IOE)));
    assert_eq!(dirs.fis_skip(reader, 0), Ok(Err(IOE)));
    assert_eq!(dirs.fis_length(reader), Ok(Err(IOE)));
    assert_eq!(dirs.fis_position(reader), Ok(Err(IOE)));
    assert_eq!(dirs.fos_sync(reader), Ok(false));

    // Skip moves the shared position both ways; before-the-start fails
    // without moving, past-the-end is allowed and reads as EOF.
    let seeker = fd(&mut rt);
    dirs.fis_open(seeker, path.clone()).unwrap();
    assert_eq!(dirs.fis_skip(seeker, 2), Ok(Ok(2)));
    assert_eq!(dirs.fis_read(seeker, &mut one), Ok(Ok(1)));
    assert_eq!(one, [b'C']);
    assert_eq!(dirs.fis_skip(seeker, -1), Ok(Ok(-1)));
    assert_eq!(dirs.fis_read(seeker, &mut one), Ok(Ok(1)));
    assert_eq!(one, [b'C']);
    assert_eq!(dirs.fis_skip(seeker, -5), Ok(Err(IOE)));
    assert_eq!(dirs.fis_position(seeker), Ok(Ok(3)));
    assert_eq!(dirs.fis_skip(seeker, 100), Ok(Ok(100)));
    assert_eq!(dirs.fis_read(seeker, &mut one), Ok(Ok(-1)));
    assert_eq!(dirs.fis_available(seeker), Ok(Ok(0)));

    // Streams sharing one descriptor share position and validity: bytes
    // interleave through the single position, and closing through one
    // stream invalidates reads through the other.
    let shared = fd(&mut rt);
    dirs.fis_open(shared, path.clone()).unwrap();
    assert_eq!(dirs.fis_read(shared, &mut one), Ok(Ok(1)));
    assert_eq!(one, [b'A']);
    assert_eq!(dirs.fis_read(shared, &mut one), Ok(Ok(1)));
    assert_eq!(one, [b'B']);
    // An appender on a second descriptor extends the same file; the
    // reader sees the new byte at its own position.
    let appender = fd(&mut rt);
    dirs.fos_open(appender, path.clone(), true).unwrap();
    dirs.fos_write(appender, b"F").unwrap().unwrap();
    dirs.fos_close(appender).unwrap();
    assert_eq!(dirs.fis_read(shared, &mut ten), Ok(Ok(4)));
    assert_eq!(&ten[..4], b"CDEF");
    // Mode mismatches on a shared descriptor are IOException, while
    // pointer queries still work on the write-only handle.
    let write_only = fd(&mut rt);
    dirs.fos_open(write_only, path.clone(), true).unwrap();
    assert_eq!(dirs.fis_read(write_only, &mut one), Ok(Err(IOE)));
    assert_eq!(dirs.fis_available(write_only), Ok(Ok(6)));
    let read_only = fd(&mut rt);
    dirs.fis_open(read_only, path.clone()).unwrap();
    assert_eq!(dirs.fos_write(read_only, b"!"), Ok(Err(IOE)));
    dirs.fos_close(write_only).unwrap();
    dirs.fos_close(read_only).unwrap();
    dirs.fos_close(shared).unwrap();
    assert_eq!(dirs.fis_read(shared, &mut one), Ok(Err(IOE)));

    // Truncation through a writer is visible at the reader's position.
    let victim = fd(&mut rt);
    dirs.fis_open(victim, path.clone()).unwrap();
    dirs.fis_read(victim, &mut one).unwrap().unwrap();
    let truncater = fd(&mut rt);
    dirs.fos_open(truncater, path.clone(), false).unwrap();
    dirs.fos_write(truncater, b"x").unwrap().unwrap();
    assert_eq!(dirs.fis_length(victim), Ok(Ok(1)));
    assert_eq!(dirs.fis_read(victim, &mut one), Ok(Ok(-1)));
    assert_eq!(dirs.fis_available(victim), Ok(Ok(0)));
    dirs.fos_close(victim).unwrap();
    dirs.fos_close(truncater).unwrap();

    // Untracked descriptors stay visible bridge failures.
    let foreign = fd(&mut rt);
    assert!(dirs.fis_read(foreign, &mut one).is_err());
    assert!(dirs.fis_available(foreign).is_err());
    assert!(dirs.fis_skip(foreign, 1).is_err());
    assert!(dirs.fis_length(foreign).is_err());
    assert!(dirs.fis_position(foreign).is_err());
}

#[test]
fn legacy_streams_reject_directories_missing_parents_and_escapes() {
    let (loader, mut rt, ..) = mounted();
    let mut dirs = Directories::default();
    let fd = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    let config = dirs.resolve(&loader, "config").unwrap();
    assert_eq!(dirs.fos_open(fd, config.clone(), false), Err(FNF));
    assert_eq!(dirs.fos_open(fd, config, true), Err(FNF));
    let nested = dirs.resolve(&loader, "config/none/x.txt").unwrap();
    assert_eq!(dirs.fos_open(fd, nested.clone(), false), Err(FNF));
    assert_eq!(dirs.fos_open(fd, nested.clone(), true), Err(FNF));
    assert_eq!(dirs.kind(&nested), Kind::Missing);
    // A regular file blocks children below it.
    let file = dirs.resolve(&loader, "config/blocker.txt").unwrap();
    dirs.create_exclusively(file.clone()).unwrap();
    let under = dirs.resolve(&loader, "config/blocker.txt/x.txt").unwrap();
    assert_eq!(dirs.fos_open(fd, under, false), Err(FNF));
    // Traversal, parent escapes and foreign absolute paths never resolve
    // into the namespace, so no stream can be opened on them.
    assert!(dirs.resolve(&loader, "../escape.txt").is_err());
    assert!(dirs.resolve(&loader, "config/../../escape.txt").is_err());
    let foreign = if cfg!(windows) {
        r"C:\elsewhere\x.txt"
    } else {
        "/elsewhere/x.txt"
    };
    assert!(dirs.resolve(&loader, foreign).is_err());
}
