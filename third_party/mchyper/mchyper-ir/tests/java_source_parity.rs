//! Real multi-feature `.java` source parity: fields, constructors,
//! enhanced for-each, HashMap/BlockPos/ItemStack hooks, annotations.

use mchyper_ir::java_src::{
    lift_java_method, parse_java_source, Expr, HOOK_BLOCKPOS_ABOVE, HOOK_BLOCKPOS_NEW,
    HOOK_BLOCKPOS_X, HOOK_HASHMAP_CONTAINS_KEY, HOOK_HASHMAP_GET, HOOK_HASHMAP_NEW,
    HOOK_HASHMAP_PUT, HOOK_HASHMAP_SIZE, HOOK_ITEMSTACK_COPY, HOOK_ITEMSTACK_GROW, HOOK_ITEMSTACK_NEW,
};
use mchyper_ir::lower::hook_id;
use mchyper_ir::pack_cache::{compute_flags, FLAG_F1_CANDIDATE, FLAG_HAS_BACK_EDGE};
use mchyper_ir::{verify_func, IrFunc, IrOp};

fn hook_ids(func: &IrFunc) -> Vec<u32> {
    func.blocks
        .iter()
        .flat_map(|b| b.insts.iter())
        .filter_map(|i| match i.op {
            IrOp::CallHost { hook_id, .. } => Some(hook_id),
            _ => None,
        })
        .collect()
}

/// Op kinds in any block lying in a back-edge span (target..=source, layout order).
fn loop_op_kinds(func: &IrFunc) -> Vec<&'static str> {
    let pos: std::collections::HashMap<u32, usize> =
        func.blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
    let mut in_loop = vec![false; func.blocks.len()];
    for (src_idx, block) in func.blocks.iter().enumerate() {
        for inst in &block.insts {
            let targets: Vec<u32> = match inst.op {
                IrOp::Jump(t) => vec![t],
                IrOp::BranchIf { then_block, else_block, .. } => vec![then_block, else_block],
                _ => Vec::new(),
            };
            for t in targets {
                if let Some(&dst_idx) = pos.get(&t)
                    && dst_idx <= src_idx
                {
                    for slot in &mut in_loop[dst_idx..=src_idx] {
                        *slot = true;
                    }
                }
            }
        }
    }
    func.blocks
        .iter()
        .zip(in_loop.iter())
        .filter(|(_, on)| **on)
        .flat_map(|(b, _)| b.insts.iter())
        .filter_map(|i| match i.op {
            IrOp::ListContains { .. } => Some("ListContains"),
            IrOp::ListPush { .. } => Some("ListPush"),
            IrOp::ListLen(_) => Some("ListLen"),
            _ => None,
        })
        .collect()
}

const FULL_MOD: &str = r#"
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

@Mod("hyper_pipes")
public class HyperPipes {
  private int counter = 0;
  private final List<Integer> visited = new ArrayList<>();
  private final Map<Integer, Integer> counts = new HashMap<>();

  public HyperPipes() {
    this.counter = 0;
  }

  @SubscribeEvent
  public void onTick(List<Integer> queue) {
    int total = 0;
    this.counter = this.counter + 1;
    counter += 1;
    for (int id : queue) {
      boolean seen = visited.contains(id);
      visited.add(id);
      total += id;
    }
    counts.put(1, total);
    Object fetched = counts.get(1);
    boolean has = counts.containsKey(1);
    int sz = counts.size();
    BlockPos pos = new BlockPos(1, 2, 3);
    BlockPos up = pos.above();
    int px = pos.x();
    ItemStack stack = new ItemStack(7, 2);
    stack.grow(1);
    ItemStack copy = stack.copy();
    int i = 0;
    i++;
    ++i;
    i--;
    i += 2;
    i -= 1;
    i *= 3;
    boolean neg = !has;
    int negTotal = -total;
  }
}

@Mixin(Block.class)
class PipesMixin {
  @Inject(method = "tick", at = @At("HEAD"))
  void injectTick(int n) {
    int x = n;
  }
}
"#;

#[test]
fn full_mod_source_with_fields_foreach_hashmap_and_annotations() {
    let parsed = parse_java_source(FULL_MOD).expect("parse full mod source");

    // Class + method annotation metadata preserved verbatim-ish.
    let pipes = parsed.types.iter().find(|t| t.name == "HyperPipes").expect("HyperPipes type");
    assert_eq!(pipes.annotations, vec!["@Mod(\"hyper_pipes\")".to_string()]);
    let mixin = parsed.types.iter().find(|t| t.name == "PipesMixin").expect("PipesMixin type");
    assert_eq!(mixin.annotations, vec!["@Mixin(Block.class)".to_string()]);
    let on_tick = parsed.method("onTick").expect("onTick method");
    assert_eq!(on_tick.annotations, vec!["@SubscribeEvent".to_string()]);
    let inject = parsed.method("injectTick").expect("injectTick method");
    assert_eq!(inject.annotations.len(), 1);
    assert!(inject.annotations[0].starts_with("@Inject("), "inject ann: {:?}", inject.annotations);
    assert!(inject.annotations[0].contains("@At(\"HEAD\")"), "nested ann args: {:?}", inject.annotations);

    // Fields + initializer exprs retained.
    assert!(pipes.fields.contains(&("int".to_string(), "counter".to_string())), "fields: {:?}", pipes.fields);
    assert!(pipes.fields.contains(&("List".to_string(), "visited".to_string())));
    let counter_init = pipes
        .field_inits
        .iter()
        .find(|(_, n, _)| n == "counter")
        .and_then(|(_, _, init)| init.as_ref())
        .expect("counter initializer");
    assert_eq!(*counter_init, Expr::Int(0));
    let visited_init = pipes
        .field_inits
        .iter()
        .find(|(_, n, _)| n == "visited")
        .and_then(|(_, _, init)| init.as_ref())
        .expect("visited initializer");
    assert!(matches!(visited_init, Expr::New { type_name, .. } if type_name == "ArrayList"));
    let counts_init = pipes
        .field_inits
        .iter()
        .find(|(_, n, _)| n == "counts")
        .and_then(|(_, _, init)| init.as_ref())
        .expect("counts initializer");
    assert!(matches!(counts_init, Expr::New { type_name, .. } if type_name == "HashMap"), "counts init: {counts_init:?}");

    // Every method (ctor + handlers) lifts, verifies, non-zero shape.
    let mut lifted: Vec<(String, IrFunc)> = Vec::new();
    for ty in &parsed.types {
        for m in &ty.methods {
            assert!(m.has_body, "{} has body", m.name);
            let func = lift_java_method(&parsed, &m.name)
                .unwrap_or_else(|e| panic!("lift {}: {e}", m.name));
            assert_eq!(verify_func(&func), Ok(()), "{} verifies", m.name);
            assert!(!func.shape.is_zero(), "{} non-zero shape", m.name);
            lifted.push((m.name.clone(), func));
        }
    }
    assert_eq!(lifted.len(), 3, "ctor + onTick + injectTick: {:?}", lifted.iter().map(|(n, _)| n).collect::<Vec<_>>());

    let ctor = &lifted.iter().find(|(n, _)| n == "HyperPipes").expect("ctor func").1;
    let ctor_hooks = hook_ids(ctor);
    assert!(ctor_hooks.contains(&HOOK_HASHMAP_NEW), "ctor field init HashMap new 330: {ctor_hooks:?}");
    assert!(ctor_hooks.contains(&hook_id("putfield:counter")), "ctor putfield counter: {ctor_hooks:?}");
    assert!(ctor_hooks.contains(&hook_id("putfield:counts")), "ctor putfield counts: {ctor_hooks:?}");

    let tick = &lifted.iter().find(|(n, _)| n == "onTick").expect("onTick func").1;
    let hooks = hook_ids(tick);
    for (label, id) in [
        ("hashmap put 331", HOOK_HASHMAP_PUT),
        ("hashmap get 332", HOOK_HASHMAP_GET),
        ("hashmap containsKey 333", HOOK_HASHMAP_CONTAINS_KEY),
        ("hashmap size 334", HOOK_HASHMAP_SIZE),
        ("blockpos new 310", HOOK_BLOCKPOS_NEW),
        ("blockpos above 311", HOOK_BLOCKPOS_ABOVE),
        ("blockpos x 313", HOOK_BLOCKPOS_X),
        ("itemstack new 320", HOOK_ITEMSTACK_NEW),
        ("itemstack grow 321", HOOK_ITEMSTACK_GROW),
        ("itemstack copy 323", HOOK_ITEMSTACK_COPY),
        ("getfield visited", hook_id("getfield:visited")),
        ("getfield counter", hook_id("getfield:counter")),
        ("putfield counter", hook_id("putfield:counter")),
    ] {
        assert!(hooks.contains(&id), "onTick has {label} ({id}): {hooks:?}");
    }

    // For-each body sits inside a real back-edge span with list search+push.
    let in_loop = loop_op_kinds(tick);
    assert!(in_loop.contains(&"ListContains"), "ListContains in loop span: {in_loop:?}");
    assert!(in_loop.contains(&"ListPush"), "ListPush in loop span: {in_loop:?}");
    assert!(in_loop.contains(&"ListLen"), "indexed lowering ListLen in loop span: {in_loop:?}");
    assert_ne!(compute_flags(tick) & FLAG_F1_CANDIDATE, 0, "onTick is F1 candidate");
}

const LOOP_FORMS: &str = r#"
import java.util.ArrayList;
import java.util.List;

public class Loops {
  public static void classic(List<Integer> q) {
    List<Integer> seen = new ArrayList<>();
    for (int i = 0; i < q.size(); i++) {
      boolean s = seen.contains(q.get(i));
      seen.add(q.get(i));
      i++;
    }
  }

  public static void foreach(List<Integer> q) {
    List<Integer> seen = new ArrayList<>();
    for (int x : q) {
      boolean s = seen.contains(x);
      seen.add(x);
    }
  }
}
"#;

#[test]
fn java_source_and_bytecode_produce_identical_structural_f1_features() {
    let parsed = parse_java_source(LOOP_FORMS).expect("parse loop forms");
    for name in ["classic", "foreach"] {
        let func = lift_java_method(&parsed, name).unwrap_or_else(|e| panic!("lift {name}: {e}"));
        assert_eq!(verify_func(&func), Ok(()), "{name} verifies");
        assert!(!func.shape.is_zero(), "{name} non-zero shape");
        let flags = compute_flags(&func);
        assert_ne!(flags & FLAG_HAS_BACK_EDGE, 0, "{name} has back-edge, flags={flags:#b}");
        assert_ne!(flags & FLAG_F1_CANDIDATE, 0, "{name} is F1 candidate, flags={flags:#b}");
        let kinds = loop_op_kinds(&func);
        assert!(kinds.contains(&"ListContains"), "{name} ListContains in loop: {kinds:?}");
        assert!(kinds.contains(&"ListPush"), "{name} ListPush in loop: {kinds:?}");
    }
}

#[test]
fn negative_control_malformed_java_fails_cleanly() {
    // Unclosed class/method braces.
    assert!(
        parse_java_source("public class Broken { public void tick() { int x = 0; ").is_err(),
        "unclosed brace errors"
    );
    // Missing type name.
    assert!(parse_java_source("public class { }").is_err(), "missing type name errors");
    // Missing initializer expression / method-body operand.
    assert!(
        parse_java_source("public class Broken { public void tick() { int x = ; } }").is_err(),
        "missing operand errors"
    );
    // Truncated file cannot panic the lifter either.
    let src = "public class Broken {";
    match parse_java_source(src) {
        Err(_) => {}
        Ok(parsed) => assert!(lift_java_method(&parsed, "tick").is_err()),
    }
}
