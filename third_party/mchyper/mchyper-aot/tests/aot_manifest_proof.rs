//! Phase 19 Wave 19D proof: O(1) native AOT symbol manifest
//! (`AotSymbolManifest`) persisted inside `cache_dir` over parallel-
//! compiled mod `.o` objects, respecting MC Hyper Trumps suppression,
//! failing closed on corrupt manifest bytes, invalidating cleanly when
//! `suppressed_classes` changes, and resolving tens of thousands of
//! real ATM10 symbols on warm boots in milliseconds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mchyper_aot::object_aot::{
    AotSymbolManifest, PackAotRequest, compile_pack_with_manifest, is_valid_object_magic,
};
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

/// A class with `val()I` (`value * 2`) and `add(II)I`.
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
        out.extend_from_slice(&0x0009u16.to_be_bytes());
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
        jar.extend_from_slice(&0u16.to_le_bytes());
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
        cd.extend_from_slice(&0u16.to_le_bytes());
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
        "mchyper-aot-manifest-{tag}-{}-{nanos}",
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
    assert!(
        is_valid_object_magic(bytes),
        "{context}: invalid object magic {:02x?}",
        &bytes[..bytes.len().min(4)]
    );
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

#[test]
fn synthetic_4jar_manifest_suppression_corruption_and_invalidation() {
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

    let req = PackAotRequest {
        jar_paths: vec![jar_c.clone(), jar_a.clone(), jar_d.clone(), jar_b.clone()],
        cache_dir: cache_dir.clone(),
        map_hash: [7u8; 32],
        suppressed_classes: BTreeSet::from(["PerfMixin".to_string()]),
        threads: 4,
    };

    let (cold_summary, cold_manifest) =
        compile_pack_with_manifest(&req).expect("cold compile_pack_with_manifest");
    assert_eq!(cold_summary.jars_processed, 4);
    assert_eq!(cold_summary.jars_compiled_cold, 4);
    assert_eq!(cold_summary.jars_cache_hit, 0);
    assert_eq!(cold_summary.classes_suppressed, 1);
    assert_eq!(cold_summary.methods_compiled, 8);
    assert_eq!(cold_manifest.len(), 8);
    assert!(!cold_manifest.is_empty());
    assert_eq!(cold_manifest.jars_indexed(), 4);

    let manifest_path = cache_dir.join("manifest.mchaot");
    let manifest_bytes = std::fs::read(&manifest_path).expect("read manifest.mchaot");
    assert!(
        manifest_bytes.starts_with(b"MCHAOT01"),
        "manifest must start with MCHAOT01 magic"
    );

    let expected = [
        ("jar_a.jar", "synthetic/GameplayA"),
        ("jar_b.jar", "synthetic/GameplayB"),
        ("jar_c.jar", "synthetic/GameplayC"),
        ("jar_d.jar", "synthetic/GameplayD"),
    ];
    for (jar_name, class_name) in expected {
        for method in ["val", "add"] {
            let entry = cold_manifest
                .lookup(class_name, method)
                .unwrap_or_else(|| panic!("missing manifest entry {class_name}.{method}"));
            assert_eq!(entry.jar_name, jar_name);
            assert_eq!(entry.class_name, class_name);
            assert_eq!(entry.method_name, method);
            assert_ne!(entry.shape_hash, [0u8; 8]);
            assert!(!entry.symbol_name.is_empty());
            let obj_path = Path::new(&entry.object_file);
            assert!(obj_path.is_file(), "object file missing: {}", entry.object_file);
            let obj_bytes = std::fs::read(obj_path).expect("read .o file");
            assert_host_object_magic(&obj_bytes, &entry.symbol_name);
            assert!(
                contains_subslice(&obj_bytes, entry.symbol_name.as_bytes()),
                ".o must contain symbol {}",
                entry.symbol_name
            );
        }
    }

    assert!(
        cold_manifest.lookup("synthetic/PerfMixin", "val").is_none(),
        "suppressed PerfMixin.val must never appear in manifest"
    );
    assert!(
        cold_manifest.lookup("synthetic/PerfMixin", "add").is_none(),
        "suppressed PerfMixin.add must never appear in manifest"
    );
    assert!(
        cold_manifest.lookup("synthetic.PerfMixin", "val").is_none(),
        "dotted suppressed PerfMixin.val must never appear in manifest"
    );

    // Warm run: all 4 jars hit cache, manifest round-trips identically, O(1) lookup < 1 ms.
    let (warm_summary, warm_manifest) =
        compile_pack_with_manifest(&req).expect("warm compile_pack_with_manifest");
    assert_eq!(warm_summary.jars_processed, 4);
    assert_eq!(warm_summary.jars_cache_hit, 4);
    assert_eq!(warm_summary.jars_compiled_cold, 0);
    assert_eq!(warm_manifest.entries(), cold_manifest.entries());
    assert_eq!(warm_manifest, cold_manifest);

    let lookup_start = Instant::now();
    for _ in 0..100 {
        for (_, class_name) in expected {
            assert!(warm_manifest.lookup(class_name, "val").is_some());
            assert!(warm_manifest.lookup(class_name, "add").is_some());
        }
    }
    let lookup_us = lookup_start.elapsed().as_micros();
    assert!(
        lookup_us < 1_000,
        "800 O(1) manifest lookups took {lookup_us} us (want < 1000 us)"
    );

    // Corrupt manifest.mchaot (truncated + garbage) -> load fails closed cleanly,
    // and compile_pack_with_manifest rebuilds cleanly without panicking or recompiling .o.
    std::fs::write(&manifest_path, b"MCHAOT01truncated").expect("corrupt truncated manifest");
    assert!(
        AotSymbolManifest::load_from_file(&manifest_path).is_err(),
        "truncated manifest must fail closed"
    );
    std::fs::write(&manifest_path, b"CORRUPT_GARBAGE_BYTES_0000").expect("corrupt garbage manifest");
    assert!(
        AotSymbolManifest::load_from_file(&manifest_path).is_err(),
        "garbage manifest must fail closed"
    );

    let (rebuilt_summary, rebuilt_manifest) =
        compile_pack_with_manifest(&req).expect("rebuild manifest after corruption");
    assert_eq!(rebuilt_summary.jars_cache_hit, 4);
    assert_eq!(rebuilt_summary.jars_compiled_cold, 0);
    assert_eq!(rebuilt_manifest.entries(), cold_manifest.entries());
    let loaded_after_rebuild =
        AotSymbolManifest::load_from_file(&manifest_path).expect("rebuilt manifest loads");
    assert_eq!(loaded_after_rebuild.entries(), cold_manifest.entries());

    // Changing suppressed_classes invalidates and updates manifest cleanly.
    let mut req2 = req.clone();
    req2.suppressed_classes.insert("GameplayB".to_string());
    let (inv_summary, inv_manifest) =
        compile_pack_with_manifest(&req2).expect("compile after suppression change");
    assert_eq!(inv_summary.jars_processed, 4);
    assert_eq!(inv_summary.jars_compiled_cold, 4);
    assert_eq!(inv_summary.classes_suppressed, 2);
    assert_eq!(inv_summary.methods_compiled, 6);
    assert_eq!(inv_manifest.len(), 6);
    assert_eq!(inv_manifest.jars_indexed(), 4);
    assert!(inv_manifest.lookup("synthetic/GameplayB", "val").is_none());
    assert!(inv_manifest.lookup("synthetic/GameplayB", "add").is_none());
    assert!(inv_manifest.lookup("synthetic/PerfMixin", "val").is_none());
    assert!(inv_manifest.lookup("synthetic/GameplayA", "val").is_some());

    // Warm run under req2 hits disk cache and preserves updated manifest.
    let (warm2_summary, warm2_manifest) =
        compile_pack_with_manifest(&req2).expect("warm after suppression change");
    assert_eq!(warm2_summary.jars_cache_hit, 4);
    assert_eq!(warm2_manifest.entries(), inv_manifest.entries());

    // Switching back to req (whose .o + .syms are still cached, while manifest.mchaot
    // currently holds req2) detects pack_hash mismatch and updates manifest cleanly.
    let (restored_summary, restored_manifest) =
        compile_pack_with_manifest(&req).expect("restore original manifest from cached sidecars");
    assert_eq!(restored_summary.jars_cache_hit, 4);
    assert_eq!(restored_manifest.entries(), cold_manifest.entries());

    println!(
        "synthetic_manifest_proof: symbols={} warm_hits={} lookup_800_us={lookup_us}",
        warm_manifest.len(),
        warm_summary.jars_cache_hit
    );
    let cleanup = std::fs::remove_dir_all(&base);
    assert!(cleanup.is_ok(), "cleanup temp case dir");
}

#[test]
fn real_atm10_64_jar_parallel_manifest_proof() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real 64-jar manifest proof");
        return;
    }

    let mut jars: Vec<PathBuf> = Vec::new();
    let mut fallback_jars: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(mods_dir).expect("read ATM10 mods dir") {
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
        fallback_jars.push(path.clone());
        if (50_000..=3_000_000).contains(&size) {
            jars.push(path);
        }
    }
    if jars.len() < 64 {
        jars = fallback_jars;
    }
    jars.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });
    assert!(
        jars.len() >= 64,
        "ATM10 jars available: {} (need >= 64)",
        jars.len()
    );
    jars.truncate(64);

    let base = temp_case("atm10-64");
    let cache_dir = base.join("cache");
    let req = PackAotRequest {
        jar_paths: jars,
        cache_dir,
        map_hash: sha256(b"atm10-64jar-manifest-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 0,
    };

    let (cold_summary, cold_manifest) =
        compile_pack_with_manifest(&req).expect("cold 64-jar compile_pack_with_manifest");
    assert_eq!(cold_summary.jars_processed, 64);
    assert_eq!(cold_summary.jars_compiled_cold, 64);
    assert_eq!(cold_manifest.jars_indexed(), 64);
    assert!(
        cold_manifest.len() >= 20_000,
        "indexed {} symbols (want >= 20_000)",
        cold_manifest.len()
    );

    let (warm_summary, warm_manifest) =
        compile_pack_with_manifest(&req).expect("warm 64-jar compile_pack_with_manifest");
    assert_eq!(warm_summary.jars_processed, 64);
    assert_eq!(warm_summary.jars_cache_hit, 64);
    assert_eq!(warm_summary.jars_compiled_cold, 0);
    assert!(
        warm_summary.elapsed_ms < 250,
        "warm 64-jar manifest run took {} ms (want < 250 ms)",
        warm_summary.elapsed_ms
    );
    assert_eq!(warm_manifest.entries(), cold_manifest.entries());

    // Verify O(1) lookup succeeds on real indexed symbols across the pack.
    let total = warm_manifest.len();
    for idx in [0, total / 4, total / 2, (total * 3) / 4, total - 1] {
        let sample = &warm_manifest.entries()[idx];
        let hit = warm_manifest
            .lookup(&sample.class_name, &sample.method_name)
            .expect("indexed real symbol must resolve");
        assert_eq!(hit, sample);
        let obj_bytes = std::fs::read(&hit.object_file).expect("read real .o file");
        assert_host_object_magic(&obj_bytes, &hit.symbol_name);
    }

    println!(
        "atm10_64jar_manifest: jars=64 symbols={} o_bytes={} cold_ms={} warm_ms={} cache_hits=64",
        cold_manifest.len(),
        cold_summary.total_object_bytes,
        cold_summary.elapsed_ms,
        warm_summary.elapsed_ms
    );
    let cleanup = std::fs::remove_dir_all(&base);
    assert!(cleanup.is_ok(), "cleanup temp case dir");
}
