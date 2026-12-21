//! An in-memory namespace for isolated mod execution, with an optional
//! read-only, canonical-root-bounded backing for an authorized game directory.
//! File and NIO share its directories and regular files; writes and new
//! entries stay in the in-memory overlay and never reach the host disk.
//! Unmounted access and unsupported options must stay visible.
use super::*;
use crate::classloader::{SHIM_CLASS_DIRECTORY_ATTRIBUTES, SHIM_CLASS_DIRECTORY_PROVIDER};
use channels::{EXISTS, IsolatedFile};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

const WINDOWS: &str = "java/io/WinNTFileSystem";
const PROVIDER: &str = "java/nio/file/spi/FileSystemProvider";
const ATTRS: &str = "java/nio/file/attribute/BasicFileAttributes";
const ACCESS: &str = "(Ljava/nio/file/Path;[Ljava/nio/file/AccessMode;)V";
const CHANNEL: &str = "(Ljava/nio/file/Path;Ljava/util/Set;[Ljava/nio/file/attribute/FileAttribute;)Ljava/nio/channels/SeekableByteChannel;";
const MISSING: &str = "java/nio/file/NoSuchFileException";
const OPEN_OPTION: &str = "java/nio/file/StandardOpenOption";
pub(super) const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

mod channels;
mod legacy;
#[cfg(test)]
mod tests;

struct Backing {
    /// Canonical host directory used for containment checks and disk reads.
    canonical: PathBuf,
    /// Logical mount root matching `loader.isolated_root` (no `\\?\` prefix).
    logical: PathBuf,
}

#[derive(Default)]
pub(super) struct Directories {
    provider: Option<ObjHandle>,
    file_path_slot: Option<usize>,
    backing: Option<Backing>,
    entries: HashMap<PathBuf, PathBuf>,
    files: HashMap<PathBuf, IsolatedFile>,
    channels: HashMap<ObjHandle, channels::Channel>,
    /// Attribute snapshots of regular files and the size they reported.
    file_attributes: HashMap<ObjHandle, u64>,
    /// Legacy `FileOutputStream` / `FileInputStream` sessions keyed by `FileDescriptor` handle.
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

impl HostBoundaryProbe {
    /// Opt into a read-only, canonical-root-bounded host backing for an
    /// authorized game directory. Writes and newly created entries stay in
    /// the in-memory overlay and never reach the host filesystem.
    pub fn mount_game_directory(
        &self,
        loader: &mut ModClassLoader,
        game_dir: &Path,
    ) -> Result<(), String> {
        lock(&self.state)
            .directories
            .mount_backing(loader, game_dir)
    }
}

fn key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.as_os_str().to_ascii_lowercase())
    } else {
        path.to_owned()
    }
}

fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    left == right
        || (cfg!(windows)
            && left
                .as_os_str()
                .eq_ignore_ascii_case(right.as_os_str()))
}

fn strip_root_prefix<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    let mut parts = path.components();
    for expected in root.components() {
        let actual = parts.next()?;
        if !component_eq(actual, expected) {
            return None;
        }
    }
    Some(parts.as_path())
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

fn normalize_logical(path: PathBuf) -> PathBuf {
    let mut out = PathBuf::new();
    for part in strip_verbatim(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(super) fn read_host_range(
    file: &mut File,
    position: u64,
    out: &mut [u8],
) -> Result<usize, String> {
    let len = file
        .metadata()
        .map_err(|error| format!("cannot stat backed file: {error}"))?
        .len();
    if position >= len || out.is_empty() {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(position))
        .map_err(|error| format!("cannot seek backed file: {error}"))?;
    let mut read = 0;
    while read < out.len() {
        match file.read(&mut out[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("cannot read backed file: {error}")),
        }
    }
    Ok(read)
}

impl Backing {
    /// Inspect an existing path strictly inside the canonical backing root.
    /// Returns `Ok(None)` when absent; rejects escapes, broken symlinks, and
    /// non-regular non-directory entries.
    fn host_entry(&self, path: &Path) -> Result<Option<(PathBuf, Metadata)>, String> {
        let Some(rel) = strip_root_prefix(path, &self.logical) else {
            return Err("path outside isolated game directory".into());
        };
        let candidate = self.canonical.join(rel);
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(format!("cannot inspect backed path: {error}")),
        }
        let real = match fs::canonicalize(&candidate) {
            Ok(real) => real,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err("broken symbolic link in game directory".into());
            }
            Err(error) => return Err(format!("cannot canonicalize backed path: {error}")),
        };
        if !real.starts_with(&self.canonical) {
            return Err("path escapes isolated game directory".into());
        }
        let meta =
            fs::metadata(&real).map_err(|error| format!("cannot stat backed path: {error}"))?;
        if !meta.is_file() && !meta.is_dir() {
            return Err("unsupported non-regular file in game directory".into());
        }
        Ok(Some((real, meta)))
    }

    fn resolve_existing(&self, path: &Path) -> Result<Option<(PathBuf, bool)>, String> {
        let Some((real, meta)) = self.host_entry(path)? else {
            return Ok(None);
        };
        let rel = strip_root_prefix(&real, &self.canonical)
            .ok_or_else(|| "path escapes isolated game directory".to_owned())?;
        Ok(Some((self.logical.join(rel), meta.is_dir())))
    }
}

impl Directories {
    fn mount_backing(&mut self, loader: &mut ModClassLoader, game_dir: &Path) -> Result<(), String> {
        let canonical = fs::canonicalize(game_dir)
            .map_err(|error| format!("cannot canonicalize game directory: {error}"))?;
        if !canonical.is_dir() {
            return Err("game directory mount must be a directory".into());
        }
        let logical = normalize_logical(
            std::path::absolute(game_dir)
                .map_err(|error| format!("cannot resolve game directory: {error}"))?,
        );
        if let Some(existing) = &loader.isolated_root {
            if key(existing) != key(&logical) {
                return Err("isolated game directory already bound to a different root".into());
            }
        } else {
            loader.use_isolated_game_directory(logical.clone());
        }
        if let Some(existing) = &self.backing {
            return if existing.canonical == canonical && key(&existing.logical) == key(&logical) {
                Ok(())
            } else {
                Err("game directory backing already mounted".into())
            };
        }
        self.backing = Some(Backing { canonical, logical });
        Ok(())
    }

    fn resolve(&mut self, loader: &ModClassLoader, raw: &str) -> Result<PathBuf, String> {
        let root = loader
            .isolated_root
            .as_deref()
            .ok_or("no isolated directory provider installed")?;
        if self.backing.is_none() && self.entries.is_empty() {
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
                if !component_eq(actual, expected) {
                    return Err("path outside isolated game directory".into());
                }
            }
        }
        let mut result = root.to_owned();
        let mut on_disk = self.backing.is_some();
        for part in relative {
            match part {
                Component::Normal(name) => result.push(name),
                Component::CurDir => continue,
                Component::ParentDir if result != root => {
                    result.pop();
                    on_disk = self.backing.is_some() && !self.files.contains_key(&key(&result));
                    continue;
                }
                _ => return Err("path escapes isolated game directory".into()),
            }
            let name = key(&result);
            if let Some(canonical) = self.entries.get(&name) {
                result = canonical.clone();
            } else if let Some(file) = self.files.get(&name) {
                result = file.path.clone();
                on_disk = false;
            } else if on_disk
                && let Some(ref backing) = self.backing
            {
                if let Some((canonical, is_dir)) = backing.resolve_existing(&result)? {
                    result = canonical;
                    on_disk = is_dir;
                } else {
                    on_disk = false;
                }
            }
        }
        Ok(result)
    }

    fn kind_checked(&self, path: &Path) -> Result<Kind, String> {
        let name = key(path);
        if self.entries.contains_key(&name) {
            return Ok(Kind::Directory);
        }
        if self.files.contains_key(&name) {
            return Ok(Kind::File);
        }
        let Some(ref backing) = self.backing else {
            return Ok(Kind::Missing);
        };
        Ok(match backing.host_entry(path)? {
            Some((_, meta)) if meta.is_dir() => Kind::Directory,
            Some((_, meta)) if meta.is_file() => Kind::File,
            _ => Kind::Missing,
        })
    }

    fn kind(&self, path: &Path) -> Kind {
        self.kind_checked(path).unwrap_or(Kind::Missing)
    }

    pub(super) fn parent_is_directory(&self, path: &Path) -> bool {
        path.parent()
            .is_some_and(|parent| self.kind(parent) == Kind::Directory)
    }

    pub(super) fn open_backed_read(&self, path: &Path) -> Result<Option<File>, String> {
        if self.files.contains_key(&key(path)) {
            return Ok(None);
        }
        let Some(ref backing) = self.backing else {
            return Ok(None);
        };
        let Some((real, meta)) = backing.host_entry(path)? else {
            return Ok(None);
        };
        if !meta.is_file() {
            return Ok(None);
        }
        File::open(&real)
            .map(Some)
            .map_err(|error| format!("cannot open backed file: {error}"))
    }

    /// Copy an existing backed regular file into the in-memory overlay before
    /// a write or append that preserves its previous contents.
    pub(super) fn materialize_if_backed(&mut self, path: &Path) -> Result<(), String> {
        let name = key(path);
        if self.files.contains_key(&name) {
            return Ok(());
        }
        let Some(ref backing) = self.backing else {
            return Ok(());
        };
        let Some((real, meta)) = backing.host_entry(path)? else {
            return Ok(());
        };
        if !meta.is_file() {
            return Ok(());
        }
        let len = usize::try_from(meta.len())
            .ok()
            .filter(|len| *len <= MAX_FILE_BYTES)
            .ok_or_else(|| "isolated file exceeds 64 MiB".to_owned())?;
        let mut file = File::open(&real)
            .map_err(|error| format!("cannot open backed file: {error}"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| "isolated file allocation failed".to_owned())?;
        file.by_ref()
            .take((MAX_FILE_BYTES as u64) + 1)
            .read_to_end(&mut data)
            .map_err(|error| format!("cannot read backed file: {error}"))?;
        if data.len() > MAX_FILE_BYTES {
            return Err("isolated file exceeds 64 MiB".to_owned());
        }
        self.files.insert(
            name,
            IsolatedFile {
                path: path.to_owned(),
                data,
            },
        );
        Ok(())
    }

    fn create(&mut self, path: PathBuf) -> Result<(), &'static str> {
        if self.kind(&path) != Kind::Missing {
            return Err(EXISTS);
        }
        if !self.parent_is_directory(&path) {
            return Err(MISSING);
        }
        self.entries.insert(key(&path), path);
        Ok(())
    }

    fn list_names(&self, path: &Path) -> Result<Option<Vec<String>>, String> {
        if self.kind_checked(path)? != Kind::Directory {
            return Ok(None);
        }
        let mut entries = BTreeMap::new();
        if let Some(backing) = &self.backing
            && let Some((real, metadata)) = backing.host_entry(path)?
            && metadata.is_dir()
        {
            let Ok(children) = fs::read_dir(real) else {
                return Ok(None);
            };
            for child in children {
                let Ok(child) = child else {
                    return Ok(None);
                };
                let name = child.file_name();
                entries.insert(key(Path::new(&name)), name);
            }
        }
        let parent = key(path);
        for child in self.entries.values().chain(self.files.values().map(|file| &file.path)) {
            if child.parent().is_some_and(|p| key(p) == parent)
                && let Some(name) = child.file_name()
            {
                entries.insert(key(Path::new(name)), name.to_owned());
            }
        }
        let names = entries.into_values().map(|name| {
            name.into_string().map_err(|_| "non-Unicode game directory entry".to_owned())
        }).collect::<Result<Vec<_>, _>>()?;
        Ok(Some(names))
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
        if dirs.kind_checked(&path)? != Kind::Missing {
            return path
                .into_os_string()
                .into_string()
                .map_err(|_| "non-Unicode isolated path".to_owned().into());
        }
        let mut file_parent = false;
        for ancestor in path.ancestors().skip(1) {
            if dirs.kind_checked(ancestor)? == Kind::File {
                file_parent = true;
                break;
            }
        }
        if file_parent {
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
                let kind = dirs.kind_checked(&path)?;
                let result = match (method, kind) {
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
        "list0",
        "(Ljava/io/File;)[Ljava/lang/String;",
        |loader, state, rt, args| {
            let names = {
                let mut st = lock(state);
                let dirs = &mut st.directories;
                let slot = dirs.file_path_slot.ok_or_else(|| "uninitialized File.path slot".to_owned())?;
                let file = recv_handle(&args[1..])?;
                let value = rt.heap.get_field(file, slot).ok()
                    .and_then(|value| heap_string(rt, value))
                    .ok_or_else(|| "invalid File.path".to_owned())?;
                if value.is_empty() {
                    return Ok(Some(JValue::Null));
                }
                let path = dirs.resolve(loader, &value)?;
                dirs.list_names(&path)?
            };
            let Some(names) = names else {
                return Ok(Some(JValue::Null));
            };
            let elements: Vec<_> = names.into_iter()
                .map(|name| JValue::Ref(rt.heap.alloc_string(name)))
                .collect();
            Ok(Some(alloc_object_array(rt, &elements)))
        },
    );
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
            if st.directories.kind_checked(&path)? == Kind::Missing {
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
                .collections.sets
                .get(&set.0)
                .cloned()
                .ok_or_else(|| "untracked channel option set".to_owned())?;
            let options = channels::parse_options(loader, rt, &options)?;
            let path = nio_path(&mut lock(state), loader, rt, args)?;
            let planned = lock(state).directories.plan(path, options);
            let plan = planned.map_err(|class| exception(loader, rt, class))?;
            let handle = channels::alloc_channel(loader, rt)?;
            let mut st = lock(state);
            let channel = st.directories.apply_checked(plan)?;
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
                st.directories.kind_checked(&path)? != Kind::Missing,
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
                if st.directories.kind_checked(&path)? == Kind::Missing {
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
