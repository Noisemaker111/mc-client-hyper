//! Structural real-mod native AOT proof:
//! 1. Synthetic `.jar` holding hand-assembled arithmetic, branch, and
//!    loop static methods `(I)I`, `(II)I`, `(III)I` runs everywhere: the
//!    pipeline lifts, JIT-compiles, emits real `.o` bytes, proves
//!    bit-for-bit parity against the IR interpreter, and the test also
//!    executes the compiled native functions directly against exact
//!    expected values.
//! 2. Real unmodified ATM10 mod jars (skipped cleanly when the pack is
//!    absent, e.g. on CI) are structurally lifted, compiled to Cranelift
//!    native code + `.o` bytes, and parity-verified with zero JVM.

use std::path::PathBuf;

use mchyper_aot::cranelift_jit::CraneliftCompiler;
use mchyper_aot::real_mod_aot::{
    CraneliftClassloaderExecutor, RealJarAotReport, compile_and_verify_jar_aot,
};
use mchyper_ir::classfile::{
    extract_jar_classes, lift_class_method, lift_class_method_with_descriptor, parse_class,
};
use mchyper_ir::IrType;
use mchyper_jvmrt_core::classloader::{ClassLoadError, ModClassLoader};
use mchyper_jvmrt_core::heap::JValue;
use mchyper_jvmrt_core::mc_thunks::McRuntime;

// ------------------------------------------------- synthetic class/jar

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

    fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_idx = self.utf8(name);
        let desc_idx = self.utf8(descriptor);
        let mut entry = vec![12u8];
        entry.extend_from_slice(&name_idx.to_be_bytes());
        entry.extend_from_slice(&desc_idx.to_be_bytes());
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

    fn methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_idx = self.class(owner);
        let nat_idx = self.name_and_type(name, descriptor);
        let mut entry = vec![10u8];
        entry.extend_from_slice(&class_idx.to_be_bytes());
        entry.extend_from_slice(&nat_idx.to_be_bytes());
        self.add(entry)
    }

    fn string(&mut self, text: &str) -> u16 {
        let text_idx = self.utf8(text);
        let mut entry = vec![8u8];
        entry.extend_from_slice(&text_idx.to_be_bytes());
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

struct MethodSpec {
    access: u16,
    name: &'static str,
    descriptor: &'static str,
    max_stack: u16,
    max_locals: u16,
    code: Vec<u8>,
}

fn build_class_with_cp(class_name: &str, cp: &mut CpBuilder, methods: &[MethodSpec]) -> Vec<u8> {
    let this_idx = cp.class(class_name);
    let super_idx = cp.class("java/lang/Object");
    let code_idx = cp.utf8("Code");
    let method_refs: Vec<(u16, u16, u16, Vec<u8>)> = methods
        .iter()
        .map(|m| {
            (
                m.access,
                cp.utf8(m.name),
                cp.utf8(m.descriptor),
                code_attribute(&m.code, m.max_stack, m.max_locals),
            )
        })
        .collect();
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
    for (access, name_idx, desc_idx, body) in &method_refs {
        out.extend_from_slice(&access.to_be_bytes());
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

fn build_class(class_name: &str, methods: &[MethodSpec]) -> Vec<u8> {
    let mut cp = CpBuilder::new();
    build_class_with_cp(class_name, &mut cp, methods)
}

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
    jar.extend_from_slice(&0u16.to_be_bytes());
    jar.extend_from_slice(&0u16.to_be_bytes());
    jar.extend_from_slice(&count.to_le_bytes());
    jar.extend_from_slice(&count.to_le_bytes());
    jar.extend_from_slice(&cd_size.to_le_bytes());
    jar.extend_from_slice(&cd_offset.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar
}

#[test]
fn compact_local_slots_and_float_precision_survive_native_dispatch() {
    let method = |name, descriptor, code| MethodSpec {
        access: 0x0009, name, descriptor, max_stack: 4, max_locals: 6, code,
    };
    let bytes = build_class("proof/LocalSlots", &[
        method("second", "(JJ)J", vec![0x20, 0xad]),
        method("odd", "(ID)D", vec![0x27, 0xaf]),
        // Store into local 3 with the compact form, reload with the generic form.
        method("storeLong", "(J)J", vec![0x1e, 0x42, 0x16, 3, 0xad]),
        method("storeFloat", "(F)F", vec![0x22, 0x46, 0x17, 3, 0xae]),
        method("divide", "(FF)F", vec![0x22, 0x23, 0x6e, 0xae]),
        method("divideDouble", "(DD)D", vec![0x26, 0x28, 0x6f, 0xaf]),
        // bipush 98 includes the fadd opcode as data.
        method("literal", "()I", vec![0x10, 0x62, 0xac]),
    ]);
    use JValue::{I32,I64,F64};
    let mut loader = ModClassLoader::new();
    loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
    let class = loader.define_class_bytes(&bytes).unwrap();
    let mut rt = McRuntime::new();
    for (name, desc, args, expected) in [
        ("second", "(JJ)J", vec![I64(7), I64(1 << 42)], I64(1 << 42)),
        ("odd", "(ID)D", vec![I32(5), F64(3.25)], F64(3.25)),
        ("storeLong", "(J)J", vec![I64(-31)], I64(-31)),
        ("storeFloat", "(F)F", vec![F64(2.25)], F64(2.25)),
        ("divide", "(FF)F", vec![F64(1.), F64(10.)], F64(f64::from(0.1f32))),
        ("divideDouble", "(DD)D", vec![F64(1.), F64(10.)], F64(0.1)),
        ("literal", "()I", vec![], I32(98)),
    ] {
        let before = loader.native_exec_stats();
        let result = loader.invoke_static(&class, name, desc, &args, &mut rt).unwrap();
        assert_eq!(result, Some(expected), "{name}");
        let after = loader.native_exec_stats();
        assert_eq!(after.1 > before.1, name != "divide", "{name}");
        assert_eq!(after.2 > before.2, name == "divide", "{name}");
    }
}

/// JVMS 6.5 idiv/irem: a nonzero constant divisor can never throw, so
/// those frames run natively (including `MIN / -1 == MIN`); a variable
/// divisor is decided for the bytecode executor before the frame
/// starts, which throws `ArithmeticException` for zero.
#[test]
fn constant_divisors_run_natively_and_variable_divisors_throw_in_bytecode() {
    let method = |name, descriptor, max_locals, code| MethodSpec {
        access: 0x0009, name, descriptor, max_stack: 4, max_locals, code,
    };
    let bytes = build_class("proof/Division", &[
        // iload_0, bipush 16, idiv, ireturn
        method("byConst", "(I)I", 1, vec![0x1a, 0x10, 16, 0x6c, 0xac]),
        // iload_0, bipush 10, irem, ireturn
        method("remConst", "(I)I", 1, vec![0x1a, 0x10, 10, 0x70, 0xac]),
        // iload_0, iconst_m1, idiv, ireturn
        method("byMinusOne", "(I)I", 1, vec![0x1a, 0x02, 0x6c, 0xac]),
        // iload_0, iload_1, idiv, ireturn
        method("divVar", "(II)I", 2, vec![0x1a, 0x1b, 0x6c, 0xac]),
    ]);
    let mut loader = ModClassLoader::new();
    loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
    let class = loader.define_class_bytes(&bytes).unwrap();
    let mut rt = McRuntime::new();
    for (name, desc, args, expected, native) in [
        ("byConst", "(I)I", vec![-33], -2, true),
        ("remConst", "(I)I", vec![-33], -3, true),
        ("byMinusOne", "(I)I", vec![i32::MIN], i32::MIN, true),
        ("byMinusOne", "(I)I", vec![9], -9, true),
        ("divVar", "(II)I", vec![i32::MIN, -1], i32::MIN, false),
        ("divVar", "(II)I", vec![-7, 2], -3, false),
    ] {
        let args: Vec<JValue> = args.into_iter().map(JValue::I32).collect();
        let before = loader.native_exec_stats();
        let result = loader.invoke_static(&class, name, desc, &args, &mut rt).unwrap();
        assert_eq!(result, Some(JValue::I32(expected)), "{name}{args:?}");
        let after = loader.native_exec_stats();
        assert_eq!(after.1 > before.1, native, "{name} native hit");
        assert_eq!(after.2 > before.2, !native, "{name} bytecode decision");
    }
    let thrown = loader
        .invoke_static(&class, "divVar", "(II)I", &[JValue::I32(7), JValue::I32(0)], &mut rt)
        .expect_err("idiv by zero throws");
    assert!(
        matches!(&thrown, ClassLoadError::JavaException { class, .. } if class == "java/lang/ArithmeticException"),
        "got {thrown:?}"
    );

    // The parity harness proves the accepted frames bit-for-bit against
    // the interpreter (sample inputs include 0 and negatives).
    let jar = build_jar(&[("proof/Division.class", &bytes)]);
    let report = compile_and_verify_jar_aot(&jar, 64).expect("division jar verifies");
    assert_eq!(report.methods_compiled_native, 3, "constant-divisor methods compile");
    assert_eq!(report.parity_verified, 3);
    assert_eq!(report.parity_mismatches, 0);
}

#[test]
fn skipped_alias_copy_needs_a_phi_unless_overwritten() {
    let method = |name, tail: &[u8]| {
        // iload_2, ifeq join, iload_1, istore_0. Both parameters
        // dominate the join, so instruction dominance alone cannot
        // prove which parameter the following iload_0 should read.
        let mut code = vec![0x1c, 0x99, 0, 5, 0x1b, 0x3b];
        code.extend_from_slice(tail);
        MethodSpec {
            access: 0x0009,
            name,
            descriptor: "(III)I",
            max_stack: 2,
            max_locals: 3,
            code,
        }
    };
    let bytes = build_class("proof/LocalMerge", &[
        method("pick", &[0x1a, 0xac]),
        method("overwrite", &[0x1b, 0x10, 17, 0x60, 0x3b, 0x1a, 0xac]),
    ]);
    let mut loader = ModClassLoader::new();
    loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
    let class = loader.define_class_bytes(&bytes).unwrap();
    let mut rt = McRuntime::new();
    for (name, flag, expected) in [("pick", 0, 11), ("pick", 1, 37), ("overwrite", 0, 54)] {
        let args = [11, 37, flag].map(JValue::I32);
        let before = loader.native_exec_stats();
        let result = loader.invoke_static(&class, name, "(III)I", &args, &mut rt).unwrap();
        assert_eq!(result, Some(JValue::I32(expected)));
        let after = loader.native_exec_stats();
        if name == "pick" {
            assert_eq!(after.1, before.1);
            assert!(after.2 > before.2);
        } else {
            assert!(after.1 > before.1);
        }
    }
}

fn synthetic_class() -> Vec<u8> {
    // (I)I: if (x <= 0) return 7 - x; else return x * 3 + 1;
    // pc0: iload_0; iconst_0; if_icmple -> pc11
    // pc5: iload_0; iconst_3; imul; iconst_1; iadd; ireturn
    // pc11: bipush 7; iload_0; isub; ireturn
    let mix1 = vec![
        0x1a, 0x03, 0xa4, 0x00, 0x09, 0x1a, 0x06, 0x68, 0x04, 0x60, 0xac, 0x10, 0x07, 0x1a,
        0x64, 0xac,
    ];

    // (II)I: if (a > b) return a * 5 - b; else return b * 3 + a;
    // pc0: iload_0; iload_1; if_icmple -> pc11
    // pc5: iload_0; iconst_5; imul; iload_1; isub; ireturn
    // pc11: iload_1; iconst_3; imul; iload_0; iadd; ireturn
    let mix2 = vec![
        0x1a, 0x1b, 0xa4, 0x00, 0x09, 0x1a, 0x08, 0x68, 0x1b, 0x64, 0xac, 0x1b, 0x06, 0x68,
        0x1a, 0x60, 0xac,
    ];

    // (III)I: real backward-branch loop header `while (a == a + 1)`
    // (zero-trip for every 32-bit a) plus branch/arithmetic:
    // if (a > b) return a * 2 + b + c; else return a + b * 3 - c;
    // pc0: goto pc9
    // pc3: iinc 3, 1; goto pc9
    // pc9: iload_0; iload_0; iconst_1; iadd; if_icmpne -> pc19
    // pc16: goto pc3
    // pc19: iload_0; iload_1; if_icmple -> pc32
    // pc24: iload_0; iconst_2; imul; iload_1; iadd; iload_2; iadd; ireturn
    // pc32: iload_0; iload_1; iconst_3; imul; iadd; iload_2; isub; ireturn
    let mix3 = vec![
        0xa7, 0x00, 0x09, 0x84, 0x03, 0x01, 0xa7, 0x00, 0x03, 0x1a, 0x1a, 0x04, 0x60, 0xa0,
        0x00, 0x06, 0xa7, 0xff, 0xf3, 0x1a, 0x1b, 0xa4, 0x00, 0x0b, 0x1a, 0x05, 0x68, 0x1b,
        0x60, 0x1c, 0x60, 0xac, 0x1a, 0x1b, 0x06, 0x68, 0x60, 0x1c, 0x64, 0xac,
    ];

    // (II)I: int hashMix(int a, int b) {
    //   int x = (a << b) ^ (a >>> b);
    //   int y = (a >> 5) + (b & 31);
    //   int z = -x ^ y;
    //   return z | (b << 33);
    // }
    let hash_mix = vec![
        0x1a, 0x1b, 0x78, 0x1a, 0x1b, 0x7c, 0x82, 0x74, 0x1a, 0x08, 0x7a, 0x1b, 0x10, 0x1f,
        0x7e, 0x60, 0x82, 0x1b, 0x10, 0x21, 0x78, 0x80, 0xac,
    ];

    // (DDD)D: double clampF64(double v, double lo, double hi) {
    //   return v < lo ? lo : (v > hi ? hi : v);
    // }
    let clamp_f64 = vec![
        0x18, 0x00, 0x18, 0x02, 0x97, 0x9c, 0x00, 0x06, 0x18, 0x02, 0xaf, 0x18, 0x00, 0x18,
        0x04, 0x97, 0x9e, 0x00, 0x06, 0x18, 0x04, 0xaf, 0x18, 0x00, 0xaf,
    ];

    // (JJ)J: long packBits(long a, long b) {
    //   long x = (a << 7) ^ (b >>> 13);
    //   x = x | (a & b);
    //   long y = (b >> 11) ^ (-x);
    //   int lo = (int) y;
    //   long z = ((long) lo) + (b << 33);
    //   return z ^ x;
    // }
    let pack_bits = vec![
        0x16, 0x00, 0x10, 0x07, 0x79, 0x16, 0x02, 0x10, 0x0d, 0x7d, 0x83, 0x37, 0x04, 0x16,
        0x00, 0x16, 0x02, 0x7f, 0x16, 0x04, 0x81, 0x37, 0x04, 0x16, 0x02, 0x10, 0x0b, 0x7b,
        0x16, 0x04, 0x75, 0x83, 0x37, 0x06, 0x16, 0x06, 0x88, 0x85, 0x16, 0x02, 0x10, 0x21,
        0x79, 0x61, 0x16, 0x04, 0x83, 0xad,
    ];

    // (I)I: int truncBytes(int x) {
    //   byte b = (byte) x;
    //   char c = (char) (x >>> 8);
    //   short s = (short) (x >> 16);
    //   return b + c + s;
    // }
    let trunc_bytes = vec![
        0x1a, 0x91, 0x36, 0x01, 0x1a, 0x10, 0x08, 0x7c, 0x92, 0x36, 0x02, 0x1a, 0x10, 0x10,
        0x7a, 0x93, 0x36, 0x03, 0x1b, 0x1c, 0x60, 0x1d, 0x60, 0xac,
    ];

    build_class(
        "proof/PureMath",
        &[
            MethodSpec {
                access: 0x0009,
                name: "mix1",
                descriptor: "(I)I",
                max_stack: 2,
                max_locals: 1,
                code: mix1,
            },
            MethodSpec {
                access: 0x0009,
                name: "mix2",
                descriptor: "(II)I",
                max_stack: 2,
                max_locals: 2,
                code: mix2,
            },
            MethodSpec {
                access: 0x0009,
                name: "mix3",
                descriptor: "(III)I",
                max_stack: 2,
                max_locals: 4,
                code: mix3,
            },
            MethodSpec {
                access: 0x0009,
                name: "hashMix",
                descriptor: "(II)I",
                max_stack: 4,
                max_locals: 2,
                code: hash_mix,
            },
            MethodSpec {
                access: 0x0009,
                name: "clampF64",
                descriptor: "(DDD)D",
                max_stack: 4,
                max_locals: 6,
                code: clamp_f64,
            },
            MethodSpec {
                access: 0x0009,
                name: "packBits",
                descriptor: "(JJ)J",
                max_stack: 4,
                max_locals: 8,
                code: pack_bits,
            },
            MethodSpec {
                access: 0x0009,
                name: "truncBytes",
                descriptor: "(I)I",
                max_stack: 2,
                max_locals: 4,
                code: trunc_bytes,
            },
        ],
    )
}

fn expected_mix1(x: i32) -> i32 {
    if x <= 0 {
        7i32.wrapping_sub(x)
    } else {
        x.wrapping_mul(3).wrapping_add(1)
    }
}

fn expected_mix2(a: i32, b: i32) -> i32 {
    if a > b {
        a.wrapping_mul(5).wrapping_sub(b)
    } else {
        b.wrapping_mul(3).wrapping_add(a)
    }
}

fn expected_mix3(a: i32, b: i32, c: i32) -> i32 {
    if a > b {
        a.wrapping_mul(2).wrapping_add(b).wrapping_add(c)
    } else {
        a.wrapping_add(b.wrapping_mul(3)).wrapping_sub(c)
    }
}

fn expected_hash_mix(a: i32, b: i32) -> i32 {
    let sb = (b as u32) & 31;
    let x = a.wrapping_shl(sb) ^ (((a as u32) >> sb) as i32);
    let y = (a >> 5).wrapping_add(b & 31);
    let z = x.wrapping_neg() ^ y;
    z | b.wrapping_shl(33)
}

fn expected_clamp_f64(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

fn expected_pack_bits(a: i64, b: i64) -> i64 {
    let x = a.wrapping_shl(7) ^ (((b as u64) >> 13) as i64);
    let x = x | (a & b);
    let y = (b >> 11) ^ x.wrapping_neg();
    let lo = (y as i32) as i64;
    let z = lo.wrapping_add(b.wrapping_shl(33));
    z ^ x
}

fn expected_trunc_bytes(x: i32) -> i32 {
    let b = i32::from(x as i8);
    let c = i32::from(((x as u32) >> 8) as u16);
    let s = i32::from((x >> 16) as i16);
    b.wrapping_add(c).wrapping_add(s)
}

#[test]
fn synthetic_jar_native_aot_lift_object_and_parity_proof() {
    let class_bytes = synthetic_class();
    let jar = build_jar(&[("proof/PureMath.class", &class_bytes)]);

    let report = compile_and_verify_jar_aot(&jar, 64)
        .expect("synthetic jar compiles and verifies without error");
    println!(
        "synthetic_jar: classes={} inspected={} lifted={} compiled_native={} object_bytes={} \
         parity_verified={} mismatches={} elapsed_ms={}",
        report.jar_classes,
        report.methods_inspected,
        report.methods_lifted,
        report.methods_compiled_native,
        report.total_object_bytes,
        report.parity_verified,
        report.parity_mismatches,
        report.elapsed_ms,
    );
    for receipt in &report.compiled_receipts {
        println!(
            "  receipt: {}.{}{} ir_insts={} object_bytes={}",
            receipt.class_name,
            receipt.method_name,
            receipt.descriptor,
            receipt.ir_insts,
            receipt.object_bytes
        );
    }

    assert_eq!(report.jar_classes, 1, "one class entry extracted");
    assert!(report.methods_inspected >= 7, "seven methods inspected");
    assert!(report.methods_lifted >= 7, "seven methods lifted cleanly");
    assert!(
        report.methods_compiled_native >= 7,
        ">= 7 methods compiled native, got {}",
        report.methods_compiled_native
    );
    assert!(
        report.total_object_bytes > 0,
        "real .o object bytes emitted: {}",
        report.total_object_bytes
    );
    assert!(
        report.parity_verified >= 7,
        ">= 7 methods parity-verified, got {}",
        report.parity_verified
    );
    assert_eq!(report.parity_mismatches, 0, "zero parity mismatches");
    assert_eq!(
        report.compiled_receipts.len(),
        report.methods_compiled_native,
        "one receipt per compiled method"
    );
    let receipt_bytes: usize = report.compiled_receipts.iter().map(|r| r.object_bytes).sum();
    assert_eq!(
        receipt_bytes, report.total_object_bytes,
        "receipt bytes sum to total object bytes"
    );
    for receipt in &report.compiled_receipts {
        assert!(receipt.object_bytes > 0, "receipt has object bytes");
        assert!(receipt.ir_insts > 0, "receipt has lifted IR instructions");
        assert!(
            matches!(
                receipt.descriptor.as_str(),
                "(I)I" | "(II)I" | "(III)I" | "(DDD)D" | "(JJ)J"
            ),
            "compiled descriptor {}",
            receipt.descriptor
        );
    }

    // Independently lift + JIT-execute the exact same real class methods
    // from the jar and assert exact expected native results.
    let entries = extract_jar_classes(&jar).expect("extract synthetic jar");
    let class_bytes = entries
        .iter()
        .find(|(name, _)| name == "proof/PureMath.class")
        .map(|(_, bytes)| bytes.as_slice())
        .expect("class entry present");
    let class = parse_class(class_bytes).expect("parse synthetic class");

    let compiler = CraneliftCompiler::new();
    let mix1 = lift_class_method(&class, "mix1").expect("lift mix1");
    let native1 = compiler.compile_with_ctx(&mix1, 1).expect("compile mix1");
    for x in [0i32, 1, 7, 42, -3] {
        assert_eq!(
            native1
                .call_ctx_1(std::ptr::null_mut(), x)
                .expect("call_mix1"),
            expected_mix1(x),
            "mix1 native({x})"
        );
    }

    let mix2 = lift_class_method(&class, "mix2").expect("lift mix2");
    let native2 = compiler.compile_with_ctx(&mix2, 2).expect("compile mix2");
    for (a, b) in [
        (0i32, 0i32),
        (1, 7),
        (7, 1),
        (42, -3),
        (-3, 42),
        (42, 7),
    ] {
        assert_eq!(
            native2
                .call_ctx_2(std::ptr::null_mut(), a, b)
                .expect("call_mix2"),
            expected_mix2(a, b),
            "mix2 native({a},{b})"
        );
    }

    let mix3 = lift_class_method(&class, "mix3").expect("lift mix3");
    let native3 = compiler.compile_with_ctx(&mix3, 3).expect("compile mix3");
    for (a, b, c) in [
        (0i32, 0i32, 0i32),
        (1, 7, 42),
        (7, 1, 42),
        (42, 7, -3),
        (-3, 1, 0),
    ] {
        assert_eq!(
            native3
                .call_ctx_3(std::ptr::null_mut(), a, b, c)
                .expect("call_mix3"),
            expected_mix3(a, b, c),
            "mix3 native({a},{b},{c})"
        );
    }

    // New native bitwise/shift/float/cast ops through the scalar ABI.
    let hash_mix = lift_class_method_with_descriptor(&class, "hashMix", "(II)I")
        .expect("lift hashMix");
    let native_hash = compiler
        .compile_scalar(&hash_mix, &[IrType::I32, IrType::I32])
        .expect("compile hashMix");
    for (a, b) in [(0i32, 0i32), (42, -3), (-3, 33), (7, -1), (i32::MIN, 31)] {
        let got = native_hash
            .call_native_jvalues(
                std::ptr::null_mut(),
                &[JValue::I32(a), JValue::I32(b)],
            )
            .expect("call_hashMix");
        assert_eq!(
            got,
            Some(JValue::I32(expected_hash_mix(a, b))),
            "hashMix native({a},{b})"
        );
    }

    let clamp_f64 = lift_class_method_with_descriptor(&class, "clampF64", "(DDD)D")
        .expect("lift clampF64");
    let native_clamp = compiler
        .compile_scalar(&clamp_f64, &[IrType::F64, IrType::F64, IrType::F64])
        .expect("compile clampF64");
    for (v, lo, hi) in [
        (5.0, 0.0, 1.0),
        (-2.5, 0.0, 1.0),
        (0.25, 0.0, 1.0),
        (0.0, -1.0, 1.0),
    ] {
        let got = native_clamp
            .call_native_jvalues(
                std::ptr::null_mut(),
                &[JValue::F64(v), JValue::F64(lo), JValue::F64(hi)],
            )
            .expect("call_clampF64");
        assert_eq!(
            got,
            Some(JValue::F64(expected_clamp_f64(v, lo, hi))),
            "clampF64 native({v},{lo},{hi})"
        );
    }

    let pack_bits = lift_class_method_with_descriptor(&class, "packBits", "(JJ)J")
        .expect("lift packBits");
    let native_pack = compiler
        .compile_scalar(&pack_bits, &[IrType::I64, IrType::I64])
        .expect("compile packBits");
    for (a, b) in [
        (0i64, 0i64),
        (1, 1),
        (5_000_000_000, -5_000_000_000),
        (-5_000_000_000, 42),
        (42, i64::MIN),
    ] {
        let got = native_pack
            .call_native_jvalues(
                std::ptr::null_mut(),
                &[JValue::I64(a), JValue::I64(b)],
            )
            .expect("call_packBits");
        assert_eq!(
            got,
            Some(JValue::I64(expected_pack_bits(a, b))),
            "packBits native({a},{b})"
        );
    }

    let trunc_bytes = lift_class_method_with_descriptor(&class, "truncBytes", "(I)I")
        .expect("lift truncBytes");
    let native_trunc = compiler
        .compile_scalar(&trunc_bytes, &[IrType::I32])
        .expect("compile truncBytes");
    for x in [0i32, 1, -1, 0x1234_5678, -123_456_789, i32::MIN] {
        let got = native_trunc
            .call_native_jvalues(std::ptr::null_mut(), &[JValue::I32(x)])
            .expect("call_truncBytes");
        assert_eq!(
            got,
            Some(JValue::I32(expected_trunc_bytes(x))),
            "truncBytes native({x})"
        );
    }
}

#[test]
fn synthetic_native_ops_execute_through_mod_classloader() {
    let class_bytes = synthetic_class();
    let mut loader = ModClassLoader::new();
    loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
    let name = loader
        .define_class_bytes(&class_bytes)
        .expect("define synthetic class");
    assert_eq!(name, "proof/PureMath");
    let mut rt = McRuntime::new();

    let hash = loader
        .invoke_static(
            "proof/PureMath",
            "hashMix",
            "(II)I",
            &[JValue::I32(42), JValue::I32(-3)],
            &mut rt,
        )
        .expect("invoke hashMix")
        .expect("hashMix returns I32");
    assert_eq!(hash, JValue::I32(expected_hash_mix(42, -3)));

    let clamp = loader
        .invoke_static(
            "proof/PureMath",
            "clampF64",
            "(DDD)D",
            &[JValue::F64(5.0), JValue::F64(0.0), JValue::F64(1.0)],
            &mut rt,
        )
        .expect("invoke clampF64")
        .expect("clampF64 returns F64");
    assert_eq!(clamp, JValue::F64(expected_clamp_f64(5.0, 0.0, 1.0)));

    let pack = loader
        .invoke_static(
            "proof/PureMath",
            "packBits",
            "(JJ)J",
            &[JValue::I64(5_000_000_000), JValue::I64(-5_000_000_000)],
            &mut rt,
        )
        .expect("invoke packBits")
        .expect("packBits returns I64");
    assert_eq!(
        pack,
        JValue::I64(expected_pack_bits(5_000_000_000, -5_000_000_000))
    );

    let trunc = loader
        .invoke_static(
            "proof/PureMath",
            "truncBytes",
            "(I)I",
            &[JValue::I32(0x1234_5678)],
            &mut rt,
        )
        .expect("invoke truncBytes")
        .expect("truncBytes returns I32");
    assert_eq!(trunc, JValue::I32(expected_trunc_bytes(0x1234_5678)));

    let (compiled, hits, misses) = loader.native_exec_stats();
    println!(
        "mod_classloader_native_exec: compiled={compiled} native_hits={hits} fallback_misses={misses}"
    );
    assert!(
        compiled >= 4,
        "at least 4 synthetic methods compiled natively, got {compiled}"
    );
    assert!(
        hits >= 4,
        "at least 4 native executions bypassed bytecode, got {hits}"
    );
    assert_eq!(misses, 0, "synthetic scalar methods must not fall back");

    // Cache guarantee: repeated calls reuse the same compiled method.
    let hash_again = loader
        .invoke_static(
            "proof/PureMath",
            "hashMix",
            "(II)I",
            &[JValue::I32(7), JValue::I32(-1)],
            &mut rt,
        )
        .expect("invoke hashMix again")
        .expect("hashMix returns I32");
    assert_eq!(hash_again, JValue::I32(expected_hash_mix(7, -1)));
    assert_eq!(loader.native_exec_stats().0, compiled, "compiled count is stable");

    // Interpreter parity: same class in a loader with no native executor.
    let mut interp_loader = ModClassLoader::new();
    interp_loader
        .define_class_bytes(&class_bytes)
        .expect("define interpreter class");
    let mut interp_rt = McRuntime::new();
    let interp_hash = interp_loader
        .invoke_static(
            "proof/PureMath",
            "hashMix",
            "(II)I",
            &[JValue::I32(42), JValue::I32(-3)],
            &mut interp_rt,
        )
        .expect("interp hashMix")
        .expect("interp hashMix value");
    assert_eq!(interp_hash, hash);
    let interp_clamp = interp_loader
        .invoke_static(
            "proof/PureMath",
            "clampF64",
            "(DDD)D",
            &[JValue::F64(5.0), JValue::F64(0.0), JValue::F64(1.0)],
            &mut interp_rt,
        )
        .expect("interp clampF64")
        .expect("interp clampF64 value");
    assert_eq!(interp_clamp, clamp);
}

/// `proof/FieldTicker`: fields `int x; int y; long total; static int SCALE;`
/// - `getSum()I`: `return this.x + this.y;`
/// - `tick(I)V`: `this.x += delta; this.total += (long)(this.x * SCALE);`
fn synthetic_instance_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let x_field = cp.fieldref("proof/FieldTicker", "x", "I");
    let y_field = cp.fieldref("proof/FieldTicker", "y", "I");
    let total_field = cp.fieldref("proof/FieldTicker", "total", "J");
    let scale_field = cp.fieldref("proof/FieldTicker", "SCALE", "I");
    let object_init = cp.methodref("java/lang/Object", "<init>", "()V");
    let u2 = |v: u16| v.to_be_bytes();
    let init_code = {
        let mut code = vec![0x2a, 0xb7];
        code.extend_from_slice(&u2(object_init));
        code.push(0xb1);
        code
    };
    let get_sum_code = {
        let mut code = vec![0x2a, 0xb4];
        code.extend_from_slice(&u2(x_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(y_field));
        code.extend_from_slice(&[0x60, 0xac]);
        code
    };
    let tick_code = {
        let mut code = Vec::new();
        // this.x += delta
        code.extend_from_slice(&[0x2a, 0x59, 0xb4]);
        code.extend_from_slice(&u2(x_field));
        code.extend_from_slice(&[0x1b, 0x60, 0xb5]);
        code.extend_from_slice(&u2(x_field));
        // this.total += (long)(this.x * SCALE)
        code.extend_from_slice(&[0x2a, 0x59, 0xb4]);
        code.extend_from_slice(&u2(total_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(x_field));
        code.extend_from_slice(&[0xb2]);
        code.extend_from_slice(&u2(scale_field));
        code.extend_from_slice(&[0x68, 0x85, 0x61, 0xb5]);
        code.extend_from_slice(&u2(total_field));
        code.push(0xb1);
        code
    };

    let fields: [(u16, &str, &str); 4] = [
        (0x0002, "x", "I"),
        (0x0002, "y", "I"),
        (0x0002, "total", "J"),
        (0x0009, "SCALE", "I"),
    ];
    let this_idx = cp.class("proof/FieldTicker");
    let super_idx = cp.class("java/lang/Object");
    let code_idx = cp.utf8("Code");
    let field_infos: Vec<(u16, u16, u16)> = fields
        .iter()
        .map(|(access, name, desc)| (*access, cp.utf8(name), cp.utf8(desc)))
        .collect();
    let methods: [MethodSpec; 3] = [
        MethodSpec {
            access: 0x0001,
            name: "<init>",
            descriptor: "()V",
            max_stack: 1,
            max_locals: 1,
            code: init_code,
        },
        MethodSpec {
            access: 0x0001,
            name: "getSum",
            descriptor: "()I",
            max_stack: 2,
            max_locals: 1,
            code: get_sum_code,
        },
        MethodSpec {
            access: 0x0001,
            name: "tick",
            descriptor: "(I)V",
            max_stack: 4,
            max_locals: 2,
            code: tick_code,
        },
    ];
    let method_refs: Vec<(u16, u16, u16, Vec<u8>)> = methods
        .iter()
        .map(|m| {
            (
                m.access,
                cp.utf8(m.name),
                cp.utf8(m.descriptor),
                code_attribute(&m.code, m.max_stack, m.max_locals),
            )
        })
        .collect();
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
    out.extend_from_slice(&(field_infos.len() as u16).to_be_bytes());
    for (access, name_idx, desc_idx) in &field_infos {
        out.extend_from_slice(&access.to_be_bytes());
        out.extend_from_slice(&name_idx.to_be_bytes());
        out.extend_from_slice(&desc_idx.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&(method_refs.len() as u16).to_be_bytes());
    for (access, name_idx, desc_idx, body) in &method_refs {
        out.extend_from_slice(&access.to_be_bytes());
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

#[test]
fn synthetic_instance_field_methods_execute_natively_through_mod_classloader() {
    let class_bytes = synthetic_instance_class();

    // Jar pipeline: instance + Void + field methods compile native.
    let jar = build_jar(&[("proof/FieldTicker.class", &class_bytes)]);
    let report =
        compile_and_verify_jar_aot(&jar, 64).expect("instance jar compiles and verifies");
    println!(
        "synthetic_instance_jar: inspected={} lifted={} compiled_native={} parity_verified={} mismatches={}",
        report.methods_inspected,
        report.methods_lifted,
        report.methods_compiled_native,
        report.parity_verified,
        report.parity_mismatches,
    );
    assert_eq!(report.parity_mismatches, 0, "zero parity mismatches");
    assert!(
        report
            .compiled_receipts
            .iter()
            .any(|r| r.method_name == "tick" && r.descriptor == "(I)V"),
        "instance Void tick(I)V compiled native: {:?}",
        report.compiled_receipts
    );
    assert!(
        report
            .compiled_receipts
            .iter()
            .any(|r| r.method_name == "getSum" && r.descriptor == "()I"),
        "instance getSum()I compiled native: {:?}",
        report.compiled_receipts
    );
    assert!(report.total_object_bytes > 0, "real .o bytes emitted");

    let run_scenario = |native: bool| {
        let mut loader = ModClassLoader::new();
        if native {
            loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
        }
        let name = loader
            .define_class_bytes(&class_bytes)
            .expect("define FieldTicker");
        assert_eq!(name, "proof/FieldTicker");
        let mut rt = McRuntime::new();
        loader.set_static("proof/FieldTicker", "SCALE", JValue::I32(2));
        let handle = loader
            .new_instance("proof/FieldTicker", &mut rt)
            .expect("allocate FieldTicker");
        assert_eq!(
            loader
                .invoke_virtual(handle, "tick", "(I)V", &[JValue::I32(5)], &mut rt)
                .expect("tick(5)"),
            None,
            "Void tick returns None"
        );
        let sum1 = loader
            .invoke_virtual(handle, "getSum", "()I", &[], &mut rt)
            .expect("getSum")
            .expect("getSum returns I32");
        assert_eq!(
            loader
                .invoke_virtual(handle, "tick", "(I)V", &[JValue::I32(3)], &mut rt)
                .expect("tick(3)"),
            None,
            "Void tick returns None"
        );
        let sum2 = loader
            .invoke_virtual(handle, "getSum", "()I", &[], &mut rt)
            .expect("getSum again")
            .expect("getSum returns I32");
        let class = loader.loaded_class("proof/FieldTicker").expect("loaded class");
        let slot = |field: &str| class.instance_field_slots[field];
        let fields = (
            rt.heap.get_field(handle, slot("x")).expect("x"),
            rt.heap.get_field(handle, slot("y")).expect("y"),
            rt.heap.get_field(handle, slot("total")).expect("total"),
        );
        let scale = loader
            .get_static("proof/FieldTicker", "SCALE")
            .expect("SCALE static");
        let stats = loader.native_exec_stats();
        (sum1, sum2, fields, scale, stats)
    };

    let (sum1, sum2, fields, scale, (compiled, hits, _misses)) = run_scenario(true);
    // x: 0+5=5 then +3=8; total: += 5*2=10 then += 8*2=16 -> 26.
    assert_eq!(sum1, JValue::I32(5), "getSum after tick(5)");
    assert_eq!(sum2, JValue::I32(8), "getSum after tick(3)");
    assert_eq!(
        fields,
        (JValue::I32(8), JValue::I32(0), JValue::I64(26)),
        "heap fields mutated by native tick"
    );
    assert_eq!(scale, JValue::I32(2), "static SCALE untouched by ticks");
    println!(
        "synthetic_instance_native: compiled={compiled} native_hits={hits} sum2={sum2:?} fields={fields:?}"
    );
    assert!(compiled >= 2, "tick+getSum compiled native, got {compiled}");
    assert!(hits >= 2, "native executions through Cranelift, got {hits}");

    // Interpreter parity: identical scenario without the executor
    // must land on identical heap fields and static state.
    let (isum1, isum2, ifields, iscale, _) = run_scenario(false);
    assert_eq!((isum1, isum2), (sum1, sum2), "native/interpreter sums match");
    assert_eq!(ifields, fields, "native/interpreter heap fields match");
    assert_eq!(iscale, scale, "native/interpreter statics match");
}

// --------------------------- R10 call-chain / array / allocation proof

fn patch_branch16(code: &mut [u8], branch_pc: usize, target: usize) {
    let offset = target as i32 - branch_pc as i32;
    let bytes = (offset as i16).to_be_bytes();
    code[branch_pc + 1] = bytes[0];
    code[branch_pc + 2] = bytes[1];
}

fn build_class_with_fields(
    class_name: &str,
    cp: &mut CpBuilder,
    fields: &[(u16, &str, &str)],
    methods: &[MethodSpec],
) -> Vec<u8> {
    let this_idx = cp.class(class_name);
    let super_idx = cp.class("java/lang/Object");
    let code_idx = cp.utf8("Code");
    let field_infos: Vec<(u16, u16, u16)> = fields
        .iter()
        .map(|(access, name, desc)| (*access, cp.utf8(name), cp.utf8(desc)))
        .collect();
    let method_refs: Vec<(u16, u16, u16, Vec<u8>)> = methods
        .iter()
        .map(|m| {
            (
                m.access,
                cp.utf8(m.name),
                cp.utf8(m.descriptor),
                code_attribute(&m.code, m.max_stack, m.max_locals),
            )
        })
        .collect();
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
    out.extend_from_slice(&(field_infos.len() as u16).to_be_bytes());
    for (access, name_idx, desc_idx) in &field_infos {
        out.extend_from_slice(&access.to_be_bytes());
        out.extend_from_slice(&name_idx.to_be_bytes());
        out.extend_from_slice(&desc_idx.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&(method_refs.len() as u16).to_be_bytes());
    for (access, name_idx, desc_idx, body) in &method_refs {
        out.extend_from_slice(&access.to_be_bytes());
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

/// `proof/Helper`: `int v; int[] arr; int i; int sum;`
/// `Helper(int v){super(); this.v=v;}` `compute(){return v*2+1;}`
/// `run(){ if (i>=v) return sum; arr[i]=i*i; sum+=arr[i]; i++; return run(); }`
/// (field-driven recursion: every call carries one operand, and no
/// loop-carried local is needed).
fn synthetic_helper_class_r10() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let v_field = cp.fieldref("proof/Helper", "v", "I");
    let arr_field = cp.fieldref("proof/Helper", "arr", "[I");
    let i_field = cp.fieldref("proof/Helper", "i", "I");
    let sum_field = cp.fieldref("proof/Helper", "sum", "I");
    let object_init = cp.methodref("java/lang/Object", "<init>", "()V");
    let run_ref = cp.methodref("proof/Helper", "run", "()I");
    let u2 = |v: u16| v.to_be_bytes();
    let init_code = {
        let mut code = vec![0x2a, 0xb7]; // aload_0; invokespecial Object.<init>
        code.extend_from_slice(&u2(object_init));
        code.extend_from_slice(&[0x2a, 0x1b, 0xb5]); // aload_0; iload_1; putfield v
        code.extend_from_slice(&u2(v_field));
        code.push(0xb1);
        code
    };
    let compute_code = {
        let mut code = vec![0x2a, 0xb4]; // aload_0; getfield v
        code.extend_from_slice(&u2(v_field));
        code.extend_from_slice(&[0x05, 0x68, 0x04, 0x60, 0xac]); // v*2+1; ireturn
        code
    };
    let run_code = {
        let mut code: Vec<u8> = Vec::new();
        // if (i >= v) goto exit
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(i_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(v_field));
        let branch_pc = code.len();
        code.extend_from_slice(&[0xa2, 0, 0]); // if_icmpge -> exit
        // arr[i] = i * i
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(arr_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(i_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(i_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(i_field));
        code.extend_from_slice(&[0x68, 0x4f]); // imul; iastore
        // sum += arr[i]
        code.extend_from_slice(&[0x2a, 0x59, 0xb4]);
        code.extend_from_slice(&u2(sum_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(arr_field));
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(i_field));
        code.extend_from_slice(&[0x2e, 0x60, 0xb5]); // iaload; iadd; putfield sum
        code.extend_from_slice(&u2(sum_field));
        // i++
        code.extend_from_slice(&[0x2a, 0x59, 0xb4]);
        code.extend_from_slice(&u2(i_field));
        code.extend_from_slice(&[0x04, 0x60, 0xb5]); // iconst_1; iadd; putfield i
        code.extend_from_slice(&u2(i_field));
        // return run();
        code.extend_from_slice(&[0x2a, 0xb6]);
        code.extend_from_slice(&u2(run_ref));
        code.push(0xac);
        let exit_pc = code.len();
        patch_branch16(&mut code, branch_pc, exit_pc);
        code.extend_from_slice(&[0x2a, 0xb4]);
        code.extend_from_slice(&u2(sum_field));
        code.push(0xac);
        code
    };
    build_class_with_fields(
        "proof/Helper",
        &mut cp,
        &[
            (0x0002, "v", "I"),
            (0x0002, "arr", "[I"),
            (0x0002, "i", "I"),
            (0x0002, "sum", "I"),
        ],
        &[
            MethodSpec {
                access: 0x0001,
                name: "<init>",
                descriptor: "(I)V",
                max_stack: 2,
                max_locals: 2,
                code: init_code,
            },
            MethodSpec {
                access: 0x0001,
                name: "compute",
                descriptor: "()I",
                max_stack: 2,
                max_locals: 1,
                code: compute_code,
            },
            MethodSpec {
                access: 0x0001,
                name: "run",
                descriptor: "()I",
                max_stack: 4,
                max_locals: 1,
                code: run_code,
            },
        ],
    )
}

/// `proof/Chain`: array sum-of-squares, `new Helper(x).compute()`,
/// a string constant, and `arraylength`.
fn synthetic_chain_class_r10() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let helper_class = cp.class("proof/Helper");
    let helper_init = cp.methodref("proof/Helper", "<init>", "(I)V");
    let helper_compute = cp.methodref("proof/Helper", "compute", "()I");
    let helper_run = cp.methodref("proof/Helper", "run", "()I");
    let helper_arr = cp.fieldref("proof/Helper", "arr", "[I");
    let greeting_str = cp.string("mc-hyper-r10");
    let u2 = |v: u16| v.to_be_bytes();

    // static int sumSquares(int n) {
    //   Helper h = new Helper(n); h.arr = new int[n]; return h.run();
    // }  // run(): arr[i]=i*i; sum+=arr[i]; i++; recurse on fields.
    let sum_squares_code = {
        let mut code: Vec<u8> = Vec::new();
        code.push(0xbb);
        code.extend_from_slice(&u2(helper_class));
        code.extend_from_slice(&[0x59, 0x1a, 0xb7]); // dup; iload_0; invokespecial <init>(I)V
        code.extend_from_slice(&u2(helper_init));
        code.extend_from_slice(&[0x59, 0x1a, 0xbc, 10, 0xb5]); // dup; iload_0; newarray; putfield arr
        code.extend_from_slice(&u2(helper_arr));
        code.push(0xb6); // invokevirtual run()I
        code.extend_from_slice(&u2(helper_run));
        code.push(0xac);
        code
    };

    // static int computeHelper(int x) { return new Helper(x).compute(); }
    let compute_helper_code = {
        let mut code = vec![0xbb];
        code.extend_from_slice(&u2(helper_class));
        code.extend_from_slice(&[0x59, 0x1a, 0xb7]);
        code.extend_from_slice(&u2(helper_init));
        code.push(0xb6);
        code.extend_from_slice(&u2(helper_compute));
        code.push(0xac);
        code
    };

    // static String greeting() { return "mc-hyper-r10"; }
    let greeting_code = {
        let mut code = Vec::new();
        if greeting_str <= u8::MAX as u16 {
            code.extend_from_slice(&[0x12, greeting_str as u8]);
        } else {
            code.push(0x13);
            code.extend_from_slice(&u2(greeting_str));
        }
        code.push(0xb0);
        code
    };

    build_class_with_fields(
        "proof/Chain",
        &mut cp,
        &[],
        &[
            MethodSpec {
                access: 0x0009,
                name: "sumSquares",
                descriptor: "(I)I",
                max_stack: 4,
                max_locals: 4,
                code: sum_squares_code,
            },
            MethodSpec {
                access: 0x0009,
                name: "computeHelper",
                descriptor: "(I)I",
                max_stack: 3,
                max_locals: 1,
                code: compute_helper_code,
            },
            MethodSpec {
                access: 0x0009,
                name: "greeting",
                descriptor: "()Ljava/lang/String;",
                max_stack: 1,
                max_locals: 0,
                code: greeting_code,
            },
            MethodSpec {
                access: 0x0009,
                name: "arrayLen",
                descriptor: "([I)I",
                max_stack: 1,
                max_locals: 1,
                code: vec![0x2a, 0xbe, 0xac],
            },
        ],
    )
}

#[test]
fn synthetic_native_call_chain_array_allocation_proof() {
    let helper_bytes = synthetic_helper_class_r10();
    let chain_bytes = synthetic_chain_class_r10();
    let jar = build_jar(&[
        ("proof/Helper.class", &helper_bytes),
        ("proof/Chain.class", &chain_bytes),
    ]);

    // Jar pipeline: the whole chain compiles to Cranelift native code
    // + `.o` bytes and parity-verifies against the IR interpreter.
    let report = compile_and_verify_jar_aot(&jar, 64).expect("r10 synthetic jar compiles");
    println!(
        "r10_synthetic_jar: inspected={} lifted={} compiled_native={} parity_verified={} mismatches={}",
        report.methods_inspected,
        report.methods_lifted,
        report.methods_compiled_native,
        report.parity_verified,
        report.parity_mismatches,
    );
    assert_eq!(report.parity_mismatches, 0, "zero parity mismatches");
    for required in [
        ("sumSquares", "(I)I"),
        ("computeHelper", "(I)I"),
        ("greeting", "()Ljava/lang/String;"),
        ("compute", "()I"),
        ("run", "()I"),
    ] {
        assert!(
            report
                .compiled_receipts
                .iter()
                .any(|r| r.method_name == required.0 && r.descriptor == required.1),
            "native receipt for {required:?}: {:?}",
            report.compiled_receipts
        );
    }
    assert!(
        report.parity_verified >= 4,
        "call-chain methods parity-verified: {}",
        report.parity_verified
    );

    let run_scenario = |native: bool| {
        let mut loader = ModClassLoader::new();
        if native {
            loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
        }
        loader.define_class_bytes(&helper_bytes).expect("define Helper");
        loader.define_class_bytes(&chain_bytes).expect("define Chain");
        let mut rt = McRuntime::new();
        let sum = loader
            .invoke_static("proof/Chain", "sumSquares", "(I)I", &[JValue::I32(5)], &mut rt)
            .expect("sumSquares")
            .expect("sumSquares value");
        let comp = loader
            .invoke_static("proof/Chain", "computeHelper", "(I)I", &[JValue::I32(21)], &mut rt)
            .expect("computeHelper")
            .expect("computeHelper value");
        let greet_handle = loader
            .invoke_static("proof/Chain", "greeting", "()Ljava/lang/String;", &[], &mut rt)
            .expect("greeting")
            .expect("greeting value");
        let greet = match greet_handle.as_ref() {
            Some(handle) => rt.heap.java_string(handle).expect("greeting string").to_owned(),
            None => panic!("greeting returned null"),
        };
        let array_handle = rt.heap.alloc_int_array(4);
        let len = loader
            .invoke_static(
                "proof/Chain",
                "arrayLen",
                "([I)I",
                &[JValue::Ref(array_handle)],
                &mut rt,
            )
            .expect("arrayLen")
            .expect("arrayLen value");
        let stats = loader.native_exec_stats();
        (sum, comp, greet, len, stats)
    };

    let (sum, comp, greet, len, (compiled, hits, misses)) = run_scenario(true);
    println!(
        "r10_native_chain: compiled={compiled} native_hits={hits} fallback_misses={misses} sum={sum:?} comp={comp:?} len={len:?}"
    );
    assert_eq!(sum, JValue::I32(30), "sumSquares(5) = 0+1+4+9+16");
    assert_eq!(comp, JValue::I32(43), "new Helper(21).compute() = 21*2+1");
    assert_eq!(greet, "mc-hyper-r10", "string constant round-trips");
    assert_eq!(len, JValue::I32(4), "arraylength of fresh int[4]");
    assert!(hits >= 3, "entire chain executed natively, hits={hits}");
    assert_eq!(misses, 0, "no fallback in the native call chain");

    // Interpreter parity on the identical scenario.
    let (isum, icomp, igreet, ilen, _) = run_scenario(false);
    assert_eq!((isum, icomp, igreet.as_str(), ilen), (sum, comp, greet.as_str(), len));
}

// ---------------------------------------------- real ATM10 jar proof

fn find_atm10_mods_dir() -> Option<PathBuf> {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    let dir = base.join(".mmt/packs/atm10-8.7/server/mods");
    dir.is_dir().then_some(dir)
}

const TARGET_JAR_PREFIXES: [&str; 9] = [
    "pipez",
    "functionalstorage",
    "elevatorid",
    "waystones",
    "trashcans",
    "ironfurnaces",
    "titanium",
    "appliedenergistics2",
    "mekanism-",
];

#[test]
fn real_atm10_jars_native_aot_parity_proof() {
    let Some(mods_dir) = find_atm10_mods_dir() else {
        println!("atm10 mods dir absent; skipping real unmodified jar native AOT proof");
        return;
    };
    let mut jars: Vec<PathBuf> = std::fs::read_dir(&mods_dir)
        .expect("read mods dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let Some(name) = path.file_name() else {
                return false;
            };
            let lower = name.to_string_lossy().to_lowercase();
            lower.ends_with(".jar")
                && TARGET_JAR_PREFIXES
                    .iter()
                    .any(|prefix| lower.starts_with(prefix))
        })
        .collect();
    jars.sort_by(|a, b| a.file_name().unwrap_or_default().cmp(b.file_name().unwrap_or_default()));
    if jars.is_empty() {
        println!("no matching ATM10 target jars present; skipping real jar proof");
        return;
    }

    const MAX_METHODS_PER_JAR: usize = 30_000;
    let mut total_jar_classes = 0usize;
    let mut total_inspected = 0usize;
    let mut total_lifted = 0usize;
    let mut total_compiled = 0usize;
    let mut total_object_bytes = 0usize;
    let mut total_parity_verified = 0usize;
    let mut total_parity_mismatches = 0usize;
    let mut jars_with_native = 0usize;

    for jar in &jars {
        let jar_bytes = std::fs::read(jar).expect("read mod jar");
        let report: RealJarAotReport =
            compile_and_verify_jar_aot(&jar_bytes, MAX_METHODS_PER_JAR)
                .unwrap_or_else(|e| panic!("{}: AOT pipeline: {e}", jar.display()));
        println!(
            "real_jar={} classes={} inspected={} lifted={} compiled_native={} \
             object_bytes={} parity_verified={} mismatches={} elapsed_ms={}",
            jar.file_name().unwrap_or_default().to_string_lossy(),
            report.jar_classes,
            report.methods_inspected,
            report.methods_lifted,
            report.methods_compiled_native,
            report.total_object_bytes,
            report.parity_verified,
            report.parity_mismatches,
            report.elapsed_ms,
        );
        assert_eq!(
            report.parity_mismatches, 0,
            "{}: exact bit-for-bit parity across all inputs",
            jar.display()
        );
        assert_eq!(
            report.compiled_receipts.len(),
            report.methods_compiled_native,
            "{}: receipt per compiled method",
            jar.display()
        );
        if report.methods_compiled_native > 0 {
            jars_with_native += 1;
            assert!(
                report.total_object_bytes > 0,
                "{}: compiled methods emitted .o bytes",
                jar.display()
            );
        }
        total_jar_classes += report.jar_classes;
        total_inspected += report.methods_inspected;
        total_lifted += report.methods_lifted;
        total_compiled += report.methods_compiled_native;
        total_object_bytes += report.total_object_bytes;
        total_parity_verified += report.parity_verified;
        total_parity_mismatches += report.parity_mismatches;
    }

    println!(
        "atm10_real_jar_native_aot_summary: jars={} jars_with_native={} classes={} inspected={} \
         lifted={} compiled_native={} total_object_bytes={} parity_verified={} \
         parity_mismatches={}",
        jars.len(),
        jars_with_native,
        total_jar_classes,
        total_inspected,
        total_lifted,
        total_compiled,
        total_object_bytes,
        total_parity_verified,
        total_parity_mismatches,
    );
    assert!(
        jars_with_native >= 2,
        "multiple real ATM10 jars compiled native methods, got {jars_with_native}"
    );
    assert!(
        total_compiled > 20,
        "more than 20 real lifted mod methods compiled natively, got {total_compiled}"
    );
    assert!(
        total_object_bytes > 0,
        "real lifted mod methods emitted .o bytes: {total_object_bytes}"
    );
    assert_eq!(total_parity_mismatches, 0, "zero real-jar parity mismatches");
}

// ----------------------------------------- real server jar + platform class

fn find_local_mmt_dir(relative: &str) -> Option<PathBuf> {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    let path = base.join(".mmt").join(relative);
    path.exists().then_some(path)
}

#[test]
fn real_server_jar_native_aot_parity_proof() {
    let Some(jar) = find_local_mmt_dir("packs/minecraft/1.21.1/server-mojang.jar") else {
        println!("server-mojang.jar absent; skipping real server jar native AOT proof");
        return;
    };
    let jar_bytes = std::fs::read(&jar).expect("read server jar");
    let report = compile_and_verify_jar_aot(&jar_bytes, 30_000)
        .unwrap_or_else(|e| panic!("{}: AOT pipeline: {e}", jar.display()));
    println!(
        "server_jar_native_aot_summary: classes={} inspected={} lifted={} \
         compiled_native={} object_bytes={} parity_verified={} parity_mismatches={} elapsed_ms={}",
        report.jar_classes,
        report.methods_inspected,
        report.methods_lifted,
        report.methods_compiled_native,
        report.total_object_bytes,
        report.parity_verified,
        report.parity_mismatches,
        report.elapsed_ms,
    );
    assert!(report.jar_classes > 0, "server jar contains classes");
    assert!(
        report.methods_compiled_native > 0,
        "server jar compiled native scalar methods: {}",
        report.methods_compiled_native
    );
    assert!(
        report.total_object_bytes > 0,
        "server jar compiled methods emitted .o bytes"
    );
    assert!(
        report.parity_verified > 0,
        "server jar native methods parity-verified"
    );
    assert_eq!(
        report.parity_mismatches, 0,
        "zero real server jar parity mismatches"
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProofScalarKind {
    Bool,
    I32,
    I64,
    F64,
}

fn parse_proof_scalar_descriptor(
    descriptor: &str,
) -> Option<(Vec<ProofScalarKind>, ProofScalarKind)> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut pos = 1usize;
    let mut params = Vec::new();
    while *bytes.get(pos)? != b')' {
        let kind = match *bytes.get(pos)? {
            b'Z' => ProofScalarKind::Bool,
            b'B' | b'C' | b'S' | b'I' => ProofScalarKind::I32,
            b'J' => ProofScalarKind::I64,
            b'F' | b'D' => ProofScalarKind::F64,
            _ => return None,
        };
        params.push(kind);
        if params.len() > 4 {
            return None;
        }
        pos += 1;
    }
    pos += 1;
    let ret = match *bytes.get(pos)? {
        b'Z' => ProofScalarKind::Bool,
        b'B' | b'C' | b'S' | b'I' => ProofScalarKind::I32,
        b'J' => ProofScalarKind::I64,
        b'F' | b'D' => ProofScalarKind::F64,
        _ => return None,
    };
    if pos + 1 != bytes.len() {
        return None;
    }
    Some((params, ret))
}

fn proof_sample_arg(kind: ProofScalarKind, index: usize) -> JValue {
    match kind {
        ProofScalarKind::Bool => JValue::I32(1),
        ProofScalarKind::I32 => JValue::I32([7, 3, 5, 2][index % 4]),
        ProofScalarKind::I64 => JValue::I64([7, 3, 5, 2][index % 4]),
        ProofScalarKind::F64 => JValue::F64([1.5, 0.5, 2.25, -1.25][index % 4]),
    }
}

fn proof_jvalues_bit_equal(a: JValue, b: JValue) -> bool {
    match (a, b) {
        (JValue::Null, JValue::Null) => true,
        (JValue::I32(x), JValue::I32(y)) => x == y,
        (JValue::I64(x), JValue::I64(y)) => x == y,
        (JValue::F64(x), JValue::F64(y)) => x.to_bits() == y.to_bits(),
        _ => false,
    }
}

#[test]
fn real_platform_classloader_native_exec_proof() {
    // Prefer a small, statically-initializable platform math class from
    // Guava; fall back to the Minecraft server jar's utility class when
    // Guava is not installed.
    let candidates = [
        (
            find_local_mmt_dir(
                "game/1.21.1/libraries/com/google/guava/guava/32.1.2-jre/guava-32.1.2-jre.jar",
            ),
            "com/google/common/math/IntMath.class",
        ),
        (
            find_local_mmt_dir("packs/minecraft/1.21.1/server-mojang.jar"),
            "net/minecraft/util/Mth.class",
        ),
    ];
    let Some((jar, entry_name)) = candidates
        .into_iter()
        .find_map(|(jar, entry)| jar.map(|path| (path, entry)))
    else {
        println!("no platform class jar present; skipping classloader native proof");
        return;
    };
    let jar_bytes = std::fs::read(&jar).expect("read platform jar");
    let classes = extract_jar_classes(&jar_bytes).expect("extract platform classes");
    let Some((_, class_bytes)) = classes
        .into_iter()
        .find(|(name, _)| name == entry_name)
    else {
        println!(
            "{entry_name} absent from {}; skipping classloader native proof",
            jar.display()
        );
        return;
    };
    let parsed = parse_class(&class_bytes).expect("parse platform class");
    let class_name = parsed.name.clone();

    let mut native_loader = ModClassLoader::new();
    native_loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
    let defined_native = native_loader
        .define_class_bytes(&class_bytes)
        .expect("define native platform class");
    assert_eq!(defined_native, class_name);
    let mut interp_loader = ModClassLoader::new();
    let defined_interp = interp_loader
        .define_class_bytes(&class_bytes)
        .expect("define interpreter platform class");
    assert_eq!(defined_interp, class_name);

    let mut native_rt = McRuntime::new();
    let mut interp_rt = McRuntime::new();
    let mut methods_tested = 0usize;
    let mut values_compared = 0usize;
    let mut both_errors = 0usize;

    for method in &parsed.methods {
        if method.code.is_none()
            || method.access & 0x0008 == 0
            || method.name.starts_with('<')
        {
            continue;
        }
        let Some((params, _ret)) = parse_proof_scalar_descriptor(&method.descriptor) else {
            continue;
        };
        methods_tested += 1;
        let args: Vec<JValue> = params
            .iter()
            .enumerate()
            .map(|(idx, kind)| proof_sample_arg(*kind, idx))
            .collect();
        let native = native_loader.invoke_static(
            &class_name,
            &method.name,
            &method.descriptor,
            &args,
            &mut native_rt,
        );
        let interp = interp_loader.invoke_static(
            &class_name,
            &method.name,
            &method.descriptor,
            &args,
            &mut interp_rt,
        );
        match (native, interp) {
            (Ok(Some(a)), Ok(Some(b))) => {
                assert!(
                    proof_jvalues_bit_equal(a, b),
                    "{}.{}{} native={a:?} interp={b:?} args={args:?}",
                    class_name,
                    method.name,
                    method.descriptor
                );
                values_compared += 1;
            }
            (Ok(None), Ok(None)) => values_compared += 1,
            (Err(_), Err(_)) => both_errors += 1,
            (native, interp) => panic!(
                "{}.{}{} result divergence: native={native:?} interp={interp:?} args={args:?}",
                class_name, method.name, method.descriptor
            ),
        }
    }

    let (compiled, native_hits, fallback_misses) = native_loader.native_exec_stats();
    println!(
        "platform_classloader_native_exec: class={} methods_tested={} values_compared={} \
         both_errors={} compiled={} native_hits={} fallback_misses={}",
        class_name,
        methods_tested,
        values_compared,
        both_errors,
        compiled,
        native_hits,
        fallback_misses,
    );
    assert!(
        methods_tested > 0,
        "platform class has scalar static methods to exercise"
    );
    assert!(
        compiled > 0,
        "at least one platform method compiled native, got {compiled}"
    );
    assert!(
        native_hits > 0,
        "native-first classloader executed platform methods natively, hits={native_hits}"
    );
}
