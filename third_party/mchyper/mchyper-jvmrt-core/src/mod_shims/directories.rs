//! A directory-only namespace for isolated mod execution. File and NIO
//! share it. Unmounted access and unsupported options must stay visible.
use super::*;
use crate::classloader::{SHIM_CLASS_DIRECTORY_ATTRIBUTES, SHIM_CLASS_DIRECTORY_PROVIDER};
use std::path::{Component, Path, PathBuf};

const WINDOWS: &str = "java/io/WinNTFileSystem";
const PROVIDER: &str = "java/nio/file/spi/FileSystemProvider";
const ATTRS: &str = "java/nio/file/attribute/BasicFileAttributes";

#[derive(Default)]
pub(super) struct Directories {
    provider: Option<ObjHandle>,
    file_path_slot: Option<usize>,
    entries: HashMap<PathBuf, PathBuf>,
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
        let relative = if path.is_absolute() {
            path.strip_prefix(root)
                .map_err(|_| "path outside isolated game directory")?
        } else {
            path
        };
        let mut result = root.to_owned();
        for part in relative.components() {
            match part {
                Component::Normal(name) => result.push(name),
                Component::CurDir => continue,
                Component::ParentDir if result != root => {
                    result.pop();
                }
                _ => return Err("path escapes isolated game directory".into()),
            }
            if let Some(canonical) = self.entries.get(&key(&result)) {
                result = canonical.clone();
            }
        }
        Ok(result)
    }

    fn create(&mut self, path: PathBuf) -> Result<(), &'static str> {
        if self.entries.contains_key(&key(&path)) {
            return Err("java/nio/file/FileAlreadyExistsException");
        }
        if !path
            .parent()
            .is_some_and(|parent| self.entries.contains_key(&key(parent)))
        {
            return Err("java/nio/file/NoSuchFileException");
        }
        self.entries.insert(key(&path), path);
        Ok(())
    }
}

fn nio_path(
    st: &mut ShimState,
    loader: &ModClassLoader,
    rt: &McRuntime,
    args: &[JValue],
) -> Result<PathBuf, String> {
    let path = recv_handle(&args[1..])?;
    let value = heap_string(rt, object_prop_get(st, path, "path")).ok_or("missing NIO path")?;
    let options = args
        .last()
        .and_then(|v| v.as_ref())
        .and_then(|h| array_len_of(rt, h));
    if options != Some(0) {
        return Err("directory provider supports empty options only".into());
    }
    st.directories.resolve(loader, &value)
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
                let result = if method == "createDirectory0" {
                    i32::from(dirs.create(path).is_ok())
                } else if dirs.entries.contains_key(&key(&path)) {
                    1 | 4 // BA_EXISTS | BA_DIRECTORY
                } else {
                    0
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
        "exists",
        "(Ljava/nio/file/Path;[Ljava/nio/file/LinkOption;)Z",
        |loader, state, rt, args| {
            let mut st = lock(state);
            let path = nio_path(&mut st, loader, rt, args)?;
            Ok(Some(JValue::I32(i32::from(
                st.directories.entries.contains_key(&key(&path)),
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
                .map_err(|class| loader.implicit_exception(class, rt))?;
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
                if !st.directories.entries.contains_key(&key(&path)) {
                    if method == "readAttributesIfExists" {
                        return Ok(Some(JValue::Null));
                    }
                    return Err(loader.implicit_exception("java/nio/file/NoSuchFileException", rt));
                }
                Ok(Some(JValue::Ref(
                    rt.heap.alloc_instance(SHIM_CLASS_DIRECTORY_ATTRIBUTES, 0),
                )))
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
            move |_, rt, args| {
                if rt.heap.class_id_of(recv_handle(args)?) != Some(SHIM_CLASS_DIRECTORY_ATTRIBUTES)
                {
                    return Err("unsupported attributes receiver".into());
                }
                Ok(Some(JValue::I32(i32::from(method == "isDirectory"))))
            },
        );
    }
}
