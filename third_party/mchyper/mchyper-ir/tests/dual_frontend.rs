//! Dual-frontend proof: real javac `.class` fixtures, a synthetic
//! `.class` wrapped in a deflated `.jar`, and `.java` sources all lift
//! into the same verified SSA IR.

use std::io::Write as _;
use std::path::PathBuf;

use mchyper_ir::classfile::{extract_jar_classes, lift_class_method, parse_class};
use mchyper_ir::java_src::{lift_java_method, parse_java_source};
use mchyper_ir::{verify_func, IrFunc, IrInst, IrOp, IrType, IrValue, ShapeHash};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn op_kinds(func: &IrFunc) -> Vec<&'static str> {
    func.blocks
        .iter()
        .flat_map(|block| block.insts.iter())
        .map(|inst| match inst.op {
            IrOp::ConstBool(_) => "ConstBool",
            IrOp::ConstI32(_) => "ConstI32",
            IrOp::ConstI64(_) => "ConstI64",
            IrOp::ConstF64(_) => "ConstF64",
            IrOp::BitAnd(..) => "BitAnd",
            IrOp::BitOr(..) => "BitOr",
            IrOp::BitXor(..) => "BitXor",
            IrOp::Shl(..) => "Shl",
            IrOp::Shr(..) => "Shr",
            IrOp::Ushr(..) => "Ushr",
            IrOp::Neg(_) => "Neg",
            IrOp::FAdd(..) => "FAdd",
            IrOp::FSub(..) => "FSub",
            IrOp::FMul(..) => "FMul",
            IrOp::FDiv(..) => "FDiv",
            IrOp::FNeg(_) => "FNeg",
            IrOp::CastI32ToI64(_) => "CastI32ToI64",
            IrOp::CastI64ToI32(_) => "CastI64ToI32",
            IrOp::CastI32ToF64(_) => "CastI32ToF64",
            IrOp::CastI64ToF64(_) => "CastI64ToF64",
            IrOp::CastF64ToI32(_) => "CastF64ToI32",
            IrOp::CastF64ToI64(_) => "CastF64ToI64",
            IrOp::TruncByte(_) => "TruncByte",
            IrOp::TruncChar(_) => "TruncChar",
            IrOp::TruncShort(_) => "TruncShort",
            IrOp::CmpThreeWay(..) => "CmpThreeWay",
            IrOp::Add(..) => "Add",
            IrOp::Sub(..) => "Sub",
            IrOp::Mul(..) => "Mul",
            IrOp::Div(..) => "Div",
            IrOp::Rem(..) => "Rem",
            IrOp::Eq(..) => "Eq",
            IrOp::Ne(..) => "Ne",
            IrOp::Lt(..) => "Lt",
            IrOp::Le(..) => "Le",
            IrOp::Gt(..) => "Gt",
            IrOp::Ge(..) => "Ge",
            IrOp::Param(_) => "Param",
            IrOp::Jump(_) => "Jump",
            IrOp::BranchIf { .. } => "BranchIf",
            IrOp::ListNew => "ListNew",
            IrOp::ListPush { .. } => "ListPush",
            IrOp::ListContains { .. } => "ListContains",
            IrOp::ListIndexOf { .. } => "ListIndexOf",
            IrOp::ListLen(_) => "ListLen",
            IrOp::CallHost { .. } => "CallHost",
            IrOp::Ret(_) => "Ret",
            IrOp::RetVoid => "RetVoid",
            IrOp::ConstNull => "ConstNull",
            IrOp::GetField { .. } => "GetField",
            IrOp::PutField { .. } => "PutField",
            IrOp::GetStatic { .. } => "GetStatic",
            IrOp::PutStatic { .. } => "PutStatic",
            IrOp::ConstString { .. } => "ConstString",
            IrOp::NewObj { .. } => "NewObj",
            IrOp::ArrayLen(_) => "ArrayLen",
            IrOp::ArrayGet { .. } => "ArrayGet",
            IrOp::ArraySet { .. } => "ArraySet",
            IrOp::NewArray { .. } => "NewArray",
            IrOp::InvokeMethod { .. } => "InvokeMethod",
        })
        .collect()
}

fn filtered_kinds(func: &IrFunc) -> Vec<&'static str> {
    op_kinds(func)
        .into_iter()
        .filter(|kind| {
            matches!(
                *kind,
                "ListNew" | "ListPush" | "ListContains" | "ListIndexOf" | "ListLen" | "Add" | "Sub"
                    | "Mul" | "Div" | "Rem" | "Ret"
            )
        })
        .collect()
}

// ------------------------------------------------------- synthetic class

struct CpBuilder {
    entries: Vec<Vec<u8>>,
}

impl CpBuilder {
    fn new() -> Self {
        Self { entries: vec![Vec::new()] }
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

    fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_idx = self.utf8(name);
        let desc_idx = self.utf8(descriptor);
        let mut entry = vec![12u8];
        entry.extend_from_slice(&name_idx.to_be_bytes());
        entry.extend_from_slice(&desc_idx.to_be_bytes());
        self.add(entry)
    }

    fn member_ref(&mut self, tag: u8, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_idx = self.class(owner);
        let nat_idx = self.name_and_type(name, descriptor);
        let mut entry = vec![tag];
        entry.extend_from_slice(&class_idx.to_be_bytes());
        entry.extend_from_slice(&nat_idx.to_be_bytes());
        self.add(entry)
    }
}

fn u2bytes(value: u16) -> [u8; 2] {
    value.to_be_bytes()
}

fn patch_branch(code: &mut [u8], branch_pc: usize, target: usize) {
    let offset = target as i32 - branch_pc as i32;
    let bytes = (offset as i16).to_be_bytes();
    code[branch_pc + 1] = bytes[0];
    code[branch_pc + 1 + 1] = bytes[1];
}

fn code_attribute(code: &[u8], max_locals: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&4u16.to_be_bytes()); // max_stack
    body.extend_from_slice(&max_locals.to_be_bytes());
    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&0u16.to_be_bytes()); // exception table
    body.extend_from_slice(&0u16.to_be_bytes()); // nested attributes
    body
}

/// Builds a real valid `.class` with `mixed(List;II)I` (list new/add/
/// contains, `(a + b) * 2`, counting loop) and `consts()I` (`ldc`).
fn build_synthetic_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("Synth");
    let super_idx = cp.class("java/lang/Object");
    let arraylist_idx = cp.class("java/util/ArrayList");
    let init_ref = cp.member_ref(10, "java/util/ArrayList", "<init>", "()V");
    let add_ref = cp.member_ref(11, "java/util/List", "add", "(Ljava/lang/Object;)Z");
    let contains_ref = cp.member_ref(11, "java/util/List", "contains", "(Ljava/lang/Object;)Z");
    let int_idx = cp.integer(42);
    let code_idx = cp.utf8("Code");
    let mixed_name = cp.utf8("mixed");
    let mixed_desc = cp.utf8("(Ljava/util/List;II)I");
    let consts_name = cp.utf8("consts");
    let consts_desc = cp.utf8("()I");

    // mixed(Ljava/util/List;II)I
    let mut code: Vec<u8> = Vec::new();
    code.push(0xbb); // new ArrayList
    code.extend_from_slice(&u2bytes(arraylist_idx));
    code.push(0x59); // dup
    code.push(0xb7); // invokespecial <init>
    code.extend_from_slice(&u2bytes(init_ref));
    code.push(0x4e); // astore_3 (ys)
    code.push(0x2b); // aload_3
    code.push(0x2a); // aload_0 (xs)
    code.push(0xb9); // invokeinterface List.add
    code.extend_from_slice(&u2bytes(add_ref));
    code.extend_from_slice(&[2, 0]);
    code.push(0x57); // pop
    code.push(0x2b); // aload_3
    code.push(0x2a); // aload_0
    code.push(0xb9); // invokeinterface List.contains
    code.extend_from_slice(&u2bytes(contains_ref));
    code.extend_from_slice(&[2, 0]);
    code.extend_from_slice(&[0x36, 4]); // istore 4 (found)
    code.push(0x1b); // iload_1 (a)
    code.push(0x1c); // iload_2 (b)
    code.push(0x60); // iadd
    code.push(0x05); // iconst_2
    code.push(0x68); // imul
    code.extend_from_slice(&[0x36, 5]); // istore 5 (total)
    code.push(0x03); // iconst_0
    code.extend_from_slice(&[0x36, 6]); // istore 6 (i)
    let header_pc = code.len();
    code.extend_from_slice(&[0x15, 6]); // iload 6
    code.push(0x06); // iconst_3
    let branch_pc = code.len();
    code.extend_from_slice(&[0xa2, 0, 0]); // if_icmpge -> exit
    code.extend_from_slice(&[0x15, 6]); // iload 6
    code.push(0x04); // iconst_1
    code.push(0x60); // iadd
    code.extend_from_slice(&[0x36, 6]); // istore 6
    let goto_pc = code.len();
    code.extend_from_slice(&[0xa7, 0, 0]); // goto header
    let exit_pc = code.len();
    patch_branch(&mut code, branch_pc, exit_pc);
    patch_branch(&mut code, goto_pc, header_pc);
    code.extend_from_slice(&[0x15, 5]); // iload 5
    code.push(0xac); // ireturn
    let mixed_code = code_attribute(&code, 7);

    // consts()I : ldc 42; imul by 2; return
    let code2: Vec<u8> = vec![0x12, int_idx as u8, 0x05, 0x68, 0xac]; // ldc; iconst_2; imul; ireturn
    let consts_code = code_attribute(&code2, 1);

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // minor
    out.extend_from_slice(&52u16.to_be_bytes()); // major
    out.extend_from_slice(&(cp.entries.len() as u16).to_be_bytes());
    for entry in cp.entries.iter().skip(1) {
        out.extend_from_slice(entry);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes()); // access
    out.extend_from_slice(&u2bytes(this_idx));
    out.extend_from_slice(&u2bytes(super_idx));
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&0u16.to_be_bytes()); // fields
    out.extend_from_slice(&2u16.to_be_bytes()); // methods
    for (name_idx, desc_idx, body) in [
        (mixed_name, mixed_desc, &mixed_code),
        (consts_name, consts_desc, &consts_code),
    ] {
        out.extend_from_slice(&0x0009u16.to_be_bytes()); // public static
        out.extend_from_slice(&u2bytes(name_idx));
        out.extend_from_slice(&u2bytes(desc_idx));
        out.extend_from_slice(&1u16.to_be_bytes()); // attributes
        out.extend_from_slice(&u2bytes(code_idx));
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // class attributes
    out
}

fn build_synthetic_jar(class_bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(class_bytes).expect("deflate synthetic class");
    let compressed = encoder.finish().expect("finish deflate");
    let name = b"Synth.class";
    let mut jar: Vec<u8> = Vec::new();
    // Local file header (method 8 = deflated; CRC ignored by our reader).
    jar.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    jar.extend_from_slice(&20u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&8u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u32.to_le_bytes());
    jar.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    jar.extend_from_slice(&(class_bytes.len() as u32).to_le_bytes());
    jar.extend_from_slice(&(name.len() as u16).to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(name);
    jar.extend_from_slice(&compressed);
    let cd_offset = jar.len();
    // Central directory entry.
    jar.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    jar.extend_from_slice(&20u16.to_le_bytes());
    jar.extend_from_slice(&20u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&8u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u32.to_le_bytes());
    jar.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    jar.extend_from_slice(&(class_bytes.len() as u32).to_le_bytes());
    jar.extend_from_slice(&(name.len() as u16).to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes()); // extra
    jar.extend_from_slice(&0u16.to_le_bytes()); // comment
    jar.extend_from_slice(&0u16.to_le_bytes()); // disk
    jar.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    jar.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    jar.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    jar.extend_from_slice(name);
    let cd_size = jar.len() - cd_offset;
    // End of central directory.
    jar.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar.extend_from_slice(&1u16.to_le_bytes());
    jar.extend_from_slice(&1u16.to_le_bytes());
    jar.extend_from_slice(&(cd_size as u32).to_le_bytes());
    jar.extend_from_slice(&(cd_offset as u32).to_le_bytes());
    jar.extend_from_slice(&0u16.to_le_bytes());
    jar
}

// ----------------------------------------------------------------- tests

#[test]
fn real_fixture_class_lifts_walk_and_walkset() {
    let path = workspace_root().join("tools/map/fixtures/classes/mod/mod/Network.class");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    assert!(bytes.len() > 100, "fixture class should be a real javac classfile");
    let parsed = parse_class(&bytes).expect("parse real Network.class");
    assert_eq!(parsed.name, "mod/Network");
    assert_eq!(parsed.super_name.as_deref(), Some("java/lang/Object"));
    let method_names: Vec<&str> = parsed.methods.iter().map(|m| m.name.as_str()).collect();
    assert!(method_names.contains(&"walk"), "walk method parsed: {method_names:?}");
    assert!(method_names.contains(&"walkSet"), "walkSet method parsed: {method_names:?}");
    for method_name in ["walk", "walkSet"] {
        let method = parsed.method(method_name).expect("method present");
        assert!(method.code.is_some(), "{method_name} has Code");
        assert!(!method.code.as_ref().expect("code").code.is_empty());
        let func = lift_class_method(&parsed, method_name)
            .unwrap_or_else(|e| panic!("lift {method_name}: {e}"));
        assert_eq!(verify_func(&func), Ok(()), "{method_name} verifies");
        assert!(!func.shape.is_zero(), "{method_name} has non-zero shape hash");
        assert!(func.inst_count() > 10, "{method_name} lifted real bytecode ({} insts)", func.inst_count());
        let kinds = op_kinds(&func);
        assert!(kinds.contains(&"ListContains"), "{method_name} detects List.contains: {kinds:?}");
        assert!(kinds.contains(&"ListPush"), "{method_name} detects List.add: {kinds:?}");
        assert!(kinds.contains(&"ListLen"), "{method_name} detects List.size: {kinds:?}");
    }
}

#[test]
fn synthetic_class_and_deflated_jar_round_trip() {
    let class_bytes = build_synthetic_class();
    let parsed = parse_class(&class_bytes).expect("parse synthetic class");
    assert_eq!(parsed.name, "Synth");
    assert!(parsed.method("mixed").is_some());
    assert!(parsed.method("consts").is_some());

    let func = lift_class_method(&parsed, "mixed").expect("lift synthetic mixed");
    assert_eq!(verify_func(&func), Ok(()));
    assert!(!func.shape.is_zero());
    let kinds = op_kinds(&func);
    for expected in ["ListNew", "ListPush", "ListContains", "Add", "Mul", "Ret"] {
        assert!(kinds.contains(&expected), "mixed contains {expected}: {kinds:?}");
    }

    let consts = lift_class_method(&parsed, "consts").expect("lift synthetic consts");
    assert_eq!(verify_func(&consts), Ok(()));
    let has_ldc42 = consts.blocks.iter().flat_map(|b| b.insts.iter()).any(|i| i.op == IrOp::ConstI32(42));
    assert!(has_ldc42, "ldc 42 became ConstI32(42)");

    let jar = build_synthetic_jar(&class_bytes);
    let extracted = extract_jar_classes(&jar).expect("extract deflated jar");
    assert_eq!(extracted.len(), 1);
    assert_eq!(extracted[0].0, "Synth.class");
    assert_eq!(extracted[0].1, class_bytes, "jar round-trip is byte-identical");
    let reparsed = parse_class(&extracted[0].1).expect("reparse extracted class");
    let relifted = lift_class_method(&reparsed, "mixed").expect("relift from jar");
    assert_eq!(verify_func(&relifted), Ok(()));
    assert_eq!(relifted.shape, func.shape, "jar round-trip preserves shape hash");
}

const SYNTHETIC_JAVA: &str = r#"
import java.util.ArrayList;
import java.util.List;

public class Synth {
  public static int mixed(List<Object> xs, int a, int b) {
    List<Object> ys = new ArrayList<>();
    ys.add(xs);
    boolean found = ys.contains(xs);
    int total = (a + b) * 2;
    int i = 0;
    while (i < 3) { i = i + 1; }
    return total;
  }
}
"#;

#[test]
fn java_source_frontend_matches_bytecode_frontend() {
    // Real fixture source.
    let path = workspace_root().join("tools/map/fixtures/src/mod/mod/Network.java");
    let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let parsed = parse_java_source(&src).expect("parse Network.java");
    assert_eq!(parsed.package.as_deref(), Some("mod"));
    assert!(parsed.types.iter().any(|t| t.name == "Network"));
    assert!(parsed.method("walk").is_some());
    assert!(parsed.method("walkSet").is_some());
    for method_name in ["walk", "walkSet"] {
        let func = lift_java_method(&parsed, method_name)
            .unwrap_or_else(|e| panic!("lift Java {method_name}: {e}"));
        assert_eq!(verify_func(&func), Ok(()), "Java {method_name} verifies");
        assert!(!func.shape.is_zero(), "Java {method_name} non-zero shape");
        let kinds = op_kinds(&func);
        assert!(kinds.contains(&"ListPush"), "Java {method_name} has ListPush: {kinds:?}");
        assert!(kinds.contains(&"ListContains"), "Java {method_name} has ListContains: {kinds:?}");
    }

    // Synthetic source vs synthetic bytecode: same core op sequence.
    let synth_parsed = parse_java_source(SYNTHETIC_JAVA).expect("parse synthetic Java");
    assert!(synth_parsed.method("mixed").is_some());
    let java_func = lift_java_method(&synth_parsed, "mixed").expect("lift synthetic Java mixed");
    assert_eq!(verify_func(&java_func), Ok(()));

    let class_bytes = build_synthetic_class();
    let class_parsed = parse_class(&class_bytes).expect("parse synthetic class");
    let class_func = lift_class_method(&class_parsed, "mixed").expect("lift synthetic class mixed");
    assert_eq!(verify_func(&class_func), Ok(()));

    let java_kinds = filtered_kinds(&java_func);
    let class_kinds = filtered_kinds(&class_func);
    assert_eq!(
        java_kinds, class_kinds,
        "both frontends lift equivalent logic to the same core SSA op sequence"
    );
    assert_eq!(
        java_kinds,
        vec!["ListNew", "ListPush", "ListContains", "Add", "Mul", "Add", "Ret"],
        "expected arithmetic + list-search sequence: {java_kinds:?}"
    );
}

#[test]
fn negative_controls_return_errors() {
    // Truncated classfile.
    let path = workspace_root().join("tools/map/fixtures/classes/mod/mod/Network.class");
    let bytes = std::fs::read(&path).expect("read fixture");
    assert!(parse_class(&bytes[..12]).is_err(), "truncated classfile errors, never panics");
    assert!(parse_class(&bytes[..4]).is_err(), "magic-only classfile errors");

    // Invalid magic.
    let mut bad_magic = bytes.clone();
    bad_magic[0] = 0x00;
    assert!(parse_class(&bad_magic).is_err(), "bad magic errors");

    // Truncated jar.
    assert!(extract_jar_classes(&bytes[..16]).is_err(), "truncated jar errors");

    // Malformed IR: use-before-def.
    let mut func = IrFunc::new("bad", IrType::I32, ShapeHash::new([1; 8]));
    let entry = func.add_block();
    let out = func.alloc_value();
    func.push_inst(
        entry,
        IrInst::new(Some(out), IrType::I32, IrOp::Add(IrValue::new(77), IrValue::new(77))),
    );
    func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(out)));
    assert!(verify_func(&func).is_err(), "use-before-def rejected");

    // Malformed IR: invalid jump target.
    let mut func = IrFunc::new("bad2", IrType::Void, ShapeHash::new([1; 8]));
    let entry = func.add_block();
    func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Jump(99)));
    assert!(verify_func(&func).is_err(), "invalid jump target rejected");

    // Malformed IR: unterminated block.
    let mut func = IrFunc::new("bad3", IrType::I32, ShapeHash::new([1; 8]));
    let entry = func.add_block();
    let value = func.alloc_value();
    func.push_inst(entry, IrInst::new(Some(value), IrType::I32, IrOp::ConstI32(1)));
    assert!(verify_func(&func).is_err(), "unterminated block rejected");
}

// ------------------------------------------- broad real-world opcodes

/// Builds a class exercising the broad opcode families: field
/// read/write + cast around List.contains/add, ifnull/ifnonnull on
/// `aconst_null`, tableswitch, invokedynamic (no receiver), and
/// arraylength/iaload composed with long arithmetic.
fn build_broad_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("Broad");
    let super_idx = cp.class("java/lang/Object");
    let list_idx = cp.class("java/util/List");
    let field_ref = cp.member_ref(9, "holder/Env", "items", "Ljava/util/List;");
    let add_ref = cp.member_ref(11, "java/util/List", "add", "(Ljava/lang/Object;)Z");
    let contains_ref = cp.member_ref(11, "java/util/List", "contains", "(Ljava/lang/Object;)Z");
    let indy_nat = cp.name_and_type("apply", "(I)I");
    let mut indy_entry = vec![18u8]; // InvokeDynamic, bootstrap 0
    indy_entry.extend_from_slice(&0u16.to_be_bytes());
    indy_entry.extend_from_slice(&indy_nat.to_be_bytes());
    let indy_ref = cp.add(indy_entry);
    let code_idx = cp.utf8("Code");

    // fieldAndList(Lholder/Env;Ljava/util/List;)Z (instance):
    // env.items = list; if (env == null) return false;
    // items = (List) env.items; found = items.contains(list);
    // items.add(list); return found;
    let mut code: Vec<u8> = Vec::new();
    code.push(0x2b); // aload_1 (env)
    code.push(0x2c); // aload_2 (list)
    code.push(0xb5); // putfield Env.items
    code.extend_from_slice(&u2bytes(field_ref));
    code.push(0x2b); // aload_1
    let ifnull_pc = code.len();
    code.extend_from_slice(&[0xc6, 0, 0]); // ifnull -> null_ret
    code.push(0x2b); // aload_1
    code.push(0xb4); // getfield Env.items
    code.extend_from_slice(&u2bytes(field_ref));
    code.extend_from_slice(&[0x4e]); // astore_3 (items)
    code.push(0x2b); // aload_3
    code.push(0xc0); // checkcast List
    code.extend_from_slice(&u2bytes(list_idx));
    code.push(0x2c); // aload_2
    code.push(0xb9); // invokeinterface List.contains
    code.extend_from_slice(&u2bytes(contains_ref));
    code.extend_from_slice(&[2, 0]);
    code.extend_from_slice(&[0x36, 4]); // istore 4 (found)
    code.push(0x2b); // aload_3
    code.push(0x2c); // aload_2
    code.push(0xb9); // invokeinterface List.add
    code.extend_from_slice(&u2bytes(add_ref));
    code.extend_from_slice(&[2, 0]);
    code.push(0x57); // pop
    code.extend_from_slice(&[0x15, 4]); // iload 4
    code.push(0xac); // ireturn
    let null_ret_pc = code.len();
    patch_branch(&mut code, ifnull_pc, null_ret_pc);
    code.push(0x03); // iconst_0
    code.push(0xac); // ireturn
    let field_code = code_attribute(&code, 5);

    // switchy(I)I static: tableswitch 0..2 -> 10/20/30, default 40.
    let mut code: Vec<u8> = vec![0x15, 0]; // iload_0
    let ts_pc = code.len();
    let pad = (4 - ((ts_pc + 1) % 4)) % 4;
    code.push(0xaa);
    code.extend(std::iter::repeat_n(0u8, pad));
    let case0_pc = ts_pc + 1 + pad + 24;
    let default_pc = case0_pc + 9;
    for off in [
        (default_pc - ts_pc) as i32,
        0,
        2,
        case0_pc as i32 - ts_pc as i32,
        (case0_pc + 3) as i32 - ts_pc as i32,
        (case0_pc + 6) as i32 - ts_pc as i32,
    ] {
        code.extend_from_slice(&off.to_be_bytes());
    }
    for value in [10i8, 20, 30, 40] {
        code.extend_from_slice(&[0x10, value as u8, 0xac]); // bipush v; ireturn
    }
    let switch_code = code_attribute(&code, 1);

    // nullRef()I static: aconst_null; ifnull -> 2 else 1.
    let mut code: Vec<u8> = vec![0x01]; // aconst_null
    let ifnull_pc = code.len();
    code.extend_from_slice(&[0xc6, 0, 0]); // ifnull
    code.extend_from_slice(&[0x04, 0xac]); // iconst_1; ireturn
    let target_pc = code.len();
    patch_branch(&mut code, ifnull_pc, target_pc);
    code.extend_from_slice(&[0x05, 0xac]); // iconst_2; ireturn
    let null_code = code_attribute(&code, 1);

    // nonNull(Ljava/lang/Object;)I static: ifnonnull -> 2 else 1.
    let mut code: Vec<u8> = vec![0x2a]; // aload_0
    let ifnonnull_pc = code.len();
    code.extend_from_slice(&[0xc7, 0, 0]); // ifnonnull
    code.extend_from_slice(&[0x04, 0xac]); // iconst_1; ireturn
    let target_pc = code.len();
    patch_branch(&mut code, ifnonnull_pc, target_pc);
    code.extend_from_slice(&[0x05, 0xac]); // iconst_2; ireturn
    let nonnull_code = code_attribute(&code, 1);

    // indy(I)I static: invokedynamic apply:(I)I on the argument only
    // (no receiver may be popped).
    let mut code: Vec<u8> = vec![0x15, 0]; // iload_0
    code.push(0xba); // invokedynamic
    code.extend_from_slice(&u2bytes(indy_ref));
    code.extend_from_slice(&[0, 0]);
    code.push(0xac); // ireturn
    let indy_code = code_attribute(&code, 1);

    // arr([II)J static: (long) a.length + (long) a[i] + 1L.
    let code: Vec<u8> = vec![
        0x2a, // aload_0
        0xbe, // arraylength
        0x85, // i2l
        0x2a, // aload_0
        0x1b, // iload_1
        0x2e, // iaload
        0x85, // i2l
        0x61, // ladd
        0x0a, // lconst_1
        0x61, // ladd
        0xad, // lreturn
    ];
    let arr_code = code_attribute(&code, 2);

    let method_specs: Vec<(&str, &str, &[u8], u16)> = vec![
        ("fieldAndList", "(Lholder/Env;Ljava/util/List;)Z", &field_code, 0x0001),
        ("switchy", "(I)I", &switch_code, 0x0009),
        ("nullRef", "()I", &null_code, 0x0009),
        ("nonNull", "(Ljava/lang/Object;)I", &nonnull_code, 0x0009),
        ("indy", "(I)I", &indy_code, 0x0009),
        ("arr", "([II)J", &arr_code, 0x0009),
    ];
    let mut name_desc: Vec<(u16, u16)> = Vec::new();
    for (name, desc, _, _) in &method_specs {
        name_desc.push((cp.utf8(name), cp.utf8(desc)));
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
    out.extend_from_slice(&u2bytes(this_idx));
    out.extend_from_slice(&u2bytes(super_idx));
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&0u16.to_be_bytes()); // fields
    out.extend_from_slice(&(method_specs.len() as u16).to_be_bytes());
    for ((_, _, body, access), (name_idx, desc_idx)) in method_specs.iter().zip(name_desc.iter()) {
        out.extend_from_slice(&access.to_be_bytes());
        out.extend_from_slice(&u2bytes(*name_idx));
        out.extend_from_slice(&u2bytes(*desc_idx));
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&u2bytes(code_idx));
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

#[test]
fn broad_opcodes_lift_verify_and_keep_list_recognizers() {
    let parsed = parse_class(&build_broad_class()).expect("parse broad class");
    for method_name in ["fieldAndList", "switchy", "nullRef", "nonNull", "indy", "arr"] {
        let func = lift_class_method(&parsed, method_name)
            .unwrap_or_else(|e| panic!("lift {method_name}: {e}"));
        assert_eq!(verify_func(&func), Ok(()), "{method_name} verifies");
        assert!(!func.shape.is_zero(), "{method_name} has non-zero shape");
    }

    let kinds = op_kinds(&lift_class_method(&parsed, "fieldAndList").unwrap());
    for expected in ["ListContains", "ListPush", "GetField", "PutField"] {
        assert!(kinds.contains(&expected), "fieldAndList has {expected} (getfield/putfield now first-class ops, List recognizers kept): {kinds:?}");
    }

    let switch_kinds = op_kinds(&lift_class_method(&parsed, "switchy").unwrap());
    assert!(switch_kinds.contains(&"BranchIf"), "tableswitch lowers to a BranchIf chain: {switch_kinds:?}");
    assert!(switch_kinds.contains(&"Jump"), "tableswitch chain ends in Jump(default): {switch_kinds:?}");

    let indy_kinds = op_kinds(&lift_class_method(&parsed, "indy").unwrap());
    assert!(indy_kinds.contains(&"CallHost"), "invokedynamic lowers via CallHost with no receiver pop: {indy_kinds:?}");

    let arr_kinds = op_kinds(&lift_class_method(&parsed, "arr").unwrap());
    assert!(arr_kinds.contains(&"ArrayLen"), "arraylength lowers to first-class ArrayLen: {arr_kinds:?}");
    assert!(arr_kinds.contains(&"ArrayGet"), "iaload lowers to first-class ArrayGet: {arr_kinds:?}");
    assert!(arr_kinds.contains(&"Add"), "ladd lowers to Add: {arr_kinds:?}");
    assert!(arr_kinds.contains(&"ConstI64"), "lconst_1 lowers to ConstI64(1): {arr_kinds:?}");
}
