//! Client mod AOT cache planner and real Cranelift bytecode compiler integrated
//! into Horizon: scans `mods/*.jar` read-only, keys every compilation unit by
//! `(jar_sha256, mmt_fingerprint, mc_version, loader)`, lifts real `.class`
//! methods through `mchyper-ir`, and emits native `.o` / JIT code via `mchyper-aot`.

pub mod compiler;
pub mod payload;

use std::fs;
use std::path::{Path, PathBuf};

use horizon_mmt::{MmtSnapshot, client_cache_key, hash_file_sha256};
use serde::Serialize;

pub use compiler::{
    ClientAotCompileReceipt, CompiledMethodSymbol, LiftedJarBatch, LiftedMethod,
    compile_and_verify_jar, compile_ir_jit_with_hooks, compile_jar_to_cached_object,
    lift_jar_methods,
};
pub use mchyper_aot::cranelift_jit::{CompiledNativeFn, CraneliftCompiler};
pub use mchyper_aot::object_aot::is_valid_object_magic;
pub use mchyper_aot::real_mod_aot::RealJarAotReport;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModCompileUnit {
    pub jar_name: String,
    pub jar_sha256: String,
    pub cache_key: String,
    pub object_path: PathBuf,
    pub cache_hit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AotPlan {
    pub mc_version: String,
    pub loader: String,
    pub mmt_fingerprint_short: String,
    pub total_jars: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub units: Vec<ModCompileUnit>,
}

// Invalidate pre-guard objects without deleting the previous release's cache.
fn object_cache_key(snapshot: &MmtSnapshot, sha: &str, mc: &str, loader: &str) -> String {
    format!("{}-unwind-v1", client_cache_key(snapshot, sha, mc, loader))
}

pub fn plan_client_aot(
    snapshot: &MmtSnapshot,
    mods_dir: &Path,
    object_cache_dir: &Path,
    mc_version: &str,
    loader: &str,
) -> Result<AotPlan, String> {
    let mut jars = Vec::new();
    if mods_dir.is_dir() {
        let entries =
            fs::read_dir(mods_dir).map_err(|e| format!("read_dir {}: {e}", mods_dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("entry {}: {e}", mods_dir.display()))?;
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jar") {
                jars.push(path);
            }
        }
    }
    jars.sort();

    let mut units = Vec::with_capacity(jars.len());
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;

    for jar in jars {
        let jar_name = jar
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let jar_sha256 = hash_file_sha256(&jar).map_err(|e| e.to_string())?;
        let cache_key = object_cache_key(snapshot, &jar_sha256, mc_version, loader);
        let object_path = object_cache_dir.join(format!("{cache_key}.o"));
        let cache_hit = compiler::validated_object(&object_path, &cache_key, &jar_sha256).is_some();
        if cache_hit {
            cache_hits += 1;
        } else {
            cache_misses += 1;
        }
        units.push(ModCompileUnit {
            jar_name,
            jar_sha256,
            cache_key,
            object_path,
            cache_hit,
        });
    }

    Ok(AotPlan {
        mc_version: mc_version.to_string(),
        loader: loader.to_string(),
        mmt_fingerprint_short: snapshot.fingerprint.sha256_hex[..16].to_string(),
        total_jars: units.len(),
        cache_hits,
        cache_misses,
        units,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_mmt::load_client_layer;

    /// Builds a valid JVM 17 `.class` file containing:
    /// `public static int compute(int a, int b) { return (a + b) * 3; }`
    fn build_sample_class_bytes() -> Vec<u8> {
        build_math_class("example/MathHelper", 0x60, false)
    }

    fn build_math_class(name: &str, operation: u8, handler: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let push_u16 = |buf: &mut Vec<u8>, v: u16| buf.extend_from_slice(&v.to_be_bytes());
        let push_u32 = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_be_bytes());
        let push_utf8 = |buf: &mut Vec<u8>, s: &str| {
            buf.push(1);
            buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
            buf.extend_from_slice(s.as_bytes());
        };

        push_u32(&mut out, 0xCAFE_BABE);
        push_u16(&mut out, 0); // minor
        push_u16(&mut out, if handler { 49 } else { 61 }); // pre-stack-map verifier for handler fixture

        // Constant pool: 7 entries (count = 8)
        // 1: Utf8 "example/MathHelper"
        // 2: Class #1
        // 3: Utf8 "java/lang/Object"
        // 4: Class #3
        // 5: Utf8 "compute"
        // 6: Utf8 "(II)I"
        // 7: Utf8 "Code"
        push_u16(&mut out, 8);
        push_utf8(&mut out, name);
        out.push(7);
        push_u16(&mut out, 1);
        push_utf8(&mut out, "java/lang/Object");
        out.push(7);
        push_u16(&mut out, 3);
        push_utf8(&mut out, "compute");
        push_utf8(&mut out, "(II)I");
        push_utf8(&mut out, "Code");

        push_u16(&mut out, 0x0021); // public super
        push_u16(&mut out, 2); // this_class
        push_u16(&mut out, 4); // super_class
        push_u16(&mut out, 0); // interfaces_count
        push_u16(&mut out, 0); // fields_count

        // 1 method: public static int compute(int, int)
        push_u16(&mut out, 1);
        push_u16(&mut out, 0x0009); // public static
        push_u16(&mut out, 5); // name: compute
        push_u16(&mut out, 6); // desc: (II)I
        push_u16(&mut out, 1); // attributes_count: Code

        let mut code = vec![0x1a, 0x1b, operation, 0x06, 0x68, 0xac];
        if handler {
            code.extend_from_slice(&[0x57, 0x02, 0xac]); // pop throwable and return -1
        }
        push_u16(&mut out, 7); // "Code"
        let attr_len = 2 + 2 + 4 + code.len() + 2 + 2 + if handler { 8 } else { 0 };
        push_u32(&mut out, attr_len as u32);
        push_u16(&mut out, 4); // max_stack
        push_u16(&mut out, 2); // max_locals
        push_u32(&mut out, code.len() as u32);
        out.extend_from_slice(&code);
        push_u16(&mut out, u16::from(handler));
        if handler {
            for value in [0, 5, 6, 0] { // protect [0,5), catch all at 6
                push_u16(&mut out, value);
            }
        }
        push_u16(&mut out, 0); // code_attributes_count

        push_u16(&mut out, 0); // class attributes_count
        out
    }

    /// Wraps entries in a valid stored (method=0) ZIP/JAR archive.
    fn build_stored_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;
            // Local file header
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
            zip.extend_from_slice(&0u16.to_le_bytes()); // flags
            zip.extend_from_slice(&0u16.to_le_bytes()); // method = store
            zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
            zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
            zip.extend_from_slice(&0u32.to_le_bytes()); // crc32 (unused by stored extractor)
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(data);

            // Central directory header
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = zip.len() as u32;
        let cd_size = central.len() as u32;
        zip.extend_from_slice(&central);
        // End of central directory
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[test]
    fn plans_cold_misses_then_warm_hits_without_touching_mods_dir() {
        let base = std::env::temp_dir().join(format!("horizon-mmt-aot-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods = base.join("mods");
        let cache = base.join("aot-cache");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let class = build_sample_class_bytes();
        let jar = build_stored_jar(&[("example/MathHelper.class", &class)]);
        let jar_path = mods.join("input.jar");
        fs::write(&jar_path, &jar).unwrap();

        let snap = load_client_layer(None).unwrap();
        let cold = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(cold.total_jars, 1);
        assert_eq!(cold.cache_misses, 1);
        assert_eq!(cold.cache_hits, 0);

        let unit = &cold.units[0];
        let old_key = client_cache_key(&snap, &unit.jar_sha256, "1.21.1", "neoforge");
        fs::write(cache.join(format!("{old_key}.o")), b"legacy").unwrap();
        fs::write(&unit.object_path, b"elf-bytes").unwrap();
        let invalid = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(invalid.cache_hits, 0);
        let built = compile_jar_to_cached_object(&snap, &jar_path, &cache, "1.21.1", "neoforge", 64).unwrap();
        assert!(!built.cache_hit);
        let warm = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(warm.cache_hits, 1);
        assert_eq!(warm.cache_misses, 0);
        let mut corrupt = fs::read(&unit.object_path).unwrap();
        *corrupt.last_mut().unwrap() ^= 1;
        fs::write(&unit.object_path, &corrupt).unwrap();
        let invalid = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(invalid.cache_hits, 0);
        let repaired = compile_jar_to_cached_object(&snap, &jar_path, &cache, "1.21.1", "neoforge", 64).unwrap();
        assert!(!repaired.cache_hit);
        assert_eq!(fs::read(&jar_path).unwrap(), jar);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn scalar_compiler_must_not_replace_java_throws_with_zero() {
        // Before this gate, the production JIT returned 0 for (7 / 0) * 3.
        for opcode in [0x6c, 0x70] {
            let class = build_math_class("example/MathHelper", opcode, false);
            let jar = build_stored_jar(&[("example/MathHelper.class", &class)]);
            let batch = lift_jar_methods(&jar, 1).unwrap();
            assert_eq!(batch.requires_unwinding, 1);
            assert!(batch.methods.is_empty());

            let parsed = mchyper_ir::classfile::parse_class(&class).unwrap();
            let raw = mchyper_ir::classfile::lift_class_method_with_descriptor(&parsed, "compute", "(II)I").unwrap();
            assert!(compile_ir_jit_with_hooks(&raw, 2, Vec::new()).is_err());
        }
    }

    #[test]
    fn retain_safe_peer_when_a_method_has_a_handler() {
        let guarded = build_math_class("example/Guarded", 0x60, true);
        let safe = build_sample_class_bytes();
        let jar = build_stored_jar(&[
            ("example/Guarded.class", &guarded),
            ("example/MathHelper.class", &safe),
        ]);
        let batch = lift_jar_methods(&jar, 2).unwrap();
        assert_eq!(batch.methods_inspected, 2);
        assert_eq!(batch.requires_unwinding, 1);
        assert_eq!(batch.methods.len(), 1);
        let method = &batch.methods[0];
        assert_eq!(method.class_name, "example/MathHelper");
        let native = compile_ir_jit_with_hooks(&method.func, 2, Vec::new()).unwrap();
        assert_eq!(native.call_ctx_2(std::ptr::null_mut(), 7, 5).unwrap(), 36);
    }

    #[test]
    fn lifts_compiles_caches_and_jits_real_jvm_bytecode() {
        let base = std::env::temp_dir().join(format!(
            "horizon-mmt-aot-compile-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let mods = base.join("mods");
        let cache = base.join("aot-cache");
        fs::create_dir_all(&mods).unwrap();

        let class_bytes = build_sample_class_bytes();
        let jar_bytes = build_stored_jar(&[("example/MathHelper.class", &class_bytes)]);
        let jar_path = mods.join("sample-mod.jar");
        fs::write(&jar_path, &jar_bytes).unwrap();

        let snap = load_client_layer(None).unwrap();
        let cold =
            compile_jar_to_cached_object(&snap, &jar_path, &cache, "1.21.1", "neoforge", 64)
                .expect("cold Cranelift .o compile");
        assert!(!cold.cache_hit);
        assert_eq!(cold.jar_classes, 1);
        assert_eq!(cold.methods_compiled, 1);
        assert!(cold.object_bytes > 0);
        let plan = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(plan.units[0].object_path, cold.object_path);
        assert_eq!(cold.requires_unwinding, 0);
        let old_key = client_cache_key(&snap, &cold.jar_sha256, "1.21.1", "neoforge");
        assert_ne!(cold.cache_key, old_key);
        let obj_bytes = fs::read(&cold.object_path).unwrap();
        assert!(is_valid_object_magic(&obj_bytes));

        // Warm hit reads cached object without recompiling
        let warm =
            compile_jar_to_cached_object(&snap, &jar_path, &cache, "1.21.1", "neoforge", 64)
                .expect("warm Cranelift .o cache hit");
        assert!(warm.cache_hit);
        assert_eq!(warm.cache_key, cold.cache_key);
        assert_eq!(warm.object_bytes, cold.object_bytes);

        // Also execute the lifted method via Cranelift JIT and verify exact arithmetic
        let batch = lift_jar_methods(&jar_bytes, 16).unwrap();
        assert_eq!(batch.methods.len(), 1);
        let native = compile_ir_jit_with_hooks(&batch.methods[0].func, 2, Vec::new())
            .expect("JIT compile");
        assert!(native.machine_code_bytes > 0);
        let result = native.call_ctx_2(std::ptr::null_mut(), 7, 5).unwrap();
        assert_eq!(result, (7 + 5) * 3);

        // Differential parity verification through shared mchyper-aot pipeline
        let parity = compile_and_verify_jar(&jar_bytes, 16).unwrap();
        assert_eq!(parity.methods_compiled_native, 1);
        assert_eq!(parity.parity_mismatches, 0);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compiles_real_tier1_jar_when_present_locally() {
        let jar_buf = std::env::var_os("HORIZON_MMT_TIER1_MODS")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    std::env::var_os("USERPROFILE")
                        .or_else(|| std::env::var_os("HOME"))
                        .unwrap_or_default(),
                )
                .join("curseforge/minecraft/Instances/All the Mods 10 - ATM10/mods")
            })
            .join("torchmaster-neoforge-1.21.1-21.1.13.jar");
        let jar = jar_buf.as_path();
        if !jar.is_file() {
            return;
        }
        let base = std::env::temp_dir().join(format!(
            "horizon-mmt-aot-tier1-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let cache = base.join("aot-cache");

        let snap = load_client_layer(None).unwrap();
        let receipt =
            compile_jar_to_cached_object(&snap, jar, &cache, "1.21.1", "neoforge", 256)
                .expect("real Tier-1 jar compiles to native .o");
        assert!(!receipt.cache_hit);
        assert!(receipt.jar_classes > 10);
        assert!(receipt.methods_compiled > 0);
        assert!(receipt.object_bytes > 0);
        assert!(is_valid_object_magic(&fs::read(&receipt.object_path).unwrap()));

        let warm = compile_jar_to_cached_object(&snap, jar, &cache, "1.21.1", "neoforge", 256)
            .expect("warm hit on real Tier-1 jar");
        assert!(warm.cache_hit);
        assert_eq!(warm.object_bytes, receipt.object_bytes);

        let _ = fs::remove_dir_all(&base);
    }
}
