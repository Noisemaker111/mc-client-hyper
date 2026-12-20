//! Lazy multi-jar class lookup over ZIP central directories.
//!
//! [`PlatformClassIndex::from_dirs`] walks every `.jar` and `.jmod`
//! under the given directories and scans only each archive's
//! end-of-central-directory record and central directory (in parallel,
//! never decompressing entries). Nested Jar-in-Jar archives
//! (`META-INF/jarjar/*.jar`) are opened transiently during indexing to
//! index their `.class` entries, then only offsets are retained.
//! [`PlatformClassIndex::load_class_bytes`] later fetches a single
//! `.class` entry on demand by seeking straight to its ZIP local file
//! header and decoding just that entry (stored or raw DEFLATE).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Structurally discovers class-search directories for a pack folder in
/// precedence order: `<pack_dir>/mods`, `<pack_dir>/libraries`, then every
/// existing directory in `extra_libs` (deduplicated, first occurrence wins).
pub fn discover_pack_class_dirs(pack_dir: &Path, extra_libs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    for candidate in [pack_dir.join("mods"), pack_dir.join("libraries")] {
        if candidate.is_dir() && seen.insert(candidate.clone()) {
            dirs.push(candidate);
        }
    }
    for extra in extra_libs {
        if extra.is_dir() && seen.insert(extra.clone()) {
            dirs.push(extra.clone());
        }
    }
    dirs
}

/// Discovers a host JDK `jmods/` directory (from `JAVA_HOME`, `~/.mmt/jdks`,
/// or standard JDK install roots) so pure-Java JDK classes such as
/// `java/util/BitSet` can be lazily lifted on demand.
pub fn discover_jmods_dir() -> Option<PathBuf> {
    if let Some(java_home) = std::env::var_os("JAVA_HOME") {
        let jmods = PathBuf::from(java_home).join("jmods");
        if jmods.is_dir() {
            return Some(jmods);
        }
    }
    let mut all_candidates = Vec::new();
    for root in [
        Path::new(r"C:\Program Files\Microsoft"),
        Path::new(r"C:\Program Files\Eclipse Adoptium"),
        Path::new("/usr/lib/jvm"),
    ] {
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let jmods = entry.path().join("jmods");
                if jmods.is_dir() {
                    all_candidates.push(jmods);
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let jdks = PathBuf::from(home).join(".mmt").join("jdks");
        if let Ok(entries) = std::fs::read_dir(&jdks) {
            for entry in entries.flatten() {
                let jmods = entry.path().join("jmods");
                if jmods.is_dir() {
                    all_candidates.push(jmods);
                }
            }
        }
    }
    all_candidates.sort();
    // Prefer JDK 21+ jmods when present (Minecraft 1.21.1 targets Java 21).
    if let Some(jdk21) = all_candidates.iter().rev().find(|path| {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        lower.contains("jdk-21") || lower.contains("temurin-21") || lower.contains("java-21")
    }) {
        return Some(jdk21.clone());
    }
    all_candidates.into_iter().next_back()
}

/// Discovers local loader `libraries/` directories (e.g. `~/.mmt/packs/loaders/neoforge-*/libraries`)
/// containing pure-Java platform dependencies (ASM, Guava, FastUtil, NightConfig, NeoForge)
/// when a server pack folder does not ship a populated `libraries/` tree of its own.
pub fn discover_loader_libraries_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return dirs;
    };
    let loaders_root = PathBuf::from(home).join(".mmt").join("packs").join("loaders");
    let Ok(entries) = std::fs::read_dir(loaders_root) else {
        return dirs;
    };
    let mut candidates: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("libraries"))
        .filter(|path| path.is_dir())
        .collect();
    candidates.sort();
    candidates.sort_by_key(|p| {
        let s = p.to_string_lossy();
        if s.contains("neoforge") && s.contains("1.21.1") {
            0
        } else if s.contains("neoforge") {
            1
        } else {
            2
        }
    });
    if let Some(first) = candidates.into_iter().next() {
        dirs.push(first);
    }
    dirs
}

/// Location of one ZIP entry payload inside an archive: the central-
/// directory fields needed to seek straight to the local entry data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JarEntryLoc {
    /// Byte offset of the entry's ZIP local file header.
    pub local_header_offset: u64,
    /// Compressed payload size in bytes.
    pub compressed_size: u32,
    /// Uncompressed size in bytes.
    pub uncompressed_size: u32,
    /// ZIP compression method (`0` = stored, `8` = deflate).
    pub compression_method: u16,
}

/// Where to read one indexed class entry's bytes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassByteSource {
    /// A `.class` entry directly inside an outer `.jar`/`.jmod`.
    JarEntry {
        /// Index into [`PlatformClassIndex`]'s `jar_paths`.
        jar_path_idx: usize,
        /// Location of the class entry in that archive.
        entry_loc: JarEntryLoc,
    },
    /// A `.class` entry inside a nested `META-INF/jarjar/*.jar`
    /// entry of an outer `.jar`.
    NestedJarEntry {
        /// Index into [`PlatformClassIndex`]'s `jar_paths`.
        outer_jar_idx: usize,
        /// Location of the inner `.jar` entry in the outer archive.
        inner_entry_loc: JarEntryLoc,
        /// Location of the class entry inside the inner `.jar`.
        class_entry_loc: JarEntryLoc,
    },
}

/// Execution side used when filtering Fabric `fabric.mod.json` declarations
/// and nested `jars[].file` providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FabricSide {
    /// Server side: excludes `environment: "client"` (and legacy `side: "client"`
    /// when `schemaVersion != 1`).
    Server,
    /// Client side: excludes `environment: "server"` (and legacy `side: "server"`
    /// when `schemaVersion != 1`).
    Client,
}

/// One selected nested Fabric provider declared via `jars[].file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FabricNestedProvider {
    /// Declared Fabric mod ID.
    pub id: String,
    /// Declared Fabric mod version string.
    pub version: String,
    /// Outer archive declaring this nested jar in `jars[].file`.
    pub outer_jar: PathBuf,
    /// Exact archive entry path from `jars[].file`.
    pub inner_file: String,
    /// Active-side lifecycle entrypoints declared by this embedded provider
    /// (`main`/`server` on server, `main`/`client` on client). Recorded
    /// explicitly because indexing provides classes/resources without running
    /// embedded entrypoints.
    pub active_entrypoints: Vec<(String, Vec<String>)>,
}

/// Summary of Fabric `jars[].file` provider resolution.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FabricProviderReport {
    /// Nested providers selected into the class index in deterministic order.
    pub selected: Vec<FabricNestedProvider>,
    /// Declared nested jars skipped because their metadata targets the opposite side:
    /// `(id, version, inner_file)`.
    pub skipped_wrong_side: Vec<(String, String, String)>,
    /// Declared nested jars shadowed by a top-level jar or a strictly higher-version
    /// nested jar with the same mod ID: `(id, version, reason)`.
    pub shadowed: Vec<(String, String, String)>,
}

impl FabricProviderReport {
    /// Selected nested providers that declare active-side entrypoints which
    /// were NOT executed during class indexing.
    pub fn unexecuted_entrypoints(&self) -> impl Iterator<Item = &FabricNestedProvider> {
        self.selected
            .iter()
            .filter(|provider| !provider.active_entrypoints.is_empty())
    }
}

/// Index over every `.class` entry and `META-INF/services/*` provider file
/// in a tree of jar/jmod files.
#[derive(Debug, Default, Clone)]
pub struct PlatformClassIndex {
    pub(crate) installed: HashMap<String, Vec<String>>,
    pub(crate) invalid_module: bool,
    entries: HashMap<String, ClassByteSource>,
    resources: Vec<(Box<str>, ClassByteSource)>,
    services: HashMap<String, Vec<ClassByteSource>>,
    jar_paths: Vec<PathBuf>,
}

impl PlatformClassIndex {
    /// Only entries from the selected JDK modules belong to the boot or
    /// platform loader. The supporting library index also contains mod jars.
    pub(crate) fn module_for(&self, class: &str) -> Option<&str> {
        let ClassByteSource::JarEntry { jar_path_idx, .. } = self.entries.get(class)? else {
            return None;
        };
        let file = self.jar_paths.get(*jar_path_idx)?;
        file.file_name()?.to_str()?.strip_suffix(".jmod")
    }

    /// The JDK supplying platform classes takes precedence over a different
    /// Java installation used to build or inspect the pack.
    pub(crate) fn java_home(&self) -> Option<&Path> {
        let base = self.jar_paths.iter().find(|p| p.ends_with("jmods/java.base.jmod"))?;
        base.parent()?.parent()
    }

    /// Recursively finds `.jar` and `.jmod` files under `dirs` (earlier
    /// directories take precedence when the same internal class name
    /// appears more than once) and indexes every class from ZIP central
    /// directories in parallel. Nested `META-INF/jarjar/*.jar` archives
    /// are opened transiently to index their class entries; only their
    /// ZIP offsets are retained.
    pub fn from_dirs(dirs: &[&Path]) -> Self {
        let mut jar_paths: Vec<PathBuf> = Vec::new();
        let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        for dir in dirs {
            let mut found: Vec<PathBuf> = Vec::new();
            collect_jars(dir, &mut found);
            found.sort();
            for path in found {
                if seen_paths.insert(path.clone()) {
                    jar_paths.push(path);
                }
            }
        }
        Self::from_jars(jar_paths)
    }

    /// Index an already resolved, ordered classpath. A session must never
    /// discover extra archives by walking the parents of selected jars.
    pub fn from_jars(jar_paths: Vec<PathBuf>) -> Self {
        Self::from_jars_with_resources(jar_paths, &[], 0, |_, _| {})
    }

    /// Read selected root resources while scanning the classpath. Deliver
    /// each archive separately in classpath order. Nested jars never supply
    /// root metadata. Bound compressed and expanded sizes before allocating.
    pub fn from_jars_with_resources(
        jar_paths: Vec<PathBuf>,
        names: &[&str],
        limit: usize,
        mut visit: impl FnMut(&Path, &[(String, Vec<u8>)]),
    ) -> Self {
        let mut index = Self {
            entries: HashMap::new(),
            services: HashMap::new(),
            jar_paths,
            ..Self::default()
        };
        if index.jar_paths.is_empty() {
            return index;
        }
        let workers = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1)
            .clamp(1, 16)
            .min(index.jar_paths.len());
        let chunk_size = index.jar_paths.len().div_ceil(workers);
        let mut scanned_by_jar: Vec<Option<ScannedJar>> =
            (0..index.jar_paths.len()).map(|_| None).collect();
        {
            let jar_paths = &index.jar_paths;
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for (chunk_idx, chunk) in jar_paths.chunks(chunk_size).enumerate() {
                    let start = chunk_idx * chunk_size;
                    handles.push(scope.spawn(move || {
                        let mut chunk_entries = Vec::with_capacity(chunk.len());
                        for (offset, path) in chunk.iter().enumerate() {
                            let jar_idx = start + offset;
                            chunk_entries.push((jar_idx, scan_jar(path, jar_idx, names, limit)));
                        }
                        chunk_entries
                    }));
                }
                for handle in handles {
                    if let Ok(chunk_entries) = handle.join() {
                        for (jar_idx, scanned) in chunk_entries {
                            if let Some(slot) = scanned_by_jar.get_mut(jar_idx) {
                                *slot = Some(scanned);
                            }
                        }
                    }
                }
            });
        }
        let mut nested_jobs: Vec<NestedJarJob> = Vec::new();
        for (jar_idx, scanned) in scanned_by_jar.iter().enumerate() {
            let Some(scanned) = scanned else {
                continue;
            };
            visit(&index.jar_paths[jar_idx], &scanned.resources);
            if let Some(source) = scanned.module_info {
                if let Some(module) = index.read_source(source)
                    .and_then(|bytes| crate::classloader::parse_jvm_class(&bytes).ok())
                {
                    for (service, provider) in module.module_providers {
                        let providers = index.installed.entry(service).or_default();
                        if !providers.contains(&provider) { providers.push(provider); }
                    }
                } else {
                    index.invalid_module = true;
                }
            }
            for &inner_entry_loc in &scanned.nested_locs {
                nested_jobs.push(NestedJarJob {
                    outer_jar_idx: jar_idx,
                    inner_entry_loc,
                });
            }
        }
        let direct_total: usize = scanned_by_jar
            .iter()
            .filter_map(Option::as_ref)
            .map(|scanned| scanned.entries.len())
            .sum();
        index
            .entries
            .reserve(direct_total + nested_jobs.len().saturating_mul(256));
        for jar in scanned_by_jar.iter_mut().flatten() {
            index.resources.append(&mut jar.resource_names);
        }
        let mut collected: Vec<(usize, Vec<(String, ClassByteSource)>)> = Vec::new();
        if nested_jobs.is_empty() {
            for scanned in scanned_by_jar.into_iter().flatten() {
                for (class_name, source) in scanned.entries {
                    index.entries.entry(class_name).or_insert(source);
                }
                for (service_name, source) in scanned.services {
                    index.services.entry(service_name).or_default().push(source);
                }
            }
        } else {
            let nested_workers = std::thread::available_parallelism()
                .map(std::num::NonZeroUsize::get)
                .unwrap_or(1)
                .clamp(1, 16)
                .min(nested_jobs.len());
            let next_job = std::sync::atomic::AtomicUsize::new(0);
            let PlatformClassIndex {
                entries,
                services,
                resources,
                jar_paths,
                ..
            } = &mut index;
            let jar_paths_ref: &[PathBuf] = jar_paths;
            let jobs = &nested_jobs;
            let next = &next_job;
            let mut collected_services: Vec<(usize, Vec<(String, ClassByteSource)>)> = Vec::new();
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for _ in 0..nested_workers {
                    handles.push(scope.spawn(move || {
                        let mut local = Vec::new();
                        let mut local_services = Vec::new();
                        let mut local_resources = Vec::new();
                        loop {
                            let job_idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(job) = jobs.get(job_idx) else {
                                break;
                            };
                            let mut nested_entries = Vec::new();
                            let mut nested_services = Vec::new();
                            if let Some(path) = jar_paths_ref.get(job.outer_jar_idx)
                                && let Ok(mut file) = File::open(path)
                                && let Some(inner_bytes) =
                                    read_entry_from_file(&mut file, job.inner_entry_loc)
                            {
                                scan_nested_jar_bytes(
                                    &inner_bytes,
                                    job.outer_jar_idx,
                                    job.inner_entry_loc,
                                    &mut nested_entries,
                                    &mut nested_services,
                                    &mut local_resources,
                                );
                            }
                            local.push((job_idx, nested_entries));
                            if !nested_services.is_empty() {
                                local_services.push((job_idx, nested_services));
                            }
                        }
                        (local, local_services, local_resources)
                    }));
                }
                // Merge direct archive entries while nested jars inflate
                // on the worker threads.
                for scanned in scanned_by_jar.into_iter().flatten() {
                    for (class_name, source) in scanned.entries {
                        entries.entry(class_name).or_insert(source);
                    }
                    for (service_name, source) in scanned.services {
                        services.entry(service_name).or_default().push(source);
                    }
                }
                for handle in handles {
                    if let Ok((local, local_services, local_resources)) = handle.join() {
                        resources.extend(local_resources);
                        collected.extend(local);
                        collected_services.extend(local_services);
                    }
                }
            });
            collected_services.sort_by_key(|(job_idx, _)| *job_idx);
            for (_, nested_svcs) in collected_services {
                for (service_name, source) in nested_svcs {
                    services.entry(service_name).or_default().push(source);
                }
            }
        }
        collected.sort_by_key(|(job_idx, _)| *job_idx);
        for (job_idx, nested_entries) in collected {
            let Some(job) = nested_jobs.get(job_idx) else {
                continue;
            };
            let nested_rank = (job.outer_jar_idx, 1_u8);
            for (class_name, source) in nested_entries {
                match index.entries.get_mut(&class_name) {
                    Some(existing) => {
                        if nested_rank < source_precedence(existing) {
                            *existing = source;
                        }
                    }
                    None => {
                        index.entries.insert(class_name, source);
                    }
                }
            }
        }
        index.resources.sort_unstable_by(|(a, first), (b, second)| {
            a.cmp(b).then_with(|| resource_order(first).cmp(&resource_order(second)))
        });
        index
    }

    /// Indexes Fabric jars and only their declared `jars[].file` nested jars
    /// for `side`, reading exact root `fabric.mod.json` directly from each
    /// outer archive. Never stages inner jars to disk, never scans undeclared
    /// `META-INF/jars/` or `META-INF/jarjar/` entries, and never executes
    /// embedded lifecycle entrypoints.
    pub fn from_fabric_jars(
        jar_paths: Vec<PathBuf>,
        side: FabricSide,
    ) -> Result<(Self, FabricProviderReport), String> {
        let jars = jar_paths.into_iter().map(|path| (path, None)).collect();
        from_fabric_jars_inner(jars, side, true)
    }

    /// Like [`Self::from_fabric_jars`], for callers that already hold
    /// out-of-band `fabric.mod.json` text for some jars. `Some(json)` parses
    /// that descriptor instead of reading it from the archive; `None` treats
    /// the archive as a plain jar with no Fabric metadata or nested jars.
    pub fn from_fabric_jars_with_metadata(
        jars: Vec<(PathBuf, Option<String>)>,
        side: FabricSide,
    ) -> Result<(Self, FabricProviderReport), String> {
        from_fabric_jars_inner(jars, side, false)
    }

    /// Classpath resources can occur in multiple archives. A lookup must
    /// preserve the same root-before-nested order as class resolution.
    pub(crate) fn resources_named(&self, name: &str) -> impl Iterator<Item = (&Path, ClassByteSource)> {
        let start = self.resources.partition_point(|(key, _)| key.as_ref() < name);
        let end = self.resources.partition_point(|(key, _)| key.as_ref() <= name);
        self.resources[start..end].iter().map(|(_, source)| {
            (self.jar_paths[source_precedence(source).0].as_path(), *source)
        })
    }

    pub(crate) fn read_source(&self, source: ClassByteSource) -> Option<Vec<u8>> {
        match source {
            ClassByteSource::JarEntry {
                jar_path_idx,
                entry_loc,
            } => {
                let path = self.jar_paths.get(jar_path_idx)?;
                let mut file = File::open(path).ok()?;
                read_entry_from_file(&mut file, entry_loc)
            }
            ClassByteSource::NestedJarEntry {
                outer_jar_idx,
                inner_entry_loc,
                class_entry_loc,
            } => {
                let path = self.jar_paths.get(outer_jar_idx)?;
                let mut file = File::open(path).ok()?;
                let inner_bytes = read_entry_from_file(&mut file, inner_entry_loc)?;
                read_entry_from_slice(&inner_bytes, class_entry_loc)
            }
        }
    }

    /// Lazily reads and decodes one `.class` entry by seeking directly
    /// to its local file header in the owning archive (or inner nested
    /// jar entry).
    pub fn load_class_bytes(&self, class_name: &str) -> Option<Vec<u8>> {
        let source = *self.entries.get(class_name)?;
        self.read_source(source)
    }

    /// Resolves `META-INF/services/<service_binary_name>` provider class
    /// names across every indexed jar in precedence order (returned as
    /// JVM internal names with `/` separators, deduplicated).
    pub fn service_providers(&self, service_binary_name: &str) -> Vec<String> {
        let Some(sources) = self.services.get(service_binary_name) else {
            return Vec::new();
        };
        let mut providers = Vec::new();
        let mut seen = HashSet::new();
        for &source in sources {
            let Some(bytes) = self.read_source(source) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            for raw_line in text.lines() {
                let line = raw_line.split('#').next().unwrap_or("").trim();
                if line.is_empty() {
                    continue;
                }
                let internal = line.replace('.', "/");
                if seen.insert(internal.clone()) {
                    providers.push(internal);
                }
            }
        }
        providers
    }

    /// Number of indexed class entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no class entries were indexed.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether an internal class name (e.g. `pkg/Name`) is indexed.
    pub fn contains(&self, class_name: &str) -> bool {
        self.entries.contains_key(class_name)
    }

    /// Number of indexed jars/jmods.
    pub fn jar_count(&self) -> usize {
        self.jar_paths.len()
    }
}

fn resource_order(source: &ClassByteSource) -> (usize, u8, u64) {
    let (jar, nested) = source_precedence(source);
    let offset = match source {
        ClassByteSource::JarEntry { entry_loc, .. } => entry_loc.local_header_offset,
        ClassByteSource::NestedJarEntry { inner_entry_loc, .. } => inner_entry_loc.local_header_offset,
    };
    (jar, nested, offset)
}

fn source_precedence(source: &ClassByteSource) -> (usize, u8) {
    match *source {
        ClassByteSource::JarEntry { jar_path_idx, .. } => (jar_path_idx, 0),
        ClassByteSource::NestedJarEntry { outer_jar_idx, .. } => (outer_jar_idx, 1),
    }
}

fn collect_jars(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_jars(&path, out);
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("jar") || ext.eq_ignore_ascii_case("jmod")
                })
        {
            out.push(path);
        }
    }
}

fn is_nested_jar_entry(name_bytes: &[u8]) -> bool {
    const PREFIX: &[u8] = b"META-INF/jarjar/";
    const SUFFIX: &[u8] = b".jar";
    name_bytes.len() > PREFIX.len() + SUFFIX.len()
        && name_bytes.starts_with(PREFIX)
        && name_bytes[name_bytes.len() - SUFFIX.len()..].eq_ignore_ascii_case(SUFFIX)
}

fn decode_entry_payload(
    compressed: &[u8],
    expected_len: usize,
    compression_method: u16,
) -> Option<Vec<u8>> {
    let bytes = match compression_method {
        0 => compressed.to_vec(),
        8 => inflate_raw(compressed, expected_len)?,
        _ => return None,
    };
    if bytes.len() != expected_len {
        return None;
    }
    Some(bytes)
}

fn read_entry_from_file(file: &mut File, loc: JarEntryLoc) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(loc.local_header_offset)).ok()?;
    let mut header = [0_u8; 30];
    file.read_exact(&mut header).ok()?;
    if u32le(&header, 0)? != 0x0403_4b50 {
        return None;
    }
    let name_len = u64::from(u16le(&header, 26)?);
    let extra_len = u64::from(u16le(&header, 28)?);
    let data_skip = name_len.checked_add(extra_len)?;
    if data_skip != 0 {
        file.seek(SeekFrom::Current(i64::try_from(data_skip).ok()?))
            .ok()?;
    }
    let compressed_len = usize::try_from(loc.compressed_size).ok()?;
    let expected_len = usize::try_from(loc.uncompressed_size).ok()?;
    let mut compressed = vec![0_u8; compressed_len];
    file.read_exact(&mut compressed).ok()?;
    decode_entry_payload(&compressed, expected_len, loc.compression_method)
}

fn read_entry_from_slice(bytes: &[u8], loc: JarEntryLoc) -> Option<Vec<u8>> {
    let header_pos = usize::try_from(loc.local_header_offset).ok()?;
    let header_end = header_pos.checked_add(30)?;
    let header = bytes.get(header_pos..header_end)?;
    if u32le(header, 0)? != 0x0403_4b50 {
        return None;
    }
    let name_len = usize::from(u16le(header, 26)?);
    let extra_len = usize::from(u16le(header, 28)?);
    let data_start = header_end.checked_add(name_len)?.checked_add(extra_len)?;
    let compressed_len = usize::try_from(loc.compressed_size).ok()?;
    let compressed_end = data_start.checked_add(compressed_len)?;
    let compressed = bytes.get(data_start..compressed_end)?;
    decode_entry_payload(
        compressed,
        usize::try_from(loc.uncompressed_size).ok()?,
        loc.compression_method,
    )
}

fn parse_central_directory(
    cd: &[u8],
    count: u64,
    is_jmod: bool,
    mut emit_class: impl FnMut(String, JarEntryLoc),
    mut emit_nested_jar: impl FnMut(JarEntryLoc),
    mut emit_service: impl FnMut(String, JarEntryLoc),
    mut emit_resource: impl FnMut(&[u8], JarEntryLoc),
) {
    let mut cursor = 0_usize;
    for _ in 0..count {
        let Some(signature) = u32le(cd, cursor) else {
            break;
        };
        if signature != 0x0201_4b50 {
            break;
        }
        let Some(method) = u16le(cd, cursor + 10) else {
            break;
        };
        let Some(compressed_size) = u32le(cd, cursor + 20) else {
            break;
        };
        let Some(uncompressed_size) = u32le(cd, cursor + 24) else {
            break;
        };
        let Some(name_len) = u16le(cd, cursor + 28).map(usize::from) else {
            break;
        };
        let Some(extra_len) = u16le(cd, cursor + 30).map(usize::from) else {
            break;
        };
        let Some(comment_len) = u16le(cd, cursor + 32).map(usize::from) else {
            break;
        };
        let Some(local_header_offset) = u32le(cd, cursor + 42) else {
            break;
        };
        let Some(name_start) = cursor.checked_add(46) else {
            break;
        };
        let Some(name_end) = name_start.checked_add(name_len) else {
            break;
        };
        let Some(name_bytes) = cd.get(name_start..name_end) else {
            break;
        };
        let Some(next_cursor) = name_end
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
        else {
            break;
        };
        cursor = next_cursor;
        let loc = JarEntryLoc {
            local_header_offset: u64::from(local_header_offset),
            compressed_size,
            uncompressed_size,
            compression_method: method,
        };
        if !is_jmod {
            emit_resource(name_bytes, loc);
        } else if let Some(resource) = name_bytes.strip_prefix(b"classes/") {
            emit_resource(resource, loc);
        }
        if is_nested_jar_entry(name_bytes) {
            emit_nested_jar(loc);
            continue;
        }
        if !is_jmod
            && let Some(service_bytes) = name_bytes.strip_prefix(b"META-INF/services/")
            && !service_bytes.is_empty()
            && !service_bytes.contains(&b'/')
            && let Ok(service_name) = std::str::from_utf8(service_bytes)
        {
            emit_service(service_name.to_owned(), loc);
            continue;
        }
        let class_path = if is_jmod {
            let Some(rest) = name_bytes.strip_prefix(b"classes/") else {
                continue;
            };
            rest
        } else {
            if name_bytes.starts_with(b"META-INF/versions/") {
                continue;
            }
            name_bytes
        };
        if !class_path.ends_with(b".class") {
            continue;
        }
        let base_name = class_path
            .rsplit(|byte| *byte == b'/')
            .next()
            .unwrap_or(class_path);
        if base_name == b"module-info.class" {
            if is_jmod && class_path == b"module-info.class" {
                emit_class("module-info".into(), loc);
            }
            continue;
        }
        let Ok(class_text) = std::str::from_utf8(class_path) else {
            continue;
        };
        let class_len = class_text.len().saturating_sub(".class".len());
        let class_name = &class_text[..class_len];
        if class_name.is_empty() {
            continue;
        }
        emit_class(class_name.to_owned(), loc);
    }
}

fn read_nested_central_directory(bytes: &[u8]) -> Option<(&[u8], u64)> {
    if bytes.len() < 22 {
        return None;
    }
    let tail_len = bytes.len().min(22 + 65_535);
    let tail_start = bytes.len() - tail_len;
    let eocd_rel = find_eocd(&bytes[tail_start..])?;
    let eocd = tail_start + eocd_rel;
    let count_u16 = u16le(bytes, eocd + 10)?;
    let size_u32 = u32le(bytes, eocd + 12)?;
    let offset_u32 = u32le(bytes, eocd + 16)?;
    if count_u16 == 0xFFFF || size_u32 == 0xFFFF_FFFF || offset_u32 == 0xFFFF_FFFF {
        return None;
    }
    let cd_size = usize::try_from(size_u32).ok()?;
    let cd_offset = usize::try_from(offset_u32).ok()?;
    if cd_size == 0 || cd_size > 256 * 1024 * 1024 {
        return None;
    }
    let cd_end = cd_offset.checked_add(cd_size)?;
    let cd = bytes.get(cd_offset..cd_end)?;
    Some((cd, u64::from(count_u16)))
}

fn scan_nested_jar_bytes(
    bytes: &[u8],
    jar_idx: usize,
    inner_entry_loc: JarEntryLoc,
    out: &mut Vec<(String, ClassByteSource)>,
    out_services: &mut Vec<(String, ClassByteSource)>,
    resources: &mut Vec<(Box<str>, ClassByteSource)>,
) {
    let Some((cd, count)) = read_nested_central_directory(bytes) else {
        return;
    };
    parse_central_directory(
        cd,
        count,
        false,
        |class_name, class_entry_loc| {
            out.push((
                class_name,
                ClassByteSource::NestedJarEntry {
                    outer_jar_idx: jar_idx,
                    inner_entry_loc,
                    class_entry_loc,
                },
            ));
        },
        |_nested| {},
        |service_name, class_entry_loc| {
            out_services.push((
                service_name,
                ClassByteSource::NestedJarEntry {
                    outer_jar_idx: jar_idx,
                    inner_entry_loc,
                    class_entry_loc,
                },
            ));
        },
        |name, class_entry_loc| {
            if let Ok(name) = std::str::from_utf8(name) {
                resources.push((name.into(), ClassByteSource::NestedJarEntry {
                    outer_jar_idx: jar_idx, inner_entry_loc, class_entry_loc,
                }));
            }
        },
    );
}

fn read_file_central_directory(file: &mut File) -> Option<(Vec<u8>, u64, u64)> {
    let file_len = file.metadata().map(|meta| meta.len()).ok()?;
    if file_len < 22 {
        return None;
    }
    let tail_len = file_len.min(22 + 65_535) as usize;
    let tail_start = file_len - tail_len as u64;
    let mut tail = vec![0_u8; tail_len];
    if file.seek(SeekFrom::Start(tail_start)).is_err() || file.read_exact(&mut tail).is_err() {
        return None;
    }
    let eocd_pos = find_eocd(&tail)?;
    let eocd_file_pos = tail_start + eocd_pos as u64;
    let count_u16 = u16le(&tail, eocd_pos + 10)?;
    let size_u32 = u32le(&tail, eocd_pos + 12)?;
    let offset_u32 = u32le(&tail, eocd_pos + 16)?;
    let mut count = u64::from(count_u16);
    let mut cd_size = u64::from(size_u32);
    let mut cd_offset = u64::from(offset_u32);
    if (count_u16 == 0xFFFF || size_u32 == 0xFFFF_FFFF || offset_u32 == 0xFFFF_FFFF)
        && let Some((zip64_count, zip64_size, zip64_offset)) =
            read_zip64_eocd(file, eocd_file_pos)
    {
        count = zip64_count;
        cd_size = zip64_size;
        cd_offset = zip64_offset;
    }
    let cd_size_usize = usize::try_from(cd_size).ok()?;
    if cd_size_usize == 0 || cd_size_usize > 256 * 1024 * 1024 {
        return None;
    }
    // Real JDK `.jmod` archives prepend a 4-byte `JM\x01\x00` header before
    // the ZIP stream, shifting both central-directory and local-header
    // offsets by `zip_base`. Standard `.jar` files have `zip_base == 0`.
    let zip_base = eocd_file_pos.saturating_sub(cd_offset.saturating_add(cd_size));
    let mut cd = vec![0_u8; cd_size_usize];
    if file.seek(SeekFrom::Start(zip_base.saturating_add(cd_offset))).is_err()
        || file.read_exact(&mut cd).is_err()
    {
        return None;
    }
    Some((cd, count, zip_base))
}

#[derive(Default)]
struct ScannedJar {
    resource_names: Vec<(Box<str>, ClassByteSource)>,
    resources: Vec<(String, Vec<u8>)>,
    module_info: Option<ClassByteSource>,
    entries: Vec<(String, ClassByteSource)>,
    services: Vec<(String, ClassByteSource)>,
    nested_locs: Vec<JarEntryLoc>,
}

struct NestedJarJob {
    outer_jar_idx: usize,
    inner_entry_loc: JarEntryLoc,
}

fn scan_jar(path: &Path, jar_idx: usize, names: &[&str], limit: usize) -> ScannedJar {
    let Ok(mut file) = File::open(path) else {
        return ScannedJar::default();
    };
    let is_jmod = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jmod"));
    let Some((cd, count, zip_base)) = read_file_central_directory(&mut file) else {
        return ScannedJar::default();
    };
    let mut scanned = ScannedJar::default();
    parse_central_directory(
        &cd,
        count,
        is_jmod,
        |class_name, mut entry_loc| {
            entry_loc.local_header_offset =
                entry_loc.local_header_offset.saturating_add(zip_base);
            if class_name == "module-info" {
                scanned.module_info = Some(ClassByteSource::JarEntry { jar_path_idx: jar_idx, entry_loc });
                return;
            }
            scanned.entries.push((
                class_name,
                ClassByteSource::JarEntry {
                    jar_path_idx: jar_idx,
                    entry_loc,
                },
            ));
        },
        |mut inner_entry_loc| {
            inner_entry_loc.local_header_offset =
                inner_entry_loc.local_header_offset.saturating_add(zip_base);
            scanned.nested_locs.push(inner_entry_loc);
        },
        |service_name, mut entry_loc| {
            entry_loc.local_header_offset =
                entry_loc.local_header_offset.saturating_add(zip_base);
            scanned.services.push((
                service_name,
                ClassByteSource::JarEntry {
                    jar_path_idx: jar_idx,
                    entry_loc,
                },
            ));
        },
        |bytes, mut loc| {
            loc.local_header_offset = loc.local_header_offset.saturating_add(zip_base);
            if let Ok(name) = std::str::from_utf8(bytes) {
                scanned.resource_names.push((name.into(), ClassByteSource::JarEntry {
                    jar_path_idx: jar_idx, entry_loc: loc,
                }));
            }
            if names.is_empty() || bytes.ends_with(b".class") {
                return;
            }
            if let Some(name) = names.iter().find(|n| bytes.eq_ignore_ascii_case(n.as_bytes())) {
                // One second occurrence is enough to mark a duplicate.
                if scanned.resources.iter().filter(|(n, _)| n == *name).count() >= 2 {
                    return;
                }
                if loc.uncompressed_size as usize <= limit && loc.compressed_size as usize <= limit
                    && let Some(data) = read_entry_from_file(&mut file, loc)
                {
                    scanned.resources.push((name.to_string(), data));
                }
            }
        },
    );
    scanned
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    for pos in (0..=tail.len() - 22).rev() {
        if u32le(tail, pos) == Some(0x0605_4b50) {
            let comment_len = u16le(tail, pos + 20).map(usize::from)?;
            if pos + 22 + comment_len <= tail.len() {
                return Some(pos);
            }
        }
    }
    None
}

fn read_zip64_eocd(file: &mut File, eocd_file_pos: u64) -> Option<(u64, u64, u64)> {
    let locator_pos = eocd_file_pos.checked_sub(20)?;
    file.seek(SeekFrom::Start(locator_pos)).ok()?;
    let mut locator = [0_u8; 20];
    file.read_exact(&mut locator).ok()?;
    if u32le(&locator, 0)? != 0x0706_4b50 {
        return None;
    }
    let record_offset = u64le(&locator, 8)?;
    file.seek(SeekFrom::Start(record_offset)).ok()?;
    let mut record = [0_u8; 56];
    file.read_exact(&mut record).ok()?;
    if u32le(&record, 0)? != 0x0606_4b50 {
        return None;
    }
    Some((
        u64le(&record, 32)?,
        u64le(&record, 40)?,
        u64le(&record, 48)?,
    ))
}

fn u16le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64le(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

use serde_json::Value;

// ------------------------------------------------------- Fabric provider index

const MAX_FABRIC_DESCRIPTOR_BYTES: u32 = 16 * 1024 * 1024;
const MAX_NESTED_JAR_BYTES: u32 = 64 * 1024 * 1024;

struct FabricMeta {
    id: Option<String>,
    version: Option<String>,
    schema_version: u64,
    environment: Option<String>,
    side: Option<String>,
    provides: Vec<String>,
    jars: Vec<String>,
    active_entrypoints: Vec<(String, Vec<String>)>,
}

struct FabricNestedCandidate {
    outer_jar_idx: usize,
    decl_idx: usize,
    inner_file: String,
    inner_entry_loc: JarEntryLoc,
    id: String,
    version: String,
    provides: Vec<String>,
    active_entrypoints: Vec<(String, Vec<String>)>,
}

struct SelectedTopLevel {
    outer_jar_idx: usize,
    id: Option<String>,
    provides: Vec<String>,
}

fn from_fabric_jars_inner(
    jars: Vec<(PathBuf, Option<String>)>,
    side: FabricSide,
    require_descriptor: bool,
) -> Result<(PlatformClassIndex, FabricProviderReport), String> {
    let mut jar_paths = Vec::with_capacity(jars.len());
    let mut overrides = Vec::with_capacity(jars.len());
    for (path, meta) in jars {
        jar_paths.push(path);
        overrides.push(meta);
    }
    let mut index = PlatformClassIndex {
        entries: HashMap::new(),
        services: HashMap::new(),
        jar_paths,
        ..PlatformClassIndex::default()
    };
    let mut report = FabricProviderReport::default();
    if index.jar_paths.is_empty() {
        return Ok((index, report));
    }

    let mut top_level: Vec<SelectedTopLevel> = Vec::new();
    let mut top_level_ids: HashMap<String, usize> = HashMap::new();
    let mut nested_candidates: Vec<FabricNestedCandidate> = Vec::new();

    for (jar_idx, (path, meta_override)) in index.jar_paths.iter().zip(overrides.iter()).enumerate()
    {
        let mut file = File::open(path).map_err(|err| format!("{}: {err}", path.display()))?;
        let (cd, count, zip_base) = read_file_central_directory(&mut file)
            .ok_or_else(|| format!("{}: invalid or unreadable ZIP archive", path.display()))?;

        let mut descriptor_locs = Vec::new();
        let mut entry_locs: HashMap<String, Result<JarEntryLoc, String>> = HashMap::new();
        let mut direct_entries = Vec::new();
        let mut direct_services = Vec::new();
        let mut direct_resources = Vec::new();
        let mut module_info = None;

        parse_central_directory(
            &cd,
            count,
            false,
            |class_name, mut entry_loc| {
                entry_loc.local_header_offset =
                    entry_loc.local_header_offset.saturating_add(zip_base);
                let source = ClassByteSource::JarEntry {
                    jar_path_idx: jar_idx,
                    entry_loc,
                };
                if class_name == "module-info" {
                    module_info = Some(source);
                    return;
                }
                direct_entries.push((class_name, source));
            },
            |_jarjar| {},
            |service_name, mut entry_loc| {
                entry_loc.local_header_offset =
                    entry_loc.local_header_offset.saturating_add(zip_base);
                direct_services.push((
                    service_name,
                    ClassByteSource::JarEntry {
                        jar_path_idx: jar_idx,
                        entry_loc,
                    },
                ));
            },
            |bytes, mut loc| {
                loc.local_header_offset = loc.local_header_offset.saturating_add(zip_base);
                if let Ok(name) = std::str::from_utf8(bytes) {
                    direct_resources.push((
                        name.into(),
                        ClassByteSource::JarEntry {
                            jar_path_idx: jar_idx,
                            entry_loc: loc,
                        },
                    ));
                    if name == "fabric.mod.json" {
                        descriptor_locs.push(loc);
                    }
                    if name.ends_with(".jar") {
                        match entry_locs.get(name) {
                            None => {
                                entry_locs.insert(name.to_owned(), Ok(loc));
                            }
                            Some(Ok(_)) => {
                                entry_locs.insert(
                                    name.to_owned(),
                                    Err(format!(
                                        "{}: duplicate archive entry {name:?}",
                                        path.display()
                                    )),
                                );
                            }
                            Some(Err(_)) => {}
                        }
                    }
                }
            },
        );

        let label = path.display().to_string();
        let meta = if let Some(json_text) = meta_override.as_deref() {
            Some(parse_fabric_meta(json_text.as_bytes(), side, false, &label)?)
        } else if !descriptor_locs.is_empty() {
            if descriptor_locs.len() > 1 {
                return Err(format!("{label}: duplicate fabric.mod.json"));
            }
            let loc = descriptor_locs[0];
            if loc.uncompressed_size > MAX_FABRIC_DESCRIPTOR_BYTES
                || loc.compressed_size > MAX_FABRIC_DESCRIPTOR_BYTES
            {
                return Err(format!(
                    "{label}: fabric.mod.json exceeds {MAX_FABRIC_DESCRIPTOR_BYTES} bytes"
                ));
            }
            let json_bytes = read_entry_from_file(&mut file, loc)
                .ok_or_else(|| format!("{label}: failed to read fabric.mod.json"))?;
            Some(parse_fabric_meta(&json_bytes, side, false, &label)?)
        } else if require_descriptor {
            return Err(format!("{label}: missing fabric.mod.json"));
        } else {
            None
        };

        let mut outer_id = None;
        let mut outer_provides = Vec::new();
        let mut declared_jars = Vec::new();
        if let Some(meta) = meta {
            if !is_active_on_side(&meta, side) {
                continue;
            }
            if let Some(ref id) = meta.id {
                if let Some(&prev_idx) = top_level_ids.get(id) {
                    return Err(format!(
                        "duplicate Fabric mod id {id:?} in {} and {label}",
                        index.jar_paths[prev_idx].display()
                    ));
                }
                top_level_ids.insert(id.clone(), jar_idx);
            }
            outer_id = meta.id;
            outer_provides = meta.provides;
            declared_jars = meta.jars;
        }

        if let Some(source) = module_info {
            if let Some(module) = index
                .read_source(source)
                .and_then(|bytes| crate::classloader::parse_jvm_class(&bytes).ok())
            {
                for (service, provider) in module.module_providers {
                    let providers = index.installed.entry(service).or_default();
                    if !providers.contains(&provider) {
                        providers.push(provider);
                    }
                }
            } else {
                index.invalid_module = true;
            }
        }
        for (class_name, source) in direct_entries {
            index.entries.entry(class_name).or_insert(source);
        }
        for (service_name, source) in direct_services {
            index.services.entry(service_name).or_default().push(source);
        }
        index.resources.extend(direct_resources);
        top_level.push(SelectedTopLevel {
            outer_jar_idx: jar_idx,
            id: outer_id,
            provides: outer_provides,
        });

        for (decl_idx, inner_file) in declared_jars.into_iter().enumerate() {
            let loc = match entry_locs.get(&inner_file) {
                Some(Ok(loc)) => *loc,
                Some(Err(err)) => return Err(err.clone()),
                None => {
                    return Err(format!(
                        "{label}: declared nested jar {inner_file:?} not found in archive"
                    ));
                }
            };
            if loc.uncompressed_size > MAX_NESTED_JAR_BYTES
                || loc.compressed_size > MAX_NESTED_JAR_BYTES
            {
                return Err(format!(
                    "{label}!{inner_file}: nested jar exceeds {MAX_NESTED_JAR_BYTES} bytes"
                ));
            }
            let inner_bytes = read_entry_from_file(&mut file, loc).ok_or_else(|| {
                format!("{label}!{inner_file}: failed to read declared nested jar")
            })?;
            let nested_label = format!("{label}!{inner_file}");
            let inner_meta = inspect_nested_fabric_meta(&inner_bytes, side, &nested_label)?;
            let id = inner_meta
                .id
                .clone()
                .ok_or_else(|| format!("{nested_label}: missing or invalid Fabric mod id"))?;
            let version = inner_meta
                .version
                .clone()
                .ok_or_else(|| format!("{nested_label}: missing or invalid Fabric mod version"))?;
            if !is_active_on_side(&inner_meta, side) {
                report.skipped_wrong_side.push((id, version, inner_file));
                continue;
            }
            if !inner_meta.jars.is_empty() {
                return Err(format!(
                    "{nested_label}: unsupported Fabric nested jar depth > 1 (declares {} nested jar(s))",
                    inner_meta.jars.len()
                ));
            }
            nested_candidates.push(FabricNestedCandidate {
                outer_jar_idx: jar_idx,
                decl_idx,
                inner_file,
                inner_entry_loc: loc,
                id,
                version,
                provides: inner_meta.provides,
                active_entrypoints: inner_meta.active_entrypoints,
            });
        }
    }

    // Top-level IDs override nested providers. Identical nested duplicates
    // deduplicate; differing candidates for the same ID fail explicitly.
    let mut winners: Vec<FabricNestedCandidate> = Vec::new();
    let mut winner_by_id: HashMap<String, usize> = HashMap::new();
    for candidate in nested_candidates {
        if let Some(&top_idx) = top_level_ids.get(&candidate.id) {
            report.shadowed.push((
                candidate.id,
                candidate.version,
                format!("top-level {}", index.jar_paths[top_idx].display()),
            ));
            continue;
        }
        if let Some(&win_idx) = winner_by_id.get(&candidate.id) {
            let existing = &winners[win_idx];
            let same_bytes = existing.version == candidate.version
                && read_candidate_bytes(&index.jar_paths, existing)?
                    == read_candidate_bytes(&index.jar_paths, &candidate)?;
            if !same_bytes {
                return Err(format!(
                    "ambiguous Fabric provider {:?}: {}!{} ({}) conflicts with {}!{} ({})",
                    candidate.id,
                    index.jar_paths[existing.outer_jar_idx].display(),
                    existing.inner_file,
                    existing.version,
                    index.jar_paths[candidate.outer_jar_idx].display(),
                    candidate.inner_file,
                    candidate.version,
                ));
            }
            report.shadowed.push((
                candidate.id,
                candidate.version,
                "identical duplicate".to_owned(),
            ));
            continue;
        }
        winner_by_id.insert(candidate.id.clone(), winners.len());
        winners.push(candidate);
    }

    // Reject `provides` alias collisions across selected providers.
    let mut claimed: HashMap<String, String> = HashMap::new();
    for top in &top_level {
        if let Some(ref id) = top.id {
            claimed.insert(id.clone(), index.jar_paths[top.outer_jar_idx].display().to_string());
        }
    }
    for win in &winners {
        claimed.insert(
            win.id.clone(),
            format!(
                "{}!{}",
                index.jar_paths[win.outer_jar_idx].display(),
                win.inner_file
            ),
        );
    }
    for (owner, provides) in top_level
        .iter()
        .map(|t| (index.jar_paths[t.outer_jar_idx].display().to_string(), &t.provides))
        .chain(winners.iter().map(|w| {
            (
                format!(
                    "{}!{}",
                    index.jar_paths[w.outer_jar_idx].display(),
                    w.inner_file
                ),
                &w.provides,
            )
        }))
    {
        for alias in provides {
            if let Some(existing) = claimed.get(alias)
                && existing != &owner
            {
                return Err(format!(
                    "ambiguous Fabric provider alias {alias:?} claimed by {existing} and {owner}"
                ));
            }
            claimed.insert(alias.clone(), owner.clone());
        }
    }

    winners.sort_by_key(|w| (w.outer_jar_idx, w.decl_idx));

    // Scan winning nested jars transiently, opening each outer jar once per group.
    let mut nested_collected = Vec::new();
    let mut nested_services = Vec::new();
    let mut cursor = 0_usize;
    while cursor < winners.len() {
        let outer_jar_idx = winners[cursor].outer_jar_idx;
        let path = &index.jar_paths[outer_jar_idx];
        let mut file = File::open(path).map_err(|err| format!("{}: {err}", path.display()))?;
        while cursor < winners.len() && winners[cursor].outer_jar_idx == outer_jar_idx {
            let win = &winners[cursor];
            let inner_bytes = read_entry_from_file(&mut file, win.inner_entry_loc).ok_or_else(
                || {
                    format!(
                        "{}!{}: failed to re-read selected nested jar",
                        path.display(),
                        win.inner_file
                    )
                },
            )?;
            let mut entries = Vec::new();
            let mut services = Vec::new();
            let mut resources = Vec::new();
            scan_nested_jar_bytes(
                &inner_bytes,
                outer_jar_idx,
                win.inner_entry_loc,
                &mut entries,
                &mut services,
                &mut resources,
            );
            nested_collected.push((outer_jar_idx, entries));
            nested_services.extend(services);
            index.resources.extend(resources);
            report.selected.push(FabricNestedProvider {
                id: win.id.clone(),
                version: win.version.clone(),
                outer_jar: path.clone(),
                inner_file: win.inner_file.clone(),
                active_entrypoints: win.active_entrypoints.clone(),
            });
            cursor += 1;
        }
    }

    for (service_name, source) in nested_services {
        index.services.entry(service_name).or_default().push(source);
    }
    for (outer_jar_idx, nested_entries) in nested_collected {
        let nested_rank = (outer_jar_idx, 1_u8);
        for (class_name, source) in nested_entries {
            match index.entries.get_mut(&class_name) {
                Some(existing) => {
                    if nested_rank < source_precedence(existing) {
                        *existing = source;
                    }
                }
                None => {
                    index.entries.insert(class_name, source);
                }
            }
        }
    }
    index.resources.sort_unstable_by(|(a, first), (b, second)| {
        a.cmp(b)
            .then_with(|| resource_order(first).cmp(&resource_order(second)))
    });
    Ok((index, report))
}

fn read_candidate_bytes(
    jar_paths: &[PathBuf],
    cand: &FabricNestedCandidate,
) -> Result<Vec<u8>, String> {
    let path = &jar_paths[cand.outer_jar_idx];
    let mut file = File::open(path).map_err(|err| format!("{}: {err}", path.display()))?;
    read_entry_from_file(&mut file, cand.inner_entry_loc).ok_or_else(|| {
        format!(
            "{}!{}: failed to read candidate bytes for ambiguity check",
            path.display(),
            cand.inner_file
        )
    })
}

fn inspect_nested_fabric_meta(
    inner_bytes: &[u8],
    side: FabricSide,
    label: &str,
) -> Result<FabricMeta, String> {
    let (cd, count) = read_nested_central_directory(inner_bytes)
        .ok_or_else(|| format!("{label}: invalid nested ZIP archive"))?;
    let mut descriptor_locs = Vec::new();
    parse_central_directory(
        cd,
        count,
        false,
        |_class, _loc| {},
        |_jarjar| {},
        |_svc, _loc| {},
        |name, loc| {
            if name == b"fabric.mod.json" {
                descriptor_locs.push(loc);
            }
        },
    );
    if descriptor_locs.is_empty() {
        return Err(format!("{label}: missing fabric.mod.json"));
    }
    if descriptor_locs.len() > 1 {
        return Err(format!("{label}: duplicate fabric.mod.json"));
    }
    let loc = descriptor_locs[0];
    if loc.uncompressed_size > MAX_FABRIC_DESCRIPTOR_BYTES
        || loc.compressed_size > MAX_FABRIC_DESCRIPTOR_BYTES
    {
        return Err(format!(
            "{label}: fabric.mod.json exceeds {MAX_FABRIC_DESCRIPTOR_BYTES} bytes"
        ));
    }
    let json_bytes = read_entry_from_slice(inner_bytes, loc)
        .ok_or_else(|| format!("{label}: failed to read fabric.mod.json"))?;
    parse_fabric_meta(&json_bytes, side, true, label)
}

fn is_active_on_side(meta: &FabricMeta, side: FabricSide) -> bool {
    let env = meta.environment.as_deref();
    let legacy = if meta.schema_version != 1 {
        meta.side.as_deref()
    } else {
        None
    };
    match side {
        FabricSide::Server => env != Some("client") && legacy != Some("client"),
        FabricSide::Client => env != Some("server") && legacy != Some("server"),
    }
}

fn is_valid_fabric_mod_id(id: &str) -> bool {
    (2..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn validate_nested_jar_path(path: &str, label: &str) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!("{label}: invalid nested jar path {path:?}"));
    }
    Ok(())
}

fn parse_fabric_meta(
    json_bytes: &[u8],
    side: FabricSide,
    is_nested: bool,
    label: &str,
) -> Result<FabricMeta, String> {
    let spec: Value = serde_json::from_slice(json_bytes)
        .map_err(|err| format!("{label}: invalid fabric.mod.json: {err}"))?;
    if !spec.is_object() {
        return Err(format!("{label}: fabric.mod.json root must be an object"));
    }

    let schema_version = match spec.get("schemaVersion") {
        None => 0,
        Some(v) if matches!(v.as_u64(), Some(0 | 1)) => v.as_u64().unwrap_or(0),
        Some(v) => return Err(format!("{label}: unsupported Fabric schemaVersion {v}")),
    };

    let environment = match spec.get("environment") {
        None => None,
        Some(v) if matches!(v.as_str(), Some("*" | "client" | "server")) => {
            v.as_str().map(str::to_owned)
        }
        Some(v) => return Err(format!("{label}: invalid Fabric environment {v}")),
    };

    let side_field = spec.get("side").and_then(Value::as_str).map(str::to_owned);

    let id = match spec.get("id") {
        None if !is_nested => None,
        Some(v) if v.as_str().is_some_and(is_valid_fabric_mod_id) => v.as_str().map(str::to_owned),
        _ => return Err(format!("{label}: missing or invalid Fabric mod id")),
    };

    let version = match spec.get("version") {
        None if !is_nested => None,
        Some(v) if v.as_str().is_some_and(|s| !s.trim().is_empty()) => {
            v.as_str().map(str::to_owned)
        }
        _ => return Err(format!("{label}: missing or invalid Fabric mod version")),
    };

    let mut provides = Vec::new();
    if let Some(val) = spec.get("provides") {
        let items = val
            .as_array()
            .ok_or_else(|| format!("{label}: Fabric provides must be an array"))?;
        for item in items {
            let alias = item
                .as_str()
                .filter(|s| is_valid_fabric_mod_id(s))
                .ok_or_else(|| format!("{label}: invalid Fabric provides id {item}"))?;
            provides.push(alias.to_owned());
        }
    }

    let mut jars = Vec::new();
    let mut seen_jars = HashSet::new();
    if let Some(val) = spec.get("jars") {
        let items = val
            .as_array()
            .ok_or_else(|| format!("{label}: Fabric jars must be an array"))?;
        for item in items {
            let file_path = item
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{label}: Fabric jars[] entry missing string \"file\""))?;
            validate_nested_jar_path(file_path, label)?;
            if seen_jars.insert(file_path.to_owned()) {
                jars.push(file_path.to_owned());
            }
        }
    }

    let active_keys: &[&str] = match side {
        FabricSide::Server => &["main", "server"],
        FabricSide::Client => &["main", "client"],
    };
    let mut active_entrypoints = Vec::new();
    if let Some(val) = spec.get("entrypoints") {
        let ep_obj = val
            .as_object()
            .ok_or_else(|| format!("{label}: Fabric entrypoints must be an object"))?;
        for &key in active_keys {
            let Some(list_val) = ep_obj.get(key) else {
                continue;
            };
            let items = list_val
                .as_array()
                .ok_or_else(|| format!("{label}: Fabric entrypoints.{key} must be an array"))?;
            let mut declared = Vec::new();
            for item in items {
                if let Some(s) = item.as_str().filter(|s| !s.is_empty()) {
                    declared.push(s.to_owned());
                } else if let Some(v) = item.get("value").and_then(Value::as_str) {
                    let adapter = item.get("adapter").and_then(Value::as_str);
                    if let Some(adapter) = adapter
                        && adapter != "default"
                    {
                        declared.push(format!("{adapter}:{v}"));
                    } else {
                        declared.push(v.to_owned());
                    }
                }
            }
            if !declared.is_empty() {
                active_entrypoints.push((key.to_owned(), declared));
            }
        }
    }

    Ok(FabricMeta {
        id,
        version,
        schema_version,
        environment,
        side: side_field,
        provides,
        jars,
        active_entrypoints,
    })
}

// ------------------------------------------------------- raw DEFLATE reader

const MAX_INFLATE_BITS: usize = 15;

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bits: u32,
    bit_count: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bits: 0,
            bit_count: 0,
        }
    }

    #[inline(always)]
    fn read_bits(&mut self, count: u8) -> Option<u32> {
        if count == 0 {
            return Some(0);
        }
        self.peek_bits_padded(count);
        if self.bit_count < count {
            return None;
        }
        let mask = (1_u32 << count) - 1;
        let value = self.bits & mask;
        self.bits >>= count;
        self.bit_count -= count;
        Some(value)
    }

    #[inline(always)]
    fn peek_bits_padded(&mut self, count: u8) -> u32 {
        while self.bit_count < count {
            let Some(&byte) = self.data.get(self.pos) else {
                break;
            };
            self.pos += 1;
            self.bits |= u32::from(byte) << self.bit_count;
            self.bit_count += 8;
        }
        let mask = (1_u32 << count) - 1;
        self.bits & mask
    }

    #[inline(always)]
    fn drop_bits(&mut self, count: u8) -> Option<()> {
        if self.bit_count < count {
            return None;
        }
        self.bits >>= count;
        self.bit_count -= count;
        Some(())
    }

    fn align_to_byte(&mut self) {
        let drop = self.bit_count % 8;
        if drop != 0 {
            self.bits >>= drop;
            self.bit_count -= drop;
        }
    }
}

struct HuffmanTable {
    /// Lookup entries packed as `symbol | (code_length << 16)`.
    table: Vec<u32>,
    max_bits: u8,
}

impl HuffmanTable {
    fn build(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0_u16; MAX_INFLATE_BITS + 1];
        let mut max_bits = 0_usize;
        for &length in lengths {
            let idx = usize::from(length);
            if idx > MAX_INFLATE_BITS {
                return None;
            }
            counts[idx] = counts[idx].checked_add(1)?;
            max_bits = max_bits.max(idx);
        }
        let mut left: i32 = 1;
        for &count in counts.iter().skip(1) {
            left <<= 1;
            left -= i32::from(count);
            if left < 0 {
                return None;
            }
        }
        if max_bits == 0 {
            return Some(Self {
                table: Vec::new(),
                max_bits: 0,
            });
        }
        let table_size = 1_usize << max_bits;
        let mut table = vec![0_u32; table_size];
        let mut offsets = [0_u16; MAX_INFLATE_BITS + 1];
        for bits in 1..MAX_INFLATE_BITS {
            offsets[bits + 1] = offsets[bits] + counts[bits];
        }
        let mut symbols = vec![0_u16; lengths.len()];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                let idx = usize::from(length);
                let slot = usize::from(offsets[idx]);
                *symbols.get_mut(slot)? = symbol as u16;
                offsets[idx] += 1;
            }
        }
        let mut next_code = 0_u32;
        let mut symbol_idx = 0_usize;
        for (len, &count) in counts.iter().enumerate().skip(1) {
            for _ in 0..u32::from(count) {
                let symbol = *symbols.get(symbol_idx)?;
                symbol_idx += 1;
                let reversed = reverse_bits(next_code, len)? as usize;
                let entry = u32::from(symbol) | ((len as u32) << 16);
                let step = 1_usize << len;
                let mut slot = reversed;
                while slot < table_size {
                    table[slot] = entry;
                    slot += step;
                }
                next_code += 1;
            }
            next_code <<= 1;
        }
        Some(Self {
            table,
            max_bits: max_bits as u8,
        })
    }

    #[inline(always)]
    fn decode(&self, reader: &mut BitReader<'_>) -> Option<u16> {
        if self.max_bits == 0 {
            return None;
        }
        let index = reader.peek_bits_padded(self.max_bits) as usize;
        let entry = *self.table.get(index)?;
        let length = (entry >> 16) as u8;
        if length == 0 {
            return None;
        }
        reader.drop_bits(length)?;
        Some((entry & 0xFFFF) as u16)
    }
}

fn reverse_bits(mut value: u32, bits: usize) -> Option<u32> {
    if bits > 16 {
        return None;
    }
    let mut reversed = 0_u32;
    for _ in 0..bits {
        reversed = (reversed << 1) | (value & 1);
        value >>= 1;
    }
    Some(reversed)
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn fixed_tables() -> Option<(HuffmanTable, HuffmanTable)> {
    let mut lit_lengths = [0_u8; 288];
    for (index, length) in lit_lengths.iter_mut().enumerate() {
        *length = if index <= 143 {
            8
        } else if index <= 255 {
            9
        } else if index <= 279 {
            7
        } else {
            8
        };
    }
    let dist_lengths = [5_u8; 32];
    Some((
        HuffmanTable::build(&lit_lengths)?,
        HuffmanTable::build(&dist_lengths)?,
    ))
}

fn inflate_raw(compressed: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    let mut reader = BitReader::new(compressed);
    let mut out: Vec<u8> = Vec::with_capacity(expected_len);
    let (fixed_lit, fixed_dist) = fixed_tables()?;
    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_to_byte();
                let len = reader.read_bits(16)? as usize;
                let nlen = reader.read_bits(16)? as u16;
                if (len as u16) ^ nlen != 0xFFFF {
                    return None;
                }
                if out.len().checked_add(len)? > expected_len {
                    return None;
                }
                for _ in 0..len {
                    out.push(reader.read_bits(8)? as u8);
                }
            }
            1 => {
                decode_compressed_block(
                    &fixed_lit,
                    &fixed_dist,
                    &mut reader,
                    &mut out,
                    expected_len,
                )?;
            }
            2 => {
                let hlit = reader.read_bits(5)? as usize + 257;
                let hdist = reader.read_bits(5)? as usize + 1;
                let hclen = reader.read_bits(4)? as usize + 4;
                if hlit > 288 || hdist > 32 {
                    return None;
                }
                let mut code_lengths = [0_u8; CODE_LENGTH_ORDER.len()];
                for &idx in CODE_LENGTH_ORDER.iter().take(hclen) {
                    code_lengths[idx] = reader.read_bits(3)? as u8;
                }
                let code_table = HuffmanTable::build(&code_lengths)?;
                let total = hlit.checked_add(hdist)?;
                let mut lengths: Vec<u8> = Vec::with_capacity(total);
                while lengths.len() < total {
                    let symbol = code_table.decode(&mut reader)?;
                    match symbol {
                        0..=15 => lengths.push(symbol as u8),
                        16 => {
                            let previous = *lengths.last()?;
                            let repeat = reader.read_bits(2)? as usize + 3;
                            if lengths.len() + repeat > total {
                                return None;
                            }
                            lengths.extend(std::iter::repeat_n(previous, repeat));
                        }
                        17 => {
                            let repeat = reader.read_bits(3)? as usize + 3;
                            if lengths.len() + repeat > total {
                                return None;
                            }
                            lengths.extend(std::iter::repeat_n(0_u8, repeat));
                        }
                        18 => {
                            let repeat = reader.read_bits(7)? as usize + 11;
                            if lengths.len() + repeat > total {
                                return None;
                            }
                            lengths.extend(std::iter::repeat_n(0_u8, repeat));
                        }
                        _ => return None,
                    }
                }
                let lit_table = HuffmanTable::build(&lengths[..hlit])?;
                let dist_table = HuffmanTable::build(&lengths[hlit..])?;
                decode_compressed_block(
                    &lit_table,
                    &dist_table,
                    &mut reader,
                    &mut out,
                    expected_len,
                )?;
            }
            _ => return None,
        }
        if bfinal != 0 {
            break;
        }
    }
    if out.len() != expected_len {
        return None;
    }
    Some(out)
}

fn decode_compressed_block(
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    reader: &mut BitReader<'_>,
    out: &mut Vec<u8>,
    expected_len: usize,
) -> Option<()> {
    loop {
        let symbol = lit_table.decode(reader)?;
        if symbol < 256 {
            if out.len() >= expected_len {
                return None;
            }
            out.push(symbol as u8);
        } else if symbol == 256 {
            return Some(());
        } else if symbol <= 285 {
            let idx = usize::from(symbol - 257);
            let length =
                usize::from(LENGTH_BASE[idx]) + reader.read_bits(LENGTH_EXTRA[idx])? as usize;
            let dist_symbol = usize::from(dist_table.decode(reader)?);
            let dist = usize::from(*DIST_BASE.get(dist_symbol)?)
                + reader.read_bits(*DIST_EXTRA.get(dist_symbol)?)? as usize;
            if dist == 0 || dist > out.len() {
                return None;
            }
            if out.len().checked_add(length)? > expected_len {
                return None;
            }
            for _ in 0..length {
                let byte = *out.get(out.len() - dist)?;
                out.push(byte);
            }
        } else {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0_u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in entries {
            let name_bytes = name.as_bytes();
            let offset = out.len() as u32;
            let len = data.len() as u32;
            let crc = crc32(data);

            out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            cd.extend_from_slice(&20_u16.to_le_bytes());
            cd.extend_from_slice(&20_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mchyper-fabric-idx-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fabric_present_absent_and_plain_jarjar_semantics() {
        let dir = TempDir::new("present-absent");
        let declared = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"dep_ok","version":"1.0.0","environment":"*"}"#,
            ),
            ("pkg/Declared.class", b"DECLARED"),
        ]);
        let undeclared_jars = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"dep_no","version":"1.0.0","environment":"*"}"#,
            ),
            ("pkg/Undeclared.class", b"UNDECLARED"),
        ]);
        let undeclared_jarjar = build_stored_zip(&[("pkg/JarJar.class", b"JARJAR")]);
        let outer = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"outer_mod","version":"1.0.0","jars":[{"file":"META-INF/jars/dep_ok.jar"}]}"#,
            ),
            ("pkg/Outer.class", b"OUTER"),
            ("META-INF/jars/dep_ok.jar", &declared),
            ("META-INF/jars/dep_no.jar", &undeclared_jars),
            ("META-INF/jarjar/extra.jar", &undeclared_jarjar),
        ]);
        let jar = dir.write("outer.jar", &outer);

        let (fabric_idx, report) =
            PlatformClassIndex::from_fabric_jars(vec![jar.clone()], FabricSide::Server).unwrap();
        assert_eq!(fabric_idx.load_class_bytes("pkg/Outer"), Some(b"OUTER".to_vec()));
        assert_eq!(
            fabric_idx.load_class_bytes("pkg/Declared"),
            Some(b"DECLARED".to_vec())
        );
        assert_eq!(fabric_idx.load_class_bytes("pkg/Undeclared"), None);
        assert_eq!(fabric_idx.load_class_bytes("pkg/JarJar"), None);
        assert_eq!(report.selected.len(), 1);
        assert_eq!(report.selected[0].id, "dep_ok");

        // Plain/FML index keeps META-INF/jarjar and ignores META-INF/jars.
        let plain_idx = PlatformClassIndex::from_jars(vec![jar]);
        assert_eq!(plain_idx.load_class_bytes("pkg/Outer"), Some(b"OUTER".to_vec()));
        assert_eq!(plain_idx.load_class_bytes("pkg/JarJar"), Some(b"JARJAR".to_vec()));
        assert_eq!(plain_idx.load_class_bytes("pkg/Declared"), None);
        assert_eq!(plain_idx.load_class_bytes("pkg/Undeclared"), None);
    }

    #[test]
    fn fabric_side_filters_and_embedded_lifecycle_is_explicit() {
        let dir = TempDir::new("side");
        let client_only = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"client_mod","version":"1.0.0","environment":"client","entrypoints":{"client":["pkg.ClientInit"]},"jars":[{"file":"META-INF/jars/ignored-deeper.jar"}]}"#,
            ),
            ("pkg/ClientOnly.class", b"C"),
        ]);
        let server_only = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"server_mod","version":"1.0.0","environment":"server","entrypoints":{"server":["pkg.ServerInit"]}}"#,
            ),
            ("pkg/ServerOnly.class", b"S"),
        ]);
        let legacy_client = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":0,"id":"legacy_client","version":"1.0.0","side":"client"}"#,
            ),
            ("pkg/LegacyClient.class", b"LC"),
        ]);
        let common = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"common_mod","version":"1.0.0","environment":"*","entrypoints":{"main":["pkg.CommonInit::init"],"client":["pkg.CommonClient"]}}"#,
            ),
            ("pkg/Common.class", b"M"),
        ]);
        let outer = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"bundle","version":"1.0.0","jars":[{"file":"META-INF/jars/c.jar"},{"file":"META-INF/jars/s.jar"},{"file":"META-INF/jars/lc.jar"},{"file":"META-INF/jars/m.jar"}]}"#,
            ),
            ("META-INF/jars/c.jar", &client_only),
            ("META-INF/jars/s.jar", &server_only),
            ("META-INF/jars/lc.jar", &legacy_client),
            ("META-INF/jars/m.jar", &common),
        ]);
        let jar = dir.write("bundle.jar", &outer);

        let (srv_idx, srv_rep) =
            PlatformClassIndex::from_fabric_jars(vec![jar.clone()], FabricSide::Server).unwrap();
        assert!(srv_idx.contains("pkg/ServerOnly"));
        assert!(srv_idx.contains("pkg/Common"));
        assert!(!srv_idx.contains("pkg/ClientOnly"));
        assert!(!srv_idx.contains("pkg/LegacyClient"));
        assert_eq!(srv_rep.skipped_wrong_side.len(), 2);
        let srv_ep: Vec<&str> = srv_rep
            .unexecuted_entrypoints()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(srv_ep, vec!["server_mod", "common_mod"]);
        assert_eq!(
            srv_rep
                .selected
                .iter()
                .find(|p| p.id == "common_mod")
                .unwrap()
                .active_entrypoints,
            vec![("main".to_owned(), vec!["pkg.CommonInit::init".to_owned()])]
        );

        // Client side hits the active-side deeper jars[] error cleanly.
        let cli_err = PlatformClassIndex::from_fabric_jars(vec![jar], FabricSide::Client)
            .unwrap_err();
        assert!(cli_err.contains("depth > 1"), "{cli_err}");
    }

    #[test]
    fn fabric_top_level_override_dedup_and_ambiguity() {
        let dir = TempDir::new("precedence");
        let v1 = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"shared_lib","version":"1.2.0"}"#,
            ),
            ("pkg/Lib.class", b"V1"),
        ]);
        let v2 = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"shared_lib","version":"1.10.0"}"#,
            ),
            ("pkg/Lib.class", b"V2"),
        ]);
        let v2_diff = build_stored_zip(&[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"shared_lib","version":"1.10.0"}"#,
            ),
            ("pkg/Lib.class", b"ALT"),
        ]);
        let a = dir.write(
            "a.jar",
            &build_stored_zip(&[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"mod_a","version":"1.0.0","jars":[{"file":"META-INF/jars/lib.jar"}]}"#,
                ),
                ("META-INF/jars/lib.jar", &v1),
            ]),
        );
        let b = dir.write(
            "b.jar",
            &build_stored_zip(&[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"mod_b","version":"1.0.0","jars":[{"file":"META-INF/jars/lib.jar"}]}"#,
                ),
                ("META-INF/jars/lib.jar", &v2),
            ]),
        );

        // Differing versions for the same nested ID fail explicitly without a resolver.
        let err = PlatformClassIndex::from_fabric_jars(vec![a.clone(), b.clone()], FabricSide::Server)
            .unwrap_err();
        assert!(err.contains("ambiguous Fabric provider"), "{err}");

        // Top-level overrides nested even when top-level has an older version.
        let top = dir.write(
            "top.jar",
            &build_stored_zip(&[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"shared_lib","version":"0.1.0"}"#,
                ),
                ("pkg/Lib.class", b"TOP"),
            ]),
        );
        let (idx_top, rep_top) = PlatformClassIndex::from_fabric_jars(
            vec![a, b.clone(), top],
            FabricSide::Server,
        )
        .unwrap();
        assert_eq!(idx_top.load_class_bytes("pkg/Lib"), Some(b"TOP".to_vec()));
        assert!(rep_top.selected.is_empty());
        assert_eq!(rep_top.shadowed.len(), 2);

        // Identical duplicate bytes and version deduplicate cleanly.
        let b_copy = dir.write(
            "b_copy.jar",
            &build_stored_zip(&[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"mod_c","version":"1.0.0","jars":[{"file":"META-INF/jars/lib.jar"}]}"#,
                ),
                ("META-INF/jars/lib.jar", &v2),
            ]),
        );
        let (idx_dup, rep_dup) =
            PlatformClassIndex::from_fabric_jars(vec![b.clone(), b_copy], FabricSide::Server)
                .unwrap();
        assert_eq!(idx_dup.load_class_bytes("pkg/Lib"), Some(b"V2".to_vec()));
        assert_eq!(rep_dup.shadowed.len(), 1);
        assert_eq!(rep_dup.shadowed[0].2, "identical duplicate");

        // Same version with different bytes fails explicitly.
        let c = dir.write(
            "c.jar",
            &build_stored_zip(&[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"mod_d","version":"1.0.0","jars":[{"file":"META-INF/jars/lib.jar"}]}"#,
                ),
                ("META-INF/jars/lib.jar", &v2_diff),
            ]),
        );
        let err = PlatformClassIndex::from_fabric_jars(vec![b, c], FabricSide::Server).unwrap_err();
        assert!(err.contains("ambiguous Fabric provider"), "{err}");
    }

    #[test]
    fn fabric_rejects_missing_duplicate_and_invalid_declarations() {
        let dir = TempDir::new("errors");
        let missing = dir.write(
            "missing.jar",
            &build_stored_zip(&[(
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"mod_m","version":"1.0.0","jars":[{"file":"META-INF/jars/nope.jar"}]}"#,
            )]),
        );
        assert!(
            PlatformClassIndex::from_fabric_jars(vec![missing], FabricSide::Server)
                .unwrap_err()
                .contains("not found")
        );

        let traversal = dir.write(
            "traversal.jar",
            &build_stored_zip(&[(
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"mod_t","version":"1.0.0","jars":[{"file":"../escape.jar"}]}"#,
            )]),
        );
        assert!(
            PlatformClassIndex::from_fabric_jars(vec![traversal], FabricSide::Server)
                .unwrap_err()
                .contains("invalid nested jar path")
        );

        let dup_entry_inner = build_stored_zip(&[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"dep_d","version":"1.0.0"}"#,
        )]);
        let dup_entry = dir.write(
            "dup.jar",
            &build_stored_zip(&[
                (
                    "fabric.mod.json",
                    br#"{"schemaVersion":1,"id":"mod_d","version":"1.0.0","jars":[{"file":"META-INF/jars/a.jar"}]}"#,
                ),
                ("META-INF/jars/a.jar", &dup_entry_inner),
                ("META-INF/jars/a.jar", &dup_entry_inner),
            ]),
        );
        assert!(
            PlatformClassIndex::from_fabric_jars(vec![dup_entry], FabricSide::Server)
                .unwrap_err()
                .contains("duplicate archive entry")
        );

        let top1 = dir.write(
            "top1.jar",
            &build_stored_zip(&[(
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"same_id","version":"1.0.0","provides":["shared_alias"]}"#,
            )]),
        );
        let top2 = dir.write(
            "top2.jar",
            &build_stored_zip(&[(
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"other_id","version":"1.0.0","provides":["shared_alias"]}"#,
            )]),
        );
        assert!(
            PlatformClassIndex::from_fabric_jars(vec![top1, top2], FabricSide::Server)
                .unwrap_err()
                .contains("ambiguous Fabric provider alias")
        );
    }

    #[test]
    #[ignore = "uses pinned fabric-api-0.116.18+1.21.1.jar from .runs/disenchanting-properties-64571b21"]
    fn pinned_fabric_api_0_116_18_provider_selection() {
        let jar = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.runs/disenchanting-properties-64571b21/instance/mods/fabric-api-0.116.18+1.21.1.jar");
        assert!(jar.is_file(), "missing pinned jar: {}", jar.display());

        let (srv_idx, srv_rep) =
            PlatformClassIndex::from_fabric_jars(vec![jar.clone()], FabricSide::Server).unwrap();
        assert_eq!(srv_rep.selected.len(), 37);
        assert_eq!(srv_rep.skipped_wrong_side.len(), 12);
        assert!(srv_rep.shadowed.is_empty());
        assert_eq!(srv_rep.unexecuted_entrypoints().count(), 13);
        assert!(srv_idx.contains("net/fabricmc/fabric/api/itemgroup/v1/FabricItemGroup"));
        assert!(srv_idx.contains("net/fabricmc/fabric/api/object/builder/v1/block/entity/FabricBlockEntityTypeBuilder"));
        assert!(!srv_idx.contains("net/fabricmc/fabric/impl/client/indigo/Indigo"));
        assert_eq!(srv_idx.len(), 1172);

        let (cli_idx, cli_rep) =
            PlatformClassIndex::from_fabric_jars(vec![jar], FabricSide::Client).unwrap();
        assert_eq!(cli_rep.selected.len(), 49);
        assert!(cli_rep.skipped_wrong_side.is_empty());
        assert!(cli_rep.shadowed.is_empty());
        assert_eq!(cli_rep.unexecuted_entrypoints().count(), 15);
        assert!(cli_idx.contains("net/fabricmc/fabric/impl/client/indigo/Indigo"));
        assert_eq!(cli_idx.len(), 1172 + 282);
    }
}
