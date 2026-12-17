//! Zero-JVM external call-surface census over unmodified `.jar` / `.class`
//! bytecode: every `Methodref` / `InterfaceMethodref` / `Fieldref` in every
//! constant pool, split into jar-internal calls versus external calls and
//! bucketed strictly by standard JVM/package prefix. Bucketing is purely
//! structural — no mod or game-brand names appear in the classification.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::Path;
use std::time::Instant;

use crate::classfile::{extract_jar_classes, parse_class, CpEntry};

/// Which side of the jar boundary a referenced owner lives on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ApiBucket {
    /// Defined by a class inside the scanned jar itself.
    Internal,
    /// Java standard library (`java/*`, `javax/*`, `jdk/*`, `sun/*`).
    JavaStdlib,
    /// `net/minecraft/*`.
    GameApi,
    /// `net/neoforged/*`, `net/minecraftforge/*`, `net/fabricmc/*` and
    /// other loader/mixin prefixes.
    LoaderApi,
    /// Any other third-party mod or library.
    ExternalModOrLib,
}

impl ApiBucket {
    /// Stable short name used in [`JarCallCensus::by_bucket_unique`].
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Internal => "Internal",
            Self::JavaStdlib => "JavaStdlib",
            Self::GameApi => "GameApi",
            Self::LoaderApi => "LoaderApi",
            Self::ExternalModOrLib => "ExternalModOrLib",
        }
    }
}

impl fmt::Display for ApiBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One distinct external method or field symbol and how many constant-pool
/// references to it occur across the scanned jar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSymbolRef {
    /// Internal owner name (`java/util/HashMap`).
    pub owner: String,
    /// Member name (`put`).
    pub name: String,
    /// Member descriptor.
    pub descriptor: String,
    /// `true` for a field reference, `false` for a method reference.
    pub is_field: bool,
    /// Prefix bucket of the owner.
    pub bucket: ApiBucket,
    /// Constant-pool references across all scanned classes.
    pub ref_count: usize,
}

/// Result of a jar call-surface census.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JarCallCensus {
    /// Classes successfully parsed.
    pub classes_total: usize,
    /// Classes declaring a `<clinit>` initializer.
    pub classes_with_clinit: usize,
    /// Declared methods across all parsed classes.
    pub methods_total: usize,
    /// Internal names of every class defined in the jar.
    pub internal_classes: BTreeSet<String>,
    /// Distinct external methods, sorted by descending `ref_count` then
    /// lexicographically by `(owner, name, descriptor)`.
    pub external_methods: Vec<ExternalSymbolRef>,
    /// Distinct external fields, sorted like `external_methods`.
    pub external_fields: Vec<ExternalSymbolRef>,
    /// Unique external symbols (methods + fields) per bucket name.
    pub by_bucket_unique: BTreeMap<String, usize>,
    /// `(owner, unique method refs)` per external owner, sorted by
    /// descending count then lexicographically by owner.
    pub top_external_owners: Vec<(String, usize)>,
    /// Wall-clock scan time in milliseconds.
    pub elapsed_ms: u64,
}

/// How far a caller-provided shim set covers a census.
#[derive(Debug, Clone, PartialEq)]
pub struct ShimCoverageReport {
    /// Distinct external methods in the census.
    pub total_external_methods: usize,
    /// Distinct external methods present in the implemented set.
    pub covered_methods: usize,
    /// Distinct external methods absent from the implemented set.
    pub missing_methods: usize,
    /// `100 * covered / total` (`100.0` when there are no external methods).
    pub coverage_pct: f64,
    /// Uncovered methods in census order (descending `ref_count`).
    pub top_missing: Vec<ExternalSymbolRef>,
}

/// Strips an array owner (`[Lcom/foo/Bar;`) down to its element class.
fn normalize_owner(owner: &str) -> &str {
    if let Some(rest) = owner.strip_prefix("[L") {
        rest.strip_suffix(';').unwrap_or(rest)
    } else {
        owner
    }
}

/// Buckets an owner by standard JVM/package prefix. Jar-internal owners are
/// classified before any prefix rule so a mod's own calls never leak into
/// the external surface.
pub fn bucket_for_owner(owner: &str, internal_classes: &BTreeSet<String>) -> ApiBucket {
    let owner = normalize_owner(owner);
    if internal_classes.contains(owner) {
        return ApiBucket::Internal;
    }
    if owner.starts_with("java/")
        || owner.starts_with("javax/")
        || owner.starts_with("jdk/")
        || owner.starts_with("sun/")
        || owner.starts_with("com/sun/")
    {
        ApiBucket::JavaStdlib
    } else if owner.starts_with("net/minecraft/") {
        ApiBucket::GameApi
    } else if owner.starts_with("net/neoforged/")
        || owner.starts_with("net/minecraftforge/")
        || owner.starts_with("net/fabricmc/")
        || owner.starts_with("org/spongepowered/")
        || owner.starts_with("cpw/mods/")
    {
        ApiBucket::LoaderApi
    } else {
        ApiBucket::ExternalModOrLib
    }
}

fn sort_symbols(symbols: &mut [ExternalSymbolRef]) {
    symbols.sort_by(|a, b| {
        b.ref_count
            .cmp(&a.ref_count)
            .then_with(|| a.owner.cmp(&b.owner))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.descriptor.cmp(&b.descriptor))
    });
}

/// Census over already-extracted `.class` byte strings. Unparseable entries
/// are skipped (and therefore absent from `classes_total`).
pub fn census_class_bytes(classes: &[Vec<u8>]) -> JarCallCensus {
    let start = Instant::now();
    let mut parsed = Vec::with_capacity(classes.len());
    for bytes in classes {
        if let Ok(class) = parse_class(bytes) {
            parsed.push(class);
        }
    }
    census_parsed(&parsed, start)
}

/// Census over a `.jar` file on disk (strictly read-only).
pub fn census_jar_path(jar_path: &Path) -> io::Result<JarCallCensus> {
    let start = Instant::now();
    let jar_bytes = std::fs::read(jar_path)?;
    let entries = extract_jar_classes(&jar_bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let class_bytes: Vec<Vec<u8>> = entries.into_iter().map(|(_, bytes)| bytes).collect();
    let mut census = census_class_bytes(&class_bytes);
    census.elapsed_ms = elapsed_since(start);
    Ok(census)
}

fn elapsed_since(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn census_parsed(parsed: &[crate::classfile::ParsedClass], start: Instant) -> JarCallCensus {
    let internal_classes: BTreeSet<String> =
        parsed.iter().map(|c| c.name.clone()).collect();
    let classes_with_clinit = parsed
        .iter()
        .filter(|c| c.methods.iter().any(|m| m.name == "<clinit>"))
        .count();
    let methods_total: usize = parsed.iter().map(|c| c.methods.len()).sum();

    // Key: (owner, name, descriptor). Value is the aggregated symbol.
    let mut methods: BTreeMap<(String, String, String), ExternalSymbolRef> = BTreeMap::new();
    let mut fields: BTreeMap<(String, String, String), ExternalSymbolRef> = BTreeMap::new();
    for class in parsed {
        for (index, entry) in class.cp.iter().enumerate() {
            let is_field = match entry {
                CpEntry::Fieldref { .. } => true,
                CpEntry::Methodref { .. } | CpEntry::InterfaceMethodref { .. } => false,
                _ => continue,
            };
            let idx = match u16::try_from(index) {
                Ok(i) => i,
                Err(_) => continue,
            };
            let Some((owner, name, descriptor)) = class.member_ref(idx) else {
                continue;
            };
            let owner = normalize_owner(&owner).to_owned();
            if internal_classes.contains(&owner) {
                continue;
            }
            let bucket = bucket_for_owner(&owner, &internal_classes);
            let map = if is_field { &mut fields } else { &mut methods };
            let key = (owner.clone(), name.clone(), descriptor.clone());
            let symbol = map.entry(key).or_insert_with(|| ExternalSymbolRef {
                owner,
                name,
                descriptor,
                is_field,
                bucket,
                ref_count: 0,
            });
            symbol.ref_count += 1;
        }
    }

    let mut external_methods: Vec<ExternalSymbolRef> = methods.into_values().collect();
    let mut external_fields: Vec<ExternalSymbolRef> = fields.into_values().collect();
    sort_symbols(&mut external_methods);
    sort_symbols(&mut external_fields);

    let mut by_bucket_unique: BTreeMap<String, usize> = BTreeMap::new();
    for symbol in external_methods.iter().chain(external_fields.iter()) {
        *by_bucket_unique.entry(symbol.bucket.as_str().to_owned()).or_default() += 1;
    }

    let mut owner_counts: HashMap<String, usize> = HashMap::new();
    for symbol in &external_methods {
        *owner_counts.entry(symbol.owner.clone()).or_default() += 1;
    }
    let mut top_external_owners: Vec<(String, usize)> = owner_counts.into_iter().collect();
    top_external_owners.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    JarCallCensus {
        classes_total: parsed.len(),
        classes_with_clinit,
        methods_total,
        internal_classes,
        external_methods,
        external_fields,
        by_bucket_unique,
        top_external_owners,
        elapsed_ms: elapsed_since(start),
    }
}

impl JarCallCensus {
    /// Compact `< 2 KB` diagnostic: counts, bucket breakdown, then the top
    /// `top_n` external owners and methods.
    pub fn format_census_summary(&self, top_n: usize) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "classes={} clinit={} methods={} internal={} ext_methods={} ext_fields={} elapsed_ms={}\n",
            self.classes_total,
            self.classes_with_clinit,
            self.methods_total,
            self.internal_classes.len(),
            self.external_methods.len(),
            self.external_fields.len(),
            self.elapsed_ms,
        ));
        if self.by_bucket_unique.is_empty() {
            out.push_str("buckets=(none)\n");
        } else {
            let parts: Vec<String> = self
                .by_bucket_unique
                .iter()
                .map(|(bucket, count)| format!("{bucket}={count}"))
                .collect();
            out.push_str(&format!("buckets={}\n", parts.join(" ")));
        }
        out.push_str(&format!("owners(top{top_n}):\n"));
        for (owner, count) in self.top_external_owners.iter().take(top_n) {
            out.push_str(&format!("  {owner} methods={count}\n"));
        }
        out.push_str(&format!("methods(top{top_n}):\n"));
        for symbol in self.external_methods.iter().take(top_n) {
            out.push_str(&format!(
                "  {} {}.{}:{} x{} [{}]\n",
                symbol.bucket,
                symbol.owner,
                symbol.name,
                symbol.descriptor,
                symbol.ref_count,
                if symbol.is_field { "field" } else { "method" },
            ));
        }
        if out.len() > 2000 {
            let mut cut = 2000;
            while cut > 0 && !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out.push_str("...\n");
        }
        out
    }
}

/// Computes shim coverage: a method counts as covered when the implemented
/// set contains `(owner, name)`. For caller convenience the fully qualified
/// spellings `(owner.name, descriptor)` and `(owner, descriptor)` are also
/// accepted as keys for the same method.
pub fn compute_shim_coverage(
    census: &JarCallCensus,
    implemented_methods: &HashSet<(String, String)>,
) -> ShimCoverageReport {
    let total_external_methods = census.external_methods.len();
    let mut missing: Vec<ExternalSymbolRef> = Vec::new();
    let mut covered_methods = 0usize;
    for symbol in &census.external_methods {
        if is_implemented(symbol, implemented_methods) {
            covered_methods += 1;
        } else {
            missing.push(symbol.clone());
        }
    }
    let missing_methods = missing.len();
    let coverage_pct = if total_external_methods == 0 {
        100.0
    } else {
        covered_methods as f64 * 100.0 / total_external_methods as f64
    };
    ShimCoverageReport {
        total_external_methods,
        covered_methods,
        missing_methods,
        coverage_pct,
        top_missing: missing,
    }
}

fn is_implemented(symbol: &ExternalSymbolRef, implemented: &HashSet<(String, String)>) -> bool {
    let qualified = format!("{}.{}", symbol.owner, symbol.name);
    implemented.contains(&(symbol.owner.clone(), symbol.name.clone()))
        || implemented.contains(&(qualified, symbol.descriptor.clone()))
        || implemented.contains(&(symbol.owner.clone(), symbol.descriptor.clone()))
}
