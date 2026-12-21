//! Phase 21 Wave 21A proof: Fast Cold Pack AOT
//! - Giant-Method Budget Guard (`max_insts_per_method`, `max_blocks_per_method`)
//! - Fast-tier Cranelift `opt_level = "none"` vs `"speed"` + policy cache invalidation
//! - Largest-Jar-First parallel scheduling with deterministic alphabetical `per_jar` output
//! - Real ATM10 fast-cold benchmark hook (Linux build server only, skips gracefully on Windows)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mchyper_aot::object_aot::{
    AotObjectCompiler, ColdCompilePolicy, PackAotRequest, compile_pack_with_manifest_policy,
    compile_pack_with_manifest_policy_timed, is_valid_object_magic,
};
use mchyper_ir::sha256::sha256;
use mchyper_ir::{IrFunc, IrInst, IrOp, IrType, ShapeHash};

// ------------------------------------------------------- synthetic bytecode + jar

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

fn code_attribute(code: &[u8], max_stack: u16, max_locals: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&max_stack.to_be_bytes());
    body.extend_from_slice(&max_locals.to_be_bytes());
    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body
}

/// Builds a class with `val()I`, `add(II)I`, and optionally a synthetic
/// `<clinit>()V` containing `giant_iters` repeated `iconst_1; iadd` pairs
/// (lifting to `> 2 * giant_iters` IR instructions).
fn build_class(class_name: &str, value: i32, giant_iters: Option<usize>) -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class(class_name);
    let super_idx = cp.class("java/lang/Object");
    let int_idx = cp.integer(value);
    let code_idx = cp.utf8("Code");
    let val_name = cp.utf8("val");
    let val_desc = cp.utf8("()I");
    let add_name = cp.utf8("add");
    let add_desc = cp.utf8("(II)I");
    let clinit_name = cp.utf8("<clinit>");
    let clinit_desc = cp.utf8("()V");

    let mut val_code: Vec<u8> = Vec::new();
    if int_idx <= 255 {
        val_code.extend_from_slice(&[0x12, int_idx as u8]);
    } else {
        val_code.push(0x13);
        val_code.extend_from_slice(&int_idx.to_be_bytes());
    }
    val_code.extend_from_slice(&[0x05, 0x68, 0xac]); // iconst_2; imul; ireturn
    let val_attr = code_attribute(&val_code, 4, 1);

    let add_code: Vec<u8> = vec![0x15, 0, 0x15, 1, 0x60, 0xac]; // iload_0; iload_1; iadd; ireturn
    let add_attr = code_attribute(&add_code, 4, 2);

    let mut methods: Vec<(u16, u16, Vec<u8>)> = vec![
        (val_name, val_desc, val_attr),
        (add_name, add_desc, add_attr),
    ];

    if let Some(iters) = giant_iters {
        let mut clinit_code = Vec::with_capacity(1 + iters * 2 + 2);
        clinit_code.push(0x03); // iconst_0
        for _ in 0..iters {
            clinit_code.push(0x04); // iconst_1
            clinit_code.push(0x60); // iadd
        }
        clinit_code.push(0x57); // pop
        clinit_code.push(0xb1); // return
        let clinit_attr = code_attribute(&clinit_code, 4, 1);
        methods.push((clinit_name, clinit_desc, clinit_attr));
    }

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
    out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
    for (name_idx, desc_idx, body) in &methods {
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
        "mchyper-fast-cold-{tag}-{}-{nanos}",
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

fn make_giant_ir_func(name: &str, inst_count: usize) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([7; 8]));
    let entry = func.add_block();
    let one = func.alloc_value();
    assert!(func.push_inst(
        entry,
        IrInst::new(Some(one), IrType::I32, IrOp::ConstI32(1))
    ));
    let mut acc = one;
    while func.inst_count() + 1 < inst_count {
        let next = func.alloc_value();
        assert!(func.push_inst(
            entry,
            IrInst::new(Some(next), IrType::I32, IrOp::Add(acc, one))
        ));
        acc = next;
    }
    assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(acc))));
    func
}

fn make_many_block_ir_func(name: &str, block_count: usize) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([8; 8]));
    let mut blocks = Vec::with_capacity(block_count);
    for _ in 0..block_count {
        blocks.push(func.add_block());
    }
    let val = func.alloc_value();
    assert!(func.push_inst(
        blocks[0],
        IrInst::new(Some(val), IrType::I32, IrOp::ConstI32(42))
    ));
    for i in 0..block_count - 1 {
        assert!(func.push_inst(
            blocks[i],
            IrInst::new(None, IrType::Void, IrOp::Jump(blocks[i + 1]))
        ));
    }
    assert!(func.push_inst(
        blocks[block_count - 1],
        IrInst::new(None, IrType::Void, IrOp::Ret(val))
    ));
    func
}

fn make_normal_ir_func(name: &str, value: i32) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([3; 8]));
    let entry = func.add_block();
    let a = func.alloc_value();
    let b = func.alloc_value();
    let sum = func.alloc_value();
    assert!(func.push_inst(
        entry,
        IrInst::new(Some(a), IrType::I32, IrOp::ConstI32(value))
    ));
    assert!(func.push_inst(
        entry,
        IrInst::new(Some(b), IrType::I32, IrOp::ConstI32(10))
    ));
    assert!(func.push_inst(
        entry,
        IrInst::new(Some(sum), IrType::I32, IrOp::Add(a, b))
    ));
    assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(sum))));
    func
}

#[test]
fn synthetic_giant_method_guard_and_policy_cache_invalidation_proof() {
    // Part A: Direct IrFunc guard (3,500 insts + 300 blocks + normal functions)
    let giant_ir = make_giant_ir_func("synthetic/Table.<clinit>", 3_500);
    assert_eq!(giant_ir.inst_count(), 3_500);
    let many_blocks_ir = make_many_block_ir_func("synthetic/Table.jump_chain", 300);
    assert_eq!(many_blocks_ir.blocks.len(), 300);
    let normal_a = make_normal_ir_func("synthetic/Table.alpha", 11);
    let normal_b = make_normal_ir_func("synthetic/Table.beta", 22);

    let compiler = AotObjectCompiler::new();
    let batch = [
        ("synthetic/Table.<clinit>", &giant_ir, 0usize),
        ("synthetic/Table.jump_chain", &many_blocks_ir, 0usize),
        ("synthetic/Table.alpha", &normal_a, 0usize),
        ("synthetic/Table.beta", &normal_b, 0usize),
    ];
    let t_direct = Instant::now();
    let (direct_bytes, direct_emitted, direct_guarded) = compiler
        .compile_batch_with_policy("giant_guard_direct", &batch, &ColdCompilePolicy::default())
        .expect("compile_batch_with_policy skips giant IR cleanly");
    let direct_ms = t_direct.elapsed().as_millis();
    assert!(is_valid_object_magic(&direct_bytes));
    assert_eq!(direct_emitted, 2, "only the 2 normal functions emit");
    assert_eq!(
        direct_guarded, 2,
        "3,500-inst and 300-block methods both guarded"
    );
    let direct_budget_ms: u128 = if cfg!(debug_assertions) { 500 } else { 50 };
    assert!(
        direct_ms < direct_budget_ms,
        "direct giant-method guard took {direct_ms} ms (want < {direct_budget_ms} ms)"
    );
    assert!(contains_subslice(&direct_bytes, b"Table_alpha"));
    assert!(contains_subslice(&direct_bytes, b"Table_beta"));
    assert!(!contains_subslice(&direct_bytes, b"clinit"));
    assert!(!contains_subslice(&direct_bytes, b"jump_chain"));

    // Part B: Synthetic jar with a giant <clinit>()V (>3,500 lifted IR ops) + normal methods
    let base = temp_case("giant-guard");
    let mods = base.join("mods");
    std::fs::create_dir_all(&mods).expect("create mods dir");
    let cache_dir = base.join("cache");
    let jar_path = mods.join("giant_mod.jar");
    let class_bytes = build_class("synthetic/GiantTable", 42, Some(1_800));
    std::fs::write(
        &jar_path,
        build_jar(&[("synthetic/GiantTable.class", &class_bytes)]),
    )
    .expect("write synthetic jar");

    let req = PackAotRequest {
        jar_paths: vec![jar_path],
        cache_dir,
        map_hash: sha256(b"phase21-giant-method-guard-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 2,
    };

    let policy_default = ColdCompilePolicy::default();
    assert_eq!(policy_default.max_insts_per_method, 2_500);
    assert_eq!(policy_default.max_blocks_per_method, 256);
    assert!(policy_default.fast_opt_level);

    let (cold_summary, cold_manifest) =
        compile_pack_with_manifest_policy(&req, &policy_default)
            .expect("cold compile_pack_with_manifest_policy");
    assert_eq!(cold_summary.jars_processed, 1);
    assert_eq!(cold_summary.jars_compiled_cold, 1);
    assert_eq!(cold_summary.jars_cache_hit, 0);
    assert_eq!(cold_summary.methods_compiled, 2, "val + add compiled");
    assert_eq!(
        cold_summary.methods_guarded_oversize, 1,
        "giant <clinit> guarded"
    );
    assert!(
        cold_summary.elapsed_ms < 50,
        "synthetic jar cold compile with giant guard took {} ms (want < 50 ms)",
        cold_summary.elapsed_ms
    );
    assert_eq!(cold_manifest.len(), 2);
    assert!(cold_manifest.lookup("synthetic/GiantTable", "val").is_some());
    assert!(cold_manifest.lookup("synthetic/GiantTable", "add").is_some());
    assert!(
        cold_manifest
            .lookup("synthetic/GiantTable", "<clinit>")
            .is_none(),
        "guarded <clinit> must not appear in native manifest"
    );
    let obj_bytes =
        std::fs::read(&cold_summary.per_jar[0].object_path).expect("read cached .o");
    assert!(is_valid_object_magic(&obj_bytes));
    assert!(contains_subslice(&obj_bytes, b"GiantTable_val"));
    assert!(contains_subslice(&obj_bytes, b"GiantTable_add"));
    assert!(!contains_subslice(&obj_bytes, b"clinit"));

    // Second run: 100% warm cache hit, preserving guarded count & manifest.
    let (warm_summary, warm_manifest) =
        compile_pack_with_manifest_policy(&req, &policy_default)
            .expect("warm compile_pack_with_manifest_policy");
    assert_eq!(warm_summary.jars_cache_hit, 1);
    assert_eq!(warm_summary.jars_compiled_cold, 0);
    assert_eq!(warm_summary.methods_compiled, 2);
    assert_eq!(warm_summary.methods_guarded_oversize, 1);
    assert_eq!(warm_manifest, cold_manifest);

    // Switching policy (higher instruction cap + opt_level="speed") invalidates cleanly.
    let policy_speed = ColdCompilePolicy {
        max_insts_per_method: 5_000,
        max_blocks_per_method: 256,
        fast_opt_level: false,
    };
    let (speed_summary, speed_manifest) =
        compile_pack_with_manifest_policy(&req, &policy_speed)
            .expect("compile_pack_with_manifest_policy under speed policy");
    assert_eq!(speed_summary.jars_compiled_cold, 1, "policy change invalidates cache");
    assert_eq!(speed_summary.jars_cache_hit, 0);
    assert_eq!(speed_summary.methods_guarded_oversize, 0);
    assert_eq!(speed_summary.methods_compiled, 3);
    assert_eq!(speed_manifest.len(), 3);
    assert!(
        speed_manifest
            .lookup("synthetic/GiantTable", "<clinit>")
            .is_some()
    );
    let speed_obj =
        std::fs::read(&speed_summary.per_jar[0].object_path).expect("read speed .o");
    assert!(is_valid_object_magic(&speed_obj));

    // Switching back to default policy restores original cached .o + manifest.
    let (restored_summary, restored_manifest) =
        compile_pack_with_manifest_policy(&req, &policy_default)
            .expect("restore default policy cache");
    assert_eq!(restored_summary.jars_cache_hit, 1);
    assert_eq!(restored_summary.methods_guarded_oversize, 1);
    assert_eq!(restored_manifest, cold_manifest);

    println!(
        "synthetic_giant_guard: direct_ms={} jar_cold_ms={} warm_ms={} guarded={} compiled={}",
        direct_ms,
        cold_summary.elapsed_ms,
        warm_summary.elapsed_ms,
        cold_summary.methods_guarded_oversize,
        cold_summary.methods_compiled
    );
    let _cleanup = std::fs::remove_dir_all(&base);
}

#[test]
fn largest_jar_first_8_jar_deterministic_ordering_proof() {
    let base = temp_case("ljf-8");
    let mods = base.join("mods");
    std::fs::create_dir_all(&mods).expect("create mods dir");

    // Deliberately make alphabetically-late jars much larger than
    // alphabetically-early jars so size-desc order != filename order.
    let specs = [
        ("alpha_tiny.jar", "synthetic/Alpha", 1usize),
        ("bravo_small.jar", "synthetic/Bravo", 2usize),
        ("charlie_mid.jar", "synthetic/Charlie", 8usize),
        ("delta_big.jar", "synthetic/Delta", 24usize),
        ("echo_tiny.jar", "synthetic/Echo", 1usize),
        ("foxtrot_mid.jar", "synthetic/Foxtrot", 12usize),
        ("golf_huge.jar", "synthetic/Golf", 48usize),
        ("hotel_giant.jar", "synthetic/Hotel", 64usize),
    ];

    let mut paths: Vec<PathBuf> = Vec::with_capacity(specs.len());
    let mut expected_total_methods = 0usize;
    for (jar_name, class_prefix, class_count) in specs {
        let mut built_classes: Vec<(String, Vec<u8>)> = Vec::with_capacity(class_count);
        for i in 0..class_count {
            let cname = format!("{class_prefix}_{i}");
            let bytes = build_class(&cname, (i + 1) as i32, None);
            built_classes.push((format!("{cname}.class"), bytes));
            expected_total_methods += 2;
        }
        let refs: Vec<(&str, &[u8])> = built_classes
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        let jar_path = mods.join(jar_name);
        std::fs::write(&jar_path, build_jar(&refs)).expect("write synthetic jar");
        paths.push(jar_path);
    }

    // Pass jar_paths in scrambled order to multi-threaded run.
    let scrambled = vec![
        paths[3].clone(),
        paths[0].clone(),
        paths[7].clone(),
        paths[2].clone(),
        paths[5].clone(),
        paths[1].clone(),
        paths[6].clone(),
        paths[4].clone(),
    ];
    let cache_par = base.join("cache-par");
    let req_par = PackAotRequest {
        jar_paths: scrambled.clone(),
        cache_dir: cache_par,
        map_hash: sha256(b"phase21-ljf-8-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 4,
    };
    let (par_cold, par_manifest) =
        compile_pack_with_manifest_policy(&req_par, &ColdCompilePolicy::default())
            .expect("parallel 8-jar LJF compile");
    assert_eq!(par_cold.jars_processed, 8);
    assert_eq!(par_cold.jars_compiled_cold, 8);
    assert_eq!(par_cold.methods_compiled, expected_total_methods);
    assert_eq!(par_manifest.len(), expected_total_methods);

    let names: Vec<&str> = par_cold
        .per_jar
        .iter()
        .map(|r| r.jar_name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "alpha_tiny.jar",
            "bravo_small.jar",
            "charlie_mid.jar",
            "delta_big.jar",
            "echo_tiny.jar",
            "foxtrot_mid.jar",
            "golf_huge.jar",
            "hotel_giant.jar",
        ],
        "per_jar must always return sorted alphabetically by filename"
    );
    for receipt in &par_cold.per_jar {
        let obj = std::fs::read(&receipt.object_path).expect("read .o");
        assert!(is_valid_object_magic(&obj));
    }

    // Warm parallel run hits all 8 jars cleanly.
    let (par_warm, par_warm_manifest) =
        compile_pack_with_manifest_policy(&req_par, &ColdCompilePolicy::default())
            .expect("warm parallel 8-jar");
    assert_eq!(par_warm.jars_cache_hit, 8);
    assert_eq!(par_warm.jars_compiled_cold, 0);
    assert_eq!(par_warm_manifest, par_manifest);

    // Single-threaded run produces identical manifest symbols and counts.
    let cache_seq = base.join("cache-seq");
    let req_seq = PackAotRequest {
        jar_paths: scrambled,
        cache_dir: cache_seq,
        map_hash: sha256(b"phase21-ljf-8-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 1,
    };
    let (seq_cold, seq_manifest) =
        compile_pack_with_manifest_policy(&req_seq, &ColdCompilePolicy::default())
            .expect("sequential 8-jar");
    assert_eq!(seq_cold.methods_compiled, par_cold.methods_compiled);
    assert_eq!(seq_manifest.len(), par_manifest.len());
    let seq_names: Vec<&str> = seq_cold
        .per_jar
        .iter()
        .map(|r| r.jar_name.as_str())
        .collect();
    assert_eq!(seq_names, names);

    println!(
        "largest_jar_first_8: jars=8 methods={} par_cold_ms={} par_warm_ms={}",
        par_cold.methods_compiled, par_cold.elapsed_ms, par_warm.elapsed_ms
    );
    let _cleanup = std::fs::remove_dir_all(&base);
}

#[test]
fn real_atm10_fast_cold_aot_benchmark_hook() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real ATM10 fast-cold benchmark hook");
        return;
    }

    let mut jars: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(mods_dir).expect("read ATM10 mods dir") {
        let entry = entry.expect("mods dir entry");
        let path = entry.path();
        let is_jar = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"));
        if is_jar {
            jars.push(path);
        }
    }
    jars.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default();
        let bn = b.file_name().unwrap_or_default();
        an.cmp(bn).then_with(|| a.cmp(b))
    });

    let full_468 = std::env::var("MCHYPER_FAST_468_AOT").as_deref() == Ok("1");
    if !full_468 {
        jars.truncate(32);
    }
    assert!(!jars.is_empty(), "ATM10 mods dir has no jars");

    let base = temp_case("atm10-fast-cold");
    let cache_dir = base.join("cache");
    let req = PackAotRequest {
        jar_paths: jars.clone(),
        cache_dir,
        map_hash: sha256(b"atm10-fast-cold-aot-phase21-v1"),
        suppressed_classes: BTreeSet::new(),
        threads: 0,
    };

    let policy = ColdCompilePolicy::default();
    let (cold_summary, cold_manifest, cold_timings) =
        compile_pack_with_manifest_policy_timed(&req, &policy)
            .expect("cold ATM10 compile_pack_with_manifest_policy");
    assert_eq!(cold_summary.jars_processed, jars.len());
    assert_eq!(cold_summary.jars_compiled_cold, jars.len());
    assert!(!cold_manifest.is_empty());
    assert!(cold_summary.total_object_bytes > 0);

    let (warm_summary, warm_manifest) =
        compile_pack_with_manifest_policy(&req, &policy)
            .expect("warm ATM10 compile_pack_with_manifest_policy");
    assert_eq!(warm_summary.jars_cache_hit, jars.len());
    assert_eq!(warm_summary.jars_compiled_cold, 0);
    assert_eq!(warm_manifest, cold_manifest);

    let mut ranked: Vec<(usize, u64)> = cold_summary
        .per_jar
        .iter()
        .enumerate()
        .map(|(i, r)| (i, r.elapsed_ms))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (rank, &(idx, elapsed_ms)) in ranked.iter().take(5).enumerate() {
        let receipt = &cold_summary.per_jar[idx];
        let timing = &cold_timings[idx].timing;
        println!(
            "atm10_slowest[{rank}]: jar={} methods={} guarded={} elapsed_ms={} lift_ms={} codegen_ms={} emit_ms={} max_method_us={} restarts={} o_bytes={}",
            receipt.jar_name,
            receipt.methods_compiled,
            receipt.methods_guarded_oversize,
            elapsed_ms,
            timing.lift_ms,
            timing.codegen_ms,
            timing.emit_ms,
            timing.max_method_us,
            timing.restarts,
            receipt.object_bytes,
        );
    }
    for entry in &cold_timings {
        assert_eq!(
            entry.timing.restarts, 0,
            "jar {} restarted {} times",
            entry.jar_name, entry.timing.restarts
        );
    }

    println!(
        "atm10_fast_cold_aot: jars={} symbols={} guarded={} o_bytes={} cold_ms={} warm_ms={} cache_hits={}",
        cold_summary.jars_processed,
        cold_manifest.len(),
        cold_summary.methods_guarded_oversize,
        cold_summary.total_object_bytes,
        cold_summary.elapsed_ms,
        warm_summary.elapsed_ms,
        warm_summary.jars_cache_hit,
    );
    let _cleanup = std::fs::remove_dir_all(&base);
}

fn make_pathological_200_block_1200_inst_func(name: &str) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([9; 8]));
    let mut blocks = Vec::with_capacity(200);
    for _ in 0..200 {
        blocks.push(func.add_block());
    }
    let acc = func.alloc_value();
    let iter = func.alloc_value();
    let limit = func.alloc_value();
    let one = func.alloc_value();

    // Block 0: 14 insts (4 loop-carried setup + 9 local arithmetic + Jump(1))
    assert!(func.push_inst(blocks[0], IrInst::new(Some(acc), IrType::I32, IrOp::ConstI32(0))));
    assert!(func.push_inst(blocks[0], IrInst::new(Some(iter), IrType::I32, IrOp::ConstI32(0))));
    assert!(func.push_inst(blocks[0], IrInst::new(Some(limit), IrType::I32, IrOp::ConstI32(10))));
    assert!(func.push_inst(blocks[0], IrInst::new(Some(one), IrType::I32, IrOp::ConstI32(1))));
    let mut local_seed = func.alloc_value();
    assert!(func.push_inst(blocks[0], IrInst::new(Some(local_seed), IrType::I32, IrOp::ConstI32(5))));
    for _ in 0..8 {
        let next = func.alloc_value();
        assert!(func.push_inst(blocks[0], IrInst::new(Some(next), IrType::I32, IrOp::Add(local_seed, one))));
        local_seed = next;
    }
    assert!(func.push_inst(blocks[0], IrInst::new(None, IrType::Void, IrOp::Jump(blocks[1]))));

    // Block 1: loop header (2 insts)
    let cond = func.alloc_value();
    assert!(func.push_inst(blocks[1], IrInst::new(Some(cond), IrType::Bool, IrOp::Lt(iter, limit))));
    assert!(func.push_inst(
        blocks[1],
        IrInst::new(
            None,
            IrType::Void,
            IrOp::BranchIf {
                cond,
                then_block: blocks[2],
                else_block: blocks[199],
            },
        ),
    ));

    // Blocks 2..=197: 196 blocks * 6 insts = 1,176 insts (5 block-local values + loop-carried acc + Jump)
    for b in 2..=197 {
        let c1 = func.alloc_value();
        let c2 = func.alloc_value();
        let t1 = func.alloc_value();
        let t2 = func.alloc_value();
        assert!(func.push_inst(blocks[b], IrInst::new(Some(c1), IrType::I32, IrOp::ConstI32(b as i32))));
        assert!(func.push_inst(blocks[b], IrInst::new(Some(c2), IrType::I32, IrOp::ConstI32(3))));
        assert!(func.push_inst(blocks[b], IrInst::new(Some(t1), IrType::I32, IrOp::Add(c1, c2))));
        assert!(func.push_inst(blocks[b], IrInst::new(Some(t2), IrType::I32, IrOp::Mul(t1, c2))));
        assert!(func.push_inst(blocks[b], IrInst::new(Some(acc), IrType::I32, IrOp::Add(acc, t2))));
        assert!(func.push_inst(blocks[b], IrInst::new(None, IrType::Void, IrOp::Jump(blocks[b + 1]))));
    }

    // Block 198: latch (7 insts): local values + update acc & iter + back-edge to Block 1
    let c1 = func.alloc_value();
    let c2 = func.alloc_value();
    let t1 = func.alloc_value();
    let t2 = func.alloc_value();
    assert!(func.push_inst(blocks[198], IrInst::new(Some(c1), IrType::I32, IrOp::ConstI32(198))));
    assert!(func.push_inst(blocks[198], IrInst::new(Some(c2), IrType::I32, IrOp::ConstI32(7))));
    assert!(func.push_inst(blocks[198], IrInst::new(Some(t1), IrType::I32, IrOp::Add(c1, c2))));
    assert!(func.push_inst(blocks[198], IrInst::new(Some(t2), IrType::I32, IrOp::Mul(t1, c2))));
    assert!(func.push_inst(blocks[198], IrInst::new(Some(acc), IrType::I32, IrOp::Add(acc, t2))));
    assert!(func.push_inst(blocks[198], IrInst::new(Some(iter), IrType::I32, IrOp::Add(iter, one))));
    assert!(func.push_inst(blocks[198], IrInst::new(None, IrType::Void, IrOp::Jump(blocks[1]))));

    // Block 199: exit (1 inst) -> total 14 + 2 + 1176 + 7 + 1 = 1200 insts
    assert!(func.push_inst(blocks[199], IrInst::new(None, IrType::Void, IrOp::Ret(acc))));
    func
}

#[test]
fn synthetic_pathological_200_block_1200_inst_ssa_stress_test() {
    let func = make_pathological_200_block_1200_inst_func("synthetic/Stress.loop200");
    assert_eq!(func.blocks.len(), 200);
    assert_eq!(func.inst_count(), 1_200);

    let compiler = AotObjectCompiler::new();
    let batch = [("synthetic/Stress.loop200", &func, 0usize)];
    let started = Instant::now();
    let (bytes, emitted, guarded, timing) = compiler
        .compile_batch_with_policy_timed("stress_200_1200", &batch, &ColdCompilePolicy::default())
        .expect("compile 200-block/1200-inst function");
    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "stress_200_1200: elapsed_ms={} codegen_ms={} emit_ms={} max_method_us={} emitted={} guarded={} o_bytes={}",
        elapsed_ms,
        timing.codegen_ms,
        timing.emit_ms,
        timing.max_method_us,
        emitted,
        guarded,
        bytes.len()
    );
    assert_eq!(emitted, 1);
    assert_eq!(guarded, 0);
    assert_eq!(timing.restarts, 0);
    assert!(is_valid_object_magic(&bytes));
    let stress_budget_ms: u128 = if cfg!(debug_assertions) { 500 } else { 50 };
    assert!(
        elapsed_ms < stress_budget_ms,
        "200-block/1200-inst SSA stress compile took {elapsed_ms} ms (want < {stress_budget_ms} ms)"
    );
}

#[test]
fn synthetic_5000_function_single_jar_throughput_test() {
    let funcs: Vec<(String, IrFunc)> = (0..5_000i32)
        .map(|i| {
            let name = format!("synthetic/Mod_{}.fn_{i}", i / 32);
            let func = make_normal_ir_func(&name, i);
            (name, func)
        })
        .collect();
    let batch: Vec<(&str, &IrFunc, usize)> = funcs
        .iter()
        .map(|(n, f)| (n.as_str(), f, 0usize))
        .collect();
    let compiler = AotObjectCompiler::new();
    let started = Instant::now();
    let (bytes, emitted, guarded, timing) = compiler
        .compile_batch_with_policy_timed("throughput_5k", &batch, &ColdCompilePolicy::default())
        .expect("compile 5,000 functions into one object");
    let total_ms = started.elapsed().as_millis();
    println!(
        "throughput_5k: codegen_ms={} emit_ms={} total_ms={} max_method_us={} o_bytes={}",
        timing.codegen_ms,
        timing.emit_ms,
        total_ms,
        timing.max_method_us,
        bytes.len()
    );
    assert_eq!(emitted, 5_000);
    assert_eq!(guarded, 0);
    assert_eq!(timing.restarts, 0);
    assert!(is_valid_object_magic(&bytes));
    let budget_ms: u128 = if cfg!(debug_assertions) { 5_000 } else { 1_000 };
    assert!(
        total_ms < budget_ms,
        "5,000-fn single-jar compile took {total_ms} ms (budget < {budget_ms} ms)"
    );
}

fn make_entry_backedge_verifier_fail_ir_func(name: &str) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([0x5a; 8]));
    let b0 = func.add_block();
    let b1 = func.add_block();
    let cond = func.alloc_value();
    let ret_val = func.alloc_value();
    assert!(func.push_inst(
        b0,
        IrInst::new(Some(cond), IrType::Bool, IrOp::ConstBool(false))
    ));
    assert!(func.push_inst(
        b0,
        IrInst::new(
            None,
            IrType::Void,
            IrOp::BranchIf {
                cond,
                then_block: b0, // Cranelift verifier forbids branching to entry block
                else_block: b1,
            },
        )
    ));
    assert!(func.push_inst(
        b1,
        IrInst::new(Some(ret_val), IrType::I32, IrOp::ConstI32(1))
    ));
    assert!(func.push_inst(b1, IrInst::new(None, IrType::Void, IrOp::Ret(ret_val))));
    func
}

fn make_hook_call_ir_func(name: &str, seed: i32) -> IrFunc {
    let mut func = IrFunc::new(name, IrType::I32, ShapeHash::new([0x4c; 8]));
    let entry = func.add_block();
    let arg = func.alloc_value();
    let res = func.alloc_value();
    assert!(func.push_inst(
        entry,
        IrInst::new(Some(arg), IrType::I32, IrOp::ConstI32(seed))
    ));
    assert!(func.push_inst(
        entry,
        IrInst::new(
            Some(res),
            IrType::I32,
            IrOp::CallHost {
                hook_id: 42,
                arg0: Some(arg),
                arg1: None,
            },
        )
    ));
    assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(res))));
    func
}

#[test]
fn synthetic_100_failing_functions_zero_restart_proof() {
    let compiler = AotObjectCompiler::new();
    let policy = ColdCompilePolicy::default();

    // Confirm the malformed template passes analyze_and_precheck and triggers
    // an actual Cranelift verifier failure inside Context::compile.
    let probe_bad = make_entry_backedge_verifier_fail_ir_func("synthetic/Bad.probe");
    let probe_err = compiler
        .compile_batch_with_policy_timed("bad_probe", &[("synthetic/Bad.probe", &probe_bad, 0)], &policy)
        .expect_err("entry-block backedge must fail Cranelift verification");
    let probe_msg = probe_err.to_string();
    assert!(
        probe_msg.contains("cranelift: Verifier errors"),
        "expected Cranelift verifier error, got: {probe_msg}"
    );

    // Interleave 1,000 valid functions (every 20th with CallHost relocation)
    // and 100 Cranelift-failing functions -> 1,100 functions in ONE batch.
    let mut funcs: Vec<(String, IrFunc)> = Vec::with_capacity(1_100);
    for group in 0..100i32 {
        for slot in 0..10i32 {
            let id = group * 10 + slot;
            let name = format!("synthetic/Mod_{}.good_{id}", id / 25);
            let func = if id % 20 == 0 {
                make_hook_call_ir_func(&name, id)
            } else {
                make_normal_ir_func(&name, id)
            };
            funcs.push((name, func));
        }
        let bad_name = format!("synthetic/Mod_bad.fail_{group}");
        let bad_func = make_entry_backedge_verifier_fail_ir_func(&bad_name);
        funcs.push((bad_name, bad_func));
    }
    assert_eq!(funcs.len(), 1_100);

    let batch: Vec<(&str, &IrFunc, usize)> = funcs
        .iter()
        .map(|(n, f)| (n.as_str(), f, 0usize))
        .collect();
    let started = Instant::now();
    let (bytes, emitted, guarded, timing) = compiler
        .compile_batch_with_policy_timed("zero_restart_1100", &batch, &policy)
        .expect("1,000-good + 100-failing batch compiles without restarting");
    let total_ms = started.elapsed().as_millis();

    println!(
        "zero_restart_1100: emitted={} guarded={} restarts={} codegen_ms={} emit_ms={} total_ms={} o_bytes={}",
        emitted,
        guarded,
        timing.restarts,
        timing.codegen_ms,
        timing.emit_ms,
        total_ms,
        bytes.len()
    );

    assert_eq!(emitted, 1_000, "all 1,000 valid functions must emit");
    assert_eq!(guarded, 0);
    assert_eq!(timing.restarts, 0, "must complete with zero module restarts");
    assert!(is_valid_object_magic(&bytes));
    assert!(
        contains_subslice(&bytes, b"mchyper_hook_42"),
        "CallHost relocation import must survive define_function_bytes"
    );
    let budget_ms: u128 = if cfg!(debug_assertions) { 1_500 } else { 300 };
    assert!(
        total_ms < budget_ms,
        "1,100-fn zero-restart stress test took {total_ms} ms (budget < {budget_ms} ms)"
    );
}
