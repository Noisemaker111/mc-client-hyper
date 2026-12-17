//! Dual-frontend parity proof: the same powered fluid-machine tick logic
//! written as `.java` source and as a deterministic synthetic `.class`
//! (zero JDK dependency) lifts to the exact same canonical `CallHost`
//! hook ids (`541..=563`, matching `mchyper-jvmrt::energy_fluid_thunks`).

use std::collections::HashSet;

use mchyper_ir::classfile::{lift_class_method, parse_class};
use mchyper_ir::java_src::{
    lift_java_method, parse_java_source, HOOK_HASHMAP_PUT, HOOK_HASHSET_ADD, HOOK_STRING_LENGTH,
};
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

const MACHINE_JAVA: &str = r#"
public class PoweredFluidMachine {
  public static int tick(Level level, BlockPos pos, BlockPos outPos, Object fluidStack, BlockEntity be) {
    int signal = level.getBestNeighborSignal(pos);
    if (signal <= 0) {
      return 0;
    }
    IEnergyStorage energy = level.getEnergyHandler(pos);
    int stored = energy.getEnergyStored();
    int pulled = energy.extractEnergy(200, false);
    int pushed = energy.receiveEnergy(50, false);
    IFluidHandler tank = level.getFluidHandler(outPos);
    int amount = tank.getFluidAmount();
    Object drained = tank.drain(100, false);
    int filled = tank.fill(fluidStack, false);
    be.setChanged();
    return stored + pulled + pushed + amount + filled;
  }
}
"#;

const ALIAS_JAVA: &str = r#"
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;

public class EnergyFluidAliases {
  public static int checkAll(Level level, BlockPos pos, Object fluid, BlockEntity be, int[] buf) {
    IEnergyStorage e = level.getEnergyCapability(pos);
    int cap = e.getMaxEnergyStored();
    IFluidHandler f = level.getFluidCapability(pos);
    int fid = f.getFluidId();
    int filled = f.fillFluid(fluid, false);
    Object drained = f.drainFluid(25, false);
    int sig1 = level.getSignal(pos);
    int sig2 = level.getRedstoneSignal(pos);
    int prev = level.setRedstoneSignal(pos, 12);
    be.markDirty();
    int v1 = be.getDirtyVersion();
    int v2 = be.getStateVersion();
    Arrays.fill(buf, 0);
    HashSet<Object> seen = new HashSet<>();
    seen.add(fluid);
    HashMap<Object, Object> m = new HashMap<>();
    m.put(pos, fluid);
    String s = "ok";
    int slen = s.length();
    return cap + fid + filled + sig1 + sig2 + prev + v1 + v2 + slen;
  }
}
"#;

const REQUIRED_TICK_HOOKS: [u32; 10] = [541, 542, 544, 545, 551, 553, 554, 555, 560, 562];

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
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&0u16.to_be_bytes()); // fields
    out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
    for (name_idx, desc_idx, body) in methods {
        out.extend_from_slice(&0x0009u16.to_be_bytes()); // public static
        out.extend_from_slice(&u2(*name_idx));
        out.extend_from_slice(&u2(*desc_idx));
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&u2(code_idx));
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&0u16.to_be_bytes()); // class attributes
    out
}

/// Builds `PoweredFluidMachine.tick(Lplat/Level;Lplat/BlockPos;Lplat/BlockPos;Ljava/lang/Object;Lplat/BlockEntity;)I`
/// mirroring `MACHINE_JAVA` statement-for-statement.
fn build_machine_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("PoweredFluidMachine");
    let super_idx = cp.class("java/lang/Object");
    let get_sig = cp.member_ref(
        10,
        "plat/Level",
        "getBestNeighborSignal",
        "(Lplat/BlockPos;)I",
    );
    let get_energy = cp.member_ref(
        10,
        "plat/Level",
        "getEnergyHandler",
        "(Lplat/BlockPos;)Lplat/IEnergyStorage;",
    );
    let get_stored = cp.member_ref(10, "plat/IEnergyStorage", "getEnergyStored", "()I");
    let extract_energy = cp.member_ref(10, "plat/IEnergyStorage", "extractEnergy", "(IZ)I");
    let receive_energy = cp.member_ref(10, "plat/IEnergyStorage", "receiveEnergy", "(IZ)I");
    let get_fluid = cp.member_ref(
        10,
        "plat/Level",
        "getFluidHandler",
        "(Lplat/BlockPos;)Lplat/IFluidHandler;",
    );
    let get_amount = cp.member_ref(10, "plat/IFluidHandler", "getFluidAmount", "()I");
    let drain = cp.member_ref(
        10,
        "plat/IFluidHandler",
        "drain",
        "(IZ)Ljava/lang/Object;",
    );
    let fill = cp.member_ref(
        10,
        "plat/IFluidHandler",
        "fill",
        "(Ljava/lang/Object;Z)I",
    );
    let set_changed = cp.member_ref(10, "plat/BlockEntity", "setChanged", "()V");
    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("tick");
    let desc_idx = cp.utf8(
        "(Lplat/Level;Lplat/BlockPos;Lplat/BlockPos;Ljava/lang/Object;Lplat/BlockEntity;)I",
    );

    let mut c: Vec<u8> = Vec::new();
    // 0: int signal = level.getBestNeighborSignal(pos);
    c.extend_from_slice(&[0x2a, 0x2b, 0xb6]); // aload_0; aload_1; invokevirtual
    c.extend_from_slice(&u2(get_sig));
    c.extend_from_slice(&[0x36, 5]); // istore 5 (signal)
    // 7: if (signal <= 0) return 0;
    c.extend_from_slice(&[0x15, 5]); // iload 5
    c.extend_from_slice(&[0x9d, 0x00, 0x05]); // ifgt +5 (to pc 14)
    c.push(0x03); // iconst_0
    c.push(0xac); // ireturn
    // 14: IEnergyStorage energy = level.getEnergyHandler(pos);
    c.extend_from_slice(&[0x2a, 0x2b, 0xb6]);
    c.extend_from_slice(&u2(get_energy));
    c.extend_from_slice(&[0x3a, 6]); // astore 6 (energy)
    // int stored = energy.getEnergyStored();
    c.extend_from_slice(&[0x19, 6, 0xb6]);
    c.extend_from_slice(&u2(get_stored));
    c.extend_from_slice(&[0x36, 7]); // istore 7 (stored)
    // int pulled = energy.extractEnergy(200, false);
    c.extend_from_slice(&[0x19, 6, 0x11, 0x00, 0xc8, 0x03, 0xb6]);
    c.extend_from_slice(&u2(extract_energy));
    c.extend_from_slice(&[0x36, 8]); // istore 8 (pulled)
    // int pushed = energy.receiveEnergy(50, false);
    c.extend_from_slice(&[0x19, 6, 0x10, 50, 0x03, 0xb6]);
    c.extend_from_slice(&u2(receive_energy));
    c.extend_from_slice(&[0x36, 9]); // istore 9 (pushed)
    // IFluidHandler tank = level.getFluidHandler(outPos);
    c.extend_from_slice(&[0x2a, 0x2c, 0xb6]); // aload_0; aload_2; invokevirtual
    c.extend_from_slice(&u2(get_fluid));
    c.extend_from_slice(&[0x3a, 10]); // astore 10 (tank)
    // int amount = tank.getFluidAmount();
    c.extend_from_slice(&[0x19, 10, 0xb6]);
    c.extend_from_slice(&u2(get_amount));
    c.extend_from_slice(&[0x36, 11]); // istore 11 (amount)
    // Object drained = tank.drain(100, false);
    c.extend_from_slice(&[0x19, 10, 0x10, 100, 0x03, 0xb6]);
    c.extend_from_slice(&u2(drain));
    c.extend_from_slice(&[0x3a, 12]); // astore 12 (drained)
    // int filled = tank.fill(fluidStack, false);
    c.extend_from_slice(&[0x19, 10, 0x2d, 0x03, 0xb6]); // aload 10; aload_3; iconst_0
    c.extend_from_slice(&u2(fill));
    c.extend_from_slice(&[0x36, 13]); // istore 13 (filled)
    // be.setChanged();
    c.extend_from_slice(&[0x19, 4, 0xb6]);
    c.extend_from_slice(&u2(set_changed));
    // return stored + pulled + pushed + amount + filled;
    c.extend_from_slice(&[0x15, 7, 0x15, 8, 0x60, 0x15, 9, 0x60, 0x15, 11, 0x60, 0x15, 13, 0x60]);
    c.push(0xac); // ireturn

    let body = code_attribute(&c, 14);
    assemble_class(cp, this_idx, super_idx, code_idx, &[(name_idx, desc_idx, body)])
}

/// Builds `EnergyFluidAliases.checkAll(...)I` exercising every remaining
/// canonical alias (`541..=563`) plus `java/util/Arrays.fill` guard.
fn build_alias_class() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let this_idx = cp.class("EnergyFluidAliases");
    let super_idx = cp.class("java/lang/Object");
    let get_ecap = cp.member_ref(
        10,
        "plat/Level",
        "getEnergyCapability",
        "(Lplat/BlockPos;)Lplat/IEnergyStorage;",
    );
    let get_max = cp.member_ref(10, "plat/IEnergyStorage", "getMaxEnergyStored", "()I");
    let get_fcap = cp.member_ref(
        10,
        "plat/Level",
        "getFluidCapability",
        "(Lplat/BlockPos;)Lplat/IFluidHandler;",
    );
    let get_fid = cp.member_ref(10, "plat/IFluidHandler", "getFluidId", "()I");
    let fill_fluid = cp.member_ref(
        10,
        "plat/IFluidHandler",
        "fillFluid",
        "(Ljava/lang/Object;Z)I",
    );
    let drain_fluid = cp.member_ref(
        10,
        "plat/IFluidHandler",
        "drainFluid",
        "(IZ)Ljava/lang/Object;",
    );
    let get_sig = cp.member_ref(10, "plat/Level", "getSignal", "(Lplat/BlockPos;)I");
    let get_rs = cp.member_ref(10, "plat/Level", "getRedstoneSignal", "(Lplat/BlockPos;)I");
    let set_rs = cp.member_ref(10, "plat/Level", "setRedstoneSignal", "(Lplat/BlockPos;I)I");
    let mark_dirty = cp.member_ref(10, "plat/BlockEntity", "markDirty", "()V");
    let get_dv = cp.member_ref(10, "plat/BlockEntity", "getDirtyVersion", "()I");
    let get_sv = cp.member_ref(10, "plat/BlockEntity", "getStateVersion", "()I");
    let arrays_fill = cp.member_ref(10, "java/util/Arrays", "fill", "([II)V");
    let code_idx = cp.utf8("Code");
    let name_idx = cp.utf8("checkAll");
    let desc_idx = cp.utf8(
        "(Lplat/Level;Lplat/BlockPos;Ljava/lang/Object;Lplat/BlockEntity;[I)I",
    );

    let mut c: Vec<u8> = Vec::new();
    // IEnergyStorage e = level.getEnergyCapability(pos); int cap = e.getMaxEnergyStored();
    c.extend_from_slice(&[0x2a, 0x2b, 0xb6]);
    c.extend_from_slice(&u2(get_ecap));
    c.extend_from_slice(&[0xb6]);
    c.extend_from_slice(&u2(get_max));
    c.extend_from_slice(&[0x36, 5]); // cap
    // IFluidHandler f = level.getFluidCapability(pos);
    c.extend_from_slice(&[0x2a, 0x2b, 0xb6]);
    c.extend_from_slice(&u2(get_fcap));
    c.extend_from_slice(&[0x3a, 6]); // f
    // int fid = f.getFluidId();
    c.extend_from_slice(&[0x19, 6, 0xb6]);
    c.extend_from_slice(&u2(get_fid));
    c.extend_from_slice(&[0x36, 7]);
    // int filled = f.fillFluid(fluid, false);
    c.extend_from_slice(&[0x19, 6, 0x2c, 0x03, 0xb6]);
    c.extend_from_slice(&u2(fill_fluid));
    c.extend_from_slice(&[0x36, 8]);
    // Object drained = f.drainFluid(25, false);
    c.extend_from_slice(&[0x19, 6, 0x10, 25, 0x03, 0xb6]);
    c.extend_from_slice(&u2(drain_fluid));
    c.push(0x57); // pop
    // int sig1 = level.getSignal(pos); int sig2 = level.getRedstoneSignal(pos);
    c.extend_from_slice(&[0x2a, 0x2b, 0xb6]);
    c.extend_from_slice(&u2(get_sig));
    c.extend_from_slice(&[0x36, 9]);
    c.extend_from_slice(&[0x2a, 0x2b, 0xb6]);
    c.extend_from_slice(&u2(get_rs));
    c.extend_from_slice(&[0x36, 10]);
    // int prev = level.setRedstoneSignal(pos, 12);
    c.extend_from_slice(&[0x2a, 0x2b, 0x10, 12, 0xb6]);
    c.extend_from_slice(&u2(set_rs));
    c.extend_from_slice(&[0x36, 11]);
    // be.markDirty(); int v1 = be.getDirtyVersion(); int v2 = be.getStateVersion();
    c.extend_from_slice(&[0x19, 3, 0xb6]);
    c.extend_from_slice(&u2(mark_dirty));
    c.extend_from_slice(&[0x19, 3, 0xb6]);
    c.extend_from_slice(&u2(get_dv));
    c.extend_from_slice(&[0x36, 12]);
    c.extend_from_slice(&[0x19, 3, 0xb6]);
    c.extend_from_slice(&u2(get_sv));
    c.extend_from_slice(&[0x36, 13]);
    // Arrays.fill(buf, 0);
    c.extend_from_slice(&[0x19, 4, 0x03, 0xb8]);
    c.extend_from_slice(&u2(arrays_fill));
    // return cap + fid + filled + sig1 + sig2 + prev + v1 + v2;
    c.extend_from_slice(&[
        0x15, 5, 0x15, 7, 0x60, 0x15, 8, 0x60, 0x15, 9, 0x60, 0x15, 10, 0x60, 0x15, 11, 0x60,
        0x15, 12, 0x60, 0x15, 13, 0x60, 0xac,
    ]);

    let body = code_attribute(&c, 14);
    assemble_class(cp, this_idx, super_idx, code_idx, &[(name_idx, desc_idx, body)])
}

#[test]
fn java_and_class_frontends_emit_identical_energy_fluid_redstone_hooks() {
    let parsed_src = parse_java_source(MACHINE_JAVA).expect("parse MACHINE_JAVA");
    let java_func = lift_java_method(&parsed_src, "tick").expect("lift java tick");
    assert_eq!(verify_func(&java_func), Ok(()), "java tick verifies");
    assert!(!java_func.shape.is_zero(), "java tick non-zero shape");

    let parsed_class = parse_class(&build_machine_class()).expect("parse synthetic machine class");
    let class_func = lift_class_method(&parsed_class, "tick").expect("lift class tick");
    assert_eq!(verify_func(&class_func), Ok(()), "class tick verifies");
    assert!(!class_func.shape.is_zero(), "class tick non-zero shape");

    let java_hooks = hook_ids(&java_func);
    let class_hooks = hook_ids(&class_func);
    let expected: HashSet<u32> = REQUIRED_TICK_HOOKS.into_iter().collect();

    let java_canon: HashSet<u32> = java_hooks
        .iter()
        .copied()
        .filter(|id| (540..=563).contains(id))
        .collect();
    let class_canon: HashSet<u32> = class_hooks
        .iter()
        .copied()
        .filter(|id| (540..=563).contains(id))
        .collect();

    assert_eq!(java_canon, expected, "java canonical energy/fluid/redstone hooks");
    assert_eq!(class_canon, expected, "class canonical energy/fluid/redstone hooks");
    assert_eq!(java_canon, class_canon, "exact dual-frontend parity on 540..=563");
}

#[test]
fn canonical_aliases_and_stdlib_backcompat_guards_hold() {
    let parsed_src = parse_java_source(ALIAS_JAVA).expect("parse ALIAS_JAVA");
    let java_func = lift_java_method(&parsed_src, "checkAll").expect("lift java checkAll");
    assert_eq!(verify_func(&java_func), Ok(()), "java checkAll verifies");
    assert!(!java_func.shape.is_zero(), "java checkAll non-zero shape");

    let parsed_class = parse_class(&build_alias_class()).expect("parse synthetic alias class");
    let class_func = lift_class_method(&parsed_class, "checkAll").expect("lift class checkAll");
    assert_eq!(verify_func(&class_func), Ok(()), "class checkAll verifies");
    assert!(!class_func.shape.is_zero(), "class checkAll non-zero shape");

    let java_hooks = hook_ids(&java_func);
    let class_hooks = hook_ids(&class_func);

    let expected_aliases: HashSet<u32> =
        [541, 543, 551, 552, 554, 555, 560, 561, 562, 563]
            .into_iter()
            .collect();
    let java_canon: HashSet<u32> = java_hooks
        .iter()
        .copied()
        .filter(|id| (540..=563).contains(id))
        .collect();
    let class_canon: HashSet<u32> = class_hooks
        .iter()
        .copied()
        .filter(|id| (540..=563).contains(id))
        .collect();
    assert_eq!(java_canon, expected_aliases, "java alias hooks");
    assert_eq!(class_canon, expected_aliases, "class alias hooks");

    // Back-compat guard: stdlib hooks stay on their canonical stdlib IDs.
    assert!(java_hooks.contains(&HOOK_HASHSET_ADD), "HashSet.add stays 511");
    assert!(java_hooks.contains(&HOOK_HASHMAP_PUT), "HashMap.put stays 331");
    assert!(java_hooks.contains(&HOOK_STRING_LENGTH), "String.length stays 501");

    // Static Arrays.fill must NOT be hijacked into 554 when no fluid calls are present.
    const ARRAYS_FILL_ONLY: &str = r#"
import java.util.Arrays;
public class ArraysGuard {
  public static void zero(int[] buf) {
    Arrays.fill(buf, 0);
  }
}
"#;
    let parsed_guard = parse_java_source(ARRAYS_FILL_ONLY).expect("parse ArraysGuard");
    let guard_func = lift_java_method(&parsed_guard, "zero").expect("lift ArraysGuard.zero");
    assert_eq!(verify_func(&guard_func), Ok(()));
    let guard_hooks = hook_ids(&guard_func);
    assert!(
        !guard_hooks.contains(&554),
        "Arrays.fill must not lower to fluid fill 554: {guard_hooks:?}"
    );
}
