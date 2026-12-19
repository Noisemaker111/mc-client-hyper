//! Real JVM `.class`/`.jar` bytecode lifting and Cranelift AOT/JIT compilation
//! backed by the shared `mchyper-ir` + `mchyper-aot` pipeline.

use std::fs;
use std::path::{Path, PathBuf};

use horizon_mmt::{MmtSnapshot, hash_file_sha256};
use mchyper_aot::cranelift_jit::{CompiledNativeFn, CraneliftCompiler};
use mchyper_aot::object_aot::{AotObjectCompiler, is_valid_object_magic};
use mchyper_aot::real_mod_aot::{RealJarAotReport, compile_and_verify_jar_aot};
use mchyper_ir::classfile::{
    extract_jar_classes, lift_class_method_with_descriptor, parse_class,
};
use mchyper_ir::{IrFunc, IrOp, IrType};
use serde::{Deserialize, Serialize};

const ACC_STATIC: u16 = 0x0008;
const ACC_NATIVE: u16 = 0x0100;
const ACC_ABSTRACT: u16 = 0x0400;

/// Metadata for a single lifted and compiled JVM method in a mod jar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledMethodSymbol {
    pub class_name: String,
    pub method_name: String,
    pub descriptor: String,
    pub symbol_name: String,
    pub ir_insts: usize,
}

/// One lifted method ready for Cranelift AOT `.o` or JIT compilation.
#[derive(Debug, Clone)]
pub struct LiftedMethod {
    pub class_name: String,
    pub method_name: String,
    pub descriptor: String,
    pub param_types: Vec<IrType>,
    pub func: IrFunc,
}

/// Batch of methods structurally lifted from a `.jar` archive.
#[derive(Debug, Clone, Default)]
pub struct LiftedJarBatch {
    pub jar_classes: usize,
    pub methods_inspected: usize,
    /// Inspected methods excluded because scalar code cannot propagate Java exceptions.
    pub requires_unwinding: usize,
    pub methods: Vec<LiftedMethod>,
}

/// Receipt produced when compiling or loading a content-addressed `.o` object
/// for a mod jar keyed by `(jar_sha256, mmt_fingerprint, mc_version, loader)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientAotCompileReceipt {
    pub jar_name: String,
    pub jar_sha256: String,
    pub cache_key: String,
    pub object_path: PathBuf,
    pub cache_hit: bool,
    pub jar_classes: usize,
    pub methods_inspected: usize,
    /// Inspected methods excluded because scalar code cannot propagate Java exceptions.
    pub requires_unwinding: usize,
    pub methods_lifted: usize,
    pub methods_compiled: usize,
    pub object_bytes: usize,
    pub object_sha256: String,
    pub method_limit: usize,
    pub symbols: Vec<CompiledMethodSymbol>,
}

fn parse_descriptor_type(bytes: &[u8], pos: &mut usize) -> Option<IrType> {
    let ty = match *bytes.get(*pos)? {
        b'Z' => IrType::Bool,
        b'B' | b'C' | b'S' | b'I' => IrType::I32,
        b'J' => IrType::I64,
        b'F' | b'D' => IrType::F64,
        b'V' => IrType::Void,
        b'L' => {
            *pos += 1;
            while *bytes.get(*pos)? != b';' {
                *pos += 1;
            }
            IrType::Ref
        }
        b'[' => {
            while bytes.get(*pos) == Some(&b'[') {
                *pos += 1;
            }
            let _ = parse_descriptor_type(bytes, pos)?;
            return Some(IrType::Ref);
        }
        _ => return None,
    };
    *pos += 1;
    Some(ty)
}

fn parse_abi_descriptor(descriptor: &str, is_static: bool) -> Option<(Vec<IrType>, IrType)> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut pos = 1usize;
    let mut params = Vec::new();
    if !is_static {
        params.push(IrType::Ref);
    }
    while bytes.get(pos) != Some(&b')') {
        let ty = parse_descriptor_type(bytes, &mut pos)?;
        if ty == IrType::Void {
            return None;
        }
        params.push(ty);
        if params.len() > 5 {
            return None;
        }
    }
    pos += 1;
    let ret = parse_descriptor_type(bytes, &mut pos)?;
    if pos != bytes.len() {
        return None;
    }
    Some((params, ret))
}

fn sanitize_symbol(class_name: &str, method_name: &str, idx: usize) -> String {
    let mut out = format!("hm_{idx}_");
    for ch in class_name.chars().chain(std::iter::once('_')).chain(method_name.chars()) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

// Integer division by zero in the scalar ABI produces a sentinel. Letting
// it escape as a Java result can commit changes after a failed operation.
fn needs_java_arithmetic(func: &IrFunc) -> bool {
    func.blocks.iter().flat_map(|b| &b.insts).any(|inst| {
        matches!(inst.op, IrOp::Div(..) | IrOp::Rem(..))
            && matches!(inst.ty, IrType::I32 | IrType::I64)
    })
}

/// Structurally extracts `.class` files from `jar_bytes` and lifts concrete
/// JVM methods to verified `mchyper-ir` SSA functions.
pub fn lift_jar_methods(jar_bytes: &[u8], max_methods: usize) -> Result<LiftedJarBatch, String> {
    let classes = extract_jar_classes(jar_bytes).map_err(|e| e.to_string())?;
    let mut batch = LiftedJarBatch {
        jar_classes: classes.len(),
        methods_inspected: 0,
        requires_unwinding: 0,
        methods: Vec::new(),
    };

    for (_entry_name, class_bytes) in classes {
        let Ok(parsed) = parse_class(&class_bytes) else {
            continue;
        };
        for method in &parsed.methods {
            if batch.methods_inspected >= max_methods {
                return Ok(batch);
            }
            if method.code.is_none()
                || (method.access & (ACC_ABSTRACT | ACC_NATIVE)) != 0
                || method.name == "<clinit>"
            {
                continue;
            }
            let is_static = (method.access & ACC_STATIC) != 0;
            let Some((param_types, _ret)) = parse_abi_descriptor(&method.descriptor, is_static)
            else {
                continue;
            };
            batch.methods_inspected += 1;
            if method.code.as_ref().is_some_and(|code| !code.exception_handler_pcs.is_empty()) {
                batch.requires_unwinding += 1;
                continue;
            }
            if let Ok(func) =
                lift_class_method_with_descriptor(&parsed, &method.name, &method.descriptor)
                && func.verify().is_ok()
            {
                if needs_java_arithmetic(&func) {
                    batch.requires_unwinding += 1;
                    continue;
                }
                batch.methods.push(LiftedMethod {
                    class_name: parsed.name.clone(),
                    method_name: method.name.clone(),
                    descriptor: method.descriptor.clone(),
                    param_types,
                    func,
                });
            }
        }
    }

    Ok(batch)
}

// Planning and execution must agree on cache eligibility. A filename,
// object header or matching size cannot establish which code was emitted.
pub(crate) fn validated_object(
    path: &Path,
    key: &str,
    jar_sha256: &str,
) -> Option<ClientAotCompileReceipt> {
    let metadata = fs::read(path.with_extension("meta.json")).ok()?;
    let mut receipt: ClientAotCompileReceipt = serde_json::from_slice(&metadata).ok()?;
    if receipt.cache_key != key || receipt.jar_sha256 != jar_sha256
        || receipt.methods_compiled == 0 || receipt.symbols.len() != receipt.methods_compiled
    {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if receipt.object_bytes != bytes.len() || !is_valid_object_magic(&bytes)
        || receipt.object_sha256 != horizon_mmt::sha256::sha256_hex(&bytes)
    {
        return None;
    }
    receipt.cache_hit = true;
    receipt.object_path = path.to_owned();
    Some(receipt)
}

/// Compiles lifted JVM methods from `jar_path` into a real native `.o` object file
/// (COFF on Windows, ELF on Linux) stored under `object_cache_dir` keyed by
/// `(jar_sha256, mmt_fingerprint, mc_version, loader)`.
///
/// Warm cache hits validate the complete object against its receipt and return without
/// touching the modpack directory.
pub fn compile_jar_to_cached_object(
    snapshot: &MmtSnapshot,
    jar_path: &Path,
    object_cache_dir: &Path,
    mc_version: &str,
    loader: &str,
    max_methods: usize,
) -> Result<ClientAotCompileReceipt, String> {
    let jar_name = jar_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let jar_sha256 = hash_file_sha256(jar_path).map_err(|e| e.to_string())?;
    let cache_key = crate::object_cache_key(snapshot, &jar_sha256, mc_version, loader);
    let object_path = object_cache_dir.join(format!("{cache_key}.o"));
    let meta_path = object_cache_dir.join(format!("{cache_key}.meta.json"));

    if let Some(mut cached) = validated_object(&object_path, &cache_key, &jar_sha256)
        && cached.method_limit == max_methods
    {
        cached.jar_name = jar_name;
        return Ok(cached);
    }

    let jar_bytes =
        fs::read(jar_path).map_err(|e| format!("read jar {}: {e}", jar_path.display()))?;
    let batch = lift_jar_methods(&jar_bytes, max_methods)?;
    let compiler = AotObjectCompiler::new();

    // Filter to methods that individually lower cleanly into native Cranelift object code.
    let mut compilable: Vec<(String, &LiftedMethod)> = Vec::new();
    for (idx, method) in batch.methods.iter().enumerate() {
        let sym = sanitize_symbol(&method.class_name, &method.method_name, idx);
        let probe = [(sym.as_str(), &method.func, method.param_types.as_slice())];
        if compiler
            .compile_scalar_batch_to_object("probe", &probe)
            .is_ok()
        {
            compilable.push((sym, method));
        }
    }

    if compilable.is_empty() {
        return Err(format!(
            "no compilable methods found in {} (classes={}, inspected={}, lifted={}, requires_unwinding={})",
            jar_name,
            batch.jar_classes,
            batch.methods_inspected,
            batch.methods.len(),
            batch.requires_unwinding
        ));
    }

    let batch_args: Vec<(&str, &IrFunc, &[IrType])> = compilable
        .iter()
        .map(|(sym, m)| (sym.as_str(), &m.func, m.param_types.as_slice()))
        .collect();
    let module_name = format!("horizon_mmt_{}", &cache_key[..cache_key.len().min(16)]);
    let obj_bytes = compiler
        .compile_scalar_batch_to_object(&module_name, &batch_args)
        .map_err(|e| format!("cranelift object compile for {jar_name}: {e}"))?;

    if !is_valid_object_magic(&obj_bytes) {
        return Err(format!(
            "emitted object for {jar_name} failed object magic check"
        ));
    }

    fs::create_dir_all(object_cache_dir)
        .map_err(|e| format!("create cache dir {}: {e}", object_cache_dir.display()))?;
    let tmp_path = object_cache_dir.join(format!("{cache_key}.{}.tmp", std::process::id()));
    fs::write(&tmp_path, &obj_bytes)
        .map_err(|e| format!("write temp object {}: {e}", tmp_path.display()))?;
    fs::rename(&tmp_path, &object_path)
        .map_err(|e| format!("commit object {}: {e}", object_path.display()))?;

    let symbols: Vec<CompiledMethodSymbol> = compilable
        .iter()
        .map(|(sym, m)| CompiledMethodSymbol {
            class_name: m.class_name.clone(),
            method_name: m.method_name.clone(),
            descriptor: m.descriptor.clone(),
            symbol_name: sym.clone(),
            ir_insts: m.func.inst_count(),
        })
        .collect();

    let receipt = ClientAotCompileReceipt {
        jar_name,
        jar_sha256,
        cache_key,
        object_path,
        cache_hit: false,
        jar_classes: batch.jar_classes,
        methods_inspected: batch.methods_inspected,
        requires_unwinding: batch.requires_unwinding,
        methods_lifted: batch.methods.len(),
        methods_compiled: symbols.len(),
        object_bytes: obj_bytes.len(),
        object_sha256: horizon_mmt::sha256::sha256_hex(&obj_bytes),
        method_limit: max_methods,
        symbols,
    };

    let metadata = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
    fs::write(&meta_path, metadata)
        .map_err(|e| format!("write object metadata {}: {e}", meta_path.display()))?;

    Ok(receipt)
}

/// Compiles one verified `IrFunc` to live executable Cranelift machine code bound
/// to the supplied C-ABI host hook table.
pub fn compile_ir_jit_with_hooks(
    func: &IrFunc,
    param_count: usize,
    hooks: Vec<(u32, *const u8)>,
) -> Result<CompiledNativeFn, String> {
    if needs_java_arithmetic(func) {
        return Err("integer division and remainder require Java exception handling".to_owned());
    }
    let compiler = CraneliftCompiler::with_host_hooks(hooks);
    compiler
        .compile_with_ctx(func, param_count)
        .map_err(|e| e.to_string())
}

/// Lifts, JIT-compiles, emits `.o` bytes, and differentially verifies a real mod
/// `.jar` against the pure-Rust IR interpreter via `mchyper-aot`.
pub fn compile_and_verify_jar(
    jar_bytes: &[u8],
    max_methods: usize,
) -> Result<RealJarAotReport, String> {
    compile_and_verify_jar_aot(jar_bytes, max_methods)
}
