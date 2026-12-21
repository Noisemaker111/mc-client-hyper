//! Call-census proof: a synthetic two-class jar with known internal and
//! external references, plus a graceful real-ATM10 scan on the Linux build server.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use mchyper_ir::call_census::{
    bucket_for_owner, census_class_bytes, census_jar_path, compute_shim_coverage, ApiBucket,
};

// ------------------------------------------------------- synthetic class

struct CpBuilder {
    entries: Vec<Vec<u8>>,
}

impl CpBuilder {
    fn new() -> Self {
        Self { entries: vec![Vec::new()] }
    }

    fn add(&mut self, entry: Vec<u8>) -> u16 {
        if let Some(pos) = self.entries.iter().position(|e| *e == entry) {
            return pos as u16;
        }
        self.entries.push(entry);
        (self.entries.len() - 1) as u16
    }

    fn utf8(&mut self, text: &str) -> u16 {
        let mut entry = vec![1u8];
        entry.extend_from_slice(&(text.len() as u16).to_be_bytes());
        entry.extend_from_slice(text.as_bytes());
        self.add(entry)
    }

    fn class(&mut self, name: &str) -> u16 {
        let name_idx = self.utf8(name);
        let mut entry = vec![7u8];
        entry.extend_from_slice(&name_idx.to_be_bytes());
        self.add(entry)
    }

    fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_idx = self.utf8(name);
        let desc_idx = self.utf8(descriptor);
        let mut entry = vec![12u8];
        entry.extend_from_slice(&name_idx.to_be_bytes());
        entry.extend_from_slice(&desc_idx.to_be_bytes());
        self.add(entry)
    }

    fn methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_idx = self.class(owner);
        let nat_idx = self.name_and_type(name, descriptor);
        let mut entry = vec![10u8];
        entry.extend_from_slice(&class_idx.to_be_bytes());
        entry.extend_from_slice(&nat_idx.to_be_bytes());
        self.add(entry)
    }

    fn fieldref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_idx = self.class(owner);
        let nat_idx = self.name_and_type(name, descriptor);
        let mut entry = vec![9u8];
        entry.extend_from_slice(&class_idx.to_be_bytes());
        entry.extend_from_slice(&nat_idx.to_be_bytes());
        self.add(entry)
    }
}

fn u2(value: u16) -> [u8; 2] {
    value.to_be_bytes()
}

/// Serializes a class with the given method names (all `()V`-ish stubs with
/// no attributes) after the builder has been primed with its references.
fn finish_class(
    cp: &CpBuilder,
    this_idx: u16,
    super_idx: u16,
    methods: &[(&str, &str)],
) -> Vec<u8> {
    // Method name/desc indices must already be in the pool; callers add
    // them through a clone-free pass below by reserving via utf8 on a
    // mutable copy — this helper is only used with pre-registered names.
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&52u16.to_be_bytes());
    out.extend_from_slice(&(cp.entries.len() as u16).to_be_bytes());
    for entry in cp.entries.iter().skip(1) {
        out.extend_from_slice(entry);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes());
    out.extend_from_slice(&u2(this_idx));
    out.extend_from_slice(&u2(super_idx));
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&0u16.to_be_bytes()); // fields
    out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
    for (name, descriptor) in methods {
        let name_idx = cp
            .entries
            .iter()
            .position(|e| utf8_entry(e) == Some((*name).to_owned()))
            .expect("method name pre-registered") as u16;
        let desc_idx = cp
            .entries
            .iter()
            .position(|e| utf8_entry(e) == Some((*descriptor).to_owned()))
            .expect("descriptor pre-registered") as u16;
        out.extend_from_slice(&0x0009u16.to_be_bytes());
        out.extend_from_slice(&u2(name_idx));
        out.extend_from_slice(&u2(desc_idx));
        out.extend_from_slice(&0u16.to_be_bytes()); // attributes
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // class attributes
    out
}

fn utf8_entry(entry: &[u8]) -> Option<String> {
    if entry.first() != Some(&1) || entry.len() < 3 {
        return None;
    }
    let len = u16::from_be_bytes([entry[1], entry[2]]) as usize;
    let text = entry.get(3..3 + len)?;
    Some(String::from_utf8_lossy(text).into_owned())
}

/// Class A (`example/A`): has `<clinit>`, calls `example/B.work` (internal),
/// `java/util/HashMap.put`, `java/lang/String.length`, a game-API method,
/// and reads the `java/lang/System.out` field.
fn build_class_a() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("example/A");
    let super_idx = cp.class("java/lang/Object");
    cp.methodref("example/B", "work", "()I");
    cp.methodref(
        "java/util/HashMap",
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
    );
    cp.methodref("java/lang/String", "length", "()I");
    cp.methodref(
        "net/minecraft/world/level/Level",
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/core/BlockState;",
    );
    cp.fieldref("java/lang/System", "out", "Ljava/io/PrintStream;");
    cp.utf8("<clinit>");
    cp.utf8("run");
    cp.utf8("()V");
    finish_class(&cp, this_idx, super_idx, &[("<clinit>", "()V"), ("run", "()V")])
}

/// Class B (`example/B`): declares `work()I`, no `<clinit>`, and a second
/// `HashMap.put` reference so that symbol's `ref_count` reaches 2.
fn build_class_b() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("example/B");
    let super_idx = cp.class("java/lang/Object");
    cp.methodref(
        "java/util/HashMap",
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
    );
    cp.utf8("work");
    cp.utf8("()I");
    finish_class(&cp, this_idx, super_idx, &[("work", "()I")])
}

/// Wraps entries in a Stored-method jar.
fn build_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut jar: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, bytes) in entries {
        let name_bytes = name.as_bytes();
        let local_offset = jar.len() as u32;
        jar.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        jar.extend_from_slice(&20u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u32.to_le_bytes());
        jar.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        jar.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        jar.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(name_bytes);
        jar.extend_from_slice(bytes);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        central.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        for _ in 0..4 {
            central.extend_from_slice(&0u16.to_le_bytes());
        }
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = jar.len() as u32;
    jar.extend_from_slice(&central);
    let count = entries.len() as u16;
    jar.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&count.to_le_bytes());
    jar.extend_from_slice(&count.to_le_bytes());
    jar.extend_from_slice(&(central.len() as u32).to_le_bytes());
    jar.extend_from_slice(&cd_offset.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar
}

fn temp_case(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mchyper-ir-call-census-proof-{}-{label}",
        std::process::id()
    ));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("clear stale temp case dir");
    }
    std::fs::create_dir_all(&dir).expect("create temp case dir");
    dir
}

fn find_method<'a>(
    census: &'a mchyper_ir::call_census::JarCallCensus,
    owner: &str,
    name: &str,
) -> Option<&'a mchyper_ir::call_census::ExternalSymbolRef> {
    census
        .external_methods
        .iter()
        .find(|s| s.owner == owner && s.name == name)
}

#[test]
fn synthetic_multi_class_jar_call_census_and_coverage_math() {
    let class_a = build_class_a();
    let class_b = build_class_b();

    // Byte-level census first: exact classification of every reference.
    let census = census_class_bytes(&[class_a.clone(), class_b.clone()]);
    assert_eq!(census.classes_total, 2);
    assert_eq!(census.classes_with_clinit, 1);
    assert_eq!(census.methods_total, 3);
    assert!(census.internal_classes.contains("example/A"));
    assert!(census.internal_classes.contains("example/B"));

    // Internal call must not leak into the external surface.
    assert!(
        find_method(&census, "example/B", "work").is_none(),
        "internal B.work excluded: {:?}",
        census.external_methods
    );
    assert_eq!(
        bucket_for_owner("example/B", &census.internal_classes),
        ApiBucket::Internal
    );

    let hashmap = find_method(&census, "java/util/HashMap", "put").expect("HashMap.put");
    assert_eq!(hashmap.bucket, ApiBucket::JavaStdlib);
    assert_eq!(hashmap.ref_count, 2, "referenced from both classes");
    let length = find_method(&census, "java/lang/String", "length").expect("String.length");
    assert_eq!(length.bucket, ApiBucket::JavaStdlib);
    assert_eq!(length.ref_count, 1);
    let game = find_method(&census, "net/minecraft/world/level/Level", "getBlockState")
        .expect("game call");
    assert_eq!(game.bucket, ApiBucket::GameApi);

    assert_eq!(census.external_methods.len(), 3);
    // Descending ref_count puts HashMap.put (x2) first.
    assert_eq!(census.external_methods[0].owner, "java/util/HashMap");
    assert_eq!(census.external_methods[0].name, "put");

    assert_eq!(census.external_fields.len(), 1);
    assert_eq!(census.external_fields[0].owner, "java/lang/System");
    assert_eq!(census.external_fields[0].name, "out");
    assert!(census.external_fields[0].is_field);
    assert_eq!(census.external_fields[0].bucket, ApiBucket::JavaStdlib);

    assert_eq!(census.by_bucket_unique.get("JavaStdlib"), Some(&3));
    assert_eq!(census.by_bucket_unique.get("GameApi"), Some(&1));
    assert!(census
        .top_external_owners
        .contains(&("java/util/HashMap".to_owned(), 1)));

    // Jar-path census over the same bytes agrees exactly on the surface.
    let dir = temp_case("jar");
    let jar_path = dir.join("synthetic.jar");
    let jar = build_jar(&[("example/A.class", &class_a), ("example/B.class", &class_b)]);
    std::fs::write(&jar_path, &jar).expect("write synthetic jar");
    let via_jar = census_jar_path(&jar_path).expect("census jar path");
    assert_eq!(via_jar.classes_total, 2);
    assert_eq!(via_jar.classes_with_clinit, 1);
    assert_eq!(via_jar.external_methods, census.external_methods);
    assert_eq!(via_jar.external_fields, census.external_fields);
    assert_eq!(via_jar.by_bucket_unique, census.by_bucket_unique);

    let summary = via_jar.format_census_summary(15);
    assert!(summary.contains("classes=2"), "summary: {summary}");
    assert!(summary.contains("java/util/HashMap.put"), "summary: {summary}");
    assert!(summary.len() < 2048, "summary stays <2KB: {}", summary.len());

    // Coverage math: 2 of 3 covered, game call missing.
    let implemented: HashSet<(String, String)> = [
        ("java/util/HashMap".to_owned(), "put".to_owned()),
        ("java/lang/String".to_owned(), "length".to_owned()),
    ]
    .into_iter()
    .collect();
    let report = compute_shim_coverage(&via_jar, &implemented);
    assert_eq!(report.total_external_methods, 3);
    assert_eq!(report.covered_methods, 2);
    assert_eq!(report.missing_methods, 1);
    assert!((report.coverage_pct - 66.666_7).abs() < 0.01, "{}", report.coverage_pct);
    assert_eq!(report.top_missing.len(), 1);
    assert_eq!(report.top_missing[0].owner, "net/minecraft/world/level/Level");
    assert_eq!(report.top_missing[0].bucket, ApiBucket::GameApi);

    // Empty and full shim sets bracket the same census exactly.
    let none = compute_shim_coverage(&via_jar, &HashSet::new());
    assert_eq!(none.covered_methods, 0);
    assert_eq!(none.missing_methods, 3);
    assert_eq!(none.coverage_pct, 0.0);
    let mut full = implemented.clone();
    full.insert(("net/minecraft/world/level/Level".to_owned(), "getBlockState".to_owned()));
    let all = compute_shim_coverage(&via_jar, &full);
    assert_eq!(all.covered_methods, 3);
    assert_eq!(all.missing_methods, 0);
    assert_eq!(all.coverage_pct, 100.0);
    assert!(all.top_missing.is_empty());

    std::fs::remove_dir_all(&dir).expect("clean temp dir");
}

#[test]
fn real_atm10_pipe_and_storage_jar_call_census() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.exists() {
        eprintln!("skipping real ATM10 census: {mods_dir:?} absent on this host");
        return;
    }
    let mut jars: Vec<PathBuf> = Vec::new();
    let entries = std::fs::read_dir(mods_dir).expect("read mods dir");
    for entry in entries {
        let entry = entry.expect("mods entry");
        let path = entry.path();
        let is_jar = path.extension().is_some_and(|ext| ext == "jar");
        if !is_jar {
            continue;
        }
        let size = std::fs::metadata(&path).expect("jar metadata").len();
        if (100 * 1024..1024 * 1024).contains(&size) {
            jars.push(path);
        }
    }
    jars.sort();
    if jars.is_empty() {
        eprintln!("skipping real ATM10 census: no {}100KB..1MB jars", mods_dir.display());
        return;
    }
    let mut scanned = 0usize;
    for jar in jars.iter().take(3) {
        let census = census_jar_path(jar).expect("census real jar");
        println!("== {} ==\n{}", jar.display(), census.format_census_summary(15));
        assert!(census.classes_total > 10, "{}: classes={}", jar.display(), census.classes_total);
        assert!(
            census.external_methods.len() > 20,
            "{}: ext_methods={}",
            jar.display(),
            census.external_methods.len()
        );
        scanned += 1;
    }
    assert!(scanned >= 1, "at least one real jar scanned");
}
