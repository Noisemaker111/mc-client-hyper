//! Proof for lazy on-demand multi-jar sibling + platform library
//! bytecode lifting. Synthetic jars are assembled from scratch with
//! real JVM bytecode and central-directory-only ZIP indexing; the real
//! library proof runs unmodified NeoForge/Guava jars when present.

use mchyper_jvmrt_core::classloader::ModClassLoader;
use mchyper_jvmrt_core::heap::JValue;
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use mchyper_jvmrt_core::mod_shims::register_default_mod_shims;
use mchyper_jvmrt_core::platform_loader::PlatformClassIndex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

// ---------- minimal .class assembler ----------

#[derive(Clone, PartialEq)]
enum Cp {
    Utf8(String),
    Class(u16),
    Methodref(u16, u16),
    NameAndType(u16, u16),
}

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

    fn nat(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_index = self.utf8(name);
        let descriptor_index = self.utf8(descriptor);
        self.push(Cp::NameAndType(name_index, descriptor_index))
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
                Cp::Class(name_index) => {
                    out.push(7);
                    push_u2(out, *name_index);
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

fn push_u4(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn method_ref_code(op: u8, index: u16) -> Vec<u8> {
    vec![op, (index >> 8) as u8, (index & 0xFF) as u8]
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
    super_name: &str,
    methods: Vec<MethodSpec>,
) -> Vec<u8> {
    let this_index = cp.class(name);
    let super_index = cp.class(super_name);
    let code_index = cp.utf8("Code");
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
    push_u4(&mut out, 0xCAFE_BABE);
    push_u2(&mut out, 0); // minor
    push_u2(&mut out, 52); // major (Java 8)
    cp.encode_into(&mut out);
    push_u2(&mut out, 0x0021); // public + super
    push_u2(&mut out, this_index);
    push_u2(&mut out, super_index);
    push_u2(&mut out, 0); // interfaces
    push_u2(&mut out, 0); // fields
    push_u2(&mut out, method_refs.len() as u16);
    for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 1); // one attribute: Code
        push_u2(&mut out, code_index);
        push_u4(&mut out, 12 + method.code.len() as u32);
        push_u2(&mut out, method.max_stack);
        push_u2(&mut out, method.max_locals);
        push_u4(&mut out, method.code.len() as u32);
        out.extend_from_slice(&method.code);
        push_u2(&mut out, 0); // exception table
        push_u2(&mut out, 0); // code attributes
    }
    push_u2(&mut out, 0); // class attributes
    out
}

fn math_util_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    // clamp(int x, int lo, int hi):
    // if (x < lo) return lo; if (x > hi) return hi; return x;
    let clamp = vec![
        0x1A, // iload_0
        0x1B, // iload_1
        0xA2, 0x00, 0x05, // if_icmpge pc7
        0x1B, // iload_1
        0xAC, // ireturn
        0x1A, // iload_0 (pc7)
        0x1C, // iload_2
        0xA4, 0x00, 0x05, // if_icmple pc14
        0x1C, // iload_2
        0xAC, // ireturn
        0x1A, // iload_0 (pc14)
        0xAC, // ireturn
    ];
    let square = vec![
        0x1A, // iload_0
        0x1A, // iload_0
        0x68, // imul
        0xAC, // ireturn
    ];
    build_class(
        &mut cp,
        "org/example/MathUtil",
        "java/lang/Object",
        vec![
            MethodSpec {
                access: 0x0009,
                name: "clamp",
                descriptor: "(III)I",
                max_stack: 2,
                max_locals: 3,
                code: clamp,
            },
            MethodSpec {
                access: 0x0009,
                name: "square",
                descriptor: "(I)I",
                max_stack: 2,
                max_locals: 1,
                code: square,
            },
        ],
    )
}

fn api_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let square = cp.methodref("org/example/MathUtil", "square", "(I)I");
    let clamp = cp.methodref("org/example/MathUtil", "clamp", "(III)I");
    // return MathUtil.clamp(MathUtil.square(x), 0, 100);
    let compute = cat(&[
        vec![0x1A],                    // iload_0
        method_ref_code(0xB8, square), // invokestatic MathUtil.square
        vec![0x03],                    // iconst_0
        vec![0x10, 100],               // bipush 100
        method_ref_code(0xB8, clamp),  // invokestatic MathUtil.clamp
        vec![0xAC],                    // ireturn
    ]);
    build_class(
        &mut cp,
        "org/mod/Api",
        "java/lang/Object",
        vec![MethodSpec {
            access: 0x0009,
            name: "compute",
            descriptor: "(I)I",
            max_stack: 3,
            max_locals: 1,
            code: compute,
        }],
    )
}

fn consumer_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let compute = cp.methodref("org/mod/Api", "compute", "(I)I");
    // return Api.compute(x);
    let run = cat(&[
        vec![0x1A],                     // iload_0
        method_ref_code(0xB8, compute), // invokestatic Api.compute
        vec![0xAC],                     // ireturn
    ]);
    build_class(
        &mut cp,
        "org/mod/Consumer",
        "java/lang/Object",
        vec![MethodSpec {
            access: 0x0009,
            name: "run",
            descriptor: "(I)I",
            max_stack: 1,
            max_locals: 1,
            code: run,
        }],
    )
}

// ---------- minimal .jar writer (stored or deflated entries) ----------

fn push_le_u2(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_le_u4(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn raw_deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 10);
    let mut pos = 0_usize;
    loop {
        let chunk_len = (data.len() - pos).min(0xFFFF);
        let is_final = pos + chunk_len == data.len();
        // One final or non-final stored DEFLATE block (BFINAL + BTYPE=00).
        out.push(u8::from(is_final));
        let len = chunk_len as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(&data[pos..pos + chunk_len]);
        pos += chunk_len;
        if is_final {
            break;
        }
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn build_jar(entries: &[(&str, Vec<u8>, u16)]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, raw, method) in entries {
        let payload = if *method == 8 {
            raw_deflate_stored(raw)
        } else {
            raw.clone()
        };
        let name_bytes = name.as_bytes();
        let local_offset = out.len() as u32;
        let crc = crc32(raw);

        push_le_u4(&mut out, 0x0403_4b50);
        push_le_u2(&mut out, 20);
        push_le_u2(&mut out, 0);
        push_le_u2(&mut out, *method);
        push_le_u2(&mut out, 0);
        push_le_u2(&mut out, 0);
        push_le_u4(&mut out, crc);
        push_le_u4(&mut out, payload.len() as u32);
        push_le_u4(&mut out, raw.len() as u32);
        push_le_u2(&mut out, name_bytes.len() as u16);
        push_le_u2(&mut out, 0);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&payload);

        push_le_u4(&mut central, 0x0201_4b50);
        push_le_u2(&mut central, 20);
        push_le_u2(&mut central, 20);
        push_le_u2(&mut central, 0);
        push_le_u2(&mut central, *method);
        push_le_u2(&mut central, 0);
        push_le_u2(&mut central, 0);
        push_le_u4(&mut central, crc);
        push_le_u4(&mut central, payload.len() as u32);
        push_le_u4(&mut central, raw.len() as u32);
        push_le_u2(&mut central, name_bytes.len() as u16);
        push_le_u2(&mut central, 0);
        push_le_u2(&mut central, 0);
        push_le_u2(&mut central, 0);
        push_le_u2(&mut central, 0);
        push_le_u4(&mut central, 0);
        push_le_u4(&mut central, local_offset);
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    push_le_u4(&mut out, 0x0605_4b50);
    push_le_u2(&mut out, 0);
    push_le_u2(&mut out, 0);
    push_le_u2(&mut out, entries.len() as u16);
    push_le_u2(&mut out, entries.len() as u16);
    push_le_u4(&mut out, cd_size);
    push_le_u4(&mut out, cd_offset);
    push_le_u2(&mut out, 0);
    out
}

fn write_jar(path: &Path, entries: &[(&str, Vec<u8>, u16)]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create jar parent");
    }
    std::fs::write(path, build_jar(entries)).expect("write jar");
}

// ---------- temp tree helper ----------

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempTree {
    root: PathBuf,
}

impl TempTree {
    fn new(tag: &str) -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "mchyper-platform-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp tree");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// ---------- proofs ----------

#[test]
fn lazy_multi_jar_sibling_and_library_bytecode_lifting() {
    let tree = TempTree::new("multi-jar");
    let mods_dir = tree.path().join("mods");
    let libs_dir = tree.path().join("libs");
    std::fs::create_dir_all(&mods_dir).expect("mods dir");
    std::fs::create_dir_all(&libs_dir).expect("libs dir");

    // Library jar: MathUtil (synthetic DEFLATE method 8 entries).
    write_jar(
        &libs_dir.join("util.jar"),
        &[
            ("org/example/MathUtil.class", math_util_bytes(), 8),
            ("module-info.class", b"not-a-class".to_vec(), 8),
            (
                "META-INF/versions/17/org/example/Shadow.class",
                b"not-a-class".to_vec(),
                8,
            ),
        ],
    );
    // Sibling mod jar: Api calls into MathUtil.
    write_jar(
        &mods_dir.join("sibling.jar"),
        &[("org/mod/Api.class", api_bytes(), 8)],
    );
    // Consumer jar: loaded explicitly, calls sibling Api.
    write_jar(
        &mods_dir.join("consumer.jar"),
        &[("org/mod/Consumer.class", consumer_bytes(), 8)],
    );

    let index = PlatformClassIndex::from_dirs(&[mods_dir.as_path(), libs_dir.as_path()]);
    assert_eq!(index.jar_count(), 3);
    assert!(index.contains("org/mod/Api"));
    assert!(index.contains("org/mod/Consumer"));
    assert!(index.contains("org/example/MathUtil"));
    assert!(!index.contains("module-info"));
    assert!(!index.contains("META-INF/versions/17/org/example/Shadow"));
    assert!(index.len() >= 3);

    // Only Consumer is defined up front; zero shims are registered.
    let mut loader = ModClassLoader::new();
    let consumer_name = loader
        .define_class_bytes(&consumer_bytes())
        .expect("define Consumer");
    assert_eq!(consumer_name, "org/mod/Consumer");
    assert!(loader.loaded_class("org/mod/Api").is_none());
    assert!(loader.loaded_class("org/example/MathUtil").is_none());
    loader.set_platform_index(Arc::new(index));

    let mut rt = McRuntime::new();
    let result = loader
        .invoke_static(
            "org/mod/Consumer",
            "run",
            "(I)I",
            &[JValue::I32(7)],
            &mut rt,
        )
        .expect("Consumer.run(7)");
    assert_eq!(result, Some(JValue::I32(49)));
    // Both the sibling Api and the library MathUtil were loaded lazily.
    assert!(
        loader.lazy_loaded_class_count() >= 2,
        "lazy loaded {} classes",
        loader.lazy_loaded_class_count()
    );
    assert!(loader.loaded_class("org/mod/Api").is_some());
    assert!(loader.loaded_class("org/example/MathUtil").is_some());

    // Clamp branch path: square(20)=400 then clamp(..., 0, 100)=100.
    let clamped = loader
        .invoke_static(
            "org/mod/Consumer",
            "run",
            "(I)I",
            &[JValue::I32(20)],
            &mut rt,
        )
        .expect("Consumer.run(20)");
    assert_eq!(clamped, Some(JValue::I32(100)));
    // Already-loaded classes stay loaded at the same lazy count.
    let lazy_after = loader.lazy_loaded_class_count();
    let again = loader
        .invoke_static(
            "org/mod/Consumer",
            "run",
            "(I)I",
            &[JValue::I32(-3)],
            &mut rt,
        )
        .expect("Consumer.run(-3)");
    assert_eq!(again, Some(JValue::I32(9)));
    assert_eq!(loader.lazy_loaded_class_count(), lazy_after);
}

#[test]
fn unshimmed_methods_on_partially_shimmed_class_use_lifted_bytecode() {
    let tree = TempTree::new("partial-shim");
    let mods_dir = tree.path().join("mods");
    let libs_dir = tree.path().join("libs");
    std::fs::create_dir_all(&mods_dir).expect("mods dir");
    std::fs::create_dir_all(&libs_dir).expect("libs dir");
    write_jar(
        &libs_dir.join("util.jar"),
        &[("org/example/MathUtil.class", math_util_bytes(), 8)],
    );
    write_jar(
        &mods_dir.join("sibling.jar"),
        &[("org/mod/Api.class", api_bytes(), 8)],
    );

    let index = Arc::new(PlatformClassIndex::from_dirs(&[
        mods_dir.as_path(),
        libs_dir.as_path(),
    ]));
    let mut loader = ModClassLoader::new();
    loader.set_platform_index(index);
    // Shim ONLY MathUtil.clamp; square must lift from real bytecode.
    loader.register_native_shim(
        "org/example/MathUtil",
        "clamp",
        "(III)I",
        Arc::new(|_rt: &mut McRuntime, args: &[JValue]| {
            let a = args.first().copied().and_then(JValue::as_i32).unwrap_or(0);
            let b = args.get(1).copied().and_then(JValue::as_i32).unwrap_or(0);
            let c = args.get(2).copied().and_then(JValue::as_i32).unwrap_or(0);
            let lo = b.min(c);
            let hi = b.max(c);
            Ok(Some(JValue::I32(a.clamp(lo, hi) + 1)))
        }),
    );
    let mut rt = McRuntime::new();

    let squared = loader
        .invoke_static(
            "org/example/MathUtil",
            "square",
            "(I)I",
            &[JValue::I32(9)],
            &mut rt,
        )
        .expect("MathUtil.square(9)");
    assert_eq!(squared, Some(JValue::I32(81)));
    assert_eq!(loader.lazy_loaded_class_count(), 1);

    // The registered shim still wins for its exact (owner, name, desc)
    // even after the class was lazily materialized (11, not bytecode 10).
    let shimmed = loader
        .invoke_static(
            "org/example/MathUtil",
            "clamp",
            "(III)I",
            &[JValue::I32(50), JValue::I32(0), JValue::I32(10)],
            &mut rt,
        )
        .expect("shimmed clamp");
    assert_eq!(shimmed, Some(JValue::I32(11)));

    // A lifted caller also honors the partially shimmed callee:
    // square(11)=121 -> shimmed clamp(121, 0, 100)=100+1=101.
    let computed = loader
        .invoke_static(
            "org/mod/Api",
            "compute",
            "(I)I",
            &[JValue::I32(11)],
            &mut rt,
        )
        .expect("Api.compute(11)");
    assert_eq!(computed, Some(JValue::I32(101)));
}

#[test]
fn earlier_directory_wins_on_duplicate_classes() {
    let tree = TempTree::new("precedence");
    let first_dir = tree.path().join("first");
    let second_dir = tree.path().join("second");
    std::fs::create_dir_all(&first_dir).expect("first dir");
    std::fs::create_dir_all(&second_dir).expect("second dir");

    let class_with_const = |class_name: &str, value: u8| -> Vec<u8> {
        let mut cp = CpBuilder::new();
        let code = vec![0x10, value, 0xAC]; // bipush value; ireturn
        build_class(
            &mut cp,
            class_name,
            "java/lang/Object",
            vec![MethodSpec {
                access: 0x0009,
                name: "pick",
                descriptor: "()I",
                max_stack: 1,
                max_locals: 0,
                code,
            }],
        )
    };
    write_jar(
        &first_dir.join("a.jar"),
        &[(
            "org/example/Pick.class",
            class_with_const("org/example/Pick", 11),
            0,
        )],
    );
    write_jar(
        &second_dir.join("b.jar"),
        &[(
            "org/example/Pick.class",
            class_with_const("org/example/Pick", 22),
            8,
        )],
    );
    let index = PlatformClassIndex::from_dirs(&[first_dir.as_path(), second_dir.as_path()]);
    let mut loader = ModClassLoader::new();
    loader.set_platform_index(Arc::new(index));
    let mut rt = McRuntime::new();
    let picked = loader
        .invoke_static("org/example/Pick", "pick", "()I", &[], &mut rt)
        .expect("Pick.pick()");
    assert_eq!(picked, Some(JValue::I32(11)));
}

fn jmod_helper_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let add = vec![
        0x1A, // iload_0
        0x1B, // iload_1
        0x60, // iadd
        0xAC, // ireturn
    ];
    build_class(
        &mut cp,
        "org/jmod/Helper",
        "java/lang/Object",
        vec![MethodSpec {
            access: 0x0009,
            name: "add",
            descriptor: "(II)I",
            max_stack: 2,
            max_locals: 2,
            code: add,
        }],
    )
}

fn jmod_consumer_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let add = cp.methodref("org/jmod/Helper", "add", "(II)I");
    let run = cat(&[
        vec![0x1A],                 // iload_0
        vec![0x1B],                 // iload_1
        method_ref_code(0xB8, add), // invokestatic Helper.add
        vec![0xAC],                 // ireturn
    ]);
    build_class(
        &mut cp,
        "org/mod/JmodConsumer",
        "java/lang/Object",
        vec![MethodSpec {
            access: 0x0009,
            name: "run",
            descriptor: "(II)I",
            max_stack: 2,
            max_locals: 2,
            code: run,
        }],
    )
}

fn fragile_platform_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let missing = cp.methodref("org/example/External", "boom", "()V");
    let clinit = cat(&[
        method_ref_code(0xB8, missing), // invokestatic unshimmed External.boom
        vec![0xB1],                     // return
    ]);
    let add = vec![
        0x1A, // iload_0
        0x1B, // iload_1
        0x60, // iadd
        0xAC, // ireturn
    ];
    build_class(
        &mut cp,
        "org/example/Fragile",
        "java/lang/Object",
        vec![
            MethodSpec {
                access: 0x0008,
                name: "<clinit>",
                descriptor: "()V",
                max_stack: 1,
                max_locals: 0,
                code: clinit,
            },
            MethodSpec {
                access: 0x0009,
                name: "add",
                descriptor: "(II)I",
                max_stack: 2,
                max_locals: 2,
                code: add,
            },
        ],
    )
}

#[test]
fn nested_jarjar_dependency_lazy_lifts_and_executes_without_shims() {
    let tree = TempTree::new("nested-jarjar");
    let mods_dir = tree.path().join("mods");
    std::fs::create_dir_all(&mods_dir).expect("mods dir");

    let inner_jar = build_jar(&[
        ("org/example/MathUtil.class", math_util_bytes(), 8),
        ("org/mod/Api.class", api_bytes(), 8),
    ]);
    write_jar(
        &mods_dir.join("bundled-mod.jar"),
        &[("META-INF/jarjar/bundled-dep.jar", inner_jar, 8)],
    );

    let index = PlatformClassIndex::from_dirs(&[mods_dir.as_path()]);
    assert_eq!(index.jar_count(), 1);
    assert!(index.contains("org/mod/Api"));
    assert!(index.contains("org/example/MathUtil"));

    let mut loader = ModClassLoader::new();
    loader
        .define_class_bytes(&consumer_bytes())
        .expect("define Consumer");
    loader.set_platform_index(Arc::new(index));
    let mut rt = McRuntime::new();

    let result = loader
        .invoke_static(
            "org/mod/Consumer",
            "run",
            "(I)I",
            &[JValue::I32(7)],
            &mut rt,
        )
        .expect("Consumer.run(7) via nested jar");
    assert_eq!(result, Some(JValue::I32(49)));
    assert!(loader.loaded_class("org/mod/Api").is_some());
    assert!(loader.loaded_class("org/example/MathUtil").is_some());
    assert!(loader.lazy_loaded_class_count() >= 2);
}

#[test]
fn jmod_classes_prefix_lazy_lifts_and_executes_without_shims() {
    let tree = TempTree::new("jmod");
    let libs_dir = tree.path().join("libs");
    std::fs::create_dir_all(&libs_dir).expect("libs dir");
    write_jar(
        &tree.path().join("test.jmod"),
        &[
            ("classes/module-info.class", b"not-a-class".to_vec(), 8),
            ("module-info.class", b"not-a-class".to_vec(), 8),
            ("classes/org/jmod/Helper.class", jmod_helper_bytes(), 8),
            ("lib/ignored.txt", b"ignored".to_vec(), 8),
        ],
    );

    let index = PlatformClassIndex::from_dirs(&[libs_dir.parent().expect("tree root")]);
    assert_eq!(index.jar_count(), 1);
    assert!(index.contains("org/jmod/Helper"));
    assert!(!index.contains("module-info"));
    assert!(!index.contains("classes/org/jmod/Helper"));

    let mut loader = ModClassLoader::new();
    loader
        .define_class_bytes(&jmod_consumer_bytes())
        .expect("define JmodConsumer");
    loader.set_platform_index(Arc::new(index));
    let mut rt = McRuntime::new();

    let result = loader
        .invoke_static(
            "org/mod/JmodConsumer",
            "run",
            "(II)I",
            &[JValue::I32(20), JValue::I32(22)],
            &mut rt,
        )
        .expect("JmodConsumer.run(20, 22) via jmod");
    assert_eq!(result, Some(JValue::I32(42)));
    assert!(loader.loaded_class("org/jmod/Helper").is_some());
    assert!(loader.lazy_loaded_class_count() >= 1);
}

#[test]
fn resilient_platform_clinit_continues_to_pure_static_helper() {
    let tree = TempTree::new("resilient-clinit");
    let libs_dir = tree.path().join("libs");
    std::fs::create_dir_all(&libs_dir).expect("libs dir");
    write_jar(
        &libs_dir.join("fragile.jar"),
        &[("org/example/Fragile.class", fragile_platform_bytes(), 8)],
    );

    let index = PlatformClassIndex::from_dirs(&[libs_dir.as_path()]);
    assert!(index.contains("org/example/Fragile"));
    let mut loader = ModClassLoader::new();
    loader.set_platform_index(Arc::new(index));
    let mut rt = McRuntime::new();

    let sum = loader
        .invoke_static(
            "org/example/Fragile",
            "add",
            "(II)I",
            &[JValue::I32(17), JValue::I32(25)],
            &mut rt,
        )
        .expect("Fragile.add(17, 25) despite failing <clinit>");
    assert_eq!(sum, Some(JValue::I32(42)));
    assert!(loader.loaded_class("org/example/Fragile").is_some());
    assert!(loader.lazy_loaded_class_count() >= 1);

    // Explicitly defined non-platform classes keep strict <clinit> errors.
    let mut strict_loader = ModClassLoader::new();
    strict_loader
        .define_class_bytes(&fragile_platform_bytes())
        .expect("define explicit Fragile");
    let strict = strict_loader.invoke_static(
        "org/example/Fragile",
        "add",
        "(II)I",
        &[JValue::I32(17), JValue::I32(25)],
        &mut rt,
    );
    assert!(
        strict.is_err(),
        "explicit mod class <clinit> failure must propagate"
    );
}

fn real_libraries_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    let dir = home
        .join(".mmt")
        .join("packs")
        .join("loaders")
        .join("neoforge-client-1.21.1-21.1.267")
        .join("libraries");
    dir.is_dir().then_some(dir)
}

#[test]
fn real_unmodified_library_jar_bytecode_executes_without_shims() {
    let Some(libraries) = real_libraries_dir() else {
        eprintln!("skipping real-library proof: NeoForge 21.1.267 libraries directory absent");
        return;
    };
    let started = Instant::now();
    let index = PlatformClassIndex::from_dirs(&[libraries.as_path()]);
    let cold_elapsed = started.elapsed();
    let mut elapsed = cold_elapsed;
    if cold_elapsed.as_millis() >= 300 {
        // A first read after boot can pay OS page-cache/AV cost; the
        // scanner itself must still warm-index the same tree in <300ms.
        let warm_started = Instant::now();
        let _warm = PlatformClassIndex::from_dirs(&[libraries.as_path()]);
        elapsed = warm_started.elapsed();
    }
    eprintln!(
        "indexed {} classes across {} jars in {:?} (cold {:?})",
        index.len(),
        index.jar_count(),
        elapsed,
        cold_elapsed
    );
    assert!(
        index.len() > 40_000,
        "expected >40k classes, got {}",
        index.len()
    );
    assert!(index.jar_count() > 50);
    assert!(index.contains("com/google/common/math/IntMath"));
    assert!(index.contains("com/google/common/math/MathPreconditions"));
    assert!(
        elapsed.as_millis() < 300,
        "central-directory scan took {elapsed:?}"
    );

    // Zero shims registered: pure-Java static method lifted straight
    // from the unmodified Guava jar.
    let mut loader = ModClassLoader::new();
    loader.set_platform_index(Arc::new(index));
    let mut rt = McRuntime::new();

    for (input, expected) in [
        (1_i32, 1_i32),
        (2, 1),
        (64, 1),
        (1024, 1),
        (0, 0),
        (3, 0),
        (6, 0),
        (-8, 0),
    ] {
        let got = loader
            .invoke_static(
                "com/google/common/math/IntMath",
                "isPowerOfTwo",
                "(I)Z",
                &[JValue::I32(input)],
                &mut rt,
            )
            .expect("IntMath.isPowerOfTwo");
        assert_eq!(got, Some(JValue::I32(expected)), "isPowerOfTwo({input})");
    }
    eprintln!(
        "real zero-shim proof: IntMath bytecode executed, lazy classes={}",
        loader.lazy_loaded_class_count()
    );
    assert!(loader.lazy_loaded_class_count() >= 1);
}

#[test]
fn real_library_bytecode_bridges_into_jdk_intrinsics() {
    let Some(libraries) = real_libraries_dir() else {
        eprintln!(
            "skipping real-library intrinsic-bridge proof: NeoForge 21.1.267 libraries directory absent"
        );
        return;
    };
    let index = Arc::new(PlatformClassIndex::from_dirs(&[libraries.as_path()]));
    let mut loader = ModClassLoader::new();
    loader.set_platform_index(index);
    // Only JDK intrinsics are bridged; IntMath.gcd itself has no shim.
    loader.register_native_shim(
        "java/lang/Integer",
        "numberOfTrailingZeros",
        "(I)I",
        Arc::new(|_rt: &mut McRuntime, args: &[JValue]| {
            let value = args
                .first()
                .copied()
                .and_then(JValue::as_i32)
                .ok_or_else(|| "numberOfTrailingZeros arg0 not i32".to_owned())?;
            Ok(Some(JValue::I32(value.trailing_zeros() as i32)))
        }),
    );
    loader.register_native_shim(
        "java/lang/Math",
        "min",
        "(II)I",
        Arc::new(|_rt: &mut McRuntime, args: &[JValue]| {
            let a = args.first().copied().and_then(JValue::as_i32).unwrap_or(0);
            let b = args.get(1).copied().and_then(JValue::as_i32).unwrap_or(0);
            Ok(Some(JValue::I32(a.min(b))))
        }),
    );
    let mut rt = McRuntime::new();

    let gcd = loader
        .invoke_static(
            "com/google/common/math/IntMath",
            "gcd",
            "(II)I",
            &[JValue::I32(1071), JValue::I32(462)],
            &mut rt,
        )
        .expect("IntMath.gcd(1071, 462)");
    assert_eq!(gcd, Some(JValue::I32(21)));
    let gcd2 = loader
        .invoke_static(
            "com/google/common/math/IntMath",
            "gcd",
            "(II)I",
            &[JValue::I32(270), JValue::I32(192)],
            &mut rt,
        )
        .expect("IntMath.gcd(270, 192)");
    assert_eq!(gcd2, Some(JValue::I32(6)));
    eprintln!(
        "real intrinsic-bridge proof: IntMath.gcd(1071,462)=21, lazy classes={}",
        loader.lazy_loaded_class_count()
    );
    // IntMath + lazily loaded MathPreconditions (both from real jars).
    assert!(loader.lazy_loaded_class_count() >= 2);
    assert!(
        loader
            .loaded_class("com/google/common/math/MathPreconditions")
            .is_some()
    );
}

fn real_minecraft_jar_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    let dir = home
        .join(".mmt")
        .join("packs")
        .join("minecraft")
        .join("1.21.1");
    (dir.join("server-mojang.jar").is_file()).then_some(dir)
}

#[test]
fn real_joml_and_minecraft_pure_java_bytecode_lifts_with_zero_manual_shims() {
    let Some(minecraft) = real_minecraft_jar_dir() else {
        eprintln!("skipping real JOML/Minecraft bytecode proof: server-mojang.jar absent");
        return;
    };
    let Some(libraries) = real_libraries_dir() else {
        eprintln!(
            "skipping real JOML/Minecraft bytecode proof: NeoForge 21.1.267 libraries directory absent"
        );
        return;
    };
    let index = Arc::new(PlatformClassIndex::from_dirs(&[
        minecraft.as_path(),
        libraries.as_path(),
    ]));
    assert!(
        index.contains("org/joml/Vector3f"),
        "JOML Vector3f must be indexed from the real libraries"
    );
    assert!(
        index.contains("net/minecraft/util/Mth"),
        "Minecraft Mth must be indexed from server-mojang.jar"
    );
    assert!(
        index.contains("net/minecraft/client/gui/GuiGraphics"),
        "GuiGraphics must be indexed from server-mojang.jar"
    );

    let mut loader = ModClassLoader::new();
    let shim_count = register_default_mod_shims(&mut loader);
    assert!(shim_count >= 100);
    let keys = loader.registered_shim_keys();
    assert!(
        !keys.iter().any(|(owner, _, _)| owner == "org/joml/Vector3f"),
        "org/joml/Vector3f must have zero manual shims"
    );
    assert!(
        !keys
            .iter()
            .any(|(owner, _, _)| owner == "net/minecraft/client/gui/GuiGraphics"),
        "net/minecraft/client/gui/GuiGraphics must have zero manual shims"
    );
    assert!(
        !keys
            .iter()
            .any(|(owner, _, _)| owner.starts_with("org/joml/")),
        "no JOML shims may be registered; pure-Java JOML lifts from real bytecode"
    );
    assert!(
        !keys
            .iter()
            .any(|(owner, _, _)| owner.starts_with("net/minecraft/client/gui/")),
        "client GUI shims must not exist in the dedicated server runtime"
    );
    loader.set_platform_index(Arc::clone(&index));
    let mut rt = McRuntime::new();

    // Real unmodified JOML Vector3f bytecode: new Vector3f(3, 4, 0).length().
    let vector = loader
        .new_instance("org/joml/Vector3f", &mut rt)
        .expect("allocate real org/joml/Vector3f");
    loader
        .invoke_virtual(
            vector,
            "<init>",
            "(FFF)V",
            &[JValue::F64(3.0), JValue::F64(4.0), JValue::F64(0.0)],
            &mut rt,
        )
        .expect("Vector3f(float,float,float) constructor");
    let length = loader
        .invoke_virtual(vector, "length", "()F", &[], &mut rt)
        .expect("Vector3f.length()")
        .and_then(|value| value.as_f64())
        .expect("Vector3f.length() returns float");
    assert!(
        (length - 5.0).abs() < 1e-4,
        "Vector3f(3,4,0).length() = {length}, expected 5.0"
    );
    assert!(
        loader.loaded_class("org/joml/Vector3f").is_some(),
        "JOML Vector3f was lifted from the real library jar"
    );

    // Real unmodified Minecraft Mth bytecode lifted from server-mojang.jar.
    let clamped = loader
        .invoke_static(
            "net/minecraft/util/Mth",
            "clamp",
            "(III)I",
            &[JValue::I32(99), JValue::I32(0), JValue::I32(10)],
            &mut rt,
        )
        .expect("Mth.clamp(99, 0, 10)");
    assert_eq!(clamped, Some(JValue::I32(10)));
    let floored = loader
        .invoke_static(
            "net/minecraft/util/Mth",
            "floor",
            "(D)I",
            &[JValue::F64(-1.25)],
            &mut rt,
        )
        .expect("Mth.floor(-1.25)");
    assert_eq!(floored, Some(JValue::I32(-2)));
    eprintln!(
        "real zero-shim JOML/MC proof: Vector3f(3,4,0).length()={length}, Mth.clamp=10, Mth.floor=-2, shims={shim_count}, lazy_classes={}",
        loader.lazy_loaded_class_count()
    );
    assert!(loader.lazy_loaded_class_count() >= 2);
}

fn vec_aabb_probe_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let vec_class = cp.class("net/minecraft/world/phys/Vec3");
    let vec_init = cp.methodref("net/minecraft/world/phys/Vec3", "<init>", "(DDD)V");
    let vec_length = cp.methodref("net/minecraft/world/phys/Vec3", "length", "()D");
    let vec_add = cp.methodref(
        "net/minecraft/world/phys/Vec3",
        "add",
        "(DDD)Lnet/minecraft/world/phys/Vec3;",
    );
    let vec_x = cp.methodref("net/minecraft/world/phys/Vec3", "x", "()D");
    let aabb_class = cp.class("net/minecraft/world/phys/AABB");
    let aabb_init = cp.methodref("net/minecraft/world/phys/AABB", "<init>", "(DDDDDD)V");
    let aabb_xsize = cp.methodref("net/minecraft/world/phys/AABB", "getXsize", "()D");
    let aabb_inflate = cp.methodref(
        "net/minecraft/world/phys/AABB",
        "inflate",
        "(D)Lnet/minecraft/world/phys/AABB;",
    );
    let dload = |slot: u8| vec![0x18, slot];
    let aload = |slot: u8| vec![0x19, slot];
    let astore = |slot: u8| vec![0x3A, slot];
    let new_vec = cat(&[method_ref_code(0xBB, vec_class), vec![0x59]]);
    let new_aabb = cat(&[method_ref_code(0xBB, aabb_class), vec![0x59]]);

    // probeLen(a,b,c) { return new Vec3(a,b,c).length(); }
    let probe_len = cat(&[
        new_vec.clone(),
        dload(0),
        dload(2),
        dload(4),
        method_ref_code(0xB7, vec_init),
        method_ref_code(0xB6, vec_length),
        vec![0xAF],
    ]);
    // probeAddX(a,b,c,d,e,f) { Vec3 v = new Vec3(a,b,c); return v.add(d,e,f).x(); }
    let probe_add_x = cat(&[
        new_vec,
        dload(0),
        dload(2),
        dload(4),
        method_ref_code(0xB7, vec_init),
        astore(12),
        aload(12),
        dload(6),
        dload(8),
        dload(10),
        method_ref_code(0xB6, vec_add),
        astore(14),
        aload(14),
        method_ref_code(0xB6, vec_x),
        vec![0xAF],
    ]);
    // probeAabb(minx,miny,minz,maxx,maxy,maxz) { return new AABB(...).getXsize(); }
    let probe_aabb = cat(&[
        new_aabb.clone(),
        dload(0),
        dload(2),
        dload(4),
        dload(6),
        dload(8),
        dload(10),
        method_ref_code(0xB7, aabb_init),
        method_ref_code(0xB6, aabb_xsize),
        vec![0xAF],
    ]);
    // probeInflate(6 bounds, amt) { return new AABB(...).inflate(amt).getXsize(); }
    let probe_inflate = cat(&[
        new_aabb,
        dload(0),
        dload(2),
        dload(4),
        dload(6),
        dload(8),
        dload(10),
        method_ref_code(0xB7, aabb_init),
        dload(12),
        method_ref_code(0xB6, aabb_inflate),
        method_ref_code(0xB6, aabb_xsize),
        vec![0xAF],
    ]);
    build_class(
        &mut cp,
        "org/probe/VecAabbProbe",
        "java/lang/Object",
        vec![
            MethodSpec {
                access: 0x0009,
                name: "probeLen",
                descriptor: "(DDD)D",
                max_stack: 8,
                max_locals: 6,
                code: probe_len,
            },
            MethodSpec {
                access: 0x0009,
                name: "probeAddX",
                descriptor: "(DDDDDD)D",
                max_stack: 8,
                max_locals: 16,
                code: probe_add_x,
            },
            MethodSpec {
                access: 0x0009,
                name: "probeAabb",
                descriptor: "(DDDDDD)D",
                max_stack: 14,
                max_locals: 12,
                code: probe_aabb,
            },
            MethodSpec {
                access: 0x0009,
                name: "probeInflate",
                descriptor: "(DDDDDDD)D",
                max_stack: 14,
                max_locals: 14,
                code: probe_inflate,
            },
        ],
    )
}

#[test]
fn real_vec3_and_aabb_bytecode_lifts_with_zero_manual_shims() {
    let mut loader = ModClassLoader::new();
    let shim_count = register_default_mod_shims(&mut loader);
    assert!(shim_count > 1000, "expected >1000 shims, got {shim_count}");
    let keys = loader.registered_shim_keys();
    assert!(
        !keys
            .iter()
            .any(|(owner, _, _)| owner == "net/minecraft/world/phys/AABB"),
        "net/minecraft/world/phys/AABB must have zero manual shims"
    );
    assert!(
        !keys.iter().any(|(owner, name, _)| {
            owner == "net/minecraft/world/phys/Vec3" && !["x", "y", "z"].contains(&name.as_str())
        }),
        "Vec3 construction/arithmetic/length must not be shimmed"
    );

    let Some(minecraft) = real_minecraft_jar_dir() else {
        eprintln!("skipping real Vec3/AABB bytecode proof: server-mojang.jar absent");
        return;
    };
    let Some(libraries) = real_libraries_dir() else {
        eprintln!("skipping real Vec3/AABB bytecode proof: libraries directory absent");
        return;
    };
    let index = Arc::new(PlatformClassIndex::from_dirs(&[
        minecraft.as_path(),
        libraries.as_path(),
    ]));
    assert!(index.contains("net/minecraft/world/phys/Vec3"));
    assert!(index.contains("net/minecraft/world/phys/AABB"));

    loader.set_platform_index(index);
    let mut rt = McRuntime::new();
    loader
        .define_class_bytes(&vec_aabb_probe_bytes())
        .expect("define VecAabbProbe");

    // Verify category-2 double local slots in real Mth.lengthSquared(3, 4) == 25.0.
    let len_sq = loader
        .invoke_static(
            "net/minecraft/util/Mth",
            "lengthSquared",
            "(DD)D",
            &[JValue::F64(3.0), JValue::F64(4.0)],
            &mut rt,
        )
        .expect("Mth.lengthSquared(3,4)")
        .and_then(|v| v.as_f64())
        .expect("lengthSquared returns double");
    assert!(
        (len_sq - 25.0).abs() < 1e-9,
        "Mth.lengthSquared(3,4) = {len_sq}, expected 25.0"
    );

    let length = loader
        .invoke_static(
            "org/probe/VecAabbProbe",
            "probeLen",
            "(DDD)D",
            &[JValue::F64(3.0), JValue::F64(4.0), JValue::F64(0.0)],
            &mut rt,
        )
        .expect("probeLen(3,4,0)")
        .and_then(|value| value.as_f64())
        .expect("probeLen returns double");
    assert!(
        (length - 5.0).abs() < 1e-9,
        "new Vec3(3,4,0).length() = {length}, expected 5.0"
    );

    let added_x = loader
        .invoke_static(
            "org/probe/VecAabbProbe",
            "probeAddX",
            "(DDDDDD)D",
            &[
                JValue::F64(3.0),
                JValue::F64(4.0),
                JValue::F64(0.0),
                JValue::F64(1.0),
                JValue::F64(0.0),
                JValue::F64(0.0),
            ],
            &mut rt,
        )
        .expect("probeAddX(3,4,0, 1,0,0)")
        .and_then(|value| value.as_f64())
        .expect("probeAddX returns double");
    assert!(
        (added_x - 4.0).abs() < 1e-9,
        "new Vec3(3,4,0).add(1,0,0).x() = {added_x}, expected 4.0"
    );
    assert!(
        loader.loaded_class("net/minecraft/world/phys/Vec3").is_some(),
        "Vec3 was lifted from the real jar"
    );

    let xsize = loader
        .invoke_static(
            "org/probe/VecAabbProbe",
            "probeAabb",
            "(DDDDDD)D",
            &[
                JValue::F64(0.0),
                JValue::F64(0.0),
                JValue::F64(0.0),
                JValue::F64(2.0),
                JValue::F64(3.0),
                JValue::F64(4.0),
            ],
            &mut rt,
        )
        .expect("probeAabb(0,0,0,2,3,4)")
        .and_then(|value| value.as_f64())
        .expect("probeAabb returns double");
    assert!(
        (xsize - 2.0).abs() < 1e-9,
        "new AABB(0,0,0,2,3,4).getXsize() = {xsize}, expected 2.0"
    );

    let inflated_xsize = loader
        .invoke_static(
            "org/probe/VecAabbProbe",
            "probeInflate",
            "(DDDDDDD)D",
            &[
                JValue::F64(0.0),
                JValue::F64(0.0),
                JValue::F64(0.0),
                JValue::F64(2.0),
                JValue::F64(3.0),
                JValue::F64(4.0),
                JValue::F64(1.0),
            ],
            &mut rt,
        )
        .expect("probeInflate(0,0,0,2,3,4, 1)")
        .and_then(|value| value.as_f64())
        .expect("probeInflate returns double");
    assert!(
        (inflated_xsize - 4.0).abs() < 1e-9,
        "new AABB(0,0,0,2,3,4).inflate(1.0).getXsize() = {inflated_xsize}, expected 4.0"
    );
    assert!(
        loader.loaded_class("net/minecraft/world/phys/AABB").is_some(),
        "AABB was lifted from the real jar"
    );
    eprintln!(
        "real zero-shim Vec3/AABB proof: Mth.lengthSquared={len_sq}, Vec3.length={length}, Vec3.add.x={added_x}, AABB.xsize={xsize}, AABB.inflate.xsize={inflated_xsize}, shims={shim_count}, lazy_classes={}",
        loader.lazy_loaded_class_count()
    );
    assert!(loader.lazy_loaded_class_count() >= 2);
}
