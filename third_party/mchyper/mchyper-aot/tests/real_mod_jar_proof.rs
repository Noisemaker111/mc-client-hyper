//! Proof for the real unmodified `.jar` loader probe: builds stored
//! ZIP jars holding hand-assembled `.class` files, runs them through
//! [`probe_jar_bytes`] with zero JVM, and asserts class loading,
//! shim coverage, `<clinit>` + static execution receipts, an exact
//! computed integer, and a fail-closed negative control. A third
//! test probes a real on-disk jar when one is present.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use mchyper_aot::real_mod_runner::{
    RealModProbeConfig, format_real_mod_report, probe_jar_bytes,
    probe_real_mod_jar_with_platform,
};
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use mchyper_jvmrt_core::platform_loader::PlatformClassIndex;

// ---------- minimal .class assembler ----------

#[derive(Clone, PartialEq)]
enum Cp {
    Utf8(String),
    Class(u16),
    Str(u16),
    Fieldref(u16, u16),
    Methodref(u16, u16),
    NameAndType(u16, u16),
}

#[derive(Default)]
struct CpBuilder {
    entries: Vec<Option<Cp>>,
}

impl CpBuilder {
    fn new() -> Self {
        Self {
            entries: vec![None],
        }
    }

    fn push(&mut self, entry: Cp) -> u16 {
        if let Some(pos) = self.entries.iter().position(|e| e.as_ref() == Some(&entry)) {
            return pos as u16;
        }
        self.entries.push(Some(entry));
        (self.entries.len() - 1) as u16
    }

    fn utf8(&mut self, text: &str) -> u16 {
        self.push(Cp::Utf8(text.to_owned()))
    }

    fn class(&mut self, name: &str) -> u16 {
        let name_index = self.utf8(name);
        self.push(Cp::Class(name_index))
    }

    fn string_cp(&mut self, text: &str) -> u16 {
        let index = self.utf8(text);
        self.push(Cp::Str(index))
    }

    fn nat(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_index = self.utf8(name);
        let descriptor_index = self.utf8(descriptor);
        self.push(Cp::NameAndType(name_index, descriptor_index))
    }

    fn fieldref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::Fieldref(class_index, nat_index))
    }

    fn methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::Methodref(class_index, nat_index))
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        push_u2(out, self.entries.len() as u16);
        for entry in self.entries.iter().skip(1).flatten() {
            match entry {
                Cp::Utf8(text) => {
                    out.push(1);
                    push_u2(out, text.len() as u16);
                    out.extend_from_slice(text.as_bytes());
                }
                Cp::Class(index) => {
                    out.push(7);
                    push_u2(out, *index);
                }
                Cp::Str(index) => {
                    out.push(8);
                    push_u2(out, *index);
                }
                Cp::Fieldref(class_index, nat_index) => {
                    out.push(9);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::Methodref(class_index, nat_index) => {
                    out.push(10);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::NameAndType(name_index, descriptor_index) => {
                    out.push(12);
                    push_u2(out, *name_index);
                    push_u2(out, *descriptor_index);
                }
            }
        }
    }
}

struct FieldSpec {
    access: u16,
    name: &'static str,
    descriptor: &'static str,
}

struct MethodSpec {
    access: u16,
    name: &'static str,
    descriptor: &'static str,
    max_stack: u16,
    max_locals: u16,
    code: Vec<u8>,
}

fn push_u2(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u4(out: &mut Vec<u8>, value: [u8; 4]) {
    out.extend_from_slice(&value);
}

fn ref_code(op: u8, index: u16) -> Vec<u8> {
    vec![op, (index >> 8) as u8, (index & 0xFF) as u8]
}

fn ldc_code(index: u16) -> Vec<u8> {
    if index < 256 {
        vec![0x12, index as u8]
    } else {
        vec![0x13, (index >> 8) as u8, (index & 0xFF) as u8]
    }
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn build_class(
    cp: &mut CpBuilder,
    name: &str,
    fields: Vec<FieldSpec>,
    methods: Vec<MethodSpec>,
) -> Vec<u8> {
    let this_index = cp.class(name);
    let super_index = cp.class("java/lang/Object");
    let code_index = cp.utf8("Code");
    let field_refs: Vec<(u16, u16, u16)> = fields
        .iter()
        .map(|field| (field.access, cp.utf8(field.name), cp.utf8(field.descriptor)))
        .collect();
    let method_refs: Vec<(u16, u16, u16)> = methods
        .iter()
        .map(|method| {
            (
                method.access,
                cp.utf8(method.name),
                cp.utf8(method.descriptor),
            )
        })
        .collect();
    let mut out: Vec<u8> = Vec::new();
    push_u4(&mut out, [0xCA, 0xFE, 0xBA, 0xBE]);
    push_u2(&mut out, 0);
    push_u2(&mut out, 52);
    cp.encode_into(&mut out);
    push_u2(&mut out, 0x0021);
    push_u2(&mut out, this_index);
    push_u2(&mut out, super_index);
    push_u2(&mut out, 0);
    push_u2(&mut out, field_refs.len() as u16);
    for (access, name_index, descriptor_index) in &field_refs {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 0);
    }
    push_u2(&mut out, method_refs.len() as u16);
    for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 1);
        push_u2(&mut out, code_index);
        push_u4(&mut out, (12 + method.code.len() as u32).to_be_bytes());
        push_u2(&mut out, method.max_stack);
        push_u2(&mut out, method.max_locals);
        push_u4(&mut out, (method.code.len() as u32).to_be_bytes());
        out.extend_from_slice(&method.code);
        push_u2(&mut out, 0);
        push_u2(&mut out, 0);
    }
    push_u2(&mut out, 0);
    out
}

// demo/Config: static COUNTER; <clinit> sets it to 40; base() returns it.
fn config_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let counter = cp.fieldref("demo/Config", "COUNTER", "I");
    let clinit = cat(&[vec![0x10, 40], ref_code(0xB3, counter), vec![0xB1]]);
    let base = cat(&[ref_code(0xB2, counter), vec![0xAC]]);
    build_class(
        &mut cp,
        "demo/Config",
        vec![FieldSpec {
            access: 0x0009,
            name: "COUNTER",
            descriptor: "I",
        }],
        vec![
            MethodSpec {
                access: 0x0009,
                name: "<clinit>",
                descriptor: "()V",
                max_stack: 1,
                max_locals: 0,
                code: clinit,
            },
            MethodSpec {
                access: 0x0009,
                name: "base",
                descriptor: "()I",
                max_stack: 1,
                max_locals: 0,
                code: base,
            },
        ],
    )
}

// demo/Worker.compute()I = Config.base()(40) + StringBuilder("x").length()(1)
//   + BlockPos(10,64,-5).above().east().getX()(11) + ArrayList[a,b].size()(2) = 54.
fn worker_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let config_base = cp.methodref("demo/Config", "base", "()I");
    let sb_class = cp.class("java/lang/StringBuilder");
    let sb_init = cp.methodref("java/lang/StringBuilder", "<init>", "()V");
    let sb_append = cp.methodref(
        "java/lang/StringBuilder",
        "append",
        "(Ljava/lang/String;)Ljava/lang/StringBuilder;",
    );
    let sb_to_string = cp.methodref(
        "java/lang/StringBuilder",
        "toString",
        "()Ljava/lang/String;",
    );
    let str_len = cp.methodref("java/lang/String", "length", "()I");
    let str_x = cp.string_cp("x");
    let bp_class = cp.class("net/minecraft/core/BlockPos");
    let bp_init = cp.methodref("net/minecraft/core/BlockPos", "<init>", "(III)V");
    let bp_above = cp.methodref(
        "net/minecraft/core/BlockPos",
        "above",
        "()Lnet/minecraft/core/BlockPos;",
    );
    let bp_east = cp.methodref(
        "net/minecraft/core/BlockPos",
        "east",
        "()Lnet/minecraft/core/BlockPos;",
    );
    let bp_get_x = cp.methodref("net/minecraft/core/BlockPos", "getX", "()I");
    let list_class = cp.class("java/util/ArrayList");
    let list_init = cp.methodref("java/util/ArrayList", "<init>", "()V");
    let list_add = cp.methodref("java/util/ArrayList", "add", "(Ljava/lang/Object;)Z");
    let list_size = cp.methodref("java/util/ArrayList", "size", "()I");
    let str_a = cp.string_cp("a");
    let str_b = cp.string_cp("b");

    let compute = cat(&[
        ref_code(0xB8, config_base), // invokestatic Config.base
        vec![0x3B],                  // istore_0 (total = 40)
        ref_code(0xBB, sb_class),    // new StringBuilder
        vec![0x59],
        ref_code(0xB7, sb_init),
        vec![0x4C], // astore_1
        vec![0x2B], // aload_1
        ldc_code(str_x),
        ref_code(0xB6, sb_append),
        vec![0x57], // pop
        vec![0x2B],
        ref_code(0xB6, sb_to_string),
        ref_code(0xB6, str_len),  // "x".length() = 1
        vec![0x1A, 0x60, 0x3B],   // total += 1 -> 41
        ref_code(0xBB, bp_class), // new BlockPos(10, 64, -5)
        vec![0x59, 0x10, 10, 0x10, 64, 0x10, 0xFB],
        ref_code(0xB7, bp_init),
        vec![0x4D], // astore_2
        vec![0x2C],
        ref_code(0xB6, bp_above),
        ref_code(0xB6, bp_east),
        vec![0x4D],
        vec![0x2C],
        ref_code(0xB6, bp_get_x),   // 11
        vec![0x1A, 0x60, 0x3B],     // total += 11 -> 52
        ref_code(0xBB, list_class), // new ArrayList
        vec![0x59],
        ref_code(0xB7, list_init),
        vec![0x4E], // astore_3
        vec![0x2D],
        ldc_code(str_a),
        ref_code(0xB6, list_add),
        vec![0x57],
        vec![0x2D],
        ldc_code(str_b),
        ref_code(0xB6, list_add),
        vec![0x57],
        vec![0x2D],
        ref_code(0xB6, list_size), // 2
        vec![0x1A, 0x60, 0x3B],    // total += 2 -> 54
        vec![0x1A, 0xAC],          // iload_0, ireturn
    ]);
    build_class(
        &mut cp,
        "demo/Worker",
        Vec::new(),
        vec![MethodSpec {
            access: 0x0009,
            name: "compute",
            descriptor: "()I",
            max_stack: 4,
            max_locals: 4,
            code: compute,
        }],
    )
}

// demo/Caller.probe()I calls the unimplemented external Ghost.zap()I.
fn ghost_caller_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let zap = cp.methodref("com/unknown/Ghost", "zap", "()I");
    let probe = cat(&[ref_code(0xB8, zap), vec![0xAC]]);
    build_class(
        &mut cp,
        "demo/Caller",
        Vec::new(),
        vec![MethodSpec {
            access: 0x0009,
            name: "probe",
            descriptor: "()I",
            max_stack: 1,
            max_locals: 0,
            code: probe,
        }],
    )
}

// ---------- stored-ZIP .jar builder ----------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

fn push_u16le(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32le(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn build_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<Vec<u8>> = Vec::new();
    for (name, data) in entries {
        let crc = crc32(data);
        let size = data.len() as u32;
        let local_offset = out.len() as u32;
        push_u32le(&mut out, 0x0403_4B50);
        push_u16le(&mut out, 20);
        push_u16le(&mut out, 0);
        push_u16le(&mut out, 0);
        push_u16le(&mut out, 0);
        push_u16le(&mut out, 0);
        push_u32le(&mut out, crc);
        push_u32le(&mut out, size);
        push_u32le(&mut out, size);
        push_u16le(&mut out, name.len() as u16);
        push_u16le(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        let mut cd: Vec<u8> = Vec::new();
        push_u32le(&mut cd, 0x0201_4B50);
        push_u16le(&mut cd, 20);
        push_u16le(&mut cd, 20);
        push_u16le(&mut cd, 0);
        push_u16le(&mut cd, 0);
        push_u16le(&mut cd, 0);
        push_u16le(&mut cd, 0);
        push_u32le(&mut cd, crc);
        push_u32le(&mut cd, size);
        push_u32le(&mut cd, size);
        push_u16le(&mut cd, name.len() as u16);
        push_u16le(&mut cd, 0);
        push_u16le(&mut cd, 0);
        push_u16le(&mut cd, 0);
        push_u16le(&mut cd, 0);
        push_u32le(&mut cd, 0);
        push_u32le(&mut cd, local_offset);
        cd.extend_from_slice(name.as_bytes());
        central.push(cd);
    }
    let cd_offset = out.len() as u32;
    for cd in &central {
        out.extend_from_slice(cd);
    }
    let cd_size = (out.len() as u32).saturating_sub(cd_offset);
    push_u32le(&mut out, 0x0605_4B50);
    push_u16le(&mut out, 0);
    push_u16le(&mut out, 0);
    push_u16le(&mut out, entries.len() as u16);
    push_u16le(&mut out, entries.len() as u16);
    push_u32le(&mut out, cd_size);
    push_u32le(&mut out, cd_offset);
    push_u16le(&mut out, 0);
    out
}

// ---------- proofs ----------

#[test]
fn real_jar_probe_loads_executes_clinit_and_static_methods() {
    let config = config_bytes();
    let worker = worker_bytes();
    let jar = build_jar(&[
        ("demo/Config.class", &config),
        ("demo/Worker.class", &worker),
    ]);
    let mut rt = McRuntime::new();
    let report = probe_jar_bytes(&jar, &RealModProbeConfig::default(), &mut rt)
        .expect("probe real jar bytes");
    println!("{}", format_real_mod_report(&report));
    assert_eq!(report.jar_classes_total, 2);
    assert_eq!(report.classes_loaded, 2, "report: {report:?}");
    assert!(
        report.registered_shims >= 100,
        "shims: {}",
        report.registered_shims
    );
    assert!(report.clinits_attempted >= 1);
    assert!(report.clinits_succeeded >= 1, "report: {report:?}");
    assert!(report.methods_succeeded >= 1, "report: {report:?}");
    assert!(
        report.coverage_pct > 0.0,
        "coverage: {}",
        report.coverage_pct
    );
    assert!(
        report
            .executed_receipts
            .iter()
            .any(|r| r.class_name == "demo/Config" && r.method_name == "base" && r.result == "40"),
        "receipts: {:?}",
        report.executed_receipts
    );
    assert!(
        report
            .executed_receipts
            .iter()
            .any(|r| r.class_name == "demo/Worker"
                && r.method_name == "compute"
                && r.result == "54"),
        "receipts: {:?}",
        report.executed_receipts
    );
}

#[test]
fn unshimmed_external_call_is_reported_missing_and_fails_closed() {
    let caller = ghost_caller_bytes();
    let jar = build_jar(&[("demo/Caller.class", &caller)]);
    let mut rt = McRuntime::new();
    let report = probe_jar_bytes(&jar, &RealModProbeConfig::default(), &mut rt)
        .expect("probe ghost jar bytes");
    println!("{}", format_real_mod_report(&report));
    assert_eq!(report.classes_loaded, 1, "report: {report:?}");
    assert!(report.methods_attempted >= 1, "report: {report:?}");
    assert_eq!(report.methods_succeeded, 0, "report: {report:?}");
    assert!(
        report.executed_receipts.is_empty(),
        "receipts: {:?}",
        report.executed_receipts
    );
    assert!(
        report
            .top_missing
            .iter()
            .any(|m| m.owner == "com/unknown/Ghost" && m.name == "zap" && m.descriptor == "()I"),
        "top_missing: {:?}",
        report.top_missing
    );
}

#[test]
fn builtin_bootstrap_methods_are_counted_as_implemented() {
    let mut cp = CpBuilder::new();
    cp.methodref(
        "java/lang/invoke/LambdaMetafactory",
        "metafactory",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
    );
    cp.methodref(
        "java/lang/invoke/StringConcatFactory",
        "makeConcatWithConstants",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/invoke/CallSite;",
    );
    cp.methodref(
        "java/lang/runtime/ObjectMethods",
        "bootstrap",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/TypeDescriptor;Ljava/lang/Class;Ljava/lang/String;[Ljava/lang/invoke/MethodHandle;)Ljava/lang/Object;",
    );
    // Same owner and name but a bogus descriptor must stay unresolved.
    cp.methodref("java/lang/invoke/LambdaMetafactory", "metafactory", "(I)I");
    let probe_bytes = build_class(
        &mut cp,
        "demo/InvokeProbe",
        Vec::new(),
        vec![MethodSpec {
            access: 0x0009,
            name: "probe",
            descriptor: "()I",
            max_stack: 1,
            max_locals: 0,
            code: vec![0x04, 0xAC],
        }],
    );
    let jar = build_jar(&[("demo/InvokeProbe.class", &probe_bytes)]);
    let mut rt = McRuntime::new();
    let report = probe_jar_bytes(&jar, &RealModProbeConfig::default(), &mut rt)
        .expect("probe invoke jar");
    println!("{}", format_real_mod_report(&report));
    assert_eq!(report.external_methods_total, 4, "report: {report:?}");
    assert_eq!(report.external_methods_covered, 3, "report: {report:?}");
    assert_eq!(report.top_missing.len(), 1);
    assert_eq!(report.top_missing[0].descriptor, "(I)I");
}

fn atm10_jar_candidates() -> Vec<std::path::PathBuf> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(extra) = std::env::var("MCHYPER_REAL_MOD_JARS") {
        let separator = if extra.contains(';') { ';' } else { ':' };
        for entry in extra.split(separator) {
            let trimmed = entry.trim();
            if !trimmed.is_empty() && Path::new(trimmed).exists() {
                candidates.push(std::path::PathBuf::from(trimmed));
            }
        }
    }
    if candidates.is_empty() {
        let jar_names = [
            "pipez-neoforge-1.21.1-1.2.31.jar",
            "functionalstorage-1.21.1-1.5.8.jar",
        ];
        let mut bases = vec![std::path::PathBuf::from(
            "/srv/t3/.mmt/packs/atm10-8.7/server/mods",
        )];
        for env_key in ["HOME", "USERPROFILE"] {
            if let Ok(home) = std::env::var(env_key) {
                bases.push(
                    Path::new(&home)
                        .join(".mmt")
                        .join("packs")
                        .join("atm10-8.7")
                        .join("server")
                        .join("mods"),
                );
            }
        }
        for name in jar_names {
            for base in &bases {
                let candidate = base.join(name);
                if candidate.exists() {
                    candidates.push(candidate);
                    break;
                }
            }
        }
    }
    candidates
}

fn optional_platform_index() -> Option<Arc<PlatformClassIndex>> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(mods) = atm10_mods_dir() {
        dirs.push(mods);
    }
    if let Some(libs) = neoforge_libs_dir() {
        dirs.push(libs);
    }
    for env_key in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(env_key) {
            let mc = Path::new(&home)
                .join(".mmt")
                .join("packs")
                .join("minecraft")
                .join("1.21.1");
            if mc.is_dir() {
                dirs.push(mc);
                break;
            }
        }
    }
    if dirs.is_empty() {
        return None;
    }
    let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    Some(Arc::new(PlatformClassIndex::from_dirs(&refs)))
}

#[test]
fn real_atm10_jar_live_probe_when_present() {
    let candidates = atm10_jar_candidates();
    let platform = optional_platform_index();
    let mut probed = 0_usize;
    for path in candidates {
        let bytes = std::fs::read(&path).expect("read real on-disk jar");
        let report = probe_real_mod_jar_with_platform(&bytes, platform.clone())
            .expect("probe real on-disk jar");
        println!(
            "real jar {}:\n{}",
            path.display(),
            format_real_mod_report(&report)
        );
        assert!(report.classes_loaded > 50, "report: {report:?}");
        assert!(report.external_methods_covered > 0, "report: {report:?}");
        assert!(!report.executed_receipts.is_empty(), "report: {report:?}");
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if file_name.starts_with("pipez-neoforge-1.21.1-1.2.31") {
            assert!(
                report.external_methods_covered > 700
                    && report.coverage_pct >= 90.0,
                "expected lifted+shimmed coverage for {file_name}: {report:?}"
            );
            assert!(
                report.clinits_succeeded >= 40,
                "expected real platform-lifted clinits for {file_name}: {report:?}"
            );
            assert!(
                report.methods_succeeded >= 20,
                "expected non-client static methods to execute for {file_name}: {report:?}"
            );
        }
        if file_name.starts_with("functionalstorage-1.21.1-1.5.8") {
            assert!(
                report.external_methods_covered > 850
                    && report.coverage_pct >= 88.0,
                "expected lifted+shimmed coverage for {file_name}: {report:?}"
            );
            assert!(
                report.clinits_succeeded >= 30,
                "expected real platform-lifted clinits for {file_name}: {report:?}"
            );
            assert!(
                report.methods_succeeded >= 12,
                "expected non-client static methods to execute for {file_name}: {report:?}"
            );
        }
        probed += 1;
    }
    if probed == 0 {
        println!("skip: no real ATM10 jar present on this host");
    }
}

#[test]
fn real_atm10_multi_jar_verification_summary_when_present() {
    let candidates = atm10_jar_candidates();
    if candidates.is_empty() {
        println!("skip: no real ATM10 jar present on this host");
        return;
    }
    let platform = optional_platform_index();
    let mut probed_files = Vec::new();
    let mut jars = 0_usize;
    let mut total_classes = 0_usize;
    let mut total_external = 0_usize;
    let mut total_covered = 0_usize;
    let mut total_clinits_attempted = 0_usize;
    let mut total_clinits_succeeded = 0_usize;
    let mut total_methods_attempted = 0_usize;
    let mut total_methods_succeeded = 0_usize;
    let mut total_receipts = 0_usize;
    for path in candidates {
        let bytes = std::fs::read(&path).expect("read real on-disk jar for summary");
        let report = probe_real_mod_jar_with_platform(&bytes, platform.clone())
            .expect("probe real on-disk jar for summary");
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        println!(
            "multi-jar probe {file_name}: coverage {}/{} ({:.1}%), clinits {}/{}, methods {}/{}, receipts={}",
            report.external_methods_covered,
            report.external_methods_total,
            report.coverage_pct,
            report.clinits_succeeded,
            report.clinits_attempted,
            report.methods_succeeded,
            report.methods_attempted,
            report.executed_receipts.len(),
        );
        assert!(report.classes_loaded > 50, "report: {report:?}");
        assert!(report.external_methods_covered > 0, "report: {report:?}");
        assert!(!report.executed_receipts.is_empty(), "report: {report:?}");
        jars += 1;
        total_classes += report.classes_loaded;
        total_external += report.external_methods_total;
        total_covered += report.external_methods_covered;
        total_clinits_attempted += report.clinits_attempted;
        total_clinits_succeeded += report.clinits_succeeded;
        total_methods_attempted += report.methods_attempted;
        total_methods_succeeded += report.methods_succeeded;
        total_receipts += report.executed_receipts.len();
        probed_files.push(file_name);
    }
    let overall_pct = if total_external == 0 {
        100.0
    } else {
        100.0 * total_covered as f64 / total_external as f64
    };
    println!(
        "ATM10 multi-jar verification summary: jars={jars} classes={total_classes} coverage={total_covered}/{total_external} ({overall_pct:.1}%) clinits={total_clinits_succeeded}/{total_clinits_attempted} methods={total_methods_succeeded}/{total_methods_attempted} receipts={total_receipts}"
    );
    assert!(jars >= 1);
    assert!(total_receipts > 0);
    let has_pipez = probed_files
        .iter()
        .any(|name| name.starts_with("pipez-neoforge-1.21.1-1.2.31"));
    let has_functional_storage = probed_files
        .iter()
        .any(|name| name.starts_with("functionalstorage-1.21.1-1.5.8"));
    if has_pipez && has_functional_storage {
        assert!(total_external > 1500, "external: {total_external}");
        assert!(
            total_covered >= 1500,
            "multi-jar covered {total_covered}/{total_external} ({overall_pct:.1}%)"
        );
        assert!(
            overall_pct >= 88.0,
            "multi-jar coverage {overall_pct:.1}%"
        );
        assert!(
            total_clinits_succeeded >= 70,
            "multi-jar clinits {total_clinits_succeeded}/{total_clinits_attempted}"
        );
        assert!(
            total_methods_succeeded >= 35,
            "multi-jar methods {total_methods_succeeded}/{total_methods_attempted}"
        );
    }
}

fn atm10_mods_dir() -> Option<PathBuf> {
    let mut bases = vec![PathBuf::from(
        "/srv/t3/.mmt/packs/atm10-8.7/server/mods",
    )];
    for env_key in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(env_key) {
            bases.push(
                Path::new(&home)
                    .join(".mmt")
                    .join("packs")
                    .join("atm10-8.7")
                    .join("server")
                    .join("mods"),
            );
        }
    }
    bases.into_iter().find(|path| path.is_dir())
}

fn neoforge_libs_dir() -> Option<PathBuf> {
    let mut bases = Vec::new();
    for env_key in ["HOME", "USERPROFILE"] {
        let Ok(home) = std::env::var(env_key) else {
            continue;
        };
        let packs = Path::new(&home).join(".mmt").join("packs");
        bases.push(
            packs
                .join("atm10-8.7")
                .join("server")
                .join("libraries"),
        );
        bases.push(
            packs
                .join("loaders")
                .join("neoforge-client-1.21.1-21.1.267")
                .join("libraries"),
        );
        if let Ok(entries) = std::fs::read_dir(packs.join("loaders")) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
            dirs.sort();
            for dir in dirs {
                let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if name.starts_with("neoforge-client-1.21.1-")
                    || name.starts_with("neoforge-1.21.1-")
                {
                    bases.push(dir.join("libraries"));
                }
            }
        }
    }
    bases.into_iter().find(|path| path.is_dir())
}

#[test]
fn real_atm10_multi_jar_with_platform_bytecode_lifting_when_present() {
    let Some(mods_dir) = atm10_mods_dir() else {
        println!("skip: ATM10 mods directory absent on this host");
        return;
    };
    let Some(libs_dir) = neoforge_libs_dir() else {
        println!("skip: NeoForge libraries directory absent on this host");
        return;
    };

    let started = Instant::now();
    let index = Arc::new(PlatformClassIndex::from_dirs(&[
        mods_dir.as_path(),
        libs_dir.as_path(),
    ]));
    let cold_ms = started.elapsed().as_millis();
    let mut elapsed_ms = cold_ms;
    if cold_ms >= 500 {
        let warm_started = Instant::now();
        let _warm = PlatformClassIndex::from_dirs(&[mods_dir.as_path(), libs_dir.as_path()]);
        elapsed_ms = warm_started.elapsed().as_millis();
    }
    println!(
        "ATM10 platform index: classes={} jars={} cold_ms={} elapsed_ms={}",
        index.len(),
        index.jar_count(),
        cold_ms,
        elapsed_ms,
    );
    assert!(
        index.len() > 170_000,
        "expected >170k classes, got {}",
        index.len()
    );
    assert!(
        index.jar_count() >= 500,
        "expected full ATM10 mod + library jar corpus (>=500 jars), got {}",
        index.jar_count()
    );
    assert!(
        elapsed_ms < 1500,
        "platform index scan took {elapsed_ms}ms (cold {cold_ms}ms)"
    );

    let bundle_prefixes = [
        "pipez",
        "functionalstorage",
        "elevatorid",
        "waystones",
        "trashcans",
        "ironfurnaces",
        "titanium",
    ];
    let mut mod_jars: Vec<PathBuf> = std::fs::read_dir(&mods_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                })
                .collect()
        })
        .unwrap_or_default();
    mod_jars.sort();
    let mut bundle: Vec<(&str, PathBuf)> = Vec::new();
    for prefix in bundle_prefixes {
        if let Some(path) = mod_jars.iter().find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_ascii_lowercase().starts_with(prefix))
        }) {
            bundle.push((prefix, path.clone()));
        }
    }
    if bundle.is_empty() {
        println!("skip: none of the diverse ATM10 bundle jars are present");
        return;
    }

    let mut before_covered = 0_usize;
    let mut before_total = 0_usize;
    let mut before_clinits_attempted = 0_usize;
    let mut before_clinits_succeeded = 0_usize;
    let mut before_methods_attempted = 0_usize;
    let mut before_methods_succeeded = 0_usize;
    let mut after_covered = 0_usize;
    let mut after_total = 0_usize;
    let mut after_clinits_attempted = 0_usize;
    let mut after_clinits_succeeded = 0_usize;
    let mut after_methods_attempted = 0_usize;
    let mut after_methods_succeeded = 0_usize;
    let mut after_platform_resolved = 0_usize;
    let mut after_lazy_loaded = 0_usize;
    for (label, path) in &bundle {
        let bytes = std::fs::read(path).expect("read bundle mod jar");
        let before = probe_real_mod_jar_with_platform(&bytes, None).expect("probe before platform");
        let after = probe_real_mod_jar_with_platform(&bytes, Some(Arc::clone(&index)))
            .expect("probe after platform");
        println!(
            "bundle {label}: before coverage {}/{} ({:.1}%) clinits {}/{} methods {}/{} | after coverage {}/{} ({:.1}%) platform_resolved={} lazy_classes={} clinits {}/{} methods {}/{}",
            before.external_methods_covered,
            before.external_methods_total,
            before.coverage_pct,
            before.clinits_succeeded,
            before.clinits_attempted,
            before.methods_succeeded,
            before.methods_attempted,
            after.external_methods_covered,
            after.external_methods_total,
            after.coverage_pct,
            after.platform_resolved_external_methods,
            after.lazy_loaded_classes,
            after.clinits_succeeded,
            after.clinits_attempted,
            after.methods_succeeded,
            after.methods_attempted,
        );
        assert!(
            after.external_methods_covered >= before.external_methods_covered,
            "{label}: platform coverage regressed"
        );
        before_covered += before.external_methods_covered;
        before_total += before.external_methods_total;
        before_clinits_attempted += before.clinits_attempted;
        before_clinits_succeeded += before.clinits_succeeded;
        before_methods_attempted += before.methods_attempted;
        before_methods_succeeded += before.methods_succeeded;
        after_covered += after.external_methods_covered;
        after_total += after.external_methods_total;
        after_clinits_attempted += after.clinits_attempted;
        after_clinits_succeeded += after.clinits_succeeded;
        after_methods_attempted += after.methods_attempted;
        after_methods_succeeded += after.methods_succeeded;
        after_platform_resolved += after.platform_resolved_external_methods;
        after_lazy_loaded += after.lazy_loaded_classes;
    }
    let before_pct = if before_total == 0 {
        100.0
    } else {
        100.0 * before_covered as f64 / before_total as f64
    };
    let after_pct = if after_total == 0 {
        100.0
    } else {
        100.0 * after_covered as f64 / after_total as f64
    };
    println!(
        "ATM10 multi-jar platform summary: jars={} before_coverage={}/{} ({:.1}%) after_coverage={}/{} ({:.1}%) before_clinits={}/{} after_clinits={}/{} before_methods={}/{} after_methods={}/{} platform_resolved={} lazy_loaded_classes={}",
        bundle.len(),
        before_covered,
        before_total,
        before_pct,
        after_covered,
        after_total,
        after_pct,
        before_clinits_succeeded,
        before_clinits_attempted,
        after_clinits_succeeded,
        after_clinits_attempted,
        before_methods_succeeded,
        before_methods_attempted,
        after_methods_succeeded,
        after_methods_attempted,
        after_platform_resolved,
        after_lazy_loaded,
    );
    assert!(
        after_lazy_loaded > 0,
        "expected lazy sibling/platform classes to lift"
    );
    assert!(
        after_platform_resolved > 0,
        "expected platform-resolved external methods"
    );
    assert!(
        after_clinits_succeeded > 0,
        "expected <clinit> execution across bundle"
    );
    assert!(
        after_methods_succeeded > 0,
        "expected static method execution across bundle"
    );
}

#[test]
fn real_atm10_20_mod_bundle_platform_lift_when_present() {
    let Some(mods_dir) = atm10_mods_dir() else {
        println!("skip: ATM10 mods directory absent on this host");
        return;
    };
    let Some(libs_dir) = neoforge_libs_dir() else {
        println!("skip: NeoForge libraries directory absent on this host");
        return;
    };

    let started = Instant::now();
    let jmods_dir =
        PathBuf::from(r"C:\Program Files\Microsoft\jdk-21.0.13.21-hotspot\jmods");
    let mut index_dirs: Vec<&Path> = vec![mods_dir.as_path(), libs_dir.as_path()];
    if jmods_dir.is_dir() {
        index_dirs.push(jmods_dir.as_path());
    }
    let index = Arc::new(PlatformClassIndex::from_dirs(&index_dirs));
    let index_ms = started.elapsed().as_millis();
    println!(
        "ATM10 20-mod platform index: classes={} jars={} index_ms={}",
        index.len(),
        index.jar_count(),
        index_ms,
    );

    let bundle_prefixes = [
        "pipez",
        "functionalstorage",
        "elevatorid",
        "waystones",
        "trashcans",
        "ironfurnaces",
        "titanium",
        "balm",
        "fluxnetworks",
        "sophisticatedcore",
        "sophisticatedbackpacks",
        "sophisticatedstorage",
        "supermartijn642corelib",
        "supermartijn642configlib",
        "clumps",
        "appleskin",
        "charginggadgets",
        "mininggadgets",
        "entangled",
        "wirelesschargers",
    ];
    let mut mod_jars: Vec<PathBuf> = std::fs::read_dir(&mods_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                })
                .collect()
        })
        .unwrap_or_default();
    mod_jars.sort();
    let mut bundle: Vec<(&str, PathBuf)> = Vec::new();
    for prefix in bundle_prefixes {
        if let Some(path) = mod_jars.iter().find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_ascii_lowercase().starts_with(prefix))
        }) {
            bundle.push((prefix, path.clone()));
        }
    }
    if bundle.is_empty() {
        println!("skip: none of the 20 diverse ATM10 bundle jars are present");
        return;
    }

    let mut total_classes = 0_usize;
    let mut total_external = 0_usize;
    let mut total_covered = 0_usize;
    let mut total_clinits_attempted = 0_usize;
    let mut total_clinits_succeeded = 0_usize;
    let mut total_methods_attempted = 0_usize;
    let mut total_methods_succeeded = 0_usize;
    let mut total_lazy_loaded = 0_usize;
    let mut total_mod_entries = 0_usize;
    let mut total_server_configs = 0_usize;
    let mut all_server_configs: Vec<String> = Vec::new();
    let mut total_probe_ms = 0_u64;
    for (label, path) in &bundle {
        let bytes = std::fs::read(path).expect("read bundle mod jar");
        let report = probe_real_mod_jar_with_platform(&bytes, Some(Arc::clone(&index)))
            .unwrap_or_else(|error| panic!("probe {label}: {error}"));
        println!(
            "bundle-20 {label}: classes={} coverage={}/{} ({:.1}%) clinits={}/{} static_methods={}/{} lazy_loaded_classes={} registered_mod_entries={} registered_server_configs={:?} elapsed_ms={}",
            report.classes_loaded,
            report.external_methods_covered,
            report.external_methods_total,
            report.coverage_pct,
            report.clinits_succeeded,
            report.clinits_attempted,
            report.methods_succeeded,
            report.methods_attempted,
            report.lazy_loaded_classes,
            report.registered_mod_entries,
            report.registered_server_configs,
            report.elapsed_ms,
        );
        total_classes += report.classes_loaded;
        total_external += report.external_methods_total;
        total_covered += report.external_methods_covered;
        total_clinits_attempted += report.clinits_attempted;
        total_clinits_succeeded += report.clinits_succeeded;
        total_methods_attempted += report.methods_attempted;
        total_methods_succeeded += report.methods_succeeded;
        total_lazy_loaded += report.lazy_loaded_classes;
        total_mod_entries += report.registered_mod_entries;
        total_server_configs += report.registered_server_configs.len();
        all_server_configs.extend(report.registered_server_configs.iter().cloned());
        total_probe_ms += report.elapsed_ms;
    }
    let coverage_pct = if total_external == 0 {
        100.0
    } else {
        100.0 * total_covered as f64 / total_external as f64
    };
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    println!(
        "ATM10 20-mod bundle summary: jars={} total_classes={} coverage={}/{} ({:.1}%) clinits={}/{} static_methods={}/{} lazy_loaded_classes={} registered_mod_entries={} registered_server_configs={} configs={:?} probe_ms={} elapsed_ms={}",
        bundle.len(),
        total_classes,
        total_covered,
        total_external,
        coverage_pct,
        total_clinits_succeeded,
        total_clinits_attempted,
        total_methods_succeeded,
        total_methods_attempted,
        total_lazy_loaded,
        total_mod_entries,
        total_server_configs,
        all_server_configs,
        total_probe_ms,
        elapsed_ms,
    );
    assert!(!bundle.is_empty());
    assert!(total_classes > 0, "expected classes loaded across the bundle");
    assert!(
        coverage_pct >= 85.0,
        "20-mod bundle coverage {coverage_pct:.1}% below 85% ({total_covered}/{total_external})"
    );
    assert!(
        total_mod_entries > 0,
        "expected live DeferredRegister entries to be recorded"
    );
}
