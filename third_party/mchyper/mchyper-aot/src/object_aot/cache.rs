use super::*;

/// Content-addressed disk cache for native object files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AotDiskCache;

impl AotDiskCache {
    /// Creates a cache handle (stateless; the directory is per-call).
    pub const fn new() -> Self {
        Self
    }

    /// Deterministic path `<hex16>-<map16>-g<codegen>.o` inside
    /// `cache_dir`: the first 8 bytes of each SHA-256, hex-encoded, and
    /// [`OBJECT_CODEGEN_VERSION`] so objects from an older lowering are
    /// never loaded.
    pub fn cache_path(
        cache_dir: &Path,
        artifact_sha256: &[u8; 32],
        map_sha256: &[u8; 32],
    ) -> PathBuf {
        cache_dir.join(format!(
            "{}-{}-g{OBJECT_CODEGEN_VERSION}.o",
            hex16(artifact_sha256),
            hex16(map_sha256)
        ))
    }

    /// Loads the cached `.o` for `(artifact_sha256, map_sha256)` when a
    /// valid-magic file already exists on disk (instant, zero
    /// recompilation); otherwise compiles via
    /// [`AotObjectCompiler::compile_batch_counted`], stores the object
    /// atomically (temp file + rename), and returns it.
    pub fn compile_or_load(
        cache_dir: &Path,
        artifact_sha256: &[u8; 32],
        map_sha256: &[u8; 32],
        module_name: &str,
        funcs: &[(&str, &IrFunc, usize)],
    ) -> Result<(Vec<u8>, AotModuleSummary), AotObjectError> {
        let started = Instant::now();
        let path = Self::cache_path(cache_dir, artifact_sha256, map_sha256);
        let artifact_key = path.file_stem().map_or_else(
            || format!("{}-{}", hex16(artifact_sha256), hex16(map_sha256)),
            |s| s.to_string_lossy().into_owned(),
        );

        if let Ok(bytes) = std::fs::read(&path)
            && is_valid_object_magic(&bytes)
        {
            // Instant hit: no re-analysis. The emitted count comes from
            // the sidecar written beside the `.o` at compile time; a
            // hand-placed cache file without one falls back to the
            // batch size the caller handed in.
            let meta_path = path.with_extension("meta");
            let emitted = std::fs::read_to_string(&meta_path)
                .ok()
                .and_then(|text| text.trim().parse::<usize>().ok())
                .unwrap_or(funcs.len());
            return Ok((
                bytes.clone(),
                AotModuleSummary {
                    artifact_key,
                    functions_emitted: emitted,
                    object_bytes: bytes.len(),
                    cache_hit: true,
                    elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                },
            ));
        }

        let compiler = AotObjectCompiler::new();
        let (bytes, emitted) = compiler.compile_batch_counted(module_name, funcs)?;
        if !is_valid_object_magic(&bytes) {
            return Err(AotObjectError::InvalidObject(format!(
                "compiled object for module `{module_name}` lacks host magic"
            )));
        }
        std::fs::create_dir_all(cache_dir)?;
        write_atomically(&path, &bytes)?;
        // Best-effort sidecar so a later hit reports the true emitted
        // count without recompiling or re-analysing anything.
        let meta_path = path.with_extension("meta");
        let _meta_result = write_atomically(&meta_path, format!("{emitted}\n").as_bytes());
        Ok((
            bytes.clone(),
            AotModuleSummary {
                artifact_key,
                functions_emitted: emitted,
                object_bytes: bytes.len(),
                cache_hit: false,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            },
        ))
    }
}

/// Free-function form of [`AotDiskCache::compile_or_load`].
pub fn compile_or_load(
    cache_dir: &Path,
    artifact_sha256: &[u8; 32],
    map_sha256: &[u8; 32],
    module_name: &str,
    funcs: &[(&str, &IrFunc, usize)],
) -> Result<(Vec<u8>, AotModuleSummary), AotObjectError> {
    AotDiskCache::compile_or_load(cache_dir, artifact_sha256, map_sha256, module_name, funcs)
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), AotObjectError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}-{}",
        path.file_name().map_or_else(
            || "object".to_string(),
            |s| s.to_string_lossy().into_owned()
        ),
        std::process::id(),
        n
    );
    let tmp = path
        .parent()
        .map_or_else(|| PathBuf::from(&tmp_name), |p| p.join(&tmp_name));
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // e.g. Windows refuses to rename over an existing (invalid)
            // target: remove it and retry once.
            let _cleanup = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _cleanup = std::fs::remove_file(&tmp);
                    Err(AotObjectError::Io(e))
                }
            }
        }
    }
}

// ------------------------------------------------- parallel pack AOT

/// Policy governing cold pack AOT compilation: giant-method budget
/// guards and Cranelift optimization tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColdCompilePolicy {
    /// Maximum IR instructions allowed per method before guarding out
    /// of Cranelift `regalloc2` lowering.
    pub max_insts_per_method: usize,
    /// Maximum basic blocks allowed per method before guarding out.
    pub max_blocks_per_method: usize,
    /// Use Cranelift `opt_level = "none"` for fast bulk cold compiles;
    /// when `false`, uses `opt_level = "speed"`.
    pub fast_opt_level: bool,
}

impl Default for ColdCompilePolicy {
    fn default() -> Self {
        Self {
            max_insts_per_method: 2_500,
            max_blocks_per_method: 256,
            fast_opt_level: true,
        }
    }
}

/// Request for [`compile_pack_jars_parallel`]: compile a whole pack of
/// mod jars to native `.o` files, in parallel, through the disk cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackAotRequest {
    /// Jar paths to compile (processed in deterministic filename order).
    pub jar_paths: Vec<PathBuf>,
    /// Directory holding the content-addressed `.o` cache.
    pub cache_dir: PathBuf,
    /// Server Map hash gating the cache, like [`AotDiskCache`].
    pub map_hash: [u8; 32],
    /// Class names/suffixes suppressed by MC Hyper Trumps. Matching
    /// classes are skipped before lifting/codegen, so suppressed
    /// external performance patches never reach native code, and the
    /// set is folded into the cache key so changing it invalidates.
    pub suppressed_classes: BTreeSet<String>,
    /// Worker threads; `0` means auto (`available_parallelism`).
    pub threads: usize,
}

impl PackAotRequest {
    /// Creates a request from its parts.
    pub fn new(
        jar_paths: Vec<PathBuf>,
        cache_dir: PathBuf,
        map_hash: [u8; 32],
        suppressed_classes: BTreeSet<String>,
        threads: usize,
    ) -> Self {
        Self {
            jar_paths,
            cache_dir,
            map_hash,
            suppressed_classes,
            threads,
        }
    }
}

/// Per-jar receipt inside a [`PackAotSummary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarAotReceipt {
    /// Jar file name (the sort key for `per_jar`).
    pub jar_name: String,
    /// Full jar path as requested.
    pub jar_path: PathBuf,
    /// True when the `.o` was loaded straight from the disk cache.
    pub cache_hit: bool,
    /// Methods actually emitted into the `.o` (from the cache sidecar
    /// on a hit, so warm runs report the true count uncompiled).
    pub methods_compiled: usize,
    /// Methods skipped by the oversize budget guard for this jar.
    pub methods_guarded_oversize: usize,
    /// Classes skipped by the suppression filter for this jar.
    pub classes_suppressed: usize,
    /// Emitted `.o` size in bytes.
    pub object_bytes: usize,
    /// Cache path of the `.o` file.
    pub object_path: PathBuf,
    /// Wall-clock milliseconds spent on this jar.
    pub elapsed_ms: u64,
}

/// Summary of one [`compile_pack_jars_parallel`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackAotSummary {
    /// Jars in the request (all of them are processed).
    pub jars_processed: usize,
    /// Jars compiled cold (cache miss) in this run.
    pub jars_compiled_cold: usize,
    /// Jars served from the warm disk cache in this run.
    pub jars_cache_hit: usize,
    /// Sum of emitted methods across all jars.
    pub methods_compiled: usize,
    /// Sum of oversize methods guarded out across all jars.
    pub methods_guarded_oversize: usize,
    /// Sum of classes skipped by the suppression filter.
    pub classes_suppressed: usize,
    /// Sum of `.o` sizes across all jars, in bytes.
    pub total_object_bytes: usize,
    /// Wall-clock milliseconds for the whole pack run.
    pub elapsed_ms: u64,
    /// One receipt per jar, sorted deterministically by jar filename.
    pub per_jar: Vec<JarAotReceipt>,
}

pub(super) fn millis_since(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Hash of the suppression set (length-prefixed, BTreeSet order), so
/// any change to the rules produces a different cache key.
fn suppressed_hash(suppressed: &BTreeSet<String>) -> [u8; 32] {
    let mut buf = Vec::new();
    for name in suppressed {
        let len = u64::try_from(name.len()).unwrap_or(u64::MAX);
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
    }
    sha256(&buf)
}

fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x
}

/// Fast content hash over every jar byte, expanded to the 32-byte
/// cache-key shape [`AotDiskCache::cache_path`] expects. Non-
/// cryptographic by design: warm runs must stay in milliseconds even
/// in debug builds, where SHA-256 over a whole pack costs ~50x more
/// than reading the jars. Both lanes fold every 8-byte word (in
/// order, with avalanching) plus the tail and total length, so any
/// changed byte produces a different key with overwhelming
/// probability; the Server Map and suppression hashes are still
/// SHA-256 below.
fn content_hash(bytes: &[u8]) -> [u8; 32] {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let mut lane_a = 0x9e37_79b9_7f4a_7c15u64 ^ len;
    let mut lane_b = 0xc2b2_ae3d_27d4_eb4fu64 ^ len.rotate_left(32);
    let (chunks, tail) = bytes.as_chunks::<8>();
    for word in chunks {
        let v = u64::from_le_bytes(*word);
        lane_a = mix64(lane_a ^ v).rotate_left(27) ^ v.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        lane_b = mix64(lane_b.wrapping_add(v.rotate_left(31)))
            .wrapping_mul(0xbf58_476d_1ce4_e5b9);
    }
    let mut tail_word = 0u64;
    for (i, byte) in tail.iter().enumerate() {
        tail_word |= u64::from(*byte) << (8 * i);
    }
    lane_a = mix64(lane_a ^ tail_word);
    lane_b = mix64(lane_b.wrapping_add(tail_word.rotate_left(17)));
    let mut out = [0u8; 32];
    let mut state = lane_a ^ lane_b.rotate_left(32);
    for i in 0..4 {
        state = mix64(state ^ 0x9e37_79b9_7f4a_7c15);
        out[i * 8..i * 8 + 8].copy_from_slice(&state.to_le_bytes());
    }
    out
}

fn combined_map_hash_with_policy(
    map_hash: &[u8; 32],
    suppressed: &BTreeSet<String>,
    policy: &ColdCompilePolicy,
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(64 + 21);
    buf.extend_from_slice(map_hash);
    buf.extend_from_slice(&OBJECT_CODEGEN_VERSION.to_le_bytes());
    buf.extend_from_slice(&suppressed_hash(suppressed));
    buf.extend_from_slice(
        &u64::try_from(policy.max_insts_per_method)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    buf.extend_from_slice(
        &u64::try_from(policy.max_blocks_per_method)
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    buf.push(u8::from(policy.fast_opt_level));
    sha256(&buf)
}

struct SuppressedMatcher {
    patterns: HashSet<String>,
    path_suffixes: Vec<String>,
}

impl SuppressedMatcher {
    fn new(suppressed: &BTreeSet<String>) -> Self {
        let mut patterns = HashSet::with_capacity(suppressed.len());
        let mut path_suffixes = Vec::new();
        for raw in suppressed {
            let pat = raw.trim().trim_start_matches(['/', '.']).replace('.', "/");
            if pat.contains('/') {
                path_suffixes.push(format!("/{pat}"));
            }
            patterns.insert(pat);
        }
        Self {
            patterns,
            path_suffixes,
        }
    }

    fn matches(&self, class: &str) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let trimmed = class.trim().trim_start_matches('/');
        let class_norm: Cow<'_, str> = if trimmed.contains('.') {
            Cow::Owned(trimmed.replace('.', "/"))
        } else {
            Cow::Borrowed(trimmed)
        };
        let simple = class_norm.rsplit('/').next().unwrap_or(&class_norm);
        self.patterns.contains(class_norm.as_ref())
            || self.patterns.contains(simple)
            || self
                .path_suffixes
                .iter()
                .any(|suffix| class_norm.ends_with(suffix.as_str()))
    }
}

fn pack_module_name(path: &Path) -> String {
    let stem = path.file_stem().map_or_else(
        || "jar".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "jar".to_string()
    } else {
        sanitized
    }
}

fn read_object_header(path: &Path) -> Option<[u8; 4]> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 4];
    file.read_exact(&mut header).ok()?;
    Some(header)
}

/// `(methods, classes_suppressed, methods_guarded_oversize)` sidecar written
/// beside each pack `.o`; falls back to the single-count `.meta` of [`AotDiskCache`].
fn read_pack_meta(object_path: &Path) -> (usize, usize, usize) {
    let packmeta_path = object_path.with_extension("packmeta");
    if let Ok(text) = std::fs::read_to_string(&packmeta_path) {
        let mut parts = text.split_whitespace();
        if let (Some(methods), Some(suppressed)) = (parts.next(), parts.next())
            && let (Ok(methods), Ok(suppressed)) =
                (methods.parse::<usize>(), suppressed.parse::<usize>())
        {
            let guarded = parts
                .next()
                .and_then(|g| g.parse::<usize>().ok())
                .unwrap_or(0);
            return (methods, suppressed, guarded);
        }
    }
    let meta_path = object_path.with_extension("meta");
    let methods = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .unwrap_or(0);
    (methods, 0, 0)
}

/// A genuine empty native object (valid host magic, zero functions)
/// for jars with no eligible unsuppressed methods, so warm runs hit
/// the cache instead of recompiling an empty batch forever.
fn empty_object_bytes(
    module_name: &str,
    fast_opt_level: bool,
) -> Result<Vec<u8>, AotObjectError> {
    let (module, _) = build_object_module(module_name, fast_opt_level)?;
    let bytes = module.finish().emit().map_err(module_err)?;
    if !is_valid_object_magic(&bytes) {
        return Err(AotObjectError::InvalidObject(format!(
            "empty object for module `{module_name}` lacks host magic"
        )));
    }
    Ok(bytes)
}

struct CandidateSymbol {
    class_name: String,
    method_name: String,
    shape_hash: [u8; 8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidecarSymbol {
    class_name: String,
    method_name: String,
    symbol_name: String,
    shape_hash: [u8; 8],
}

fn compile_one_jar(
    path: &Path,
    cache_dir: &Path,
    combined_map: &[u8; 32],
    suppressed: &SuppressedMatcher,
    policy: &ColdCompilePolicy,
) -> Result<(JarAotReceipt, JarTimingBreakdown), AotObjectError> {
    compile_one_jar_inner(path, cache_dir, combined_map, suppressed, policy, false)
}

fn compile_one_jar_inner(
    path: &Path,
    cache_dir: &Path,
    combined_map: &[u8; 32],
    suppressed: &SuppressedMatcher,
    policy: &ColdCompilePolicy,
    force_cold: bool,
) -> Result<(JarAotReceipt, JarTimingBreakdown), AotObjectError> {
    let started = Instant::now();
    let jar_name = path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let module_name = pack_module_name(path);
    let jar_bytes = std::fs::read(path)?;
    let artifact_hash = content_hash(&jar_bytes);
    let object_path = AotDiskCache::cache_path(cache_dir, &artifact_hash, combined_map);

    // Warm path: validate magic from the header only, never re-lift.
    if !force_cold
        && let Ok(metadata) = std::fs::metadata(&object_path)
        && metadata.is_file()
        && let Some(header) = read_object_header(&object_path)
        && is_valid_object_magic(&header)
    {
        let (methods, classes_suppressed, methods_guarded_oversize) = read_pack_meta(&object_path);
        return Ok((
            JarAotReceipt {
                jar_name,
                jar_path: path.to_path_buf(),
                cache_hit: true,
                methods_compiled: methods,
                methods_guarded_oversize,
                classes_suppressed,
                object_bytes: usize::try_from(metadata.len()).unwrap_or(usize::MAX),
                object_path,
                elapsed_ms: millis_since(started),
            },
            JarTimingBreakdown::default(),
        ));
    }

    // Cold path: lift every coded method, skipping suppressed classes
    // and oversize methods before any Cranelift regalloc2 touches them.
    let lift_started = Instant::now();
    let mut names: Vec<String> = Vec::new();
    let mut lifted: Vec<IrFunc> = Vec::new();
    let mut candidates: Vec<CandidateSymbol> = Vec::new();
    let mut classes_suppressed = 0usize;
    let mut methods_guarded_oversize = 0usize;
    let classes = extract_jar_classes(&jar_bytes).unwrap_or_default();
    for (entry_name, class_bytes) in &classes {
        let entry_class = entry_name.strip_suffix(".class").unwrap_or(entry_name.as_str());
        if suppressed.matches(entry_class) {
            classes_suppressed += 1;
            continue;
        }
        let Ok(parsed) = parse_class(class_bytes) else {
            continue;
        };
        if suppressed.matches(&parsed.name) {
            classes_suppressed += 1;
            continue;
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for method in &parsed.methods {
            if method.code.is_none() || !seen.insert(method.name.as_str()) {
                continue;
            }
            if let Ok(func) = lift_class_method(&parsed, &method.name) {
                if is_oversize(&func, policy) {
                    methods_guarded_oversize += 1;
                    continue;
                }
                let shape_hash = func.shape.0;
                candidates.push(CandidateSymbol {
                    class_name: parsed.name.clone(),
                    method_name: method.name.clone(),
                    shape_hash,
                });
                names.push(format!("{}.{}", parsed.name, method.name));
                lifted.push(func);
            }
        }
    }
    let lift_ms = millis_since(lift_started);

    let funcs: Vec<(&str, &IrFunc, usize)> = names
        .iter()
        .zip(&lifted)
        .map(|(name, func)| (name.as_str(), func, 0usize))
        .collect();
    let compiler = AotObjectCompiler::new();
    let (bytes, emitted_syms, mut timing) =
        match compiler.compile_batch_with_emitted_policy(&module_name, &funcs, policy) {
            Ok(batch) => {
                methods_guarded_oversize += batch.guarded_oversize;
                (batch.bytes, batch.symbols, batch.timing)
            }
            Err(_compile_err) => {
                // No eligible unsuppressed method (or every candidate was
                // skipped/guarded): still cache a valid empty object so
                // the pack run stays deterministic.
                let emit_started = Instant::now();
                let empty_bytes = empty_object_bytes(&module_name, policy.fast_opt_level)?;
                let emit_ms = millis_since(emit_started);
                (
                    empty_bytes,
                    Vec::new(),
                    JarTimingBreakdown {
                        lift_ms: 0,
                        codegen_ms: 0,
                        emit_ms,
                        max_method_us: 0,
                        restarts: 0,
                    },
                )
            }
        };
    timing.lift_ms = lift_ms;
    let emitted = emitted_syms.len();
    if !is_valid_object_magic(&bytes) {
        return Err(AotObjectError::InvalidObject(format!(
            "compiled object for jar `{}` lacks host magic",
            path.display()
        )));
    }
    let mut sidecar_syms: Vec<SidecarSymbol> = Vec::with_capacity(emitted_syms.len());
    for (idx, symbol_name) in emitted_syms {
        if let Some(cand) = candidates.get(idx) {
            sidecar_syms.push(SidecarSymbol {
                class_name: cand.class_name.clone(),
                method_name: cand.method_name.clone(),
                symbol_name,
                shape_hash: cand.shape_hash,
            });
        }
    }
    std::fs::create_dir_all(cache_dir)?;
    write_atomically(&object_path, &bytes)?;
    let meta_path = object_path.with_extension("meta");
    write_atomically(&meta_path, format!("{emitted}\n").as_bytes())?;
    let packmeta_path = object_path.with_extension("packmeta");
    write_atomically(
        &packmeta_path,
        format!("{emitted} {classes_suppressed} {methods_guarded_oversize}\n").as_bytes(),
    )?;
    let syms_path = object_path.with_extension("syms");
    save_jar_sidecar(&syms_path, &sidecar_syms)?;
    Ok((
        JarAotReceipt {
            jar_name,
            jar_path: path.to_path_buf(),
            cache_hit: false,
            methods_compiled: emitted,
            methods_guarded_oversize,
            classes_suppressed,
            object_bytes: bytes.len(),
            object_path,
            elapsed_ms: millis_since(started),
        },
        timing,
    ))
}

/// Orders `sorted_paths` indices by jar file size descending (tie-broken
/// by the already filename-sorted index) so huge jars start on tick 0.
pub(super) fn largest_jar_first_order(sorted_paths: &[&PathBuf]) -> Vec<usize> {
    let mut sized: Vec<(usize, u64)> = sorted_paths
        .iter()
        .enumerate()
        .map(|(idx, path)| {
            let len = std::fs::metadata(path.as_path()).map_or(0, |m| m.len());
            (idx, len)
        })
        .collect();
    sized.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sized.into_iter().map(|(idx, _)| idx).collect()
}

/// Compiles a whole pack of jars to cached native `.o` files in
/// parallel (`std::thread::scope`, no external crates), using
/// [`ColdCompilePolicy::default`]. See [`compile_pack_jars_parallel_with_policy`].
pub fn compile_pack_jars_parallel(
    req: &PackAotRequest,
) -> Result<PackAotSummary, AotObjectError> {
    compile_pack_jars_parallel_with_policy(req, &ColdCompilePolicy::default())
}

/// Compiles a whole pack of jars to cached native `.o` files in
/// parallel (`std::thread::scope`, no external crates) under `policy`.
/// Workers steal jars in largest-jar-first order (tie-broken by filename)
/// while `PackAotSummary.per_jar` is always returned deterministically
/// sorted by jar filename.
pub fn compile_pack_jars_parallel_with_policy(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<PackAotSummary, AotObjectError> {
    let (summary, _timings) = compile_pack_jars_parallel_with_policy_timed(req, policy)?;
    Ok(summary)
}

fn compile_pack_jars_parallel_with_policy_timed(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<(PackAotSummary, Vec<JarTimingEntry>), AotObjectError> {
    let started = Instant::now();
    // Build the TargetIsa once per policy tier before worker threads fan out.
    drop(shared_target_isa(policy.fast_opt_level)?);
    let suppressed_matcher = SuppressedMatcher::new(&req.suppressed_classes);

    let mut sorted_paths: Vec<&PathBuf> = req.jar_paths.iter().collect();
    sorted_paths.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });
    let schedule_order = largest_jar_first_order(&sorted_paths);
    const MAX_WORKERS: usize = 32;
    let requested = if req.threads == 0 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    } else {
        req.threads
    };
    let threads = requested.clamp(1, MAX_WORKERS).min(sorted_paths.len().max(1));
    std::fs::create_dir_all(&req.cache_dir)?;
    let combined_map =
        combined_map_hash_with_policy(&req.map_hash, &req.suppressed_classes, policy);

    type JarJobResult = Result<(JarAotReceipt, JarTimingBreakdown), AotObjectError>;
    let mut slots: Vec<Option<JarJobResult>> = Vec::new();
    slots.resize_with(sorted_paths.len(), || None);

    if threads <= 1 {
        for orig_idx in schedule_order {
            let result = compile_one_jar(
                sorted_paths[orig_idx].as_path(),
                &req.cache_dir,
                &combined_map,
                &suppressed_matcher,
                policy,
            );
            slots[orig_idx] = Some(result);
        }
    } else {
        // Atomic work-stealing in largest-jar-first order: giant jars
        // start on tick 0 across cores instead of straggling at the tail.
        let next = AtomicUsize::new(0);
        let worker_results = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..threads {
                let items_ref = &sorted_paths;
                let schedule_ref = &schedule_order;
                let next_ref = &next;
                let cache_ref = &req.cache_dir;
                let combined_ref = &combined_map;
                let suppressed_ref = &suppressed_matcher;
                handles.push(scope.spawn(move || {
                    let mut mine: Vec<(usize, JarJobResult)> = Vec::new();
                    loop {
                        let pos = next_ref.fetch_add(1, Ordering::Relaxed);
                        let Some(&orig_idx) = schedule_ref.get(pos) else {
                            break;
                        };
                        let item = items_ref[orig_idx];
                        mine.push((
                            orig_idx,
                            compile_one_jar(
                                item.as_path(),
                                cache_ref,
                                combined_ref,
                                suppressed_ref,
                                policy,
                            ),
                        ));
                    }
                    mine
                }));
            }
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|_| AotObjectError::Cranelift("pack AOT worker panicked".into()))
                })
                .collect::<Vec<_>>()
        });
        for worker in worker_results {
            for (idx, result) in worker? {
                match slots.get_mut(idx) {
                    Some(slot) => *slot = Some(result),
                    None => {
                        return Err(AotObjectError::Cranelift(
                            "pack AOT worker index out of range".into(),
                        ));
                    }
                }
            }
        }
    }

    let mut receipts: Vec<JarAotReceipt> = Vec::with_capacity(sorted_paths.len());
    let mut timings: Vec<JarTimingEntry> = Vec::with_capacity(sorted_paths.len());
    for slot in slots {
        match slot {
            Some(result) => {
                let (receipt, timing) = result?;
                timings.push(JarTimingEntry {
                    jar_name: receipt.jar_name.clone(),
                    timing,
                });
                receipts.push(receipt);
            }
            None => {
                return Err(AotObjectError::Cranelift(
                    "pack AOT worker result missing".into(),
                ));
            }
        }
    }

    let mut summary = PackAotSummary {
        jars_processed: receipts.len(),
        jars_compiled_cold: 0,
        jars_cache_hit: 0,
        methods_compiled: 0,
        methods_guarded_oversize: 0,
        classes_suppressed: 0,
        total_object_bytes: 0,
        elapsed_ms: 0,
        per_jar: receipts,
    };
    for receipt in &summary.per_jar {
        if receipt.cache_hit {
            summary.jars_cache_hit += 1;
        } else {
            summary.jars_compiled_cold += 1;
        }
        summary.methods_compiled += receipt.methods_compiled;
        summary.methods_guarded_oversize += receipt.methods_guarded_oversize;
        summary.classes_suppressed += receipt.classes_suppressed;
        summary.total_object_bytes += receipt.object_bytes;
    }
    summary.elapsed_ms = millis_since(started);
    Ok((summary, timings))
}

// ------------------------------------------------- O(1) AOT symbol manifest

const MANIFEST_MAGIC: [u8; 8] = *b"MCHAOT01";
const MANIFEST_VERSION: u32 = 1;
pub(super) const MANIFEST_HEADER_LEN: usize = 8 + 4 + 32 + 4 + 4;
const MANIFEST_MIN_ENTRY_BYTES: usize = 5 * 4 + 8;

const SIDECAR_MAGIC: [u8; 8] = *b"MCHSYM01";
const SIDECAR_VERSION: u32 = 1;
const SIDECAR_HEADER_LEN: usize = 8 + 4 + 4;
const SIDECAR_MIN_ENTRY_BYTES: usize = 3 * 4 + 8;

const INTEGRITY_TRAILER_LEN: usize = 32;

/// One compiled native symbol indexed in [`AotSymbolManifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AotSymbolEntry {
    /// Jar file name that defined this method.
    pub jar_name: String,
    /// JVM internal class name (e.g. `synthetic/GameplayA`).
    pub class_name: String,
    /// JVM method name (e.g. `val`).
    pub method_name: String,
    /// Emitted native ELF/COFF symbol name in `object_file`.
    pub symbol_name: String,
    /// Structural shape hash of the lifted IR function.
    pub shape_hash: [u8; 8],
    /// Path to the cached native `.o` file defining `symbol_name`.
    pub object_file: String,
}

/// O(1) `(class_name, method_name)` -> [`AotSymbolEntry`] manifest
/// persisted inside `cache_dir` so warm reboots resolve thousands of
/// native mod symbols without scanning `.o` symbol tables or re-lifting
/// jars.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AotSymbolManifest {
    entries: Vec<AotSymbolEntry>,
    index: HashMap<(String, String), usize>,
    jars_indexed: usize,
    pack_hash: [u8; 32],
}

impl AotSymbolManifest {
    /// Creates an empty manifest.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a manifest and its O(1) lookup index from `entries`.
    pub fn from_entries(entries: Vec<AotSymbolEntry>) -> Self {
        let mut distinct_jars: HashSet<&str> = HashSet::new();
        for entry in &entries {
            distinct_jars.insert(entry.jar_name.as_str());
        }
        let jars_indexed = distinct_jars.len();
        Self::from_entries_with_meta(entries, jars_indexed, [0u8; 32])
    }

    fn from_entries_with_meta(
        entries: Vec<AotSymbolEntry>,
        jars_indexed: usize,
        pack_hash: [u8; 32],
    ) -> Self {
        let mut index = HashMap::with_capacity(entries.len());
        for (idx, entry) in entries.iter().enumerate() {
            index
                .entry((entry.class_name.clone(), entry.method_name.clone()))
                .or_insert(idx);
        }
        Self {
            entries,
            index,
            jars_indexed,
            pack_hash,
        }
    }

    /// O(1) lookup by `(class_name, method_name)`. Accepts both JVM
    /// internal (`pkg/Class`) and dotted (`pkg.Class`) class names.
    pub fn lookup(&self, class_name: &str, method_name: &str) -> Option<&AotSymbolEntry> {
        let key = (class_name.to_owned(), method_name.to_owned());
        if let Some(&idx) = self.index.get(&key) {
            return self.entries.get(idx);
        }
        if class_name.contains('.') {
            let normalized = class_name.replace('.', "/");
            if let Some(&idx) = self.index.get(&(normalized, method_name.to_owned())) {
                return self.entries.get(idx);
            }
        }
        None
    }

    /// Number of native symbols in this manifest.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the manifest contains zero symbols.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All indexed symbol entries in deterministic pack order.
    pub fn entries(&self) -> &[AotSymbolEntry] {
        &self.entries
    }

    /// Number of jars covered by this manifest.
    pub fn jars_indexed(&self) -> usize {
        self.jars_indexed
    }

    /// Serializes the manifest deterministically with `MCHAOT01` magic,
    /// version, integrity trailer, and atomic temp-file rename.
    pub fn save_to_file(&self, path: &Path) -> Result<(), AotObjectError> {
        let bytes = self.encode_binary()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        write_atomically(path, &bytes)
    }

    /// Loads and validates a manifest from disk, failing closed on any
    /// magic, version, checksum, UTF-8, or bounds violation.
    pub fn load_from_file(path: &Path) -> Result<Self, AotObjectError> {
        let bytes = std::fs::read(path)?;
        Self::decode_binary(&bytes)
    }

    fn encode_binary(&self) -> Result<Vec<u8>, AotObjectError> {
        let entry_count = u32::try_from(self.entries.len()).map_err(|_| {
            AotObjectError::InvalidObject("manifest entry count exceeds u32".into())
        })?;
        let jars_indexed = u32::try_from(self.jars_indexed).map_err(|_| {
            AotObjectError::InvalidObject("manifest jars_indexed exceeds u32".into())
        })?;
        let mut buf = Vec::with_capacity(
            MANIFEST_HEADER_LEN + self.entries.len() * 96 + INTEGRITY_TRAILER_LEN,
        );
        buf.extend_from_slice(&MANIFEST_MAGIC);
        buf.extend_from_slice(&MANIFEST_VERSION.to_le_bytes());
        buf.extend_from_slice(&self.pack_hash);
        buf.extend_from_slice(&jars_indexed.to_le_bytes());
        buf.extend_from_slice(&entry_count.to_le_bytes());
        for entry in &self.entries {
            write_str(&mut buf, &entry.jar_name)?;
            write_str(&mut buf, &entry.class_name)?;
            write_str(&mut buf, &entry.method_name)?;
            write_str(&mut buf, &entry.symbol_name)?;
            buf.extend_from_slice(&entry.shape_hash);
            write_str(&mut buf, &entry.object_file)?;
        }
        append_integrity_trailer(&mut buf);
        Ok(buf)
    }

    fn decode_binary(bytes: &[u8]) -> Result<Self, AotObjectError> {
        let payload = verify_and_strip_trailer(
            bytes,
            &MANIFEST_MAGIC,
            MANIFEST_VERSION,
            MANIFEST_HEADER_LEN,
            "manifest",
        )?;
        let mut cursor = 12usize;
        let pack_hash: [u8; 32] = read_fixed(payload, &mut cursor, "manifest pack_hash")?;
        let jars_indexed = read_u32(payload, &mut cursor, "manifest jars_indexed")? as usize;
        let entry_count = read_u32(payload, &mut cursor, "manifest entry_count")? as usize;

        let remaining = payload.len().saturating_sub(cursor);
        let min_needed = entry_count.checked_mul(MANIFEST_MIN_ENTRY_BYTES);
        if min_needed.is_none_or(|n| n > remaining) {
            return Err(AotObjectError::InvalidObject(format!(
                "manifest entry_count {entry_count} exceeds remaining {remaining} bytes"
            )));
        }

        let mut entries = Vec::with_capacity(entry_count);
        for _ in 0..entry_count {
            let jar_name = read_str(payload, &mut cursor, "manifest jar_name")?;
            let class_name = read_str(payload, &mut cursor, "manifest class_name")?;
            let method_name = read_str(payload, &mut cursor, "manifest method_name")?;
            let symbol_name = read_str(payload, &mut cursor, "manifest symbol_name")?;
            let shape_hash: [u8; 8] = read_fixed(payload, &mut cursor, "manifest shape_hash")?;
            let object_file = read_str(payload, &mut cursor, "manifest object_file")?;
            entries.push(AotSymbolEntry {
                jar_name,
                class_name,
                method_name,
                symbol_name,
                shape_hash,
                object_file,
            });
        }
        if cursor != payload.len() {
            return Err(AotObjectError::InvalidObject(format!(
                "manifest has {} trailing bytes",
                payload.len() - cursor
            )));
        }
        Ok(Self::from_entries_with_meta(entries, jars_indexed, pack_hash))
    }
}

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), AotObjectError> {
    let len = u32::try_from(s.len())
        .map_err(|_| AotObjectError::InvalidObject("string length exceeds u32".into()))?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn read_u32(bytes: &[u8], cursor: &mut usize, what: &str) -> Result<u32, AotObjectError> {
    let raw: [u8; 4] = read_fixed(bytes, cursor, what)?;
    Ok(u32::from_le_bytes(raw))
}

fn read_fixed<const N: usize>(
    bytes: &[u8],
    cursor: &mut usize,
    what: &str,
) -> Result<[u8; N], AotObjectError> {
    let end = cursor
        .checked_add(N)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("offset overflow reading {what}")))?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("truncated reading {what}")))?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    *cursor = end;
    Ok(out)
}

fn read_str(bytes: &[u8], cursor: &mut usize, what: &str) -> Result<String, AotObjectError> {
    let len = read_u32(bytes, cursor, what)? as usize;
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("length overflow reading {what}")))?;
    let slice = bytes
        .get(*cursor..end)
        .ok_or_else(|| AotObjectError::InvalidObject(format!("truncated reading {what}")))?;
    let text = std::str::from_utf8(slice)
        .map_err(|_| AotObjectError::InvalidObject(format!("invalid utf-8 in {what}")))?;
    *cursor = end;
    Ok(text.to_owned())
}

fn append_integrity_trailer(buf: &mut Vec<u8>) {
    let digest = content_hash(buf);
    buf.extend_from_slice(&digest);
}

fn verify_and_strip_trailer<'a>(
    bytes: &'a [u8],
    magic: &[u8; 8],
    version: u32,
    min_header_len: usize,
    what: &str,
) -> Result<&'a [u8], AotObjectError> {
    if bytes.len() < min_header_len + INTEGRITY_TRAILER_LEN {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} truncated ({} bytes)",
            bytes.len()
        )));
    }
    let payload_end = bytes.len() - INTEGRITY_TRAILER_LEN;
    let (payload, trailer) = bytes.split_at(payload_end);
    if payload[..8] != *magic {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} bad magic"
        )));
    }
    let got_version = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    if got_version != version {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} unsupported version {got_version}"
        )));
    }
    let expected = content_hash(payload);
    if trailer != expected {
        return Err(AotObjectError::InvalidObject(format!(
            "{what} integrity checksum mismatch"
        )));
    }
    Ok(payload)
}

fn save_jar_sidecar(path: &Path, symbols: &[SidecarSymbol]) -> Result<(), AotObjectError> {
    let count = u32::try_from(symbols.len())
        .map_err(|_| AotObjectError::InvalidObject("jar sidecar count exceeds u32".into()))?;
    let mut buf =
        Vec::with_capacity(SIDECAR_HEADER_LEN + symbols.len() * 64 + INTEGRITY_TRAILER_LEN);
    buf.extend_from_slice(&SIDECAR_MAGIC);
    buf.extend_from_slice(&SIDECAR_VERSION.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    for sym in symbols {
        write_str(&mut buf, &sym.class_name)?;
        write_str(&mut buf, &sym.method_name)?;
        write_str(&mut buf, &sym.symbol_name)?;
        buf.extend_from_slice(&sym.shape_hash);
    }
    append_integrity_trailer(&mut buf);
    write_atomically(path, &buf)
}

fn load_jar_sidecar(path: &Path) -> Result<Vec<SidecarSymbol>, AotObjectError> {
    let bytes = std::fs::read(path)?;
    let payload = verify_and_strip_trailer(
        &bytes,
        &SIDECAR_MAGIC,
        SIDECAR_VERSION,
        SIDECAR_HEADER_LEN,
        "jar symbol sidecar",
    )?;
    let mut cursor = 12usize;
    let count = read_u32(payload, &mut cursor, "sidecar count")? as usize;
    let remaining = payload.len().saturating_sub(cursor);
    let min_needed = count.checked_mul(SIDECAR_MIN_ENTRY_BYTES);
    if min_needed.is_none_or(|n| n > remaining) {
        return Err(AotObjectError::InvalidObject(format!(
            "sidecar count {count} exceeds remaining {remaining} bytes"
        )));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let class_name = read_str(payload, &mut cursor, "sidecar class_name")?;
        let method_name = read_str(payload, &mut cursor, "sidecar method_name")?;
        let symbol_name = read_str(payload, &mut cursor, "sidecar symbol_name")?;
        let shape_hash: [u8; 8] = read_fixed(payload, &mut cursor, "sidecar shape_hash")?;
        out.push(SidecarSymbol {
            class_name,
            method_name,
            symbol_name,
            shape_hash,
        });
    }
    if cursor != payload.len() {
        return Err(AotObjectError::InvalidObject(format!(
            "sidecar has {} trailing bytes",
            payload.len() - cursor
        )));
    }
    Ok(out)
}

fn compute_pack_hash(combined_map: &[u8; 32], per_jar: &[JarAotReceipt]) -> [u8; 32] {
    let mut buf = Vec::with_capacity(32 + per_jar.len() * 64);
    buf.extend_from_slice(combined_map);
    let count = u64::try_from(per_jar.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&count.to_le_bytes());
    for receipt in per_jar {
        let name_bytes = receipt.jar_name.as_bytes();
        let path_str = receipt.object_path.to_string_lossy();
        let path_bytes = path_str.as_bytes();
        buf.extend_from_slice(
            &u64::try_from(name_bytes.len())
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(
            &u64::try_from(path_bytes.len())
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        buf.extend_from_slice(path_bytes);
    }
    sha256(&buf)
}

/// Runs [`compile_pack_jars_parallel`] with [`ColdCompilePolicy::default`]
/// and builds or loads the O(1) [`AotSymbolManifest`] (`manifest.mchaot`).
pub fn compile_pack_with_manifest(
    req: &PackAotRequest,
) -> Result<(PackAotSummary, AotSymbolManifest), AotObjectError> {
    compile_pack_with_manifest_policy(req, &ColdCompilePolicy::default())
}

/// Runs [`compile_pack_jars_parallel_with_policy`] and builds or loads the
/// O(1) [`AotSymbolManifest`] (`manifest.mchaot`) inside `req.cache_dir`.
///
/// Policy fields (`max_insts_per_method`, `max_blocks_per_method`,
/// `fast_opt_level`) are folded into the cache key so switching policy
/// invalidates cleanly. Warm boots load `manifest.mchaot` directly when
/// valid and matching the pack hash; corrupt or invalidated manifests
/// fail closed and rebuild cleanly from the per-jar `.syms` sidecars
/// without re-lifting warm `.o` jars.
pub fn compile_pack_with_manifest_policy(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<(PackAotSummary, AotSymbolManifest), AotObjectError> {
    let (summary, manifest, _timings) = compile_pack_with_manifest_policy_timed(req, policy)?;
    Ok((summary, manifest))
}

/// Like [`compile_pack_with_manifest_policy`], also returning per-jar
/// [`JarTimingEntry`] telemetry (`lift_ms`, `codegen_ms`, `emit_ms`, `max_method_us`).
pub fn compile_pack_with_manifest_policy_timed(
    req: &PackAotRequest,
    policy: &ColdCompilePolicy,
) -> Result<(PackAotSummary, AotSymbolManifest, Vec<JarTimingEntry>), AotObjectError> {
    let started = Instant::now();
    let (mut summary, timings) = compile_pack_jars_parallel_with_policy_timed(req, policy)?;
    let combined_map =
        combined_map_hash_with_policy(&req.map_hash, &req.suppressed_classes, policy);
    let pack_hash = compute_pack_hash(&combined_map, &summary.per_jar);
    let manifest_path = req.cache_dir.join("manifest.mchaot");

    if summary.jars_compiled_cold == 0
        && let Ok(loaded) = AotSymbolManifest::load_from_file(&manifest_path)
        && loaded.pack_hash == pack_hash
        && loaded.jars_indexed == summary.jars_processed
    {
        summary.elapsed_ms = millis_since(started);
        return Ok((summary, loaded, timings));
    }

    let suppressed_matcher = SuppressedMatcher::new(&req.suppressed_classes);
    let mut entries = Vec::with_capacity(summary.methods_compiled);
    for receipt in &summary.per_jar {
        let syms_path = receipt.object_path.with_extension("syms");
        let sidecar = match load_jar_sidecar(&syms_path) {
            Ok(syms) if syms.len() == receipt.methods_compiled => syms,
            _ => {
                // Pre-sidecar or corrupt `.syms`: rebuild this single jar
                // cleanly so the manifest stays complete and fail-closed.
                let (rebuilt, _) = compile_one_jar_inner(
                    &receipt.jar_path,
                    &req.cache_dir,
                    &combined_map,
                    &suppressed_matcher,
                    policy,
                    true,
                )?;
                let rebuilt_syms_path = rebuilt.object_path.with_extension("syms");
                load_jar_sidecar(&rebuilt_syms_path)?
            }
        };
        let object_file = receipt.object_path.to_string_lossy().into_owned();
        for sym in sidecar {
            entries.push(AotSymbolEntry {
                jar_name: receipt.jar_name.clone(),
                class_name: sym.class_name,
                method_name: sym.method_name,
                symbol_name: sym.symbol_name,
                shape_hash: sym.shape_hash,
                object_file: object_file.clone(),
            });
        }
    }

    let manifest =
        AotSymbolManifest::from_entries_with_meta(entries, summary.jars_processed, pack_hash);
    manifest.save_to_file(&manifest_path)?;
    summary.elapsed_ms = millis_since(started);
    Ok((summary, manifest, timings))
}

