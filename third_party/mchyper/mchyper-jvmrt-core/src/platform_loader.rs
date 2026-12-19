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

fn scan_nested_jar_bytes(
    bytes: &[u8],
    jar_idx: usize,
    inner_entry_loc: JarEntryLoc,
    out: &mut Vec<(String, ClassByteSource)>,
    out_services: &mut Vec<(String, ClassByteSource)>,
    resources: &mut Vec<(Box<str>, ClassByteSource)>,
) {
    if bytes.len() < 22 {
        return;
    }
    let tail_len = bytes.len().min(22 + 65_535);
    let tail_start = bytes.len() - tail_len;
    let Some(eocd_rel) = find_eocd(&bytes[tail_start..]) else {
        return;
    };
    let eocd = tail_start + eocd_rel;
    let Some(count_u16) = u16le(bytes, eocd + 10) else {
        return;
    };
    let Some(size_u32) = u32le(bytes, eocd + 12) else {
        return;
    };
    let Some(offset_u32) = u32le(bytes, eocd + 16) else {
        return;
    };
    if count_u16 == 0xFFFF || size_u32 == 0xFFFF_FFFF || offset_u32 == 0xFFFF_FFFF {
        return;
    }
    let Ok(cd_size) = usize::try_from(size_u32) else {
        return;
    };
    let Ok(cd_offset) = usize::try_from(offset_u32) else {
        return;
    };
    if cd_size == 0 || cd_size > 256 * 1024 * 1024 {
        return;
    }
    let Some(cd_end) = cd_offset.checked_add(cd_size) else {
        return;
    };
    let Some(cd) = bytes.get(cd_offset..cd_end) else {
        return;
    };
    parse_central_directory(
        cd,
        u64::from(count_u16),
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
    let Ok(file_len) = file.metadata().map(|meta| meta.len()) else {
        return ScannedJar::default();
    };
    if file_len < 22 {
        return ScannedJar::default();
    }
    let is_jmod = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jmod"));
    let tail_len = file_len.min(22 + 65_535) as usize;
    let tail_start = file_len - tail_len as u64;
    let mut tail = vec![0_u8; tail_len];
    if file.seek(SeekFrom::Start(tail_start)).is_err() || file.read_exact(&mut tail).is_err() {
        return ScannedJar::default();
    }
    let Some(eocd_pos) = find_eocd(&tail) else {
        return ScannedJar::default();
    };
    let eocd_file_pos = tail_start + eocd_pos as u64;
    let Some(count_u16) = u16le(&tail, eocd_pos + 10) else {
        return ScannedJar::default();
    };
    let Some(size_u32) = u32le(&tail, eocd_pos + 12) else {
        return ScannedJar::default();
    };
    let Some(offset_u32) = u32le(&tail, eocd_pos + 16) else {
        return ScannedJar::default();
    };
    let mut count = u64::from(count_u16);
    let mut cd_size = u64::from(size_u32);
    let mut cd_offset = u64::from(offset_u32);
    if (count_u16 == 0xFFFF || size_u32 == 0xFFFF_FFFF || offset_u32 == 0xFFFF_FFFF)
        && let Some((zip64_count, zip64_size, zip64_offset)) =
            read_zip64_eocd(&mut file, eocd_file_pos)
    {
        count = zip64_count;
        cd_size = zip64_size;
        cd_offset = zip64_offset;
    }
    let Ok(cd_size_usize) = usize::try_from(cd_size) else {
        return ScannedJar::default();
    };
    if cd_size_usize == 0 || cd_size_usize > 256 * 1024 * 1024 {
        return ScannedJar::default();
    }
    // Real JDK `.jmod` archives prepend a 4-byte `JM\x01\x00` header before
    // the ZIP stream, shifting both central-directory and local-header
    // offsets by `zip_base`. Standard `.jar` files have `zip_base == 0`.
    let zip_base = eocd_file_pos.saturating_sub(cd_offset.saturating_add(cd_size));
    let mut cd = vec![0_u8; cd_size_usize];
    if file.seek(SeekFrom::Start(zip_base.saturating_add(cd_offset))).is_err()
        || file.read_exact(&mut cd).is_err()
    {
        return ScannedJar::default();
    }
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
