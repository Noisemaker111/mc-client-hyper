//! Content-addressed binary cache of lifted method shapes for a whole
//! mod pack: per-JAR SHA-256 keys, per-method structural feature
//! bitflags, and a compact interned-string binary codec. Purely
//! structural — no mod or game names are ever inspected.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::classfile::{extract_jar_classes, lift_class_method, parse_class};
use crate::{IrFunc, IrOp, ShapeHash};

/// The method contains a loop (a jump/branch to its own block or an
/// earlier one).
pub const FLAG_HAS_BACK_EDGE: u32 = 1 << 0;
/// The method uses a list operation (`ListNew`/`ListPush`/
/// `ListContains`/`ListIndexOf`/`ListLen`).
pub const FLAG_HAS_LIST_OPS: u32 = 1 << 1;
/// Loop plus `ListContains`/`ListIndexOf` plus `ListPush` (f1 shape).
pub const FLAG_F1_CANDIDATE: u32 = 1 << 2;
/// Loop plus `ListPush` plus host calls (f2 graph-walk shape).
pub const FLAG_F2_GRAPH_WALK: u32 = 1 << 3;
/// Loop body contains at least two host calls (f3 shape).
pub const FLAG_F3_LOOP_NOTIFY: u32 = 1 << 4;
/// Loop body compares (`Lt`/`Le`/`Eq`) and calls a host (f4 shape).
pub const FLAG_F4_SLOT_SCAN: u32 = 1 << 5;
/// Early-return branch plus host calls (f5 idle-poll shape).
pub const FLAG_F5_POLL_LOOP: u32 = 1 << 6;
/// The method makes at least one host call.
pub const FLAG_USES_HOST_CALLS: u32 = 1 << 7;
/// The method makes no host calls (pure arithmetic/control flow).
pub const FLAG_PURE_LOCAL: u32 = 1 << 8;
/// Nested back-edge / at least two back-edges plus host calls
/// (f6 section-scan shape).
pub const FLAG_F6_SECTION_SCAN: u32 = 1 << 9;
/// Loop plus `ListNew`/`ListPush` plus at least two host calls
/// (f7 grid-reindex shape).
pub const FLAG_F7_GRID_REINDEX: u32 = 1 << 10;
/// Loop with arithmetic (`Add`/`Sub`) plus a host call per iteration
/// (f8 belt-loop shape).
pub const FLAG_F8_BELT_LOOP: u32 = 1 << 11;
/// Loop with at least two range comparisons (`Lt`/`Le`/`Gt`/`Ge`)
/// (f9 AABB-scan shape).
pub const FLAG_F9_AABB_SCAN: u32 = 1 << 12;
/// Loop with at least three conditional branches plus host calls
/// (f10 path-loop shape).
pub const FLAG_F10_PATH_LOOP: u32 = 1 << 13;
/// Loop with an `Eq`/`Ne` match check plus an early return inside the
/// loop (f11 recipe-scan shape).
pub const FLAG_F11_RECIPE_SCAN: u32 = 1 << 14;
/// Loop containing `ListNew` or at least three host calls inside the
/// back-edge span (f12 loop-alloc shape).
pub const FLAG_F12_LOOP_ALLOC: u32 = 1 << 15;

/// Mask of every optimization-family bit (f1..f12).
pub const FLAG_ANY_OPT_CANDIDATE: u32 = FLAG_F1_CANDIDATE
    | FLAG_F2_GRAPH_WALK
    | FLAG_F3_LOOP_NOTIFY
    | FLAG_F4_SLOT_SCAN
    | FLAG_F5_POLL_LOOP
    | FLAG_F6_SECTION_SCAN
    | FLAG_F7_GRID_REINDEX
    | FLAG_F8_BELT_LOOP
    | FLAG_F9_AABB_SCAN
    | FLAG_F10_PATH_LOOP
    | FLAG_F11_RECIPE_SCAN
    | FLAG_F12_LOOP_ALLOC;

const MAGIC: &[u8; 4] = b"MCIR";
const FORMAT_VERSION: u32 = 2;
/// Fixed width of one method record in the binary cache:
/// jar u16, class u32, method u32, shape 8, flags u32, blocks u16,
/// insts u16, params u8.
const METHOD_RECORD_LEN: usize = 27;
/// Fixed width of one jar record in the binary cache.
const JAR_RECORD_LEN: usize = 48;

/// Why a cache operation failed. Corrupt input always lands here —
/// the loader never panics.
#[derive(Debug)]
pub enum CacheError {
    /// Filesystem failure, with context.
    Io(String),
    /// The cache file is truncated, malformed, or inconsistent.
    Corrupt(String),
    /// The cache file has an unsupported format version.
    UnsupportedVersion(u32),
    /// An in-memory invariant was violated while building/saving.
    Invalid(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "cache io error: {msg}"),
            Self::Corrupt(msg) => write!(f, "corrupt cache: {msg}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported cache format version {v}"),
            Self::Invalid(msg) => write!(f, "invalid cache: {msg}"),
        }
    }
}

impl std::error::Error for CacheError {}

/// One lifted method, de-interned. `jar_idx` indexes
/// [`PackCache::jars`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedMethod {
    /// Index of the owning jar in [`PackCache::jars`].
    pub jar_idx: u32,
    /// Internal class name (`a/b/C`).
    pub class_name: String,
    /// Method name.
    pub method_name: String,
    /// Structural shape hash of the lifted method.
    pub shape_hash: ShapeHash,
    /// Basic blocks (saturating at `u16::MAX`).
    pub block_count: u16,
    /// Instructions (saturating at `u16::MAX`).
    pub inst_count: u16,
    /// Declared parameters including `this` (saturating at `u8::MAX`).
    pub param_count: u8,
    /// Structural feature bitflags (the `FLAG_*` constants).
    pub flags: u32,
}

/// One jar in the pack, keyed by content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedJar {
    /// Base file name of the jar.
    pub file_name: String,
    /// SHA-256 of the jar bytes.
    pub sha256: [u8; 32],
    /// `.class` entries extracted from the jar.
    pub class_count: u32,
    /// Methods successfully lifted.
    pub lifted_count: u32,
    /// Declared methods (or failed classes/jars) that produced no
    /// cached method: no `Code`, failed parse, or failed lift.
    pub skipped_count: u32,
}

/// Outcome of a [`PackCache::build_or_update`] run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildStats {
    /// Total jars in the pack.
    pub jars: usize,
    /// Jars served from the existing cache with zero unzipping.
    pub reused_jars: usize,
    /// Jars (re)lifted from scratch.
    pub built_jars: usize,
    /// Total cached methods across all jars.
    pub methods: usize,
    /// Wall-clock build time in whole milliseconds.
    pub elapsed_ms: u64,
}

/// A filter for [`PackCache::query`]. Every present criterion must
/// match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryFilter {
    /// All of these flag bits must be set (`0` matches everything).
    pub required_flags: u32,
    /// Exact shape-hash match, when set.
    pub shape_hash: Option<ShapeHash>,
    /// Substring match on class or method name, when set.
    pub substring: Option<String>,
    /// Maximum number of sample hits to return.
    pub limit: usize,
}

impl QueryFilter {
    /// A flag-mask filter returning up to `limit` samples.
    pub const fn flags(required_flags: u32, limit: usize) -> Self {
        Self {
            required_flags,
            shape_hash: None,
            substring: None,
            limit,
        }
    }

    /// A match-all filter; `limit == 0` counts without sampling.
    pub const fn all(limit: usize) -> Self {
        Self {
            required_flags: 0,
            shape_hash: None,
            substring: None,
            limit,
        }
    }
}

/// Outcome of a [`PackCache::query`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryResult {
    /// Total matching methods (not just the samples).
    pub total_matches: usize,
    /// Up to `QueryFilter::limit` sample hits, in cache order.
    pub samples: Vec<CachedMethod>,
    /// Methods scanned (the whole cache).
    pub methods_scanned: usize,
    /// Exact query wall time in microseconds.
    pub elapsed_us: u64,
}

/// Per-jar method counts in a [`PackCensus`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarCensus {
    /// Base file name of the jar (as stored in the cache).
    pub file_name: String,
    /// Total cached methods owned by this jar.
    pub total_methods: usize,
    /// Methods owned by this jar matching at least one of f1..f12.
    pub candidate_methods: usize,
}

/// Whole-pack census over all twelve structural families, computed
/// purely from per-method flag bits.
#[derive(Debug, Clone, PartialEq)]
pub struct PackCensus {
    /// Total jars in the cache.
    pub total_jars: usize,
    /// Total cached methods.
    pub total_methods: usize,
    /// Methods with no host calls.
    pub pure_local_methods: usize,
    /// Pure-local methods as a percentage of `total_methods`.
    pub pure_local_pct: f64,
    /// Methods containing a back edge.
    pub looped_methods: usize,
    /// Looped methods as a percentage of `total_methods`.
    pub looped_pct: f64,
    /// Methods matching the f1 family.
    pub f1: usize,
    /// Methods matching the f2 family.
    pub f2: usize,
    /// Methods matching the f3 family.
    pub f3: usize,
    /// Methods matching the f4 family.
    pub f4: usize,
    /// Methods matching the f5 family.
    pub f5: usize,
    /// Methods matching the f6 family.
    pub f6: usize,
    /// Methods matching the f7 family.
    pub f7: usize,
    /// Methods matching the f8 family.
    pub f8: usize,
    /// Methods matching the f9 family.
    pub f9: usize,
    /// Methods matching the f10 family.
    pub f10: usize,
    /// Methods matching the f11 family.
    pub f11: usize,
    /// Methods matching the f12 family.
    pub f12: usize,
    /// Unique methods matching at least one of f1..f12.
    pub any_opt_candidate: usize,
    /// Top jars by candidate-method count (descending; file name
    /// ascending on ties), truncated to the requested `top_n`. Jars
    /// with zero candidates are omitted.
    pub top_jars: Vec<JarCensus>,
    /// Exact census wall time in microseconds.
    pub elapsed_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawMethod {
    jar_idx: u32,
    class_idx: u32,
    method_idx: u32,
    shape_hash: ShapeHash,
    block_count: u16,
    inst_count: u16,
    param_count: u8,
    flags: u32,
}

/// A whole-pack cache: jar metadata plus one fixed-width record per
/// lifted method, with class/method names in an interned string
/// table so the on-disk form stays compact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackCache {
    /// Jar metadata in sorted file-name order.
    pub jars: Vec<CachedJar>,
    strings: Vec<String>,
    records: Vec<RawMethod>,
}

fn sat_u16(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

fn sat_u8(value: usize) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}

fn to_u32(value: usize) -> Result<u32, CacheError> {
    u32::try_from(value).map_err(|_| CacheError::Invalid(format!("count {value} overflows u32")))
}

/// Extracts the structural feature bitflags of one lifted function.
pub fn compute_flags(func: &IrFunc) -> u32 {
    let block_pos: HashMap<u32, usize> = func
        .blocks
        .iter()
        .enumerate()
        .map(|(i, b)| (b.id, i))
        .collect();
    let mut back_edges: Vec<(usize, usize)> = Vec::new();
    for (src_idx, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            match inst.op {
                IrOp::Jump(target) => {
                    if let Some(&dst) = block_pos.get(&target)
                        && dst <= src_idx
                    {
                        back_edges.push((src_idx, dst));
                    }
                }
                IrOp::BranchIf {
                    then_block,
                    else_block,
                    ..
                } => {
                    for target in [then_block, else_block] {
                        if let Some(&dst) = block_pos.get(&target)
                            && dst <= src_idx
                        {
                            back_edges.push((src_idx, dst));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut in_loop = vec![false; func.blocks.len()];
    for &(src, dst) in &back_edges {
        for slot in &mut in_loop[dst..=src] {
            *slot = true;
        }
    }
    let ends_in_return = |block_id: u32| -> bool {
        match block_pos.get(&block_id).and_then(|&i| func.blocks.get(i)) {
            Some(block) => matches!(
                block.insts.last().map(|inst| inst.op),
                Some(IrOp::Ret(_)) | Some(IrOp::RetVoid)
            ),
            None => false,
        }
    };

    let mut flags: u32 = 0;
    if !back_edges.is_empty() {
        flags |= FLAG_HAS_BACK_EDGE;
    }
    let mut has_list_ops = false;
    let mut has_list_search = false;
    let mut has_list_push = false;
    let mut has_list_new = false;
    let mut list_new_in_loop = false;
    let mut has_call_host = false;
    let mut call_hosts_total = 0u32;
    let mut call_hosts_in_loop = 0u32;
    let mut compare_in_loop = false;
    let mut arith_in_loop = false;
    let mut range_cmps_in_loop = 0u32;
    let mut eq_ne_in_loop = false;
    let mut branches_in_loop = 0u32;
    let mut ret_in_loop = false;
    let mut branch_in_loop_to_ret = false;
    let mut early_return_branch = false;
    for (idx, block) in func.blocks.iter().enumerate() {
        let loop_block = in_loop.get(idx).copied().unwrap_or(false);
        for inst in &block.insts {
            match inst.op {
                IrOp::ListNew => {
                    has_list_ops = true;
                    has_list_new = true;
                    if loop_block {
                        list_new_in_loop = true;
                    }
                }
                IrOp::ListLen(_) => has_list_ops = true,
                IrOp::ListPush { .. } => {
                    has_list_ops = true;
                    has_list_push = true;
                }
                IrOp::ListContains { .. } | IrOp::ListIndexOf { .. } => {
                    has_list_ops = true;
                    has_list_search = true;
                }
                IrOp::CallHost { .. } | IrOp::InvokeMethod { .. } => {
                    has_call_host = true;
                    call_hosts_total += 1;
                    if loop_block {
                        call_hosts_in_loop += 1;
                    }
                }
                IrOp::Lt(..) | IrOp::Le(..) | IrOp::Gt(..) | IrOp::Ge(..) => {
                    if loop_block {
                        compare_in_loop = true;
                        range_cmps_in_loop += 1;
                    }
                }
                IrOp::Eq(..) => {
                    if loop_block {
                        compare_in_loop = true;
                        eq_ne_in_loop = true;
                    }
                }
                IrOp::Ne(..) => {
                    if loop_block {
                        eq_ne_in_loop = true;
                    }
                }
                IrOp::Add(..) | IrOp::Sub(..) => {
                    if loop_block {
                        arith_in_loop = true;
                    }
                }
                IrOp::Ret(_) | IrOp::RetVoid => {
                    if loop_block {
                        ret_in_loop = true;
                    }
                }
                IrOp::BranchIf {
                    then_block,
                    else_block,
                    ..
                } => {
                    let to_ret = ends_in_return(then_block) || ends_in_return(else_block);
                    if to_ret {
                        early_return_branch = true;
                    }
                    if loop_block {
                        branches_in_loop += 1;
                        if to_ret {
                            branch_in_loop_to_ret = true;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if has_list_ops {
        flags |= FLAG_HAS_LIST_OPS;
    }
    let has_back_edge = (flags & FLAG_HAS_BACK_EDGE) != 0;
    if has_back_edge && has_list_search && has_list_push {
        flags |= FLAG_F1_CANDIDATE;
    }
    if has_back_edge && has_list_push && has_call_host {
        flags |= FLAG_F2_GRAPH_WALK;
    }
    if call_hosts_in_loop >= 2 {
        flags |= FLAG_F3_LOOP_NOTIFY;
    }
    if has_back_edge && compare_in_loop && call_hosts_in_loop >= 1 {
        flags |= FLAG_F4_SLOT_SCAN;
    }
    if early_return_branch && has_call_host {
        flags |= FLAG_F5_POLL_LOOP;
    }
    if back_edges.len() >= 2 && has_call_host {
        flags |= FLAG_F6_SECTION_SCAN;
    }
    if has_back_edge && (has_list_new || has_list_push) && call_hosts_total >= 2 {
        flags |= FLAG_F7_GRID_REINDEX;
    }
    if has_back_edge && arith_in_loop && call_hosts_in_loop >= 1 {
        flags |= FLAG_F8_BELT_LOOP;
    }
    if has_back_edge && range_cmps_in_loop >= 2 {
        flags |= FLAG_F9_AABB_SCAN;
    }
    if has_back_edge && branches_in_loop >= 3 && call_hosts_in_loop >= 1 {
        flags |= FLAG_F10_PATH_LOOP;
    }
    if has_back_edge && eq_ne_in_loop && (ret_in_loop || branch_in_loop_to_ret) {
        flags |= FLAG_F11_RECIPE_SCAN;
    }
    if has_back_edge && (list_new_in_loop || call_hosts_in_loop >= 3) {
        flags |= FLAG_F12_LOOP_ALLOC;
    }
    if has_call_host {
        flags |= FLAG_USES_HOST_CALLS;
    } else {
        flags |= FLAG_PURE_LOCAL;
    }
    flags
}

struct BuiltJar {
    jar: CachedJar,
    strings: Vec<String>,
    records: Vec<RawMethod>,
}

struct HashJob {
    path: PathBuf,
    file_name: String,
}

struct BuildJob {
    path: PathBuf,
    file_name: String,
    sha256: [u8; 32],
}

/// Runs `work` over `items` with scoped worker threads claiming
/// items from a shared atomic cursor, preserving input order.
fn parallel_map<T, R, F>(items: &[T], work: F) -> Result<Vec<Result<R, CacheError>>, CacheError>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> Result<R, CacheError> + Sync + Send,
{
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .max(1)
        .min(items.len());
    // Atomic work-stealing: jar sizes vary wildly, so workers claim
    // the next item instead of taking a static slice.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let worker_results = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..threads {
            let work_ref = &work;
            let next_ref = &next;
            handles.push(scope.spawn(move || {
                let mut mine: Vec<(usize, Result<R, CacheError>)> = Vec::new();
                loop {
                    let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(idx) else {
                        break;
                    };
                    mine.push((idx, work_ref(item)));
                }
                mine
            }));
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .map_err(|_| CacheError::Invalid("cache worker panicked".into()))
            })
            .collect::<Vec<_>>()
    });
    let mut slots: Vec<Option<Result<R, CacheError>>> = Vec::new();
    slots.resize_with(items.len(), || None);
    for worker in worker_results {
        for (idx, result) in worker? {
            match slots.get_mut(idx) {
                Some(slot) => *slot = Some(result),
                None => return Err(CacheError::Invalid("worker index out of range".into())),
            }
        }
    }
    let mut out: Vec<Result<R, CacheError>> = Vec::with_capacity(items.len());
    for slot in slots {
        out.push(slot.ok_or_else(|| CacheError::Invalid("worker result missing".into()))?);
    }
    Ok(out)
}

fn intern_into(map: &mut HashMap<String, u32>, strings: &mut Vec<String>, text: &str) -> u32 {
    if let Some(&idx) = map.get(text) {
        return idx;
    }
    let idx = u32::try_from(strings.len()).unwrap_or(u32::MAX);
    map.insert(text.to_owned(), idx);
    strings.push(text.to_owned());
    idx
}

fn build_one_jar(path: &Path, file_name: &str, sha256: [u8; 32]) -> Result<BuiltJar, CacheError> {
    let mut jar = CachedJar {
        file_name: file_name.to_owned(),
        sha256,
        class_count: 0,
        lifted_count: 0,
        skipped_count: 0,
    };
    let bytes =
        std::fs::read(path).map_err(|e| CacheError::Io(format!("read {}: {e}", path.display())))?;
    let classes = match extract_jar_classes(&bytes) {
        Ok(classes) => classes,
        Err(_) => {
            jar.skipped_count = 1;
            return Ok(BuiltJar {
                jar,
                strings: Vec::new(),
                records: Vec::new(),
            });
        }
    };
    let mut strings: Vec<String> = Vec::new();
    let mut string_map: HashMap<String, u32> = HashMap::new();
    let mut records: Vec<RawMethod> = Vec::new();
    for (_entry_name, class_bytes) in &classes {
        jar.class_count += 1;
        let parsed = match parse_class(class_bytes) {
            Ok(parsed) => parsed,
            Err(_) => {
                jar.skipped_count += 1;
                continue;
            }
        };
        // One cache entry per (class, method name): `lift_class_method`
        // resolves by name to the first coded overload, matching the
        // established pack-scan semantics. Later overloads of the same
        // name produce no distinct entry and count as skipped.
        let mut seen_names: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for method in &parsed.methods {
            if method.code.is_none() {
                jar.skipped_count += 1;
                continue;
            }
            if !seen_names.insert(method.name.as_str()) {
                jar.skipped_count += 1;
                continue;
            }
            let func = lift_class_method(&parsed, &method.name);
            let func = match func {
                Ok(func) => func,
                Err(_) => {
                    jar.skipped_count += 1;
                    continue;
                }
            };
            let param_count = func
                .blocks
                .iter()
                .flat_map(|b| b.insts.iter())
                .filter(|inst| matches!(inst.op, IrOp::Param(_)))
                .count();
            let class_idx = intern_into(&mut string_map, &mut strings, &parsed.name);
            let method_idx = intern_into(&mut string_map, &mut strings, &method.name);
            records.push(RawMethod {
                jar_idx: 0,
                class_idx,
                method_idx,
                shape_hash: func.shape,
                block_count: sat_u16(func.blocks.len()),
                inst_count: sat_u16(func.inst_count()),
                param_count: sat_u8(param_count),
                flags: compute_flags(&func),
            });
            jar.lifted_count += 1;
        }
    }
    Ok(BuiltJar {
        jar,
        strings,
        records,
    })
}

fn list_jars(mods_dir: &Path) -> Result<Vec<PathBuf>, CacheError> {
    let reader = std::fs::read_dir(mods_dir)
        .map_err(|e| CacheError::Io(format!("read mods dir {}: {e}", mods_dir.display())))?;
    let mut jars: Vec<PathBuf> = Vec::new();
    for entry in reader {
        let entry = entry
            .map_err(|e| CacheError::Io(format!("read mods dir {}: {e}", mods_dir.display())))?;
        let path = entry.path();
        let is_jar = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"));
        if is_jar && path.is_file() {
            jars.push(path);
        }
    }
    jars.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });
    Ok(jars)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], CacheError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| CacheError::Corrupt("offset overflow".into()))?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| CacheError::Corrupt("truncated cache".into()))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, CacheError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, CacheError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, CacheError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn varint(&mut self) -> Result<u32, CacheError> {
        let mut value: u64 = 0;
        let mut shift = 0u32;
        for _ in 0..5 {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return u32::try_from(value)
                    .map_err(|_| CacheError::Corrupt("string varint overflow".into()));
            }
            shift += 7;
        }
        Err(CacheError::Corrupt("string varint too long".into()))
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }
}

fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            return;
        }
    }
}

fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let mut shared = 0usize;
    while shared < a.len() && shared < b.len() && a[shared] == b[shared] {
        shared += 1;
    }
    shared
}

fn checked_minimum(count: usize, unit: usize, what: &str) -> Result<usize, CacheError> {
    count
        .checked_mul(unit)
        .ok_or_else(|| CacheError::Corrupt(format!("{what} count overflow")))
}

impl PackCache {
    /// An empty cache with no jars or methods.
    pub const fn empty() -> Self {
        Self {
            jars: Vec::new(),
            strings: Vec::new(),
            records: Vec::new(),
        }
    }

    /// Number of cached methods.
    pub const fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the cache holds no methods.
    pub const fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Number of distinct interned strings (diagnostics).
    pub const fn string_count(&self) -> usize {
        self.strings.len()
    }

    /// The de-interned method at `index`, if any.
    pub fn method_at(&self, index: usize) -> Option<CachedMethod> {
        let raw = self.records.get(index)?;
        Some(CachedMethod {
            jar_idx: raw.jar_idx,
            class_name: self
                .strings
                .get(raw.class_idx as usize)
                .cloned()
                .unwrap_or_default(),
            method_name: self
                .strings
                .get(raw.method_idx as usize)
                .cloned()
                .unwrap_or_default(),
            shape_hash: raw.shape_hash,
            block_count: raw.block_count,
            inst_count: raw.inst_count,
            param_count: raw.param_count,
            flags: raw.flags,
        })
    }

    /// All cached methods, de-interned, in cache order.
    pub fn cached_methods(&self) -> Vec<CachedMethod> {
        (0..self.records.len())
            .filter_map(|i| self.method_at(i))
            .collect()
    }

    /// Builds the cache for every `.jar` in `mods_dir` (sorted by
    /// file name), reusing entries from `existing_cache` whose
    /// `(file_name, sha256)` still match — those jars are hashed but
    /// never unzipped or re-lifted. Hashing and lifting run in
    /// parallel across CPU cores.
    pub fn build_or_update(
        mods_dir: &Path,
        existing_cache: Option<&Path>,
    ) -> Result<(Self, BuildStats), CacheError> {
        let started = Instant::now();
        // A stale cache from an older format version triggers a full
        // rebuild rather than an error; other corruption still fails.
        let existing = match existing_cache {
            Some(path) if path.exists() => match Self::load_binary(path) {
                Ok(cache) => Some(cache),
                Err(CacheError::UnsupportedVersion(_)) => None,
                Err(e) => return Err(e),
            },
            _ => None,
        };
        let jar_paths = list_jars(mods_dir)?;
        let jobs: Vec<HashJob> = jar_paths
            .iter()
            .map(|path| HashJob {
                path: path.clone(),
                file_name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            })
            .collect();

        // Phase 1: hash every jar in parallel.
        let hashes = parallel_map(&jobs, |job| {
            let bytes = std::fs::read(&job.path)
                .map_err(|e| CacheError::Io(format!("read {}: {e}", job.path.display())))?;
            Ok(crate::sha256::sha256(&bytes))
        })?;
        let mut hashes_iter = hashes.into_iter();
        let mut digests: Vec<[u8; 32]> = Vec::with_capacity(jobs.len());
        for job in &jobs {
            match hashes_iter.next() {
                Some(Ok(digest)) => digests.push(digest),
                Some(Err(e)) => return Err(e),
                None => {
                    return Err(CacheError::Invalid(format!(
                        "missing hash for {}",
                        job.file_name
                    )));
                }
            }
        }

        // Phase 2: classify reused vs built.
        let mut old_by_key: HashMap<(String, [u8; 32]), usize> = HashMap::new();
        let mut old_by_jar: Vec<Vec<RawMethod>> = Vec::new();
        if let Some(old) = &existing {
            for (idx, jar) in old.jars.iter().enumerate() {
                old_by_key.insert((jar.file_name.clone(), jar.sha256), idx);
            }
            old_by_jar = vec![Vec::new(); old.jars.len()];
            for raw in &old.records {
                match old_by_jar.get_mut(raw.jar_idx as usize) {
                    Some(slot) => slot.push(*raw),
                    None => return Err(CacheError::Corrupt("method jar_idx out of range".into())),
                }
            }
        }
        let mut per_jar_kind: Vec<Option<usize>> = Vec::with_capacity(jobs.len());
        let mut build_jobs: Vec<BuildJob> = Vec::new();
        let mut build_positions: Vec<usize> = Vec::new();
        for (idx, job) in jobs.iter().enumerate() {
            let digest = digests[idx];
            let reused = old_by_key.get(&(job.file_name.clone(), digest)).copied();
            per_jar_kind.push(reused);
            if reused.is_none() {
                build_jobs.push(BuildJob {
                    path: job.path.clone(),
                    file_name: job.file_name.clone(),
                    sha256: digest,
                });
                build_positions.push(idx);
            }
        }

        // Phase 3: lift new/changed jars in parallel.
        let built_results = parallel_map(&build_jobs, |job| {
            build_one_jar(&job.path, &job.file_name, job.sha256)
        })?;
        let mut built_by_pos: HashMap<usize, BuiltJar> = HashMap::new();
        for (result, &pos) in built_results.into_iter().zip(build_positions.iter()) {
            built_by_pos.insert(pos, result?);
        }

        // Phase 4: deterministic merge in sorted jar order.
        let mut cache = Self::empty();
        let mut intern_map: HashMap<String, u32> = HashMap::new();
        let mut reused_jars = 0usize;
        let mut built_jars = 0usize;
        let mut old_remap: Vec<Option<u32>> = match &existing {
            Some(old) => vec![None; old.strings.len()],
            None => Vec::new(),
        };
        for (idx, job) in jobs.iter().enumerate() {
            let new_jar_idx = to_u32(idx)?;
            match per_jar_kind[idx] {
                Some(old_idx) => {
                    reused_jars += 1;
                    let old = existing.as_ref().ok_or_else(|| {
                        CacheError::Invalid("reused jar without existing cache".into())
                    })?;
                    cache.jars.push(old.jars[old_idx].clone());
                    let old_records = &old_by_jar[old_idx];
                    for raw in old_records {
                        let class_idx = remap_old(
                            &old.strings,
                            &mut old_remap,
                            &mut intern_map,
                            &mut cache.strings,
                            raw.class_idx,
                        )?;
                        let method_idx = remap_old(
                            &old.strings,
                            &mut old_remap,
                            &mut intern_map,
                            &mut cache.strings,
                            raw.method_idx,
                        )?;
                        cache.records.push(RawMethod {
                            jar_idx: new_jar_idx,
                            class_idx,
                            method_idx,
                            ..*raw
                        });
                    }
                }
                None => {
                    built_jars += 1;
                    let built = built_by_pos.remove(&idx).ok_or_else(|| {
                        CacheError::Invalid(format!("missing build for {}", job.file_name))
                    })?;
                    cache.jars.push(built.jar);
                    let mut remap: Vec<u32> = Vec::with_capacity(built.strings.len());
                    for text in &built.strings {
                        remap.push(intern_into(&mut intern_map, &mut cache.strings, text));
                    }
                    for raw in &built.records {
                        let class_idx =
                            remap.get(raw.class_idx as usize).copied().ok_or_else(|| {
                                CacheError::Invalid("class string index out of range".into())
                            })?;
                        let method_idx =
                            remap.get(raw.method_idx as usize).copied().ok_or_else(|| {
                                CacheError::Invalid("method string index out of range".into())
                            })?;
                        cache.records.push(RawMethod {
                            jar_idx: new_jar_idx,
                            class_idx,
                            method_idx,
                            ..*raw
                        });
                    }
                }
            }
        }

        let stats = BuildStats {
            jars: jobs.len(),
            reused_jars,
            built_jars,
            methods: cache.records.len(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        Ok((cache, stats))
    }

    /// Serializes the cache in the compact `MCIR` v2 binary format
    /// and writes it to `path` (creating parent directories).
    /// Returns the number of bytes written.
    pub fn save_binary(&self, path: &Path) -> Result<usize, CacheError> {
        // Sorted, de-duplicated front-coded string table: each entry
        // is `varint(shared_prefix_len) varint(suffix_len) suffix`.
        let mut sorted: Vec<&str> = Vec::with_capacity(self.strings.len() + self.jars.len());
        sorted.extend(self.strings.iter().map(String::as_str));
        sorted.extend(self.jars.iter().map(|jar| jar.file_name.as_str()));
        sorted.sort_unstable();
        sorted.dedup();
        let mut sorted_map: HashMap<&str, u32> = HashMap::with_capacity(sorted.len());
        for (idx, text) in sorted.iter().enumerate() {
            sorted_map.insert(text, to_u32(idx)?);
        }
        // Old in-memory index -> sorted-table index (one lookup per
        // distinct string, then plain array reads per record).
        let mut remap: Vec<u32> = Vec::with_capacity(self.strings.len());
        for text in &self.strings {
            remap.push(
                sorted_map.get(text.as_str()).copied().ok_or_else(|| {
                    CacheError::Invalid("string missing from sorted table".into())
                })?,
            );
        }
        let mut jar_name_idx: Vec<u32> = Vec::with_capacity(self.jars.len());
        for jar in &self.jars {
            jar_name_idx.push(
                sorted_map
                    .get(jar.file_name.as_str())
                    .copied()
                    .ok_or_else(|| {
                        CacheError::Invalid("jar name missing from sorted table".into())
                    })?,
            );
        }

        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&to_u32(self.jars.len())?.to_le_bytes());
        out.extend_from_slice(&to_u32(self.records.len())?.to_le_bytes());
        out.extend_from_slice(&to_u32(sorted.len())?.to_le_bytes());
        let mut prev: &[u8] = b"";
        for text in &sorted {
            let bytes = text.as_bytes();
            let shared = common_prefix_len(prev, bytes);
            write_varint(&mut out, to_u32(shared)?);
            write_varint(&mut out, to_u32(bytes.len() - shared)?);
            out.extend_from_slice(&bytes[shared..]);
            prev = bytes;
        }
        for (jar, &name_idx) in self.jars.iter().zip(jar_name_idx.iter()) {
            out.extend_from_slice(&name_idx.to_le_bytes());
            out.extend_from_slice(&jar.sha256);
            out.extend_from_slice(&jar.class_count.to_le_bytes());
            out.extend_from_slice(&jar.lifted_count.to_le_bytes());
            out.extend_from_slice(&jar.skipped_count.to_le_bytes());
        }
        for raw in &self.records {
            let jar_idx = u16::try_from(raw.jar_idx)
                .map_err(|_| CacheError::Invalid("jar index overflows u16 record".into()))?;
            let class_idx = remap
                .get(raw.class_idx as usize)
                .copied()
                .ok_or_else(|| CacheError::Invalid("class string index out of range".into()))?;
            let method_idx = remap
                .get(raw.method_idx as usize)
                .copied()
                .ok_or_else(|| CacheError::Invalid("method string index out of range".into()))?;
            out.extend_from_slice(&jar_idx.to_le_bytes());
            out.extend_from_slice(&class_idx.to_le_bytes());
            out.extend_from_slice(&method_idx.to_le_bytes());
            out.extend_from_slice(raw.shape_hash.as_bytes());
            out.extend_from_slice(&raw.flags.to_le_bytes());
            out.extend_from_slice(&raw.block_count.to_le_bytes());
            out.extend_from_slice(&raw.inst_count.to_le_bytes());
            out.push(raw.param_count);
        }

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| CacheError::Io(format!("create {}: {e}", parent.display())))?;
        }
        std::fs::write(path, &out)
            .map_err(|e| CacheError::Io(format!("write {}: {e}", path.display())))?;
        Ok(out.len())
    }

    /// Loads a cache written by [`Self::save_binary`]. Truncated or
    /// corrupt files return `Err` — never a panic.
    pub fn load_binary(path: &Path) -> Result<Self, CacheError> {
        let bytes = std::fs::read(path)
            .map_err(|e| CacheError::Io(format!("read {}: {e}", path.display())))?;
        Self::from_bytes(&bytes)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, CacheError> {
        let mut reader = Reader { bytes, pos: 0 };
        let magic = reader.take(4)?;
        if magic != MAGIC.as_slice() {
            return Err(CacheError::Corrupt("bad cache magic".into()));
        }
        let version = reader.u32()?;
        if version != FORMAT_VERSION {
            return Err(CacheError::UnsupportedVersion(version));
        }
        let jar_count = reader.u32()? as usize;
        let method_count = reader.u32()? as usize;
        let string_count = reader.u32()? as usize;
        let strings_min = checked_minimum(string_count, 2, "string")?;
        let jars_min = checked_minimum(jar_count, JAR_RECORD_LEN, "jar")?;
        let methods_min = checked_minimum(method_count, METHOD_RECORD_LEN, "method")?;
        let total_min = strings_min
            .checked_add(jars_min)
            .and_then(|v| v.checked_add(methods_min))
            .ok_or_else(|| CacheError::Corrupt("cache size overflow".into()))?;
        if total_min > reader.remaining() {
            return Err(CacheError::Corrupt("truncated cache".into()));
        }

        let mut strings: Vec<String> = Vec::with_capacity(string_count);
        let mut prev_bytes: Vec<u8> = Vec::new();
        for _ in 0..string_count {
            let shared = reader.varint()? as usize;
            if shared > prev_bytes.len() {
                return Err(CacheError::Corrupt(
                    "string shared prefix longer than previous".into(),
                ));
            }
            let suffix_len = reader.varint()? as usize;
            let suffix = reader.take(suffix_len)?;
            let mut buf: Vec<u8> = Vec::with_capacity(shared + suffix_len);
            buf.extend_from_slice(&prev_bytes[..shared]);
            buf.extend_from_slice(suffix);
            let text = String::from_utf8(buf)
                .map_err(|_| CacheError::Corrupt("invalid utf-8 string".into()))?;
            prev_bytes.clear();
            prev_bytes.extend_from_slice(text.as_bytes());
            strings.push(text);
        }

        let mut jars: Vec<CachedJar> = Vec::with_capacity(jar_count);
        for _ in 0..jar_count {
            let name_idx = reader.u32()? as usize;
            let file_name = strings
                .get(name_idx)
                .cloned()
                .ok_or_else(|| CacheError::Corrupt("jar name index out of range".into()))?;
            let sha_slice = reader.take(32)?;
            let mut sha256 = [0u8; 32];
            sha256.copy_from_slice(sha_slice);
            let class_count = reader.u32()?;
            let lifted_count = reader.u32()?;
            let skipped_count = reader.u32()?;
            jars.push(CachedJar {
                file_name,
                sha256,
                class_count,
                lifted_count,
                skipped_count,
            });
        }

        let mut records: Vec<RawMethod> = Vec::with_capacity(method_count);
        for _ in 0..method_count {
            let jar_idx = u32::from(reader.u16()?);
            if (jar_idx as usize) >= jar_count {
                return Err(CacheError::Corrupt("method jar_idx out of range".into()));
            }
            let class_idx = reader.u32()?;
            if (class_idx as usize) >= string_count {
                return Err(CacheError::Corrupt("method class_idx out of range".into()));
            }
            let method_idx = reader.u32()?;
            if (method_idx as usize) >= string_count {
                return Err(CacheError::Corrupt("method method_idx out of range".into()));
            }
            let shape_slice = reader.take(8)?;
            let mut shape = [0u8; 8];
            shape.copy_from_slice(shape_slice);
            let flags = reader.u32()?;
            let block_count = reader.u16()?;
            let inst_count = reader.u16()?;
            let param_count = reader.u8()?;
            records.push(RawMethod {
                jar_idx,
                class_idx,
                method_idx,
                shape_hash: ShapeHash::new(shape),
                block_count,
                inst_count,
                param_count,
                flags,
            });
        }
        if reader.pos != bytes.len() {
            return Err(CacheError::Corrupt(
                "trailing bytes after cache records".into(),
            ));
        }
        Ok(Self {
            jars,
            strings,
            records,
        })
    }

    /// Scans every cached method for `filter`, counting all matches
    /// and retaining up to `filter.limit` samples in cache order.
    pub fn query(&self, filter: QueryFilter) -> QueryResult {
        let started = Instant::now();
        let mut total_matches = 0usize;
        let mut samples: Vec<CachedMethod> = Vec::new();
        for (idx, raw) in self.records.iter().enumerate() {
            if filter.required_flags != 0
                && (raw.flags & filter.required_flags) != filter.required_flags
            {
                continue;
            }
            if let Some(shape) = filter.shape_hash
                && raw.shape_hash != shape
            {
                continue;
            }
            if let Some(needle) = &filter.substring {
                let class_name = self
                    .strings
                    .get(raw.class_idx as usize)
                    .map(String::as_str)
                    .unwrap_or("");
                let method_name = self
                    .strings
                    .get(raw.method_idx as usize)
                    .map(String::as_str)
                    .unwrap_or("");
                if !class_name.contains(needle.as_str()) && !method_name.contains(needle.as_str()) {
                    continue;
                }
            }
            total_matches += 1;
            if samples.len() < filter.limit
                && let Some(method) = self.method_at(idx)
            {
                samples.push(method);
            }
        }
        QueryResult {
            total_matches,
            samples,
            methods_scanned: self.records.len(),
            elapsed_us: u128_to_u64(started.elapsed().as_micros()),
        }
    }

    /// Counts every method by structural family flag and ranks jars
    /// by candidate-method total. One linear pass over the raw
    /// records — no string de-interning — so a ~1M-method pack
    /// censuses in a few milliseconds.
    pub fn census(&self, top_n: usize) -> PackCensus {
        let started = Instant::now();
        let mut per_jar: Vec<JarCensus> = self
            .jars
            .iter()
            .map(|jar| JarCensus {
                file_name: jar.file_name.clone(),
                total_methods: 0,
                candidate_methods: 0,
            })
            .collect();
        let mut pure_local_methods = 0usize;
        let mut looped_methods = 0usize;
        let (mut f1, mut f2, mut f3, mut f4, mut f5, mut f6) = (0, 0, 0, 0, 0, 0);
        let (mut f7, mut f8, mut f9, mut f10, mut f11, mut f12) = (0, 0, 0, 0, 0, 0);
        let mut any_opt_candidate = 0usize;
        for raw in &self.records {
            let flags = raw.flags;
            if flags & FLAG_PURE_LOCAL != 0 {
                pure_local_methods += 1;
            }
            if flags & FLAG_HAS_BACK_EDGE != 0 {
                looped_methods += 1;
            }
            if flags & FLAG_F1_CANDIDATE != 0 {
                f1 += 1;
            }
            if flags & FLAG_F2_GRAPH_WALK != 0 {
                f2 += 1;
            }
            if flags & FLAG_F3_LOOP_NOTIFY != 0 {
                f3 += 1;
            }
            if flags & FLAG_F4_SLOT_SCAN != 0 {
                f4 += 1;
            }
            if flags & FLAG_F5_POLL_LOOP != 0 {
                f5 += 1;
            }
            if flags & FLAG_F6_SECTION_SCAN != 0 {
                f6 += 1;
            }
            if flags & FLAG_F7_GRID_REINDEX != 0 {
                f7 += 1;
            }
            if flags & FLAG_F8_BELT_LOOP != 0 {
                f8 += 1;
            }
            if flags & FLAG_F9_AABB_SCAN != 0 {
                f9 += 1;
            }
            if flags & FLAG_F10_PATH_LOOP != 0 {
                f10 += 1;
            }
            if flags & FLAG_F11_RECIPE_SCAN != 0 {
                f11 += 1;
            }
            if flags & FLAG_F12_LOOP_ALLOC != 0 {
                f12 += 1;
            }
            let is_candidate = flags & FLAG_ANY_OPT_CANDIDATE != 0;
            if is_candidate {
                any_opt_candidate += 1;
            }
            if let Some(jar) = per_jar.get_mut(raw.jar_idx as usize) {
                jar.total_methods += 1;
                if is_candidate {
                    jar.candidate_methods += 1;
                }
            }
        }
        let total_methods = self.records.len();
        let pct = |n: usize| -> f64 {
            if total_methods == 0 {
                0.0
            } else {
                n as f64 * 100.0 / total_methods as f64
            }
        };
        let mut top_jars: Vec<JarCensus> = per_jar
            .into_iter()
            .filter(|jar| jar.candidate_methods > 0)
            .collect();
        top_jars.sort_by(|a, b| {
            b.candidate_methods
                .cmp(&a.candidate_methods)
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        top_jars.truncate(top_n);
        PackCensus {
            total_jars: self.jars.len(),
            total_methods,
            pure_local_methods,
            pure_local_pct: pct(pure_local_methods),
            looped_methods,
            looped_pct: pct(looped_methods),
            f1,
            f2,
            f3,
            f4,
            f5,
            f6,
            f7,
            f8,
            f9,
            f10,
            f11,
            f12,
            any_opt_candidate,
            top_jars,
            elapsed_us: u128_to_u64(started.elapsed().as_micros()),
        }
    }
}

fn u128_to_u64(value: u128) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

fn remap_old(
    old_strings: &[String],
    remap: &mut [Option<u32>],
    intern_map: &mut HashMap<String, u32>,
    strings: &mut Vec<String>,
    old_idx: u32,
) -> Result<u32, CacheError> {
    let slot = old_idx as usize;
    if let Some(Some(mapped)) = remap.get(slot) {
        return Ok(*mapped);
    }
    let text = old_strings
        .get(slot)
        .ok_or_else(|| CacheError::Corrupt("old string index out of range".into()))?;
    let mapped = intern_into(intern_map, strings, text);
    match remap.get_mut(slot) {
        Some(cell) => *cell = Some(mapped),
        None => return Err(CacheError::Corrupt("old string index out of range".into())),
    }
    Ok(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IrInst, IrType};

    fn loop_func() -> IrFunc {
        let mut func = IrFunc::new("spin", IrType::Void, ShapeHash::new([7; 8]));
        let entry = func.add_block();
        let list = func.alloc_value();
        let elem = func.alloc_value();
        let a = func.alloc_value();
        let b = func.alloc_value();
        let found = func.alloc_value();
        let host = func.alloc_value();
        let host2 = func.alloc_value();
        func.push_inst(entry, IrInst::new(Some(list), IrType::Ref, IrOp::ListNew));
        func.push_inst(
            entry,
            IrInst::new(Some(elem), IrType::I32, IrOp::ConstI32(1)),
        );
        func.push_inst(
            entry,
            IrInst::new(Some(found), IrType::Bool, IrOp::ListContains { list, elem }),
        );
        func.push_inst(entry, IrInst::new(Some(a), IrType::I32, IrOp::ConstI32(0)));
        func.push_inst(entry, IrInst::new(Some(b), IrType::I32, IrOp::ConstI32(3)));
        let body = func.add_block();
        let cond = func.alloc_value();
        func.push_inst(body, IrInst::new(Some(cond), IrType::Bool, IrOp::Lt(a, b)));
        func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Jump(body)));
        func.push_inst(
            body,
            IrInst::new(
                Some(host),
                IrType::I32,
                IrOp::CallHost {
                    hook_id: 1,
                    arg0: Some(elem),
                    arg1: None,
                },
            ),
        );
        func.push_inst(
            body,
            IrInst::new(
                Some(host2),
                IrType::I32,
                IrOp::CallHost {
                    hook_id: 2,
                    arg0: Some(host),
                    arg1: None,
                },
            ),
        );
        func.push_inst(
            body,
            IrInst::new(
                None,
                IrType::Void,
                IrOp::BranchIf {
                    cond,
                    then_block: body,
                    else_block: entry,
                },
            ),
        );
        func
    }

    #[test]
    fn flags_detect_loop_list_and_host_patterns() {
        let flags = compute_flags(&loop_func());
        assert_ne!(
            flags & FLAG_HAS_BACK_EDGE,
            0,
            "self-branch is a back edge: {flags:#x}"
        );
        assert_ne!(flags & FLAG_HAS_LIST_OPS, 0);
        assert_ne!(
            flags & FLAG_F3_LOOP_NOTIFY,
            0,
            "two host calls in loop body"
        );
        assert_ne!(
            flags & FLAG_F4_SLOT_SCAN,
            0,
            "comparison + host call in loop body"
        );
        assert_ne!(flags & FLAG_USES_HOST_CALLS, 0);
        assert_eq!(flags & FLAG_PURE_LOCAL, 0);
    }

    #[test]
    fn corrupt_and_truncated_bytes_fail_closed() {
        assert!(PackCache::from_bytes(b"NOPE").is_err());
        assert!(PackCache::from_bytes(b"MCIR").is_err());
        let cache = PackCache::empty();
        let mut path = std::env::temp_dir();
        path.push(format!(
            "mchyper-ir-pack-cache-empty-{}.bin",
            std::process::id()
        ));
        let written = cache.save_binary(&path).expect("save empty cache");
        assert!(written > 16);
        let bytes = std::fs::read(&path).expect("read empty cache");
        assert!(PackCache::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        let mut bad_version = bytes.clone();
        bad_version[4] = 99;
        assert!(matches!(
            PackCache::from_bytes(&bad_version),
            Err(CacheError::UnsupportedVersion(99))
        ));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(PackCache::from_bytes(&trailing).is_err());
        std::fs::remove_file(&path).expect("remove temp cache file");
    }

    fn raw(jar_idx: u32, flags: u32) -> RawMethod {
        RawMethod {
            jar_idx,
            class_idx: 0,
            method_idx: 1,
            shape_hash: ShapeHash::new([3; 8]),
            block_count: 2,
            inst_count: 9,
            param_count: 1,
            flags,
        }
    }

    #[test]
    fn census_counts_all_families_and_ranks_top_jars() {
        let jar = |file_name: &str| CachedJar {
            file_name: file_name.to_owned(),
            sha256: [0; 32],
            class_count: 1,
            lifted_count: 0,
            skipped_count: 0,
        };
        let cache = PackCache {
            jars: vec![jar("a.jar"), jar("b.jar"), jar("c.jar")],
            strings: vec!["A".to_owned(), "a".to_owned()],
            records: vec![
                raw(
                    0,
                    FLAG_HAS_BACK_EDGE | FLAG_F1_CANDIDATE | FLAG_F9_AABB_SCAN,
                ),
                raw(0, FLAG_HAS_BACK_EDGE | FLAG_F12_LOOP_ALLOC),
                raw(0, FLAG_PURE_LOCAL),
                raw(
                    1,
                    FLAG_HAS_BACK_EDGE | FLAG_F1_CANDIDATE | FLAG_F2_GRAPH_WALK,
                ),
                raw(
                    1,
                    FLAG_HAS_BACK_EDGE
                        | FLAG_F6_SECTION_SCAN
                        | FLAG_F10_PATH_LOOP
                        | FLAG_F11_RECIPE_SCAN,
                ),
                raw(1, FLAG_HAS_BACK_EDGE),
                raw(
                    2,
                    FLAG_HAS_BACK_EDGE
                        | FLAG_F3_LOOP_NOTIFY
                        | FLAG_F4_SLOT_SCAN
                        | FLAG_F5_POLL_LOOP
                        | FLAG_F7_GRID_REINDEX
                        | FLAG_F8_BELT_LOOP,
                ),
            ],
        };
        let census = cache.census(10);
        assert_eq!(census.total_jars, 3);
        assert_eq!(census.total_methods, 7);
        assert_eq!(census.pure_local_methods, 1);
        assert!((census.pure_local_pct - 100.0 / 7.0).abs() < 1e-9);
        assert_eq!(census.looped_methods, 6);
        assert!((census.looped_pct - 600.0 / 7.0).abs() < 1e-9);
        assert_eq!(census.f1, 2);
        assert_eq!(census.f2, 1);
        assert_eq!(census.f3, 1);
        assert_eq!(census.f4, 1);
        assert_eq!(census.f5, 1);
        assert_eq!(census.f6, 1);
        assert_eq!(census.f7, 1);
        assert_eq!(census.f8, 1);
        assert_eq!(census.f9, 1);
        assert_eq!(census.f10, 1);
        assert_eq!(census.f11, 1);
        assert_eq!(census.f12, 1);
        // Overlapping families count once per method.
        assert_eq!(census.any_opt_candidate, 5);
        // Tie at 2 candidates: file-name order breaks it; truncation works.
        assert_eq!(census.top_jars.len(), 3);
        assert_eq!(census.top_jars[0].file_name, "a.jar");
        assert_eq!(census.top_jars[0].candidate_methods, 2);
        assert_eq!(census.top_jars[0].total_methods, 3);
        assert_eq!(census.top_jars[1].file_name, "b.jar");
        assert_eq!(census.top_jars[1].candidate_methods, 2);
        assert_eq!(census.top_jars[2].file_name, "c.jar");
        assert_eq!(census.top_jars[2].candidate_methods, 1);
        assert_eq!(cache.census(2).top_jars.len(), 2);
        assert!(cache.census(0).top_jars.is_empty());
        assert!(PackCache::empty().census(10).pure_local_pct == 0.0);
    }

    #[test]
    fn stale_v1_cache_is_rejected_by_version() {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        assert!(matches!(
            PackCache::from_bytes(&bytes),
            Err(CacheError::UnsupportedVersion(1))
        ));
    }
}
