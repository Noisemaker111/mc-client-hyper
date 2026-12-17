//! Zero-Cranelift warm native object executor over [`AotSymbolManifest`]
//! and [`LoadedObject`].
//!
//! On warm server boots, [`CachedObjectExecutor::open`] reads
//! `manifest.mchaot` from `cache_dir` in O(1) without touching Cranelift or
//! loading any `.o` files up front. Individual `.o` files are resolved
//! safely inside `cache_dir`, loaded via [`LoadedObject::from_bytes`]
//! strictly once on first symbol demand, and invoked directly from W^X
//! `READ_EXECUTE` pages.

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::object_aot::{AotObjectError, AotSymbolEntry, AotSymbolManifest};
use crate::object_loader::{HookSymbolTable, LoadedObject, ObjectLoadError};

/// Filename of the binary symbol manifest stored inside `cache_dir`.
pub const MANIFEST_FILENAME: &str = "manifest.mchaot";

/// Errors returned by [`CachedObjectExecutor`] when opening a warm cache,
/// resolving manifest symbols, validating `.o` paths, loading native
/// objects, or invoking cached functions.
#[derive(Debug)]
pub enum CachedExecError {
    /// Filesystem error reading the manifest or cached `.o` bytes.
    Io(std::io::Error),
    /// Manifest decoding/validation error or unsafe `.o` path traversal.
    Manifest(String),
    /// Failed to parse, relocate, or W^X-protect a cached `.o` image.
    ObjectLoad(ObjectLoadError),
    /// Requested symbol is not present in the loaded [`AotSymbolManifest`].
    SymbolNotInManifest(String),
    /// Cached `.o` file referenced by the manifest is missing on disk.
    MissingObjectFile(PathBuf),
}

impl fmt::Display for CachedExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "cached executor I/O error: {err}"),
            Self::Manifest(msg) => write!(f, "cached executor manifest error: {msg}"),
            Self::ObjectLoad(err) => write!(f, "cached object load error: {err}"),
            Self::SymbolNotInManifest(sym) => {
                write!(f, "symbol `{sym}` not found in AOT manifest")
            }
            Self::MissingObjectFile(path) => {
                write!(f, "missing cached object file `{}`", path.display())
            }
        }
    }
}

impl std::error::Error for CachedExecError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::ObjectLoad(err) => Some(err),
            Self::Manifest(_) | Self::SymbolNotInManifest(_) | Self::MissingObjectFile(_) => None,
        }
    }
}

impl From<std::io::Error> for CachedExecError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<ObjectLoadError> for CachedExecError {
    fn from(err: ObjectLoadError) -> Self {
        Self::ObjectLoad(err)
    }
}

impl From<AotObjectError> for CachedExecError {
    fn from(err: AotObjectError) -> Self {
        match err {
            AotObjectError::Io(io_err) => Self::Io(io_err),
            other => Self::Manifest(other.to_string()),
        }
    }
}

/// Zero-Cranelift warm executor that resolves mod symbols in O(1) via
/// [`AotSymbolManifest`] and lazily maps each referenced `.o` file once
/// into W^X executable memory via [`LoadedObject`].
pub struct CachedObjectExecutor {
    cache_dir: PathBuf,
    manifest: AotSymbolManifest,
    hooks: HookSymbolTable,
    symbol_index: HashMap<String, usize>,
    loaded_by_object: HashMap<String, LoadedObject>,
}

impl fmt::Debug for CachedObjectExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedObjectExecutor")
            .field("cache_dir", &self.cache_dir)
            .field("symbol_count", &self.manifest.len())
            .field("loaded_object_count", &self.loaded_by_object.len())
            .finish_non_exhaustive()
    }
}

impl CachedObjectExecutor {
    /// Opens a warm `cache_dir` by reading `manifest.mchaot` in O(1)
    /// without loading any `.o` files yet.
    pub fn open(
        cache_dir: impl AsRef<Path>,
        hooks: HookSymbolTable,
    ) -> Result<Self, CachedExecError> {
        let cache_dir = cache_dir.as_ref().to_path_buf();
        let manifest_path = cache_dir.join(MANIFEST_FILENAME);
        let manifest = AotSymbolManifest::load_from_file(&manifest_path)?;
        Ok(Self::from_manifest(cache_dir, manifest, hooks))
    }

    /// Constructs an executor around an in-memory [`AotSymbolManifest`]
    /// and `cache_dir` without loading any `.o` files up front.
    pub fn from_manifest(
        cache_dir: impl AsRef<Path>,
        manifest: AotSymbolManifest,
        hooks: HookSymbolTable,
    ) -> Self {
        let entries = manifest.entries();
        let mut symbol_index = HashMap::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            symbol_index.entry(entry.symbol_name.clone()).or_insert(idx);
        }
        Self {
            cache_dir: cache_dir.as_ref().to_path_buf(),
            manifest,
            hooks,
            symbol_index,
            loaded_by_object: HashMap::new(),
        }
    }

    /// Root directory containing `manifest.mchaot` and cached `.o` files.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Underlying symbol manifest.
    pub const fn manifest(&self) -> &AotSymbolManifest {
        &self.manifest
    }

    /// Total number of symbols indexed in the manifest.
    pub fn symbol_count(&self) -> usize {
        self.manifest.len()
    }

    /// Number of `.o` files lazily loaded into executable memory so far.
    pub fn loaded_object_count(&self) -> usize {
        self.loaded_by_object.len()
    }

    /// O(1) check whether `symbol` is present in the manifest.
    ///
    /// Accepts emitted native symbol names as well as `Class::method`
    /// or `Class.method` identifiers.
    pub fn contains_symbol(&self, symbol: &str) -> bool {
        self.lookup_entry(symbol).is_some()
    }

    /// O(1) manifest entry lookup by native symbol name or
    /// `Class::method` / `Class.method`.
    pub fn lookup_entry(&self, symbol: &str) -> Option<&AotSymbolEntry> {
        if let Some(&idx) = self.symbol_index.get(symbol) {
            return self.manifest.entries().get(idx);
        }
        if let Some((class_name, method_name)) = symbol.split_once("::") {
            return self.manifest.lookup(class_name, method_name);
        }
        if let Some((class_name, method_name)) = symbol.rsplit_once('.') {
            return self.manifest.lookup(class_name, method_name);
        }
        None
    }

    /// Resolves `symbol` in O(1) against the manifest, lazily loads its
    /// backing `.o` file once from inside `cache_dir`, and returns a
    /// reference to the cached [`LoadedObject`] paired with the resolved
    /// native symbol name.
    pub fn ensure_loaded_for_symbol(
        &mut self,
        symbol: &str,
    ) -> Result<(&LoadedObject, String), CachedExecError> {
        let entry = self
            .lookup_entry(symbol)
            .ok_or_else(|| CachedExecError::SymbolNotInManifest(symbol.to_string()))?;
        let object_key = entry.object_file.clone();
        let resolved_symbol = entry.symbol_name.clone();
        let loaded = self.ensure_loaded_object(&object_key)?;
        Ok((loaded, resolved_symbol))
    }

    /// Eagerly loads every `.o` referenced by the manifest, returning the
    /// total number of loaded objects.
    pub fn preload_all(&mut self) -> Result<usize, CachedExecError> {
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::new();
        for entry in self.manifest.entries() {
            if seen.insert(entry.object_file.clone()) {
                keys.push(entry.object_file.clone());
            }
        }
        for key in keys {
            let _loaded = self.ensure_loaded_object(&key)?;
        }
        Ok(self.loaded_by_object.len())
    }

    /// Invokes an `extern "C" fn(*mut u8) -> i64` symbol lazily from disk.
    ///
    /// # Safety
    /// Caller must ensure `symbol` matches `extern "C" fn(*mut u8) -> i64`
    /// and `ctx` is valid for the duration of the call.
    pub unsafe fn call_ctx_i64(
        &mut self,
        symbol: &str,
        ctx: *mut u8,
    ) -> Result<i64, CachedExecError> {
        let (loaded, resolved) = self.ensure_loaded_for_symbol(symbol)?;
        // SAFETY: caller guarantees ABI and `ctx` validity for `resolved`.
        Ok(unsafe { loaded.call_ctx_i64(&resolved, ctx)? })
    }

    /// Invokes an `extern "C" fn(*mut u8, i64) -> i64` symbol lazily from disk.
    ///
    /// # Safety
    /// Caller must ensure `symbol` matches `extern "C" fn(*mut u8, i64) -> i64`
    /// and `ctx` is valid for the duration of the call.
    pub unsafe fn call_ctx_i64_arg1(
        &mut self,
        symbol: &str,
        ctx: *mut u8,
        arg1: i64,
    ) -> Result<i64, CachedExecError> {
        let (loaded, resolved) = self.ensure_loaded_for_symbol(symbol)?;
        // SAFETY: caller guarantees ABI and `ctx` validity for `resolved`.
        Ok(unsafe { loaded.call_ctx_i64_arg1(&resolved, ctx, arg1)? })
    }

    /// Invokes an `extern "C" fn(i32, i32) -> i32` symbol lazily from disk.
    ///
    /// # Safety
    /// Caller must ensure `symbol` matches `extern "C" fn(i32, i32) -> i32`.
    pub unsafe fn call_i32_i32_to_i32(
        &mut self,
        symbol: &str,
        a: i32,
        b: i32,
    ) -> Result<i32, CachedExecError> {
        let (loaded, resolved) = self.ensure_loaded_for_symbol(symbol)?;
        // SAFETY: caller guarantees ABI compatibility for `resolved`.
        Ok(unsafe { loaded.call_i32_i32_to_i32(&resolved, a, b)? })
    }

    /// Invokes an `extern "C" fn(*mut u8) -> i32` symbol lazily from disk.
    ///
    /// # Safety
    /// Caller must ensure `symbol` matches `extern "C" fn(*mut u8) -> i32`
    /// and `ctx` is valid for the duration of the call.
    pub unsafe fn call_ctx_i32(
        &mut self,
        symbol: &str,
        ctx: *mut u8,
    ) -> Result<i32, CachedExecError> {
        let (loaded, resolved) = self.ensure_loaded_for_symbol(symbol)?;
        // SAFETY: caller guarantees ABI and `ctx` validity for `resolved`.
        Ok(unsafe { loaded.call_ctx_i32(&resolved, ctx)? })
    }

    /// Invokes an `extern "C" fn(*mut u8, i32) -> i32` symbol lazily from disk.
    ///
    /// # Safety
    /// Caller must ensure `symbol` matches `extern "C" fn(*mut u8, i32) -> i32`
    /// and `ctx` is valid for the duration of the call.
    pub unsafe fn call_ctx_i32_arg1(
        &mut self,
        symbol: &str,
        ctx: *mut u8,
        arg0: i32,
    ) -> Result<i32, CachedExecError> {
        let (loaded, resolved) = self.ensure_loaded_for_symbol(symbol)?;
        // SAFETY: caller guarantees ABI and `ctx` validity for `resolved`.
        Ok(unsafe { loaded.call_ctx_i32_arg1(&resolved, ctx, arg0)? })
    }

    /// Invokes an `extern "C" fn(*mut u8, i32, i32) -> i32` symbol lazily from disk.
    ///
    /// # Safety
    /// Caller must ensure `symbol` matches `extern "C" fn(*mut u8, i32, i32) -> i32`
    /// and `ctx` is valid for the duration of the call.
    pub unsafe fn call_ctx_i32_arg2(
        &mut self,
        symbol: &str,
        ctx: *mut u8,
        arg0: i32,
        arg1: i32,
    ) -> Result<i32, CachedExecError> {
        let (loaded, resolved) = self.ensure_loaded_for_symbol(symbol)?;
        // SAFETY: caller guarantees ABI and `ctx` validity for `resolved`.
        Ok(unsafe { loaded.call_ctx_i32_arg2(&resolved, ctx, arg0, arg1)? })
    }

    fn ensure_loaded_object(&mut self, object_key: &str) -> Result<&LoadedObject, CachedExecError> {
        if !self.loaded_by_object.contains_key(object_key) {
            let path = self.resolve_object_path(object_key)?;
            let bytes = std::fs::read(&path)?;
            let loaded = LoadedObject::from_bytes(&bytes, &self.hooks)?;
            self.loaded_by_object.insert(object_key.to_string(), loaded);
        }
        Ok(self
            .loaded_by_object
            .get(object_key)
            .expect("loaded object was just inserted"))
    }

    fn resolve_object_path(&self, object_file: &str) -> Result<PathBuf, CachedExecError> {
        if object_file.is_empty() {
            return Err(CachedExecError::Manifest(
                "empty object_file in manifest".to_string(),
            ));
        }
        if object_file.split(['/', '\\']).any(|seg| seg == "..") {
            return Err(CachedExecError::Manifest(format!(
                "path traversal rejected for object `{object_file}`"
            )));
        }

        let obj_path = Path::new(object_file);
        if obj_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(CachedExecError::Manifest(format!(
                "path traversal rejected for object `{object_file}`"
            )));
        }

        let has_root_or_prefix = obj_path.is_absolute()
            || obj_path
                .components()
                .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)));

        let candidate = if has_root_or_prefix {
            self.resolve_prefixed_object_path(object_file, obj_path)?
        } else if let Ok(rel) = obj_path.strip_prefix(&self.cache_dir)
            && !rel.as_os_str().is_empty()
        {
            self.cache_dir.join(rel)
        } else {
            self.cache_dir.join(obj_path)
        };

        match std::fs::metadata(&candidate) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(CachedExecError::MissingObjectFile(candidate)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(CachedExecError::MissingObjectFile(candidate));
            }
            Err(err) => return Err(CachedExecError::Io(err)),
        }

        let canon_cache = std::fs::canonicalize(&self.cache_dir)?;
        let canon_candidate = std::fs::canonicalize(&candidate)?;
        if !canon_candidate.starts_with(&canon_cache) {
            return Err(CachedExecError::Manifest(format!(
                "resolved object path `{object_file}` escapes cache directory"
            )));
        }

        Ok(canon_candidate)
    }

    fn resolve_prefixed_object_path(
        &self,
        raw: &str,
        obj_path: &Path,
    ) -> Result<PathBuf, CachedExecError> {
        if let Ok(rel) = obj_path.strip_prefix(&self.cache_dir)
            && !rel.as_os_str().is_empty()
        {
            return Ok(self.cache_dir.join(rel));
        }
        if let Ok(canon_cache) = std::fs::canonicalize(&self.cache_dir) {
            if let Ok(rel) = obj_path.strip_prefix(&canon_cache)
                && !rel.as_os_str().is_empty()
            {
                return Ok(self.cache_dir.join(rel));
            }
            if let (Some(parent), Some(file_name)) = (obj_path.parent(), obj_path.file_name())
                && let Ok(canon_parent) = std::fs::canonicalize(parent)
                && let Ok(rel_parent) = canon_parent.strip_prefix(&canon_cache)
            {
                return Ok(self.cache_dir.join(rel_parent).join(file_name));
            }
        }
        Err(CachedExecError::Manifest(format!(
            "object path `{raw}` is outside cache directory"
        )))
    }
}
