//! Phase 15 Wave 15C proof: the parallel pack AOT compiler compiles
//! many jars across cores into cached native `.o` files, MC Hyper
//! Trumps suppression (`suppressed_classes`) keeps suppressed perf
//! classes out of native code, changing the suppression set
//! invalidates the cache cleanly, warm runs are instant disk hits
//! with byte-identical objects, and 24 real ATM10 jars compile cold
//! in parallel and re-run warm in well under 50 ms.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mchyper_aot::object_aot::{PackAotRequest, compile_pack_jars_parallel};
use mchyper_ir::sha256::sha256;

// ------------------------------------------------------- synthetic class

struct CpBuilder {
    entries: Vec<Vec<u8>>,
}

impl CpBuilder {
    fn new() -> Self {
        Self {
            entries: vec![Vec::new()],
        }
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

    fn integer(&mut self, value: i32) -> u16 {
        let mut entry = vec![3u8];
        entry.extend_from_slice(&value.to_be_bytes());
        self.add(entry)
    }
}

fn code_attribute(code: &[u8], max_locals: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&4u16.to_be_bytes());
    body.extend_from_slice(&max_locals.to_be_bytes());
    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body
}

/// A class with `val()I` (ldc of `value`, times two) and `add(II)I`.
fn build_class(class_name: &str, value: i32) -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class(class_name);
    let super_idx = cp.class("java/lang/Object");
    let int_idx = cp.integer(value);
    let code_idx = cp.utf8("Code");
    let val_name = cp.utf8("val");
    let val_desc = cp.utf8("()I");
    let add_name = cp.utf8("add");
    let add_desc = cp.utf8("(II)I");

    let mut val_code: Vec<u8> = Vec::new();
    if int_idx <= 255 {
        val_code.extend_from_slice(&[0x12, int_idx as u8]);
    } else {
        val_code.push(0x13);
        val_code.extend_from_slice(&int_idx.to_be_bytes());
    }
    val_code.extend_from_slice(&[0x05, 0x68, 0xac]); // iconst_2; imul; ireturn
    let val_attr = code_attribute(&val_code, 1);

    let add_code: Vec<u8> = vec![0x15, 0, 0x15, 1, 0x60, 0xac]; // iload_0; iload_1; iadd; ireturn
    let add_attr = code_attribute(&add_code, 2);

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&52u16.to_be_bytes());
    out.extend_from_slice(&(cp.entries.len() as u16).to_be_bytes());
    for entry in cp.entries.iter().skip(1) {
        out.extend_from_slice(entry);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes());
    out.extend_from_slice(&this_idx.to_be_bytes());
    out.extend_from_slice(&super_idx.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&2u16.to_be_bytes());
    for (name_idx, desc_idx, body) in [
        (val_name, val_desc, &val_attr),
        (add_name, add_desc, &add_attr),
    ] {
        out.extend_from_slice(&0x0009u16.to_be_bytes()); // public static
        out.extend_from_slice(&name_idx.to_be_bytes());
        out.extend_from_slice(&desc_idx.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&code_idx.to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

/// Wraps entries in a Stored-method jar (local headers + central dir).
fn build_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut jar: Vec<u8> = Vec::new();
    let mut central: Vec<Vec<u8>> = Vec::new();
    for (entry_name, class_bytes) in entries {
        let name = entry_name.as_bytes();
        let local_offset = u32::try_from(jar.len()).expect("jar fits u32 offsets");
        jar.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        jar.extend_from_slice(&20u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes()); // stored
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(&0u32.to_le_bytes());
        jar.extend_from_slice(&(class_bytes.len() as u32).to_le_bytes());
        jar.extend_from_slice(&(class_bytes.len() as u32).to_le_bytes());
        jar.extend_from_slice(&(name.len() as u16).to_le_bytes());
        jar.extend_from_slice(&0u16.to_le_bytes());
        jar.extend_from_slice(name);
        jar.extend_from_slice(class_bytes);

        let mut cd: Vec<u8> = Vec::new();
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // stored
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&(class_bytes.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(class_bytes.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&local_offset.to_le_bytes());
        cd.extend_from_slice(name);
        central.push(cd);
    }
    let cd_offset = u32::try_from(jar.len()).expect("jar fits u32 offsets");
    let cd_start = jar.len();
    for cd in &central {
        jar.extend_from_slice(cd);
    }
    let cd_size = u32::try_from(jar.len() - cd_start).expect("cd fits u32");
    let count = u16::try_from(central.len()).expect("entry count fits u16");
    jar.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&count.to_le_bytes());
    jar.extend_from_slice(&count.to_le_bytes());
    jar.extend_from_slice(&cd_size.to_le_bytes());
    jar.extend_from_slice(&cd_offset.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar
}

fn temp_case(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "mchyper-aot-parallel-pack-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp case dir");
    dir
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn assert_host_object_magic(bytes: &[u8], context: &str) {
    #[cfg(target_os = "windows")]
    {
        assert!(
            bytes.len() >= 2 && bytes[0] == 0x64 && matches!(bytes[1], 0x86 | 0xAA),
            "{context}: expected COFF magic, got {:02x?}",
            &bytes[..bytes.len().min(4)]
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        assert!(
            bytes.len() >= 4 && bytes[..4] == [0x7f, b'E', b'L', b'F'],
            "{context}: expected ELF magic, got {:02x?}",
            &bytes[..bytes.len().min(4)]
        );
    }
}

fn object_bytes_by_jar(
    per_jar: &[mchyper_aot::object_aot::JarAotReceipt],
) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for receipt in per_jar {
        let bytes = std::fs::read(&receipt.object_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", receipt.object_path.display()));
        assert_host_object_magic(&bytes, &receipt.jar_name);
        assert_eq!(bytes.len(), receipt.object_bytes, "{}", receipt.jar_name);
        out.insert(receipt.jar_name.clone(), bytes);
    }
    out
}

#[test]
fn synthetic_pack_suppression_parallel_determinism_and_invalidation() {
    let base = temp_case("synthetic");
    let mods = base.join("mods");
    std::fs::create_dir_all(&mods).expect("create mods dir");
    let cache_dir = base.join("cache");

    let jar_a = mods.join("jar_a.jar");
    let jar_b = mods.join("jar_b.jar");
    let jar_c = mods.join("jar_c.jar");
    let jar_d = mods.join("jar_d.jar");
    std::fs::write(
        &jar_a,
        build_jar(&[
            (
                "synthetic/GameplayA.class",
                &build_class("synthetic/GameplayA", 11),
            ),
            (
                "synthetic/PerfMixin.class",
                &build_class("synthetic/PerfMixin", 99),
            ),
        ]),
    )
    .expect("write jar_a");
    std::fs::write(
        &jar_b,
        build_jar(&[(
            "synthetic/GameplayB.class",
            &build_class("synthetic/GameplayB", 22),
        )]),
    )
    .expect("write jar_b");
    std::fs::write(
        &jar_c,
        build_jar(&[(
            "synthetic/GameplayC.class",
            &build_class("synthetic/GameplayC", 33),
        )]),
    )
    .expect("write jar_c");
    std::fs::write(
        &jar_d,
        build_jar(&[(
            "synthetic/GameplayD.class",
            &build_class("synthetic/GameplayD", 44),
        )]),
    )
    .expect("write jar_d");

    // Deliberately unsorted input: receipts must come back sorted by
    // jar filename regardless of request order or completion order.
    let suppressed: BTreeSet<String> = BTreeSet::from(["PerfMixin".to_string()]);
    let req = PackAotRequest {
        jar_paths: vec![jar_c.clone(), jar_a.clone(), jar_d.clone(), jar_b.clone()],
        cache_dir: cache_dir.clone(),
        map_hash: [9u8; 32],
        suppressed_classes: suppressed,
        threads: 4,
    };

    let cold =
        compile_pack_jars_parallel(&req).expect("cold parallel pack compile");
    assert_eq!(cold.jars_processed, 4);
    assert_eq!(cold.jars_compiled_cold, 4, "cold run compiles every jar");
    assert_eq!(cold.jars_cache_hit, 0);
    assert!(
        cold.classes_suppressed >= 1,
        "suppressed perf class counted: {}",
        cold.classes_suppressed
    );
    assert_eq!(cold.classes_suppressed, 1, "only PerfMixin is suppressed");
    assert_eq!(
        cold.methods_compiled, 8,
        "2 methods x 4 gameplay classes (PerfMixin never compiled)"
    );
    assert!(
        cold.total_object_bytes > 0,
        "gameplay classes emitted real objects: {}",
        cold.total_object_bytes
    );
    let receipt_names: Vec<&str> = cold
        .per_jar
        .iter()
        .map(|r| r.jar_name.as_str())
        .collect();
    assert_eq!(
        receipt_names,
        ["jar_a.jar", "jar_b.jar", "jar_c.jar", "jar_d.jar"],
        "per_jar sorted deterministically by jar filename"
    );

    let cold_objects = object_bytes_by_jar(&cold.per_jar);
    let jar_a_object = cold_objects.get("jar_a.jar").expect("jar_a object");
    assert!(
        contains_subslice(jar_a_object, b"GameplayA"),
        "gameplay class IS compiled into the .o"
    );
    assert!(
        !contains_subslice(jar_a_object, b"PerfMixin"),
        "suppressed perf class must NOT appear in native code"
    );
    for (jar, gameplay) in [
        ("jar_b.jar", "GameplayB"),
        ("jar_c.jar", "GameplayC"),
        ("jar_d.jar", "GameplayD"),
    ] {
        let object = cold_objects.get(jar).expect("object present");
        assert!(
            contains_subslice(object, gameplay.as_bytes()),
            "{jar} object contains {gameplay}"
        );
    }

    // Warm run: instant cache hits, byte-identical objects, and the
    // sidecar reports the true method/suppression counts uncompiled.
    let warm = compile_pack_jars_parallel(&req).expect("warm parallel pack compile");
    assert_eq!(warm.jars_processed, 4);
    assert_eq!(warm.jars_cache_hit, 4, "second run hits the disk cache");
    assert_eq!(warm.jars_compiled_cold, 0);
    assert_eq!(warm.methods_compiled, cold.methods_compiled);
    assert_eq!(warm.classes_suppressed, cold.classes_suppressed);
    assert_eq!(warm.total_object_bytes, cold.total_object_bytes);
    let warm_objects = object_bytes_by_jar(&warm.per_jar);
    assert_eq!(warm_objects, cold_objects, "cache hits are byte-identical");

    // Changing the suppression set invalidates the cache cleanly and
    // recompiles: GameplayB is now suppressed too, so jar_b has no
    // eligible class left and caches a valid empty object instead.
    let mut req2 = req.clone();
    req2.suppressed_classes
        .insert("GameplayB".to_string());
    let invalidated =
        compile_pack_jars_parallel(&req2).expect("pack compile after suppression change");
    assert_eq!(invalidated.jars_processed, 4);
    assert_eq!(invalidated.jars_compiled_cold, 4, "new rules miss every entry");
    assert_eq!(invalidated.jars_cache_hit, 0);
    assert_eq!(
        invalidated.classes_suppressed, 2,
        "PerfMixin (jar_a) + GameplayB (jar_b)"
    );
    assert_eq!(
        invalidated.methods_compiled, 6,
        "jar_b contributes zero methods under the new rules"
    );
    assert!(invalidated.total_object_bytes > 0);
    let invalidated_objects = object_bytes_by_jar(&invalidated.per_jar);
    let jar_b_object = invalidated_objects.get("jar_b.jar").expect("jar_b object");
    assert!(
        !contains_subslice(jar_b_object, b"GameplayB"),
        "newly suppressed class must NOT appear in native code"
    );
    let jar_a_object2 = invalidated_objects.get("jar_a.jar").expect("jar_a object");
    assert!(contains_subslice(jar_a_object2, b"GameplayA"));
    assert!(!contains_subslice(jar_a_object2, b"PerfMixin"));

    // The new rules warm-hit too, including the empty-object jar.
    let warm2 = compile_pack_jars_parallel(&req2).expect("warm after invalidation");
    assert_eq!(warm2.jars_cache_hit, 4);
    assert_eq!(warm2.jars_compiled_cold, 0);
    assert_eq!(object_bytes_by_jar(&warm2.per_jar), invalidated_objects);

    println!(
        "synthetic_parallel_pack: cold_methods={} warm_hits={} suppressed={}",
        cold.methods_compiled, warm.jars_cache_hit, cold.classes_suppressed
    );
    let cleanup = std::fs::remove_dir_all(&base);
    assert!(cleanup.is_ok(), "cleanup temp case dir");
}

#[test]
fn real_atm10_24_jar_parallel_pack_aot_proof() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real 24-jar parallel pack proof");
        return;
    }
    let mut jars: Vec<PathBuf> = Vec::new();
    let reader = std::fs::read_dir(mods_dir).expect("read ATM10 mods dir");
    for entry in reader {
        let entry = entry.expect("mods dir entry");
        let path = entry.path();
        let is_jar = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"));
        if !is_jar {
            continue;
        }
        let size = entry.metadata().expect("jar metadata").len();
        if (80_000..=1_500_000).contains(&size) {
            jars.push(path);
        }
    }
    jars.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });
    assert!(
        jars.len() >= 24,
        "ATM10 in-range jars: {} (need >= 24)",
        jars.len()
    );
    jars.truncate(24);
    let expected_names: Vec<String> = jars
        .iter()
        .map(|p| {
            p.file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        })
        .collect();

    let base = temp_case("atm10");
    let cache_dir = base.join("cache");
    let req = PackAotRequest {
        jar_paths: jars.clone(),
        cache_dir,
        map_hash: sha256(b"atm10-parallel-pack-aot-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 0,
    };

    let cold = compile_pack_jars_parallel(&req).expect("cold 24-jar parallel pack compile");
    assert_eq!(cold.jars_processed, 24);
    assert_eq!(cold.jars_compiled_cold, 24, "fresh cache compiles every jar");
    assert_eq!(cold.jars_cache_hit, 0);
    assert!(
        cold.methods_compiled >= 5_000,
        "compiled {} real methods (want >= 5,000)",
        cold.methods_compiled
    );
    assert!(
        cold.total_object_bytes >= 1_000_000,
        "total object bytes {} (want >= 1,000,000)",
        cold.total_object_bytes
    );
    let receipt_names: Vec<String> =
        cold.per_jar.iter().map(|r| r.jar_name.clone()).collect();
    assert_eq!(receipt_names, expected_names, "per_jar sorted by filename");
    for receipt in &cold.per_jar {
        assert_host_object_magic(
            &std::fs::read(&receipt.object_path)
                .unwrap_or_else(|e| panic!("read {}: {e}", receipt.object_path.display())),
            &receipt.jar_name,
        );
    }

    let warm = compile_pack_jars_parallel(&req).expect("warm 24-jar parallel pack compile");
    assert_eq!(warm.jars_processed, 24);
    assert_eq!(warm.jars_cache_hit, 24, "warm run hits every jar");
    assert_eq!(warm.jars_compiled_cold, 0);
    assert_eq!(warm.methods_compiled, cold.methods_compiled);
    assert_eq!(warm.total_object_bytes, cold.total_object_bytes);
    assert!(
        warm.elapsed_ms < 50,
        "warm pack run took {} ms (want < 50 ms): hashing + cache headers only",
        warm.elapsed_ms
    );
    println!(
        "parallel_atm10_aot: jars=24 methods={} o_bytes={} cold_ms={} warm_ms={} cache_hits=24",
        cold.methods_compiled, cold.total_object_bytes, cold.elapsed_ms, warm.elapsed_ms
    );
    let cleanup = std::fs::remove_dir_all(&base);
    assert!(cleanup.is_ok(), "cleanup temp case dir");
}
