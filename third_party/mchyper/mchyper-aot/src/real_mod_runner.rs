//! Live zero-JVM probe for an unmodified mod `.jar`: extract every
//! `.class`, census its external call surface, measure shim coverage
//! against the default shim set, then execute real `<clinit>`s and
//! zero-argument static methods straight from the jar bytecode.
//! Fully structural — no mod or game-brand names appear here.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use mchyper_ir::call_census::compute_shim_coverage;
use mchyper_ir::classfile::extract_jar_classes;
use mchyper_jvmrt_core::classloader::ModClassLoader;
use mchyper_jvmrt_core::heap::JValue;
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use mchyper_jvmrt_core::mod_shims::register_default_mod_shims;
use mchyper_jvmrt_core::platform_loader::PlatformClassIndex;

/// Caps for one probe run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealModProbeConfig {
    /// Max `<clinit>` initializers to attempt.
    pub max_clinits: usize,
    /// Max zero-argument static methods to attempt.
    pub max_methods: usize,
    /// Max uncovered external methods kept in `top_missing`.
    pub top_missing_limit: usize,
}

impl Default for RealModProbeConfig {
    fn default() -> Self {
        Self {
            max_clinits: 64,
            max_methods: 128,
            top_missing_limit: 20,
        }
    }
}

/// One uncovered external method, by descending reference count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingShimSummary {
    /// External owner internal name.
    pub owner: String,
    /// Method name.
    pub name: String,
    /// Method descriptor.
    pub descriptor: String,
    /// Bucket name (e.g. `JavaStdlib`, `GameApi`, `LoaderApi`).
    pub bucket: String,
    /// Constant-pool references across the jar.
    pub ref_count: usize,
}

/// Receipt for one successfully executed zero-argument static method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutedMethodReceipt {
    /// Defining class internal name.
    pub class_name: String,
    /// Method name.
    pub method_name: String,
    /// Method descriptor.
    pub descriptor: String,
    /// Formatted return value (`void` for none).
    pub result: String,
}

/// Exact result of probing one jar.
#[derive(Debug, Clone, PartialEq)]
pub struct RealModJarReport {
    /// `.class` entries extracted from the jar.
    pub jar_classes_total: usize,
    /// Classes the loader accepted.
    pub classes_loaded: usize,
    /// Classes the loader skipped.
    pub classes_skipped: usize,
    /// Default shims registered on the probe loader.
    pub registered_shims: usize,
    /// Distinct external methods in the jar census.
    pub external_methods_total: usize,
    /// Exact registered shim, bootstrap or platform declaration. This is structural
    /// demand accounting only and does not establish successful execution.
    pub external_methods_covered: usize,
    /// Exact declarations including abstract interfaces, never execution proof.
    pub platform_resolved_external_methods: usize,
    /// Classes lazily lifted from the attached platform index.
    pub lazy_loaded_classes: usize,
    /// `100 * covered / total` (`100.0` when total is 0).
    pub coverage_pct: f64,
    /// Top uncovered external methods by reference count.
    pub top_missing: Vec<MissingShimSummary>,
    /// `<clinit>` initializers attempted.
    pub clinits_attempted: usize,
    /// `<clinit>` initializers that succeeded.
    pub clinits_succeeded: usize,
    /// Zero-argument static methods attempted.
    pub methods_attempted: usize,
    /// Zero-argument static methods that succeeded.
    pub methods_succeeded: usize,
    /// Receipts for every successful method execution.
    pub executed_receipts: Vec<ExecutedMethodReceipt>,
    /// Server config file names registered through
    /// `ModContainer.registerConfig` for the `SERVER` config type.
    pub registered_server_configs: Vec<String>,
    /// Count of deferred mod registry entries recorded at runtime.
    pub registered_mod_entries: usize,
    /// Wall-clock probe time in milliseconds.
    pub elapsed_ms: u64,
}

/// Alias for [`RealModJarReport`] used by the platform-aware probe API.
pub type RealModProbeReport = RealModJarReport;

fn format_jvalue(rt: &McRuntime, value: Option<JValue>) -> String {
    match value {
        None => "void".to_owned(),
        Some(JValue::Null) => "null".to_owned(),
        Some(JValue::I32(v)) => v.to_string(),
        Some(JValue::I64(v)) => v.to_string(),
        Some(JValue::F64(v)) => v.to_string(),
        Some(JValue::Ref(handle)) => match rt.heap.java_string(handle) {
            Ok(text) => format!("\"{text}\""),
            Err(_) => format!("Ref({})", handle.0),
        },
    }
}

/// Probes an unmodified `.jar` on disk (read-only).
pub fn probe_jar_path(
    jar_path: &Path,
    cfg: &RealModProbeConfig,
    rt: &mut McRuntime,
) -> io::Result<RealModJarReport> {
    let jar_bytes = std::fs::read(jar_path)?;
    probe_jar_bytes(&jar_bytes, cfg, rt)
}

#[derive(Default)]
struct Declarations {
    methods: HashSet<(String, String)>,
    parents: Vec<String>,
}

fn platform_declares(
    index: &PlatformClassIndex,
    cache: &mut HashMap<String, Declarations>,
    symbol: &mchyper_ir::call_census::ExternalSymbolRef,
) -> bool {
    let mut work = vec![symbol.owner.clone()];
    let mut visited = HashSet::new();
    let key = (symbol.name.clone(), symbol.descriptor.clone());
    while let Some(owner) = work.pop() {
        if !visited.insert(owner.clone()) {
            continue;
        }
        let class = cache.entry(owner.clone()).or_insert_with(|| {
            index.load_class_bytes(&owner)
                .and_then(|bytes| mchyper_ir::classfile::parse_class(&bytes).ok())
                .filter(|class| class.name == owner)
                .map(|class| Declarations {
                    methods: class.methods.into_iter().map(|m| (m.name, m.descriptor)).collect(),
                    parents: class.interfaces.into_iter().chain(class.super_name).collect(),
                })
                .unwrap_or_default()
        });
        if class.methods.contains(&key) {
            return true;
        }
        if !symbol.name.starts_with('<') {
            work.extend(class.parents.iter().cloned());
        }
    }
    false
}

/// Probes an unmodified `.jar` held in memory with no platform index
/// attached. Individual class, `<clinit>`, and method failures never
/// abort the probe — they are counted and execution continues with the
/// next candidate.
pub fn probe_jar_bytes(
    jar_bytes: &[u8],
    cfg: &RealModProbeConfig,
    rt: &mut McRuntime,
) -> io::Result<RealModJarReport> {
    probe_jar_bytes_with_platform(jar_bytes, cfg, rt, None)
}

/// Probes an unmodified `.jar` held in memory with an optional lazy
/// multi-jar platform class index attached. Sibling mod and pure-Java
/// library classes are lifted on demand from the index before `<clinit>`
/// and static method execution.
pub fn probe_jar_bytes_with_platform(
    jar_bytes: &[u8],
    cfg: &RealModProbeConfig,
    rt: &mut McRuntime,
    platform_index: Option<Arc<PlatformClassIndex>>,
) -> io::Result<RealModJarReport> {
    let start = Instant::now();
    let entries = extract_jar_classes(jar_bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let jar_classes_total = entries.len();
    let class_bytes: Vec<Vec<u8>> = entries.into_iter().map(|(_, bytes)| bytes).collect();

    let census = mchyper_ir::call_census::census_class_bytes(&class_bytes);

    let mut loader = ModClassLoader::new();
    let registered_shims = register_default_mod_shims(&mut loader);
    if let Some(index) = platform_index.clone() {
        loader.set_platform_index(index);
    }
    let implemented = loader.registered_shim_keys().into_iter().chain(mchyper_jvmrt_core::classloader::bootstrap_keys()).collect();
    let mut declarations = HashMap::new();
    let base_coverage = compute_shim_coverage(&census, &implemented);
    let external_methods_total = base_coverage.total_external_methods;
    let mut platform_resolved_external_methods = 0usize;
    let mut remaining_missing = Vec::new();
    for symbol in base_coverage.top_missing {
        let resolved_by_platform = platform_index.as_ref()
            .is_some_and(|index| platform_declares(index, &mut declarations, &symbol));
        if resolved_by_platform {
            platform_resolved_external_methods += 1;
        } else {
            remaining_missing.push(symbol);
        }
    }
    let external_methods_covered =
        base_coverage.covered_methods + platform_resolved_external_methods;
    let coverage_pct = if external_methods_total == 0 {
        100.0
    } else {
        external_methods_covered as f64 * 100.0 / external_methods_total as f64
    };

    let (classes_loaded, classes_skipped) = loader.load_classes_batch(&class_bytes);

    // Snapshot candidates up front so loader borrows stay simple.
    let mut clinit_classes: Vec<String> = Vec::new();
    let mut method_candidates: Vec<(String, String, String)> = Vec::new();
    for class_name in &census.internal_classes {
        let Some(class) = loader.loaded_class(class_name) else {
            continue;
        };
        if class.methods.iter().any(|m| m.name == "<clinit>") {
            clinit_classes.push(class_name.clone());
        }
        for method in &class.methods {
            if method.is_static
                && method.descriptor.starts_with("()")
                && method.name != "<clinit>"
                && !method.code.is_empty()
            {
                method_candidates.push((
                    class_name.clone(),
                    method.name.clone(),
                    method.descriptor.clone(),
                ));
            }
        }
    }

    let mut clinits_attempted = 0_usize;
    let mut clinits_succeeded = 0_usize;
    for class_name in clinit_classes.iter().take(cfg.max_clinits) {
        clinits_attempted += 1;
        if loader.ensure_initialized(class_name, rt).is_ok() {
            clinits_succeeded += 1;
        }
    }

    let mut methods_attempted = 0_usize;
    let mut methods_succeeded = 0_usize;
    let mut executed_receipts = Vec::new();
    for (class_name, method_name, descriptor) in method_candidates.iter().take(cfg.max_methods) {
        methods_attempted += 1;
        if let Ok(result) = loader.invoke_static(class_name, method_name, descriptor, &[], rt) {
            methods_succeeded += 1;
            executed_receipts.push(ExecutedMethodReceipt {
                class_name: class_name.clone(),
                method_name: method_name.clone(),
                descriptor: descriptor.clone(),
                result: format_jvalue(rt, result),
            });
        }
    }

    let top_missing = remaining_missing
        .iter()
        .take(cfg.top_missing_limit)
        .map(|symbol| MissingShimSummary {
            owner: symbol.owner.clone(),
            name: symbol.name.clone(),
            descriptor: symbol.descriptor.clone(),
            bucket: symbol.bucket.as_str().to_owned(),
            ref_count: symbol.ref_count,
        })
        .collect();
    let lazy_loaded_classes = loader.lazy_loaded_class_count();

    Ok(RealModJarReport {
        jar_classes_total,
        classes_loaded,
        classes_skipped,
        registered_shims,
        external_methods_total,
        external_methods_covered,
        platform_resolved_external_methods,
        lazy_loaded_classes,
        coverage_pct,
        top_missing,
        clinits_attempted,
        clinits_succeeded,
        methods_attempted,
        methods_succeeded,
        executed_receipts,
        registered_server_configs: rt.registered_server_configs.clone(),
        registered_mod_entries: rt.registered_mod_entries.len(),
        elapsed_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// Probes an unmodified `.jar` held in memory with an optional shared
/// lazy multi-jar platform class index.
pub fn probe_real_mod_jar_with_platform(
    jar_bytes: &[u8],
    platform_index: Option<Arc<PlatformClassIndex>>,
) -> Result<RealModProbeReport, String> {
    let mut rt = McRuntime::new();
    probe_jar_bytes_with_platform(
        jar_bytes,
        &RealModProbeConfig::default(),
        &mut rt,
        platform_index,
    )
    .map_err(|error| error.to_string())
}

/// Probes an unmodified `.jar` held in memory with no platform index.
pub fn probe_real_mod_jar(jar_bytes: &[u8]) -> Result<RealModProbeReport, String> {
    probe_real_mod_jar_with_platform(jar_bytes, None)
}

/// Concise one-screen diagnostic for a probe report.
pub fn format_real_mod_report(report: &RealModJarReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "jar_classes={} loaded={} skipped={} shims={} elapsed_ms={}\n",
        report.jar_classes_total,
        report.classes_loaded,
        report.classes_skipped,
        report.registered_shims,
        report.elapsed_ms,
    ));
    out.push_str(&format!(
        "structural matches: {}/{} external methods ({:.1}%)\n",
        report.external_methods_covered, report.external_methods_total, report.coverage_pct,
    ));
    out.push_str(&format!(
        "platform: lazy_loaded_classes={} platform_resolved_external_methods={}\n",
        report.lazy_loaded_classes, report.platform_resolved_external_methods,
    ));
    out.push_str(&format!(
        "clinits: {}/{} succeeded; methods: {}/{} succeeded\n",
        report.clinits_succeeded,
        report.clinits_attempted,
        report.methods_succeeded,
        report.methods_attempted,
    ));
    out.push_str(&format!(
        "runtime: mod_entries={} registered_server_configs={:?}\n",
        report.registered_mod_entries, report.registered_server_configs,
    ));
    if !report.executed_receipts.is_empty() {
        out.push_str("executed:\n");
        for receipt in &report.executed_receipts {
            out.push_str(&format!(
                "  {}.{}{} -> {}\n",
                receipt.class_name, receipt.method_name, receipt.descriptor, receipt.result,
            ));
        }
    }
    if !report.top_missing.is_empty() {
        out.push_str("top_missing:\n");
        for missing in &report.top_missing {
            out.push_str(&format!(
                "  [{}] {}.{}:{} x{}\n",
                missing.bucket, missing.owner, missing.name, missing.descriptor, missing.ref_count,
            ));
        }
    }
    out
}
