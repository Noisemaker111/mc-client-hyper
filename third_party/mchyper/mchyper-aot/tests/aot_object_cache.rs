//! Phase 10 Wave 10A proof: real Cranelift native object files
//! (`.o` ELF/COFF) emitted to disk by `cranelift-object`, keyed by
//! `(artifact_sha256, map_sha256)`, with instant byte-identical cache
//! hits and automatic invalidation when the Server Map hash flips.
//! Real ATM10 `pipez` / `functionalstorage` methods lift and emit
//! genuine native object files, zero JVM.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mchyper_aot::IrFunc;
use mchyper_aot::cranelift_jit::HOOK_WORLD_GET_BLOCK;
use mchyper_aot::object_aot::{AotDiskCache, AotObjectCompiler};
use mchyper_core::ShapeHash;
use mchyper_ir::classfile::{ParsedClass, extract_jar_classes, lift_class_method, parse_class};
use mchyper_ir::{IrInst, IrOp, IrType, IrValue};

fn temp_cache_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir =
        std::env::temp_dir().join(format!("mchyper-aot-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp cache dir");
    dir
}

fn push(func: &mut IrFunc, block: u32, inst: IrInst) {
    assert!(func.push_inst(block, inst), "push to block {block}");
}

fn inst(func: &mut IrFunc, block: u32, result: Option<IrValue>, ty: IrType, op: IrOp) {
    push(func, block, IrInst::new(result, ty, op));
}

fn const_i32(func: &mut IrFunc, block: u32, x: i32) -> IrValue {
    let v = func.alloc_value();
    inst(func, block, Some(v), IrType::I32, IrOp::ConstI32(x));
    v
}

/// Loop-carried sum: `for (i = 0; i < limit; i++) acc += i; return acc;`
/// with `limit = Param(0)`.
fn loop_sum_func() -> IrFunc {
    let mut func = IrFunc::new("loop_sum", IrType::I32, ShapeHash::new([1; 8]));
    let entry = func.add_block();
    let head = func.add_block();
    let body = func.add_block();
    let exit = func.add_block();

    let limit = func.alloc_value();
    inst(&mut func, entry, Some(limit), IrType::I32, IrOp::Param(0));
    let i = func.alloc_value();
    inst(&mut func, entry, Some(i), IrType::I32, IrOp::ConstI32(0));
    let acc = func.alloc_value();
    inst(&mut func, entry, Some(acc), IrType::I32, IrOp::ConstI32(0));
    let one = const_i32(&mut func, entry, 1);
    inst(&mut func, entry, None, IrType::Void, IrOp::Jump(head));

    let cond = func.alloc_value();
    inst(
        &mut func,
        head,
        Some(cond),
        IrType::Bool,
        IrOp::Lt(i, limit),
    );
    inst(
        &mut func,
        head,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond,
            then_block: body,
            else_block: exit,
        },
    );

    let next_acc = func.alloc_value();
    inst(
        &mut func,
        body,
        Some(next_acc),
        IrType::I32,
        IrOp::Add(acc, i),
    );
    inst(
        &mut func,
        body,
        Some(acc),
        IrType::I32,
        IrOp::Add(next_acc, i),
    );
    inst(&mut func, body, Some(i), IrType::I32, IrOp::Add(i, one));
    inst(&mut func, body, None, IrType::Void, IrOp::Jump(head));

    inst(&mut func, exit, None, IrType::Void, IrOp::Ret(acc));
    func
}

/// Multi-block branch exercising div/rem on the then-arm.
fn branchy_div_func() -> IrFunc {
    let mut func = IrFunc::new("branchy_div", IrType::I32, ShapeHash::new([2; 8]));
    let entry = func.add_block();
    let then_block = func.add_block();
    let else_block = func.add_block();

    let p0 = func.alloc_value();
    inst(&mut func, entry, Some(p0), IrType::I32, IrOp::Param(0));
    let p1 = func.alloc_value();
    inst(&mut func, entry, Some(p1), IrType::I32, IrOp::Param(1));
    let cond = func.alloc_value();
    inst(&mut func, entry, Some(cond), IrType::Bool, IrOp::Lt(p0, p1));
    inst(
        &mut func,
        entry,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond,
            then_block,
            else_block,
        },
    );

    let d = func.alloc_value();
    inst(
        &mut func,
        then_block,
        Some(d),
        IrType::I32,
        IrOp::Div(p0, p1),
    );
    let r = func.alloc_value();
    inst(
        &mut func,
        then_block,
        Some(r),
        IrType::I32,
        IrOp::Rem(p0, p1),
    );
    let s = func.alloc_value();
    inst(&mut func, then_block, Some(s), IrType::I32, IrOp::Add(d, r));
    inst(&mut func, then_block, None, IrType::Void, IrOp::Ret(s));

    let neg = const_i32(&mut func, else_block, -1);
    inst(&mut func, else_block, None, IrType::Void, IrOp::Ret(neg));
    func
}

/// List host calls (`ListNew`/`ListPush`/`ListContains`/`ListLen`/
/// `ListIndexOf`) feeding a branch.
fn list_ops_func() -> IrFunc {
    let mut func = IrFunc::new("list_ops", IrType::I32, ShapeHash::new([3; 8]));
    let entry = func.add_block();
    let then_block = func.add_block();
    let else_block = func.add_block();

    let list = func.alloc_value();
    inst(&mut func, entry, Some(list), IrType::Ref, IrOp::ListNew);
    let elem = const_i32(&mut func, entry, 7);
    inst(
        &mut func,
        entry,
        None,
        IrType::Void,
        IrOp::ListPush { list, elem },
    );
    let contains = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(contains),
        IrType::Bool,
        IrOp::ListContains { list, elem },
    );
    let len = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(len),
        IrType::I32,
        IrOp::ListLen(list),
    );
    let idx = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(idx),
        IrType::I32,
        IrOp::ListIndexOf { list, elem },
    );
    let sum = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(sum),
        IrType::I32,
        IrOp::Add(len, idx),
    );
    inst(
        &mut func,
        entry,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: contains,
            then_block,
            else_block,
        },
    );

    let hundred = const_i32(&mut func, then_block, 100);
    let boosted = func.alloc_value();
    inst(
        &mut func,
        then_block,
        Some(boosted),
        IrType::I32,
        IrOp::Add(sum, hundred),
    );
    inst(
        &mut func,
        then_block,
        None,
        IrType::Void,
        IrOp::Ret(boosted),
    );

    inst(&mut func, else_block, None, IrType::Void, IrOp::Ret(sum));
    func
}

/// A raw `CallHost` (world block read) plus arithmetic.
fn host_call_func() -> IrFunc {
    let mut func = IrFunc::new("host_call", IrType::I32, ShapeHash::new([4; 8]));
    let entry = func.add_block();

    let x = const_i32(&mut func, entry, 10);
    let z = const_i32(&mut func, entry, 20);
    let block = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(block),
        IrType::I32,
        IrOp::CallHost {
            hook_id: HOOK_WORLD_GET_BLOCK,
            arg0: Some(x),
            arg1: Some(z),
        },
    );
    let hundred = const_i32(&mut func, entry, 100);
    let scaled = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(scaled),
        IrType::I32,
        IrOp::Mul(block, hundred),
    );
    let bonus = const_i32(&mut func, entry, 5);
    let total = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(total),
        IrType::I32,
        IrOp::Add(scaled, bonus),
    );
    inst(&mut func, entry, None, IrType::Void, IrOp::Ret(total));
    func
}

/// `ConstI64` equality returning `Bool` from two arms.
fn i64_eq_func() -> IrFunc {
    let mut func = IrFunc::new("i64_eq", IrType::Bool, ShapeHash::new([5; 8]));
    let entry = func.add_block();
    let then_block = func.add_block();
    let else_block = func.add_block();

    let lo = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(lo),
        IrType::I64,
        IrOp::ConstI64(5_000_000_000),
    );
    let hi = func.alloc_value();
    inst(
        &mut func,
        entry,
        Some(hi),
        IrType::I64,
        IrOp::ConstI64(5_000_000_000),
    );
    let eq = func.alloc_value();
    inst(&mut func, entry, Some(eq), IrType::Bool, IrOp::Eq(lo, hi));
    inst(
        &mut func,
        entry,
        None,
        IrType::Void,
        IrOp::BranchIf {
            cond: eq,
            then_block,
            else_block,
        },
    );

    let t = func.alloc_value();
    inst(
        &mut func,
        then_block,
        Some(t),
        IrType::Bool,
        IrOp::ConstBool(true),
    );
    inst(&mut func, then_block, None, IrType::Void, IrOp::Ret(t));
    let f = func.alloc_value();
    inst(
        &mut func,
        else_block,
        Some(f),
        IrType::Bool,
        IrOp::ConstBool(false),
    );
    inst(&mut func, else_block, None, IrType::Void, IrOp::Ret(f));
    func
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

#[test]
fn aot_emits_valid_native_object_and_hits_disk_cache() {
    let cache_dir = temp_cache_dir("synthetic");
    let artifact_sha256 = [7u8; 32];
    let map_sha256 = [9u8; 32];

    let loop_sum = loop_sum_func();
    let branchy_div = branchy_div_func();
    let list_ops = list_ops_func();
    let host_call = host_call_func();
    let i64_eq = i64_eq_func();
    let funcs: [(&str, &IrFunc, usize); 5] = [
        ("loop_sum", &loop_sum, 1),
        ("branchy_div", &branchy_div, 2),
        ("list_ops", &list_ops, 0),
        ("host_call", &host_call, 0),
        ("i64_eq", &i64_eq, 0),
    ];

    // Direct batch emission also works and matches the cached bytes.
    let compiler = AotObjectCompiler::new();
    let direct = compiler
        .compile_batch_to_object("synthetic_mod", &funcs)
        .expect("batch compiles to a native object file");

    let (bytes1, summary1) = AotDiskCache::compile_or_load(
        &cache_dir,
        &artifact_sha256,
        &map_sha256,
        "synthetic_mod",
        &funcs,
    )
    .expect("first compile_or_load");
    assert_host_object_magic(&bytes1, "first object");
    assert_eq!(
        summary1.functions_emitted, 5,
        "all five synthetic functions emitted"
    );
    assert!(
        summary1.object_bytes > 500,
        "object_bytes={}",
        summary1.object_bytes
    );
    assert!(!summary1.cache_hit, "cold cache must compile");
    assert_eq!(bytes1.len(), summary1.object_bytes);
    assert_eq!(bytes1, direct, "disk object matches direct batch emission");
    assert!(
        contains_subslice(
            &bytes1,
            format!("mchyper_hook_{HOOK_WORLD_GET_BLOCK}").as_bytes()
        ),
        "host hook import symbol present in .o"
    );
    assert!(
        contains_subslice(&bytes1, b"mchyper_mod_0_loop_sum"),
        "deterministic emitted symbol present in .o"
    );

    let path = AotDiskCache::cache_path(&cache_dir, &artifact_sha256, &map_sha256);
    let on_disk = std::fs::read(&path).expect("object file on disk");
    assert_eq!(on_disk, bytes1, "bytes on disk match returned bytes");
    assert_eq!(
        summary1.artifact_key,
        path.file_stem().expect("stem").to_string_lossy(),
        "artifact_key names the cache file"
    );

    let (bytes2, summary2) = AotDiskCache::compile_or_load(
        &cache_dir,
        &artifact_sha256,
        &map_sha256,
        "synthetic_mod",
        &funcs,
    )
    .expect("second compile_or_load");
    assert!(summary2.cache_hit, "warm cache must hit");
    assert_eq!(bytes2, bytes1, "cache hit is 100% byte-identical");
    assert_eq!(summary2.functions_emitted, 5);
    println!(
        "synthetic_object_bytes={} first_ms={} cache_hit_ms={}",
        summary1.object_bytes, summary1.elapsed_ms, summary2.elapsed_ms
    );

    // Server Map update: one flipped hash byte invalidates the entry.
    let mut updated_map = map_sha256;
    updated_map[0] ^= 1;
    let (bytes3, summary3) = AotDiskCache::compile_or_load(
        &cache_dir,
        &artifact_sha256,
        &updated_map,
        "synthetic_mod",
        &funcs,
    )
    .expect("compile_or_load after map flip");
    assert!(!summary3.cache_hit, "flipped map hash must miss the cache");
    assert_host_object_magic(&bytes3, "post-invalidation object");
    assert_eq!(bytes3, bytes1, "same functions re-emit the same object");

    let _cleanup = std::fs::remove_dir_all(&cache_dir);
}

/// Distinct method names with a `Code` attribute (the lifter is
/// name-based; overloads share the first coded overload's shape).
fn coded_method_names(class: &ParsedClass) -> Vec<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut names = Vec::new();
    for method in &class.methods {
        if method.code.is_some() && seen.insert(method.name.clone()) {
            names.push(method.name.clone());
        }
    }
    names
}

#[test]
fn real_atm10_pipez_emits_native_object_file() {
    let mods_dir = Path::new("/srv/t3/.mmt/packs/atm10-8.7/server/mods");
    if !mods_dir.is_dir() {
        println!("atm10_mods_dir absent; skipping real jar object emission");
        return;
    }
    let find_jar = |prefix: &str| -> PathBuf {
        std::fs::read_dir(mods_dir)
            .expect("read mods dir")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy().to_lowercase();
                    name.starts_with(prefix) && name.ends_with(".jar")
                })
            })
            .unwrap_or_else(|| panic!("{prefix} jar present in ATM10 mods dir"))
    };

    let cache_dir = temp_cache_dir("atm10");
    // Bounded lift per jar keeps this test fast while still proving
    // hundreds of real methods; the jars lift thousands in total.
    const MAX_LIFTED_PER_JAR: usize = 350;
    let mut total_emitted = 0usize;
    let mut total_bytes = 0usize;

    for (label, prefix) in [
        ("pipez", "pipez"),
        ("functionalstorage", "functionalstorage"),
    ] {
        let jar = find_jar(prefix);
        let jar_bytes = std::fs::read(&jar).expect("read mod jar");
        let artifact_sha256 = mchyper_ir::sha256::sha256(&jar_bytes);
        let map_sha256 = mchyper_ir::sha256::sha256(label.as_bytes());
        let classes = extract_jar_classes(&jar_bytes).expect("extract jar classes");

        let mut lifted: Vec<IrFunc> = Vec::new();
        for (_name, class_bytes) in &classes {
            if lifted.len() >= MAX_LIFTED_PER_JAR {
                break;
            }
            let Ok(class) = parse_class(class_bytes) else {
                continue;
            };
            for method in coded_method_names(&class) {
                if lifted.len() >= MAX_LIFTED_PER_JAR {
                    break;
                }
                if let Ok(func) = lift_class_method(&class, &method) {
                    lifted.push(func);
                }
            }
        }
        assert!(
            lifted.len() >= 200,
            "{label}: lifted {} real methods (need >= 200 liftable)",
            lifted.len()
        );

        let names: Vec<String> = lifted.iter().map(|f| f.name.clone()).collect();
        let funcs: Vec<(&str, &IrFunc, usize)> = names
            .iter()
            .zip(&lifted)
            .map(|(name, func)| (name.as_str(), func, 0usize))
            .collect();

        let started = Instant::now();
        let (bytes1, summary1) =
            AotDiskCache::compile_or_load(&cache_dir, &artifact_sha256, &map_sha256, label, &funcs)
                .expect("real methods compile to a native object file");
        let compile_ms = started.elapsed().as_millis();
        assert_host_object_magic(&bytes1, label);
        assert!(!summary1.cache_hit, "{label}: cold cache compiles");
        assert!(
            summary1.functions_emitted >= 100,
            "{label}: emitted {} real methods into the .o",
            summary1.functions_emitted
        );
        assert!(
            summary1.object_bytes > 25_000,
            "{label}: object_bytes={}",
            summary1.object_bytes
        );
        println!(
            "{label}_jar={} lifted={} emitted={} object_bytes={} compile_ms={compile_ms}",
            jar.display(),
            lifted.len(),
            summary1.functions_emitted,
            summary1.object_bytes
        );

        let (bytes2, summary2) =
            AotDiskCache::compile_or_load(&cache_dir, &artifact_sha256, &map_sha256, label, &funcs)
                .expect("second compile_or_load hits the disk cache");
        assert!(summary2.cache_hit, "{label}: warm cache hits");
        assert_eq!(bytes2, bytes1, "{label}: cache hit byte-identical");
        assert_eq!(summary2.functions_emitted, summary1.functions_emitted);
        assert!(
            summary2.elapsed_ms < 5,
            "{label}: cache hit took {} ms (want < 5 ms)",
            summary2.elapsed_ms
        );
        println!(
            "{label}_cache_hit_ms={} cache_hit_object_bytes={}",
            summary2.elapsed_ms, summary2.object_bytes
        );

        total_emitted += summary1.functions_emitted;
        total_bytes += summary1.object_bytes;
    }

    assert!(
        total_emitted >= 200,
        "compiled {total_emitted} real ATM10 methods to native objects (want >= 200)"
    );
    assert!(
        total_bytes > 50_000,
        "real native object files total {total_bytes} bytes (want > 50_000)"
    );
    println!("atm10_total_emitted={total_emitted} atm10_total_object_bytes={total_bytes}");

    let _cleanup = std::fs::remove_dir_all(&cache_dir);
}
