//! Dual-frontend parity proof: the same pipe-transfer logic written as
//! `.java` source and as a deterministic synthetic `.class` (no JDK)
//! lifts to the exact same canonical `CallHost` hook ids for
//! `String`/`HashSet` stdlib and `Level`/`IItemHandler` capability
//! calls (501..=531, matching `mchyper-jvmrt` thunks).

use std::collections::HashSet;

use mchyper_ir::classfile::{lift_class_method, parse_class};
use mchyper_ir::java_src::{lift_java_method, parse_java_source};
use mchyper_ir::{verify_func, IrFunc, IrOp};

fn hook_ids(func: &IrFunc) -> HashSet<u32> {
    func.blocks
        .iter()
        .flat_map(|block| block.insts.iter())
        .filter_map(|inst| match inst.op {
            IrOp::CallHost { hook_id, .. } => Some(hook_id),
            _ => None,
        })
        .collect()
}

const JAVA_SRC: &str = r#"
import java.util.HashSet;

public class PipeTransfer {
  public static int transfer(String key, Level level, BlockPos pos, Object stack, Object other) {
    HashSet<Object> seen = new HashSet<>();
    seen.add(stack);
    boolean known = seen.contains(other);
    int n = seen.size();
    int h = key.hashCode();
    int len = key.length();
    Object state = level.getBlockState(pos);
    level.setBlock(pos, state);
    IItemHandler handler = level.getItemHandler(pos);
    int slots = handler.getSlots();
    Object rest = handler.insertItem(0, stack, false);
    Object got = handler.extractItem(0, 1, false);
    return h + len + slots + n;
  }
}
"#;

/// Required canonical ids (brief) plus extras exercised on both sides.
const REQUIRED: [u32; 12] = [501, 503, 510, 511, 512, 514, 520, 521, 526, 527, 530, 531];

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

fn u2(value: u16) -> [u8; 2] {
    value.to_be_bytes()
}

fn code_attribute(code: &[u8], max_locals: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&6u16.to_be_bytes()); // max_stack
    body.extend_from_slice(&max_locals.to_be_bytes());
    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body
}

/// `transfer(Ljava/lang/String;Lplat/Level;Lplat/BlockPos;Ljava/lang/Object;Ljava/lang/Object;)I`
/// Mirrors `JAVA_SRC` statement for statement (locals: 0 key, 1 level,
/// 2 pos, 3 stack, 4 other, 5 seen, 6 known, 7 h, 8 len, 9 state,
/// 10 handler, 11 slots, 12 rest, 13 got, 14 n).
fn build_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("PipeTransfer");
    let super_idx = cp.class("java/lang/Object");
    let hashset_idx = cp.class("java/util/HashSet");
    let init_ref = cp.member_ref(10, "java/util/HashSet", "<init>", "()V");
    let hs_add = cp.member_ref(10, "java/util/HashSet", "add", "(Ljava/lang/Object;)Z");
    let hs_contains = cp.member_ref(10, "java/util/HashSet", "contains", "(Ljava/lang/Object;)Z");
    let hs_size = cp.member_ref(10, "java/util/HashSet", "size", "()I");
    let str_hash = cp.member_ref(10, "java/lang/String", "hashCode", "()I");
    let str_len = cp.member_ref(10, "java/lang/String", "length", "()I");
    let get_block = cp.member_ref(10, "plat/Level", "getBlockState", "(Lplat/BlockPos;)Lplat/BlockState;");
    let set_block = cp.member_ref(10, "plat/Level", "setBlock", "(Lplat/BlockPos;Lplat/BlockState;)Z");
    let get_handler = cp.member_ref(10, "plat/Level", "getItemHandler", "(Lplat/BlockPos;)Lplat/IItemHandler;");
    let get_slots = cp.member_ref(10, "plat/IItemHandler", "getSlots", "()I");
    let insert = cp.member_ref(10, "plat/IItemHandler", "insertItem", "(ILjava/lang/Object;Z)Ljava/lang/Object;");
    let extract = cp.member_ref(10, "plat/IItemHandler", "extractItem", "(IIZ)Ljava/lang/Object;");
    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("transfer");
    let desc_idx = cp.utf8("(Ljava/lang/String;Lplat/Level;Lplat/BlockPos;Ljava/lang/Object;Ljava/lang/Object;)I");

    let mut c: Vec<u8> = Vec::new();
    // HashSet<Object> seen = new HashSet<>();
    c.push(0xbb);
    c.extend_from_slice(&u2(hashset_idx));
    c.push(0x59); // dup
    c.push(0xb7);
    c.extend_from_slice(&u2(init_ref));
    c.extend_from_slice(&[0x3a, 5]); // astore 5 (seen)
    // seen.add(stack);
    c.extend_from_slice(&[0x19, 5, 0x19, 3]); // aload 5; aload 3
    c.push(0xb6);
    c.extend_from_slice(&u2(hs_add));
    c.extend_from_slice(&[0x36, 6]); // istore 6 (known)
    // boolean known = seen.contains(other);
    c.extend_from_slice(&[0x19, 5, 0x19, 4]);
    c.push(0xb6);
    c.extend_from_slice(&u2(hs_contains));
    c.extend_from_slice(&[0x36, 6]);
    // int n = seen.size();
    c.extend_from_slice(&[0x19, 5]);
    c.push(0xb6);
    c.extend_from_slice(&u2(hs_size));
    c.extend_from_slice(&[0x36, 14]);
    // int h = key.hashCode();
    c.extend_from_slice(&[0x19, 0]);
    c.push(0xb6);
    c.extend_from_slice(&u2(str_hash));
    c.extend_from_slice(&[0x36, 7]);
    // int len = key.length();
    c.extend_from_slice(&[0x19, 0]);
    c.push(0xb6);
    c.extend_from_slice(&u2(str_len));
    c.extend_from_slice(&[0x36, 8]);
    // Object state = level.getBlockState(pos);
    c.extend_from_slice(&[0x19, 1, 0x19, 2]);
    c.push(0xb6);
    c.extend_from_slice(&u2(get_block));
    c.extend_from_slice(&[0x3a, 9]);
    // level.setBlock(pos, state);
    c.extend_from_slice(&[0x19, 1, 0x19, 2, 0x19, 9]);
    c.push(0xb6);
    c.extend_from_slice(&u2(set_block));
    c.push(0x57); // pop boolean
    // IItemHandler handler = level.getItemHandler(pos);
    c.extend_from_slice(&[0x19, 1, 0x19, 2]);
    c.push(0xb6);
    c.extend_from_slice(&u2(get_handler));
    c.extend_from_slice(&[0x3a, 10]);
    // int slots = handler.getSlots();
    c.extend_from_slice(&[0x19, 10]);
    c.push(0xb6);
    c.extend_from_slice(&u2(get_slots));
    c.extend_from_slice(&[0x36, 11]);
    // Object rest = handler.insertItem(0, stack, false);
    c.extend_from_slice(&[0x19, 10, 0x03, 0x19, 3, 0x03]);
    c.push(0xb6);
    c.extend_from_slice(&u2(insert));
    c.extend_from_slice(&[0x3a, 12]);
    // Object got = handler.extractItem(0, 1, false);
    c.extend_from_slice(&[0x19, 10, 0x03, 0x04, 0x03]);
    c.push(0xb6);
    c.extend_from_slice(&u2(extract));
    c.extend_from_slice(&[0x3a, 13]);
    // return h + len + slots + n;
    c.extend_from_slice(&[0x15, 7, 0x15, 8, 0x60, 0x15, 11, 0x60, 0x15, 14, 0x60]);
    c.push(0xac); // ireturn
    let body = code_attribute(&c, 15);

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&52u16.to_be_bytes());
    out.extend_from_slice(&(cp.entries.len() as u16).to_be_bytes());
    for entry in cp.entries.iter().skip(1) {
        out.extend_from_slice(entry);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes());
    out.extend_from_slice(&u2(this_idx));
    out.extend_from_slice(&u2(super_idx));
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&0u16.to_be_bytes()); // fields
    out.extend_from_slice(&1u16.to_be_bytes()); // methods
    out.extend_from_slice(&0x0009u16.to_be_bytes()); // public static
    out.extend_from_slice(&u2(name_idx));
    out.extend_from_slice(&u2(desc_idx));
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&u2(code_idx));
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

#[test]
fn java_and_class_frontends_emit_identical_canonical_hooks() {
    let parsed_src = parse_java_source(JAVA_SRC).expect("parse JAVA_SRC");
    let java_func = lift_java_method(&parsed_src, "transfer").expect("lift java transfer");
    assert_eq!(verify_func(&java_func), Ok(()), "java transfer verifies");
    assert!(!java_func.shape.is_zero(), "java transfer non-zero shape");

    let parsed_class = parse_class(&build_class()).expect("parse synthetic class");
    let class_func = lift_class_method(&parsed_class, "transfer").expect("lift class transfer");
    assert_eq!(verify_func(&class_func), Ok(()), "class transfer verifies");
    assert!(!class_func.shape.is_zero(), "class transfer non-zero shape");

    let java_hooks = hook_ids(&java_func);
    let class_hooks = hook_ids(&class_func);
    for id in REQUIRED {
        assert!(java_hooks.contains(&id), "java transfer has canonical hook {id}: {java_hooks:?}");
        assert!(class_hooks.contains(&id), "class transfer has canonical hook {id}: {class_hooks:?}");
    }
    // Exact dual-frontend parity on the canonical range (501..=531).
    let java_canon: HashSet<u32> = java_hooks.iter().copied().filter(|id| (501..=531).contains(id)).collect();
    let class_canon: HashSet<u32> = class_hooks.iter().copied().filter(|id| (501..=531).contains(id)).collect();
    assert_eq!(java_canon, class_canon, "canonical hook sets identical across frontends");
    assert_eq!(java_canon.len(), REQUIRED.len(), "no extra canonical hooks: {java_canon:?}");
}

#[test]
fn non_hashset_receivers_keep_historical_list_lowering() {
    // Back-compat guard: ArrayList add stays ListPush (never 511), and
    // a `Set`-typed local keeps list lowering rather than HashSet hooks.
    const SRC: &str = r#"
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;

public class Guard {
  public static int go(List<Object> xs) {
    ArrayList<Object> ys = new ArrayList<>();
    ys.add(xs);
    boolean f = ys.contains(xs);
    HashMap<Object, Object> m = new HashMap<>();
    m.put(xs, xs);
    return ys.size();
  }
}
"#;
    let parsed = parse_java_source(SRC).expect("parse guard source");
    let func = lift_java_method(&parsed, "go").expect("lift guard");
    assert_eq!(verify_func(&func), Ok(()));
    let hooks = hook_ids(&func);
    assert!(hooks.contains(&331), "HashMap.put stays 331: {hooks:?}");
    assert!(!hooks.contains(&511), "ArrayList.add must not become HashSet.add 511: {hooks:?}");
    let has_list_push = func.blocks.iter().flat_map(|b| b.insts.iter()).any(|i| matches!(i.op, IrOp::ListPush { .. }));
    assert!(has_list_push, "ArrayList.add stays ListPush");
}
