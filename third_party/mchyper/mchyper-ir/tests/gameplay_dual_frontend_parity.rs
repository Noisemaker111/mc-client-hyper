//! Dual-frontend parity proof for gameplay hooks (`570..=596`):
//! Entity AI (`570..=579`), Crafting Stations (`580..=586`), and
//! Multiblock Controllers (`590..=596`).
//!
//! Each test lifts the exact same method from `.java` source and from
//! equivalent synthetic `.class` bytecode (zero JDK dependency) and
//! verifies:
//! - `verify_func(&func) == Ok(())`
//! - identical ordered `CallHost { hook_id }` sequence
//! - non-zero `ShapeHash` on both frontends
//! - byte-identical IR `ShapeHash` between `.java` and `.class`.

use mchyper_ir::classfile::{lift_class_method, parse_class};
use mchyper_ir::java_src::{lift_java_method, parse_java_source};
use mchyper_ir::{compute_ir_shape_hash, verify_func, IrFunc, IrOp};

fn hook_sequence(func: &IrFunc) -> Vec<u32> {
    func.blocks
        .iter()
        .flat_map(|block| block.insts.iter())
        .filter_map(|inst| match inst.op {
            IrOp::CallHost { hook_id, .. } => Some(hook_id),
            _ => None,
        })
        .collect()
}

fn assert_dual_parity(
    label: &str,
    java_src: &str,
    class_bytes: &[u8],
    method: &str,
    expected_hooks: &[u32],
) {
    let parsed_java = parse_java_source(java_src)
        .unwrap_or_else(|e| panic!("{label}: parse java: {e:?}"));
    let java_func = lift_java_method(&parsed_java, method)
        .unwrap_or_else(|e| panic!("{label}: lift java {method}: {e:?}"));
    assert_eq!(verify_func(&java_func), Ok(()), "{label}: java verifies");
    assert!(!java_func.shape.is_zero(), "{label}: java non-zero shape");

    let parsed_class = parse_class(class_bytes)
        .unwrap_or_else(|e| panic!("{label}: parse class: {e:?}"));
    let class_func = lift_class_method(&parsed_class, method)
        .unwrap_or_else(|e| panic!("{label}: lift class {method}: {e:?}"));
    assert_eq!(verify_func(&class_func), Ok(()), "{label}: class verifies");
    assert!(!class_func.shape.is_zero(), "{label}: class non-zero shape");

    let java_hooks = hook_sequence(&java_func);
    let class_hooks = hook_sequence(&class_func);
    assert_eq!(
        java_hooks.as_slice(),
        expected_hooks,
        "{label}: java CallHost sequence"
    );
    assert_eq!(
        class_hooks.as_slice(),
        expected_hooks,
        "{label}: class CallHost sequence"
    );

    let java_ir_shape = compute_ir_shape_hash(&java_func);
    let class_ir_shape = compute_ir_shape_hash(&class_func);
    assert_eq!(java_func.shape, java_ir_shape, "{label}: java stamped shape");
    assert!(!class_ir_shape.is_zero(), "{label}: class IR shape non-zero");
    assert_eq!(
        java_func.shape.as_bytes(),
        class_ir_shape.as_bytes(),
        "{label}: byte-identical IR ShapeHash between .java and .class"
    );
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

fn patch_branch(code: &mut [u8], branch_pc: usize, target: usize) {
    let offset = target as i32 - branch_pc as i32;
    let bytes = (offset as i16).to_be_bytes();
    code[branch_pc + 1] = bytes[0];
    code[branch_pc + 2] = bytes[1];
}

fn code_attribute(code: &[u8], max_locals: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&8u16.to_be_bytes()); // max_stack
    body.extend_from_slice(&max_locals.to_be_bytes());
    body.extend_from_slice(&(code.len() as u32).to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&0u16.to_be_bytes()); // exception table
    body.extend_from_slice(&0u16.to_be_bytes()); // attributes
    body
}

fn assemble_class(
    cp: CpBuilder,
    this_idx: u16,
    super_idx: u16,
    code_idx: u16,
    methods: &[(u16, u16, Vec<u8>)],
) -> Vec<u8> {
    let mut out = Vec::new();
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
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
    for (name_idx, desc_idx, body) in methods {
        out.extend_from_slice(&0x0009u16.to_be_bytes());
        out.extend_from_slice(&u2(*name_idx));
        out.extend_from_slice(&u2(*desc_idx));
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&u2(code_idx));
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

// --------------------------------------------------- 1. Entity AI loop

const ENTITY_AI_JAVA: &str = r#"
public class EntityAiMod {
  public static int tickAi(EntityHost ai, int mob, int target, int steps) {
    int i = 0;
    int acc = 0;
    while (i < steps) {
      int nearby = ai.queryNearbyEntities(mob, 8);
      int moved = ai.pathStep(mob, target);
      acc = acc + nearby + moved;
      i = i + 1;
    }
    int skipped = ai.getSkippedPathEvals(mob);
    return skipped + steps;
  }
}
"#;

fn build_entity_ai_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("EntityAiMod");
    let super_idx = cp.class("java/lang/Object");
    let query_nearby = cp.member_ref(10, "plat/EntityHost", "queryNearbyEntities", "(II)I");
    let path_step = cp.member_ref(10, "plat/EntityHost", "pathStep", "(II)I");
    let get_skipped = cp.member_ref(10, "plat/EntityHost", "getSkippedPathEvals", "(I)I");
    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("tickAi");
    let desc_idx = cp.utf8("(Lplat/EntityHost;III)I");

    let mut c = Vec::new();
    // int i = 0; int acc = 0;
    c.extend_from_slice(&[0x03, 0x36, 4, 0x03, 0x36, 5]);
    let goto_pc = c.len();
    c.extend_from_slice(&[0xa7, 0, 0]);
    let body_pc = c.len();
    // int nearby = ai.queryNearbyEntities(mob, 8);
    c.extend_from_slice(&[0x2a, 0x1b, 0x10, 8, 0xb6]);
    c.extend_from_slice(&u2(query_nearby));
    c.extend_from_slice(&[0x36, 6]);
    // int moved = ai.pathStep(mob, target);
    c.extend_from_slice(&[0x2a, 0x1b, 0x1c, 0xb6]);
    c.extend_from_slice(&u2(path_step));
    c.extend_from_slice(&[0x36, 7]);
    // acc = acc + nearby + moved;
    c.extend_from_slice(&[0x15, 5, 0x15, 6, 0x60, 0x15, 7, 0x60, 0x36, 5]);
    // i = i + 1;
    c.extend_from_slice(&[0x15, 4, 0x04, 0x60, 0x36, 4]);
    let header_pc = c.len();
    // while (i < steps)
    c.extend_from_slice(&[0x15, 4, 0x1d]);
    let cmp_pc = c.len();
    c.extend_from_slice(&[0xa1, 0, 0]);
    patch_branch(&mut c, goto_pc, header_pc);
    patch_branch(&mut c, cmp_pc, body_pc);
    // int skipped = ai.getSkippedPathEvals(mob); return skipped + steps;
    c.extend_from_slice(&[0x2a, 0x1b, 0xb6]);
    c.extend_from_slice(&u2(get_skipped));
    c.extend_from_slice(&[0x36, 8, 0x15, 8, 0x1d, 0x60, 0xac]);

    let body = code_attribute(&c, 9);
    assemble_class(cp, this_idx, super_idx, code_idx, &[(name_idx, desc_idx, body)])
}

#[test]
fn entity_ai_loop_dual_frontend_parity() {
    assert_dual_parity(
        "entity_ai_loop",
        ENTITY_AI_JAVA,
        &build_entity_ai_class(),
        "tickAi",
        &[575, 576, 578],
    );
}

// --------------------------------------------------- 2. Crafting Station

const CRAFTING_JAVA: &str = r#"
public class CraftingStationMod {
  public static int tickStation(CraftingHost crafting, int stationId, int inputId) {
    int matched = crafting.matchRecipe(stationId, inputId);
    int progress = crafting.tickCraftingStation(stationId, matched);
    int completed = crafting.getCompletedCrafts(stationId);
    return matched + progress + completed;
  }
}
"#;

fn build_crafting_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("CraftingStationMod");
    let super_idx = cp.class("java/lang/Object");
    let match_recipe = cp.member_ref(10, "plat/CraftingHost", "matchRecipe", "(II)I");
    let tick_station = cp.member_ref(10, "plat/CraftingHost", "tickCraftingStation", "(II)I");
    let get_completed = cp.member_ref(10, "plat/CraftingHost", "getCompletedCrafts", "(I)I");
    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("tickStation");
    let desc_idx = cp.utf8("(Lplat/CraftingHost;II)I");

    let mut c = Vec::new();
    // int matched = crafting.matchRecipe(stationId, inputId);
    c.extend_from_slice(&[0x2a, 0x1b, 0x1c, 0xb6]);
    c.extend_from_slice(&u2(match_recipe));
    c.extend_from_slice(&[0x36, 3]);
    // int progress = crafting.tickCraftingStation(stationId, matched);
    c.extend_from_slice(&[0x2a, 0x1b, 0x1d, 0xb6]);
    c.extend_from_slice(&u2(tick_station));
    c.extend_from_slice(&[0x36, 4]);
    // int completed = crafting.getCompletedCrafts(stationId);
    c.extend_from_slice(&[0x2a, 0x1b, 0xb6]);
    c.extend_from_slice(&u2(get_completed));
    c.extend_from_slice(&[0x36, 5]);
    // return matched + progress + completed;
    c.extend_from_slice(&[0x1d, 0x15, 4, 0x60, 0x15, 5, 0x60, 0xac]);

    let body = code_attribute(&c, 6);
    assemble_class(cp, this_idx, super_idx, code_idx, &[(name_idx, desc_idx, body)])
}

#[test]
fn crafting_station_dual_frontend_parity() {
    assert_dual_parity(
        "crafting_station",
        CRAFTING_JAVA,
        &build_crafting_class(),
        "tickStation",
        &[582, 584, 586],
    );
}

// ------------------------------------------------ 3. Multiblock Controller

const MULTIBLOCK_JAVA: &str = r#"
public class MultiblockMod {
  public static int tickController(MultiblockHost multi, int mbId, int mask) {
    int valid = multi.validateMultiblock(mbId, mask);
    int fe = multi.tickMultiblock(mbId, valid);
    boolean formed = multi.isMultiblockFormed(mbId);
    int totalFe = multi.getMultiblockTotalFe(mbId);
    return valid + fe + totalFe;
  }
}
"#;

fn build_multiblock_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("MultiblockMod");
    let super_idx = cp.class("java/lang/Object");
    let validate_mb = cp.member_ref(10, "plat/MultiblockHost", "validateMultiblock", "(II)I");
    let tick_mb = cp.member_ref(10, "plat/MultiblockHost", "tickMultiblock", "(II)I");
    let is_formed = cp.member_ref(10, "plat/MultiblockHost", "isMultiblockFormed", "(I)Z");
    let total_fe = cp.member_ref(10, "plat/MultiblockHost", "getMultiblockTotalFe", "(I)I");
    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("tickController");
    let desc_idx = cp.utf8("(Lplat/MultiblockHost;II)I");

    let mut c = Vec::new();
    // int valid = multi.validateMultiblock(mbId, mask);
    c.extend_from_slice(&[0x2a, 0x1b, 0x1c, 0xb6]);
    c.extend_from_slice(&u2(validate_mb));
    c.extend_from_slice(&[0x36, 3]);
    // int fe = multi.tickMultiblock(mbId, valid);
    c.extend_from_slice(&[0x2a, 0x1b, 0x1d, 0xb6]);
    c.extend_from_slice(&u2(tick_mb));
    c.extend_from_slice(&[0x36, 4]);
    // boolean formed = multi.isMultiblockFormed(mbId);
    c.extend_from_slice(&[0x2a, 0x1b, 0xb6]);
    c.extend_from_slice(&u2(is_formed));
    c.extend_from_slice(&[0x36, 5]);
    // int totalFe = multi.getMultiblockTotalFe(mbId);
    c.extend_from_slice(&[0x2a, 0x1b, 0xb6]);
    c.extend_from_slice(&u2(total_fe));
    c.extend_from_slice(&[0x36, 6]);
    // return valid + fe + totalFe;
    c.extend_from_slice(&[0x1d, 0x15, 4, 0x60, 0x15, 6, 0x60, 0xac]);

    let body = code_attribute(&c, 7);
    assemble_class(cp, this_idx, super_idx, code_idx, &[(name_idx, desc_idx, body)])
}

#[test]
fn multiblock_controller_dual_frontend_parity() {
    assert_dual_parity(
        "multiblock_controller",
        MULTIBLOCK_JAVA,
        &build_multiblock_class(),
        "tickController",
        &[591, 593, 594, 595],
    );
}

// ------------------------- 4. Exhaustive 570..=596 + static + stdlib guard

const ALL_GAMEPLAY_JAVA: &str = r#"
public class AllGameplayMod {
  public static int exerciseAll(int seed) {
    int e = GameplayApi.spawnEntity(seed, 64);
    int x = GameplayApi.entityGetX(e);
    int y = GameplayApi.entityGetY(e);
    int z = GameplayApi.entityGetZ(e);
    int mv = GameplayApi.stepMove(e, 1);
    int q = GameplayApi.queryNearbyEntities(e, 16);
    int ps = GameplayApi.pathStep(e, seed);
    int bo = GameplayApi.getBackoffTicks(e);
    int sk = GameplayApi.getSkippedPathEvals(e);
    int hp = GameplayApi.setEntityHealth(e, 20);
    int rec = GameplayApi.registerRecipe(1, 2);
    int rc = GameplayApi.setRecipeCost(rec, 10);
    int mr = GameplayApi.matchRecipe(1, 2);
    int st = GameplayApi.createCraftingStation(1, 100);
    int tc = GameplayApi.tickCraftingStation(st, 1);
    int pg = GameplayApi.getCraftingProgress(st);
    int cp = GameplayApi.getCompletedCrafts(st);
    int mb = GameplayApi.createMultiblock(1, 0);
    int vm = GameplayApi.validateMultiblock(mb, 7);
    int ap = GameplayApi.attachMultiblockPorts(mb, 2);
    int tm = GameplayApi.tickMultiblock(mb, 1);
    boolean fm = GameplayApi.isMultiblockFormed(mb);
    int tf = GameplayApi.getMultiblockTotalFe(mb);
    int mv2 = GameplayApi.getMultiblockValidations(mb);
    return x + y + z + mv + q + ps + bo + sk + hp + rc + mr + tc + pg + cp + vm + ap + tm + tf + mv2;
  }
}
"#;

const ALL_GAMEPLAY_HOOKS: [u32; 24] = [
    570, 571, 572, 573, 574, 575, 576, 577, 578, 579,
    580, 581, 582, 583, 584, 585, 586,
    590, 591, 592, 593, 594, 595, 596,
];

fn build_all_gameplay_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("AllGameplayMod");
    let super_idx = cp.class("java/lang/Object");

    let spawn_entity = cp.member_ref(10, "plat/GameplayApi", "spawnEntity", "(II)I");
    let get_x = cp.member_ref(10, "plat/GameplayApi", "entityGetX", "(I)I");
    let get_y = cp.member_ref(10, "plat/GameplayApi", "entityGetY", "(I)I");
    let get_z = cp.member_ref(10, "plat/GameplayApi", "entityGetZ", "(I)I");
    let step_move = cp.member_ref(10, "plat/GameplayApi", "stepMove", "(II)I");
    let query_nearby = cp.member_ref(10, "plat/GameplayApi", "queryNearbyEntities", "(II)I");
    let path_step = cp.member_ref(10, "plat/GameplayApi", "pathStep", "(II)I");
    let get_backoff = cp.member_ref(10, "plat/GameplayApi", "getBackoffTicks", "(I)I");
    let get_skipped = cp.member_ref(10, "plat/GameplayApi", "getSkippedPathEvals", "(I)I");
    let set_health = cp.member_ref(10, "plat/GameplayApi", "setEntityHealth", "(II)I");
    let reg_recipe = cp.member_ref(10, "plat/GameplayApi", "registerRecipe", "(II)I");
    let set_cost = cp.member_ref(10, "plat/GameplayApi", "setRecipeCost", "(II)I");
    let match_recipe = cp.member_ref(10, "plat/GameplayApi", "matchRecipe", "(II)I");
    let create_station = cp.member_ref(10, "plat/GameplayApi", "createCraftingStation", "(II)I");
    let tick_station = cp.member_ref(10, "plat/GameplayApi", "tickCraftingStation", "(II)I");
    let get_progress = cp.member_ref(10, "plat/GameplayApi", "getCraftingProgress", "(I)I");
    let get_completed = cp.member_ref(10, "plat/GameplayApi", "getCompletedCrafts", "(I)I");
    let create_mb = cp.member_ref(10, "plat/GameplayApi", "createMultiblock", "(II)I");
    let validate_mb = cp.member_ref(10, "plat/GameplayApi", "validateMultiblock", "(II)I");
    let attach_ports = cp.member_ref(10, "plat/GameplayApi", "attachMultiblockPorts", "(II)I");
    let tick_mb = cp.member_ref(10, "plat/GameplayApi", "tickMultiblock", "(II)I");
    let is_formed = cp.member_ref(10, "plat/GameplayApi", "isMultiblockFormed", "(I)Z");
    let total_fe = cp.member_ref(10, "plat/GameplayApi", "getMultiblockTotalFe", "(I)I");
    let get_vals = cp.member_ref(10, "plat/GameplayApi", "getMultiblockValidations", "(I)I");

    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("exerciseAll");
    let desc_idx = cp.utf8("(I)I");

    let mut c = Vec::new();
    // 1: e = spawnEntity(seed, 64)
    c.extend_from_slice(&[0x1a, 0x10, 64, 0xb8]);
    c.extend_from_slice(&u2(spawn_entity));
    c.extend_from_slice(&[0x36, 1]);
    // 2..4: x, y, z
    for (slot, mref) in [(2u8, get_x), (3, get_y), (4, get_z)] {
        c.extend_from_slice(&[0x1b, 0xb8]);
        c.extend_from_slice(&u2(mref));
        c.extend_from_slice(&[0x36, slot]);
    }
    // 5: mv = stepMove(e, 1)
    c.extend_from_slice(&[0x1b, 0x04, 0xb8]);
    c.extend_from_slice(&u2(step_move));
    c.extend_from_slice(&[0x36, 5]);
    // 6: q = queryNearbyEntities(e, 16)
    c.extend_from_slice(&[0x1b, 0x10, 16, 0xb8]);
    c.extend_from_slice(&u2(query_nearby));
    c.extend_from_slice(&[0x36, 6]);
    // 7: ps = pathStep(e, seed)
    c.extend_from_slice(&[0x1b, 0x1a, 0xb8]);
    c.extend_from_slice(&u2(path_step));
    c.extend_from_slice(&[0x36, 7]);
    // 8: bo = getBackoffTicks(e)
    c.extend_from_slice(&[0x1b, 0xb8]);
    c.extend_from_slice(&u2(get_backoff));
    c.extend_from_slice(&[0x36, 8]);
    // 9: sk = getSkippedPathEvals(e)
    c.extend_from_slice(&[0x1b, 0xb8]);
    c.extend_from_slice(&u2(get_skipped));
    c.extend_from_slice(&[0x36, 9]);
    // 10: hp = setEntityHealth(e, 20)
    c.extend_from_slice(&[0x1b, 0x10, 20, 0xb8]);
    c.extend_from_slice(&u2(set_health));
    c.extend_from_slice(&[0x36, 10]);
    // 11: rec = registerRecipe(1, 2)
    c.extend_from_slice(&[0x04, 0x05, 0xb8]);
    c.extend_from_slice(&u2(reg_recipe));
    c.extend_from_slice(&[0x36, 11]);
    // 12: rc = setRecipeCost(rec, 10)
    c.extend_from_slice(&[0x15, 11, 0x10, 10, 0xb8]);
    c.extend_from_slice(&u2(set_cost));
    c.extend_from_slice(&[0x36, 12]);
    // 13: mr = matchRecipe(1, 2)
    c.extend_from_slice(&[0x04, 0x05, 0xb8]);
    c.extend_from_slice(&u2(match_recipe));
    c.extend_from_slice(&[0x36, 13]);
    // 14: st = createCraftingStation(1, 100)
    c.extend_from_slice(&[0x04, 0x10, 100, 0xb8]);
    c.extend_from_slice(&u2(create_station));
    c.extend_from_slice(&[0x36, 14]);
    // 15: tc = tickCraftingStation(st, 1)
    c.extend_from_slice(&[0x15, 14, 0x04, 0xb8]);
    c.extend_from_slice(&u2(tick_station));
    c.extend_from_slice(&[0x36, 15]);
    // 16: pg = getCraftingProgress(st)
    c.extend_from_slice(&[0x15, 14, 0xb8]);
    c.extend_from_slice(&u2(get_progress));
    c.extend_from_slice(&[0x36, 16]);
    // 17: cp = getCompletedCrafts(st)
    c.extend_from_slice(&[0x15, 14, 0xb8]);
    c.extend_from_slice(&u2(get_completed));
    c.extend_from_slice(&[0x36, 17]);
    // 18: mb = createMultiblock(1, 0)
    c.extend_from_slice(&[0x04, 0x03, 0xb8]);
    c.extend_from_slice(&u2(create_mb));
    c.extend_from_slice(&[0x36, 18]);
    // 19: vm = validateMultiblock(mb, 7)
    c.extend_from_slice(&[0x15, 18, 0x10, 7, 0xb8]);
    c.extend_from_slice(&u2(validate_mb));
    c.extend_from_slice(&[0x36, 19]);
    // 20: ap = attachMultiblockPorts(mb, 2)
    c.extend_from_slice(&[0x15, 18, 0x05, 0xb8]);
    c.extend_from_slice(&u2(attach_ports));
    c.extend_from_slice(&[0x36, 20]);
    // 21: tm = tickMultiblock(mb, 1)
    c.extend_from_slice(&[0x15, 18, 0x04, 0xb8]);
    c.extend_from_slice(&u2(tick_mb));
    c.extend_from_slice(&[0x36, 21]);
    // 22: fm = isMultiblockFormed(mb)
    c.extend_from_slice(&[0x15, 18, 0xb8]);
    c.extend_from_slice(&u2(is_formed));
    c.extend_from_slice(&[0x36, 22]);
    // 23: tf = getMultiblockTotalFe(mb)
    c.extend_from_slice(&[0x15, 18, 0xb8]);
    c.extend_from_slice(&u2(total_fe));
    c.extend_from_slice(&[0x36, 23]);
    // 24: mv2 = getMultiblockValidations(mb)
    c.extend_from_slice(&[0x15, 18, 0xb8]);
    c.extend_from_slice(&u2(get_vals));
    c.extend_from_slice(&[0x36, 24]);

    // sum x..mv2: slots 2..=10, 12, 13, 15, 16, 17, 19, 20, 21, 23, 24
    let sum_slots: [u8; 19] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 13, 15, 16, 17, 19, 20, 21, 23, 24];
    c.extend_from_slice(&[0x15, sum_slots[0]]);
    for &slot in &sum_slots[1..] {
        c.extend_from_slice(&[0x15, slot, 0x60]);
    }
    c.push(0xac);

    let body = code_attribute(&c, 25);
    assemble_class(cp, this_idx, super_idx, code_idx, &[(name_idx, desc_idx, body)])
}

#[test]
fn exhaustive_gameplay_hooks_and_stdlib_guard() {
    assert_dual_parity(
        "all_gameplay_570_596",
        ALL_GAMEPLAY_JAVA,
        &build_all_gameplay_class(),
        "exerciseAll",
        &ALL_GAMEPLAY_HOOKS,
    );

    // Negative control: java.util / java.lang owners never hijack into 570..=596.
    const STDLIB_GUARD_JAVA: &str = r#"
import java.util.Arrays;
public class StdlibGuard {
  public static int check(String s, int[] arr) {
    Arrays.fill(arr, 0);
    return s.length();
  }
}
"#;
    let parsed = parse_java_source(STDLIB_GUARD_JAVA).expect("parse guard");
    let func = lift_java_method(&parsed, "check").expect("lift guard");
    assert_eq!(verify_func(&func), Ok(()));
    let hooks = hook_sequence(&func);
    assert!(
        hooks.iter().all(|id| !(570..=596).contains(id)),
        "stdlib calls never map to gameplay range: {hooks:?}"
    );
}
