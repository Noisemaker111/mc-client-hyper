//! An in-memory namespace for isolated mod execution. File and NIO share
//! its directories and regular files; nothing reaches the host disk.
//! Unmounted access and unsupported options must stay visible.
use super::*;
use crate::classloader::{SHIM_CLASS_DIRECTORY_ATTRIBUTES, SHIM_CLASS_DIRECTORY_PROVIDER};
use channels::{EXISTS, IsolatedFile};
use std::path::{Component, Path, PathBuf};

const WINDOWS: &str = "java/io/WinNTFileSystem";
const PROVIDER: &str = "java/nio/file/spi/FileSystemProvider";
const ATTRS: &str = "java/nio/file/attribute/BasicFileAttributes";
const ACCESS: &str = "(Ljava/nio/file/Path;[Ljava/nio/file/AccessMode;)V";
const CHANNEL: &str = "(Ljava/nio/file/Path;Ljava/util/Set;[Ljava/nio/file/attribute/FileAttribute;)Ljava/nio/channels/SeekableByteChannel;";
const MISSING: &str = "java/nio/file/NoSuchFileException";
const OPEN_OPTION: &str = "java/nio/file/StandardOpenOption";

mod channels;
mod legacy;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Directories {
    provider: Option<ObjHandle>,
    file_path_slot: Option<usize>,
    entries: HashMap<PathBuf, PathBuf>,
    files: HashMap<PathBuf, IsolatedFile>,
    channels: HashMap<ObjHandle, channels::Channel>,
    /// Attribute snapshots of regular files and the size they reported.
    file_attributes: HashMap<ObjHandle, u64>,
    /// Legacy `FileOutputStream` sessions keyed by `FileDescriptor` handle.
    streams: HashMap<ObjHandle, legacy::Stream>,
    stream_ids: u64,
    fd_access: Option<ObjHandle>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Missing,
    Directory,
    File,
}

fn key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.as_os_str().to_ascii_lowercase())
    } else {
        path.to_owned()
    }
}

impl Directories {
    fn resolve(&mut self, loader: &ModClassLoader, raw: &str) -> Result<PathBuf, String> {
        let root = loader
            .isolated_root
            .as_deref()
            .ok_or("no isolated directory provider installed")?;
        if self.entries.is_empty() {
            for entry in [root.to_owned(), root.join("config"), root.join("mods")] {
                self.entries.insert(key(&entry), entry);
            }
        }
        let path = Path::new(raw);
        let mut relative = path.components();
        if path.is_absolute() {
            for expected in root.components() {
                let Some(actual) = relative.next() else {
                    return Err("path outside isolated game directory".into());
                };
                if actual != expected
                    && !(cfg!(windows)
                        && actual
                            .as_os_str()
                            .eq_ignore_ascii_case(expected.as_os_str()))
                {
                    return Err("path outside isolated game directory".into());
                }
            }
        }
        let mut result = root.to_owned();
        for part in relative {
            match part {
                Component::Normal(name) => result.push(name),
                Component::CurDir => continue,
                Component::ParentDir if result != root => {
                    result.pop();
                }
                _ => return Err("path escapes isolated game directory".into()),
            }
            let name = key(&result);
            if let Some(canonical) = self.entries.get(&name) {
                result = canonical.clone();
            } else if let Some(file) = self.files.get(&name) {
                result = file.path.clone();
            }
        }
        Ok(result)
    }

    fn kind(&self, path: &Path) -> Kind {
        let name = key(path);
        if self.entries.contains_key(&name) {
            Kind::Directory
        } else if self.files.contains_key(&name) {
            Kind::File
        } else {
            Kind::Missing
        }
    }

    fn create(&mut self, path: PathBuf) -> Result<(), &'static str> {
        if self.kind(&path) != Kind::Missing {
            return Err(EXISTS);
        }
        if !path
            .parent()
            .is_some_and(|parent| self.entries.contains_key(&key(parent)))
        {
            return Err(MISSING);
        }
        self.entries.insert(key(&path), path);
        Ok(())
    }
}

// WindowsLinkSupport collapses dot segments before checking names. Resolve
// the original spelling first so even a transient exit from the mount fails.
pub(super) fn real_path(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    absolute: &str,
) -> Result<String, ClassLoadError> {
    let (class, reason) = {
        let mut st = lock(state);
        let dirs = &mut st.directories;
        let path = dirs.resolve(loader, absolute)?;
        if dirs.kind(&path) != Kind::Missing {
            return path
                .into_os_string()
                .into_string()
                .map_err(|_| "non-Unicode isolated path".to_owned().into());
        }
        if path.ancestors().skip(1).any(|p| dirs.kind(p) == Kind::File) {
            (
                "java/nio/file/FileSystemException",
                Some("The directory name is invalid"),
            )
        } else {
            (MISSING, None)
        }
    };
    // Use the JDK constructor when available so callers can inspect getFile()
    // and getReason(), without holding the namespace lock across bytecode.
    if !loader.ensure_class_loaded(class) {
        return Err(exception(loader, rt, class));
    }
    let object = loader.new_instance(class, rt)?;
    let file = JValue::Ref(
        rt.heap
            .alloc_string(path_operations::normalized_text(absolute)),
    );
    let reason = reason.map_or(JValue::Null, |s| JValue::Ref(rt.heap.alloc_string(s)));
    loader.invoke_constructor(
        object,
        class,
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        &[file, JValue::Null, reason],
        rt,
    )?;
    // IOException's shim stores only text. FileSystemException.getReason()
    // needs the original nullable reference, including a missing reason.
    set_object_prop(&mut lock(state), object, "detailMessage", reason);
    Err(loader.thrown(object, rt))
}

// The exception may be the first reference to its class. Materialize its
// superclasses so bytecode catching IOException or Exception sees it too.
fn exception(loader: &mut ModClassLoader, rt: &mut McRuntime, class: &str) -> ClassLoadError {
    loader.ensure_class_loaded(class);
    loader.implicit_exception(class, rt)
}

fn resolve_path(
    st: &mut ShimState,
    loader: &ModClassLoader,
    rt: &McRuntime,
    args: &[JValue],
) -> Result<PathBuf, String> {
    let path = recv_handle(&args[1..])?;
    let value = heap_string(rt, object_prop_get(st, path, "path")).ok_or("missing NIO path")?;
    st.directories.resolve(loader, &value)
}

fn nio_path(
    st: &mut ShimState,
    loader: &ModClassLoader,
    rt: &McRuntime,
    args: &[JValue],
) -> Result<PathBuf, String> {
    let options = args
        .last()
        .and_then(|v| v.as_ref())
        .and_then(|h| array_len_of(rt, h));
    if options != Some(0) {
        return Err("directory provider supports empty options only".into());
    }
    resolve_path(st, loader, rt, args)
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
        WINDOWS,
        "initIDs",
        "()V",
        |loader, state, _, _| {
            let slot = loader
                .field_slot_by_name("java/io/File", "path")
                .ok_or_else(|| "missing File.path".to_owned())?;
            lock(state).directories.file_path_slot = Some(slot);
            Ok(None)
        },
    );
    for (method, desc) in [
        ("getBooleanAttributes0", "(Ljava/io/File;)I"),
        ("createDirectory0", "(Ljava/io/File;)Z"),
        ("checkAccess0", "(Ljava/io/File;I)Z"),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            WINDOWS,
            method,
            desc,
            move |loader, state, rt, args| {
                let mut st = lock(state);
                let dirs = &mut st.directories;
                let slot = dirs
                    .file_path_slot
                    .ok_or_else(|| "uninitialized File.path slot".to_owned())?;
                let file = recv_handle(&args[1..])?;
                let value = rt
                    .heap
                    .get_field(file, slot)
                    .ok()
                    .and_then(|v| heap_string(rt, v))
                    .ok_or_else(|| "invalid File.path".to_owned())?;
                if value.is_empty() {
                    return Ok(Some(JValue::I32(0)));
                }
                let path = dirs.resolve(loader, &value)?;
                let result = match (method, dirs.kind(&path)) {
                    ("createDirectory0", _) => i32::from(dirs.create(path).is_ok()),
                    // Every mounted entry is readable, writable and executable.
                    ("checkAccess0", kind) => i32::from(kind != Kind::Missing),
                    (_, Kind::Directory) => 1 | 4, // BA_EXISTS | BA_DIRECTORY
                    (_, Kind::File) => 1 | 2,      // BA_EXISTS | BA_REGULAR
                    (_, Kind::Missing) => 0,
                };
                Ok(Some(JValue::I32(result)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        WINDOWS,
        "canonicalize0",
        "(Ljava/lang/String;)Ljava/lang/String;",
        |loader, state, rt, args| {
            let path = lock(state)
                .directories
                .resolve(loader, &str_arg(rt, args, 1)?)?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(
                path.to_str().ok_or_else(|| "non-Unicode path".to_owned())?,
            ))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/nio/file/FileSystem",
        "provider",
        "()Ljava/nio/file/spi/FileSystemProvider;",
        |state, rt, _| {
            let mut st = lock(state);
            let handle = st
                .directories
                .provider
                .get_or_insert_with(|| rt.heap.alloc_instance(SHIM_CLASS_DIRECTORY_PROVIDER, 0));
            Ok(Some(JValue::Ref(*handle)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        PROVIDER,
        "checkAccess",
        ACCESS,
        |loader, state, rt, args| {
            if args[1..].iter().copied().any(is_null_value) {
                return Err(exception(loader, rt, "java/lang/NullPointerException"));
            }
            let modes = recv_handle(&args[2..])?;
            let len = array_len_of(rt, modes).ok_or_else(|| "missing access modes".to_owned())?;
            for index in 0..len {
                let mode = array_elem_of(rt, modes, index)
                    .ok_or_else(|| "missing access mode".to_owned())?;
                if is_null_value(mode) {
                    return Err(exception(loader, rt, "java/lang/NullPointerException"));
                }
                if !["READ", "WRITE", "EXECUTE"]
                    .iter()
                    .any(|name| loader.get_static("java/nio/file/AccessMode", name) == Some(mode))
                {
                    return Err("unsupported isolated access mode".to_owned().into());
                }
            }
            // All mounted entries are readable, writable and traversable.
            // An empty mode array is the existence probe in createDirectories
            // and Files.notExists.
            let mut st = lock(state);
            let path = resolve_path(&mut st, loader, rt, args)?;
            if st.directories.kind(&path) == Kind::Missing {
                return Err(exception(loader, rt, MISSING));
            }
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        PROVIDER,
        "newByteChannel",
        CHANNEL,
        |loader, state, rt, args| {
            if args[1..].iter().copied().any(is_null_value) {
                return Err(exception(loader, rt, "java/lang/NullPointerException"));
            }
            let set = recv_handle(&args[2..])?;
            let options = lock(state)
                .sets
                .get(&set.0)
                .cloned()
                .ok_or_else(|| "untracked channel option set".to_owned())?;
            let options = channels::parse_options(loader, rt, &options)?;
            let path = nio_path(&mut lock(state), loader, rt, args)?;
            let planned = lock(state).directories.plan(path, options);
            let plan = planned.map_err(|class| exception(loader, rt, class))?;
            let handle = channels::alloc_channel(loader, rt)?;
            let mut st = lock(state);
            let channel = st.directories.apply(plan);
            st.directories.channels.insert(handle, channel);
            Ok(Some(JValue::Ref(handle)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        PROVIDER,
        "exists",
        "(Ljava/nio/file/Path;[Ljava/nio/file/LinkOption;)Z",
        |loader, state, rt, args| {
            let mut st = lock(state);
            let path = nio_path(&mut st, loader, rt, args)?;
            Ok(Some(JValue::I32(i32::from(
                st.directories.kind(&path) != Kind::Missing,
            ))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        PROVIDER,
        "createDirectory",
        "(Ljava/nio/file/Path;[Ljava/nio/file/attribute/FileAttribute;)V",
        |loader, state, rt, args| {
            let mut st = lock(state);
            let path = nio_path(&mut st, loader, rt, args)?;
            st.directories
                .create(path)
                .map_err(|class| exception(loader, rt, class))?;
            Ok(None)
        },
    );
    for method in ["readAttributesIfExists", "readAttributes"] {
        reg_ctx(
            loader,
            state,
            count,
            PROVIDER,
            method,
            "(Ljava/nio/file/Path;Ljava/lang/Class;[Ljava/nio/file/LinkOption;)Ljava/nio/file/attribute/BasicFileAttributes;",
            move |loader, state, rt, args| {
                let class = recv_handle(&args[2..])?;
                if loader.class_name_of_object(class) != Some(ATTRS) {
                    return Err(
                        loader.implicit_exception("java/lang/UnsupportedOperationException", rt)
                    );
                }
                let mut st = lock(state);
                let path = nio_path(&mut st, loader, rt, args)?;
                if st.directories.kind(&path) == Kind::Missing {
                    if method == "readAttributesIfExists" {
                        return Ok(Some(JValue::Null));
                    }
                    return Err(exception(loader, rt, MISSING));
                }
                let attributes = rt.heap.alloc_instance(SHIM_CLASS_DIRECTORY_ATTRIBUTES, 0);
                if let Some(size) = st.directories.size_of(&path) {
                    st.directories.file_attributes.insert(attributes, size);
                }
                Ok(Some(JValue::Ref(attributes)))
            },
        );
    }
    for method in ["isDirectory", "isOther", "isRegularFile", "isSymbolicLink"] {
        reg(
            loader,
            state,
            count,
            ATTRS,
            method,
            "()Z",
            move |state, rt, args| {
                let file = attributes(state, rt, args)?.is_some();
                let kind = if file { "isRegularFile" } else { "isDirectory" };
                Ok(Some(JValue::I32(i32::from(method == kind))))
            },
        );
    }
    reg(
        loader,
        state,
        count,
        ATTRS,
        "size",
        "()J",
        |state, rt, args| {
            let size = attributes(state, rt, args)?
                .ok_or_else(|| "isolated directories do not report a size".to_owned())?;
            Ok(Some(JValue::I64(size as i64)))
        },
    );
    channels::register(loader, state, count);
    legacy::register(loader, state, count);
}

/// The reported size of a regular file snapshot, or `None` for a directory.
fn attributes(
    state: &Arc<Mutex<ShimState>>,
    rt: &McRuntime,
    args: &[JValue],
) -> Result<Option<u64>, String> {
    let handle = recv_handle(args)?;
    if rt.heap.class_id_of(handle) != Some(SHIM_CLASS_DIRECTORY_ATTRIBUTES) {
        return Err("unsupported attributes receiver".into());
    }
    Ok(lock(state)
        .directories
        .file_attributes
        .get(&handle)
        .copied())
}
