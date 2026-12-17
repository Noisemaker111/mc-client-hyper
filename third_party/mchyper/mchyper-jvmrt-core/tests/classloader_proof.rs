//! Proof for the pure-Rust JVM mod class loader: assembles real
//! JVM `.class` binaries by hand, loads them through
//! [`ModClassLoader`], runs `<clinit>` superclass-first, allocates
//! via `NEW`/`INVOKESPECIAL <init>`, dispatches `compute`
//! virtually to the subclass override, and crosses into
//! `McRuntime` through a registered native shim that mutates the
//! capability (world block) table. Misses fail closed.

use mchyper_core::BlockPos;
use mchyper_jvmrt_core::classloader::{ClassLoadError, ModClassLoader, parse_jvm_class};
use mchyper_jvmrt_core::heap::{JValue, ObjHandle};
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use std::sync::Arc;

// ---------- minimal .class assembler ----------

#[derive(Clone, PartialEq)]
enum Cp {
    Utf8(String),
    Class(u16),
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
                Cp::Class(name_index) => {
                    out.push(7);
                    push_u2(out, *name_index);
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
    super_name: Option<&str>,
    fields: Vec<FieldSpec>,
    methods: Vec<MethodSpec>,
) -> Vec<u8> {
    let this_index = cp.class(name);
    let super_index = super_name.map_or(0, |super_name| cp.class(super_name));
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
    push_u2(&mut out, 0); // minor
    push_u2(&mut out, 52); // major (Java 8)
    cp.encode_into(&mut out);
    push_u2(&mut out, 0x0021); // public + super
    push_u2(&mut out, this_index);
    push_u2(&mut out, super_index);
    push_u2(&mut out, 0); // interfaces
    push_u2(&mut out, field_refs.len() as u16);
    for (access, name_index, descriptor_index) in &field_refs {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 0); // attributes
    }
    push_u2(&mut out, method_refs.len() as u16);
    for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 1); // one attribute: Code
        push_u2(&mut out, code_index);
        push_u4(&mut out, (12 + method.code.len() as u32).to_be_bytes());
        push_u2(&mut out, method.max_stack);
        push_u2(&mut out, method.max_locals);
        push_u4(&mut out, (method.code.len() as u32).to_be_bytes());
        out.extend_from_slice(&method.code);
        push_u2(&mut out, 0); // exception table
        push_u2(&mut out, 0); // code attributes
    }
    push_u2(&mut out, 0); // class attributes
    out
}

fn base_machine_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let field_base_rate = cp.fieldref("mod/BaseMachine", "BASE_RATE", "I");
    let field_rate = cp.fieldref("mod/BaseMachine", "rate", "I");
    let object_init = cp.methodref("java/lang/Object", "<init>", "()V");
    let clinit = cat(&[
        vec![0x10, 10],                  // bipush 10
        ref_code(0xB3, field_base_rate), // putstatic BASE_RATE
        vec![0xB1],                      // return
    ]);
    let init = cat(&[
        vec![0x2A],                  // aload_0
        ref_code(0xB7, object_init), // invokespecial Object.<init>
        vec![0x2A, 0x1B],            // aload_0, iload_1
        ref_code(0xB5, field_rate),  // putfield rate
        vec![0xB1],
    ]);
    let compute = cat(&[
        vec![0x2A],                 // aload_0
        ref_code(0xB4, field_rate), // getfield rate
        vec![0x1B, 0x60, 0xAC],     // iload_1, iadd, ireturn
    ]);
    build_class(
        &mut cp,
        "mod/BaseMachine",
        Some("java/lang/Object"),
        vec![
            FieldSpec {
                access: 0x0009,
                name: "BASE_RATE",
                descriptor: "I",
            },
            FieldSpec {
                access: 0x0001,
                name: "rate",
                descriptor: "I",
            },
        ],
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
                access: 0x0001,
                name: "<init>",
                descriptor: "(I)V",
                max_stack: 2,
                max_locals: 2,
                code: init,
            },
            MethodSpec {
                access: 0x0001,
                name: "compute",
                descriptor: "(I)I",
                max_stack: 2,
                max_locals: 2,
                code: compute,
            },
        ],
    )
}

fn fast_machine_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let fast_class = cp.class("mod/FastMachine");
    let field_bonus = cp.fieldref("mod/FastMachine", "BONUS", "I");
    let field_base_rate = cp.fieldref("mod/BaseMachine", "BASE_RATE", "I");
    let field_boost = cp.fieldref("mod/FastMachine", "boost", "I");
    let base_init = cp.methodref("mod/BaseMachine", "<init>", "(I)V");
    let base_compute = cp.methodref("mod/BaseMachine", "compute", "(I)I");
    let level_set_block = cp.methodref("net/minecraft/world/Level", "setBlock", "(II)I");
    let fast_init = cp.methodref("mod/FastMachine", "<init>", "(I)V");
    let fast_compute = cp.methodref("mod/FastMachine", "compute", "(I)I");
    // <clinit>: BONUS = BASE_RATE - 5 (only 5 if Base ran first).
    let clinit = cat(&[
        ref_code(0xB2, field_base_rate), // getstatic BASE_RATE
        vec![0x08, 0x64],                // iconst_5, isub
        ref_code(0xB3, field_bonus),     // putstatic BONUS
        vec![0xB1],
    ]);
    let init = cat(&[
        vec![0x2A, 0x1B],            // aload_0, iload_1
        ref_code(0xB7, base_init),   // invokespecial Base.<init>
        vec![0x2A, 0x06],            // aload_0, iconst_3
        ref_code(0xB5, field_boost), // putfield boost
        vec![0xB1],
    ]);
    // compute(arg): Level.setBlock(arg, 99) (bridged, discarded);
    // return super.compute(arg) + BONUS.
    let compute = cat(&[
        vec![0x1B, 0x10, 99],            // iload_1, bipush 99
        ref_code(0xB8, level_set_block), // invokestatic Level.setBlock
        vec![0x57],                      // pop
        vec![0x2A, 0x1B],                // aload_0, iload_1
        ref_code(0xB7, base_compute),    // invokespecial Base.compute
        ref_code(0xB2, field_bonus),     // getstatic BONUS
        vec![0x60, 0xAC],                // iadd, ireturn
    ]);
    // static run(arg): new FastMachine(10).compute(arg)
    let run = cat(&[
        ref_code(0xBB, fast_class),   // new FastMachine
        vec![0x59, 0x10, 10],         // dup, bipush 10
        ref_code(0xB7, fast_init),    // invokespecial Fast.<init>
        vec![0x59, 0x1A],             // dup, iload_0 (static arg)
        ref_code(0xB6, fast_compute), // invokevirtual compute
        vec![0x5F, 0x57, 0xAC],       // swap, pop, ireturn
    ]);
    build_class(
        &mut cp,
        "mod/FastMachine",
        Some("mod/BaseMachine"),
        vec![
            FieldSpec {
                access: 0x0009,
                name: "BONUS",
                descriptor: "I",
            },
            FieldSpec {
                access: 0x0001,
                name: "boost",
                descriptor: "I",
            },
        ],
        vec![
            MethodSpec {
                access: 0x0009,
                name: "<clinit>",
                descriptor: "()V",
                max_stack: 2,
                max_locals: 0,
                code: clinit,
            },
            MethodSpec {
                access: 0x0001,
                name: "<init>",
                descriptor: "(I)V",
                max_stack: 2,
                max_locals: 2,
                code: init,
            },
            MethodSpec {
                access: 0x0001,
                name: "compute",
                descriptor: "(I)I",
                max_stack: 2,
                max_locals: 2,
                code: compute,
            },
            MethodSpec {
                access: 0x0009,
                name: "run",
                descriptor: "(I)I",
                max_stack: 3,
                max_locals: 1,
                code: run,
            },
        ],
    )
}

fn caller_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let missing_go = cp.methodref("external/Missing", "go", "()I");
    let call = cat(&[
        ref_code(0xB8, missing_go), // invokestatic Missing.go (unbridged)
        vec![0xAC],                 // ireturn
    ]);
    build_class(
        &mut cp,
        "mod/Caller",
        Some("java/lang/Object"),
        Vec::new(),
        vec![MethodSpec {
            access: 0x0009,
            name: "call",
            descriptor: "()I",
            max_stack: 1,
            max_locals: 0,
            code: call,
        }],
    )
}

fn simple_class_bytes(name: &'static str, super_name: &'static str) -> Vec<u8> {
    let mut cp = CpBuilder::new();
    build_class(&mut cp, name, Some(super_name), Vec::new(), Vec::new())
}

// ---------- proofs ----------

#[test]
fn real_jvm_bytecode_clinit_inheritance_virtual_override_and_native_mc_bridge() {
    let mut loader = ModClassLoader::new();
    let base_name = loader
        .define_class_bytes(&base_machine_bytes())
        .expect("define BaseMachine");
    let fast_name = loader
        .define_class_bytes(&fast_machine_bytes())
        .expect("define FastMachine");
    assert_eq!(base_name, "mod/BaseMachine");
    assert_eq!(fast_name, "mod/FastMachine");

    // Inherited layout: superclass `rate` at slot 0, subclass
    // `boost` follows at slot 1; vtable resolves to the override.
    let fast = loader.loaded_class("mod/FastMachine").expect("fast loaded");
    assert_eq!(fast.super_name.as_deref(), Some("mod/BaseMachine"));
    assert_eq!(fast.instance_field_slots.get("rate"), Some(&0));
    assert_eq!(fast.instance_field_slots.get("boost"), Some(&1));
    assert_eq!(
        fast.vtable.get(&("compute".to_owned(), "(I)I".to_owned())),
        Some(&"mod/FastMachine".to_owned())
    );
    let base = loader.loaded_class("mod/BaseMachine").expect("base loaded");
    assert_eq!(base.instance_field_slots.get("rate"), Some(&0));
    assert_eq!(
        loader
            .resolve_virtual("mod/FastMachine", "compute", "(I)I")
            .expect("resolve fast compute"),
        "mod/FastMachine"
    );
    assert_eq!(
        loader
            .resolve_virtual("mod/BaseMachine", "compute", "(I)I")
            .expect("resolve base compute"),
        "mod/BaseMachine"
    );

    // Native Minecraft bridge: Level.setBlock(x, state) -> previous.
    loader.register_native_shim(
        "net/minecraft/world/Level",
        "setBlock",
        "(II)I",
        Arc::new(|rt: &mut McRuntime, args: &[JValue]| {
            let x = args
                .first()
                .and_then(|value| value.as_i32())
                .ok_or_else(|| format!("setBlock arg0 not i32: {args:?}"))?;
            let state = args
                .get(1)
                .and_then(|value| value.as_i32())
                .ok_or_else(|| "setBlock arg1 not i32".to_owned())?;
            let previous = rt
                .capability_table
                .set_block(BlockPos::new(x, 64, 0), state);
            Ok(Some(JValue::I32(previous)))
        }),
    );

    let mut rt = McRuntime::new();
    // invoke_static triggers <clinit> (Base then Fast), then
    // run(7) allocates FastMachine(10) via NEW+DUP+INVOKESPECIAL
    // and dispatches compute(7) virtually: 10 + 7 + 5 = 22.
    let result = loader
        .invoke_static("mod/FastMachine", "run", "(I)I", &[JValue::I32(7)], &mut rt)
        .expect("run(7)");
    assert_eq!(result, Some(JValue::I32(22)));
    assert_eq!(
        loader.get_static("mod/BaseMachine", "BASE_RATE"),
        Some(JValue::I32(10))
    );
    // BONUS = BASE_RATE - 5 proves the superclass <clinit> ran first.
    assert_eq!(
        loader.get_static("mod/FastMachine", "BONUS"),
        Some(JValue::I32(5))
    );
    // The bridged call mutated real McRuntime world state.
    assert_eq!(rt.capability_table.get_block(BlockPos::new(7, 64, 0)), 99);
    assert_eq!(rt.capability_table.world_version(), 1);

    // Direct virtual dispatch on a fresh instance: the constructor
    // chain writes rate=10 (slot 0) and boost=3 (slot 1).
    let obj: ObjHandle = loader
        .new_instance("mod/FastMachine", &mut rt)
        .expect("allocate FastMachine");
    let init_result = loader
        .invoke_virtual(obj, "<init>", "(I)V", &[JValue::I32(10)], &mut rt)
        .expect("constructor chain");
    assert_eq!(init_result, None);
    assert_eq!(rt.heap.get_field(obj, 0), Ok(JValue::I32(10)));
    assert_eq!(rt.heap.get_field(obj, 1), Ok(JValue::I32(3)));
    let computed = loader
        .invoke_virtual(obj, "compute", "(I)I", &[JValue::I32(7)], &mut rt)
        .expect("virtual compute(7)");
    assert_eq!(computed, Some(JValue::I32(22)));
    assert_eq!(rt.capability_table.get_block(BlockPos::new(7, 64, 0)), 99);
    assert_eq!(rt.capability_table.world_version(), 2);
}

#[test]
fn fail_closed_missing_class_unbridged_method_and_clinit_cycle() {
    let mut loader = ModClassLoader::new();
    loader
        .define_class_bytes(&caller_bytes())
        .expect("define Caller");
    loader
        .define_class_bytes(&simple_class_bytes("cycle/A", "cycle/B"))
        .expect("define cycle/A");
    loader
        .define_class_bytes(&simple_class_bytes("cycle/B", "cycle/A"))
        .expect("define cycle/B");
    let mut rt = McRuntime::new();

    // Missing class at the top level fails closed as ClassNotFound.
    let missing = loader.invoke_static("no/Such", "go", "()I", &[], &mut rt);
    assert!(
        matches!(missing, Err(ClassLoadError::ClassNotFound(_))),
        "missing class: {missing:?}"
    );

    // Bytecode calling an unbridged external method fails closed
    // as MethodNotFound (no shim registered for external/Missing).
    let unbridged = loader.invoke_static("mod/Caller", "call", "()I", &[], &mut rt);
    assert!(
        matches!(unbridged, Err(ClassLoadError::MethodNotFound(_))),
        "unbridged call: {unbridged:?}"
    );

    // Cyclic hierarchy fails closed instead of recursing forever.
    let cyclic = loader.ensure_initialized("cycle/A", &mut rt);
    assert!(
        matches!(cyclic, Err(ClassLoadError::ClinitCycle(_))),
        "clinit cycle: {cyclic:?}"
    );

    // Malformed class bytes fail closed as InvalidBytecode.
    let junk = parse_jvm_class(b"junk");
    assert!(
        matches!(junk, Err(ClassLoadError::InvalidBytecode(_))),
        "junk classfile: {junk:?}"
    );

    // The loader is still usable after the failures above.
    let again = loader.invoke_static("mod/Caller", "call", "()I", &[], &mut rt);
    assert!(
        matches!(again, Err(ClassLoadError::MethodNotFound(_))),
        "loader still consistent: {again:?}"
    );
}
