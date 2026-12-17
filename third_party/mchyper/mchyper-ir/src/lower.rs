//! Verification, structural shape hashing, and host-hook interning for
//! the unified typed SSA IR. Both frontends (`classfile` and `java_src`)
//! lower into this exact representation and are checked here.

use std::collections::HashSet;
use std::fmt;

use crate::{IrFunc, IrOp, IrType, IrValue, ShapeHash};

/// Why a function failed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrError {
    /// The function has no blocks.
    EmptyFunction,
    /// A block contains no instructions.
    EmptyBlock(u32),
    /// A block's last instruction is not a terminator.
    UnterminatedBlock(u32),
    /// A terminator appears before the end of a block.
    TerminatorNotLast(u32),
    /// An SSA value is used before it is defined.
    UndefinedValue {
        /// The offending value.
        value: IrValue,
        /// The block containing the use.
        block: u32,
    },
    /// The same SSA value is defined twice.
    DuplicateValue(IrValue),
    /// A jump/branch targets a block that does not exist.
    InvalidJumpTarget {
        /// The block containing the transfer.
        block: u32,
        /// The missing target block id.
        target: u32,
    },
    /// Two blocks share an id.
    DuplicateBlock(u32),
}

impl fmt::Display for IrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFunction => write!(f, "function has no blocks"),
            Self::EmptyBlock(id) => write!(f, "block {id} is empty"),
            Self::UnterminatedBlock(id) => write!(f, "block {id} has no terminator"),
            Self::TerminatorNotLast(id) => {
                write!(f, "block {id} has a terminator before its end")
            }
            Self::UndefinedValue { value, block } => {
                write!(f, "value {} used before definition in block {block}", value.get())
            }
            Self::DuplicateValue(v) => write!(f, "value {} defined twice", v.get()),
            Self::InvalidJumpTarget { block, target } => {
                write!(f, "block {block} jumps to missing block {target}")
            }
            Self::DuplicateBlock(id) => write!(f, "block {id} defined twice"),
        }
    }
}

impl std::error::Error for IrError {}

/// Operands read by an operation (constants and params read none).
pub(crate) fn operands(op: &IrOp) -> Vec<IrValue> {
    match *op {
        IrOp::ConstBool(_)
        | IrOp::ConstI32(_)
        | IrOp::ConstI64(_)
        | IrOp::Param(_)
        | IrOp::Jump(_)
        | IrOp::ListNew
        | IrOp::RetVoid
        | IrOp::ConstNull
        | IrOp::ConstString { .. }
        | IrOp::NewObj { .. }
        | IrOp::GetStatic { .. }
        | IrOp::ConstF64(_) => Vec::new(),
        IrOp::Add(a, b)
        | IrOp::Sub(a, b)
        | IrOp::Mul(a, b)
        | IrOp::Div(a, b)
        | IrOp::Rem(a, b)
        | IrOp::Eq(a, b)
        | IrOp::Ne(a, b)
        | IrOp::Lt(a, b)
        | IrOp::Le(a, b)
        | IrOp::Gt(a, b)
        | IrOp::Ge(a, b)
        | IrOp::BitAnd(a, b)
        | IrOp::BitOr(a, b)
        | IrOp::BitXor(a, b)
        | IrOp::Shl(a, b)
        | IrOp::Shr(a, b)
        | IrOp::Ushr(a, b)
        | IrOp::FAdd(a, b)
        | IrOp::FSub(a, b)
        | IrOp::FMul(a, b)
        | IrOp::FDiv(a, b)
        | IrOp::CmpThreeWay(a, b, _) => vec![a, b],
        IrOp::ArrayLen(a)
        | IrOp::ListLen(a)
        | IrOp::Ret(a)
        | IrOp::Neg(a)
        | IrOp::FNeg(a)
        | IrOp::CastI32ToI64(a)
        | IrOp::CastI64ToI32(a)
        | IrOp::CastI32ToF64(a)
        | IrOp::CastI64ToF64(a)
        | IrOp::CastF64ToI32(a)
        | IrOp::CastF64ToI64(a)
        | IrOp::TruncByte(a)
        | IrOp::TruncChar(a)
        | IrOp::TruncShort(a) => vec![a],
        IrOp::GetField { obj, .. } | IrOp::PutStatic { val: obj, .. } => vec![obj],
        IrOp::PutField { obj, val, .. } => vec![obj, val],
        IrOp::ArrayGet { arr, idx } => vec![arr, idx],
        IrOp::ArraySet { arr, idx, val } => vec![arr, idx, val],
        IrOp::NewArray { len, .. } => vec![len],
        IrOp::InvokeMethod { arg0, arg1, arg2, .. } => {
            let mut out = Vec::new();
            if let Some(v) = arg0 {
                out.push(v);
            }
            if let Some(v) = arg1 {
                out.push(v);
            }
            if let Some(v) = arg2 {
                out.push(v);
            }
            out
        }
        IrOp::BranchIf { cond, .. } => vec![cond],
        IrOp::ListPush { list, elem }
        | IrOp::ListContains { list, elem }
        | IrOp::ListIndexOf { list, elem } => vec![list, elem],
        IrOp::CallHost { arg0, arg1, .. } => {
            let mut out = Vec::new();
            if let Some(v) = arg0 {
                out.push(v);
            }
            if let Some(v) = arg1 {
                out.push(v);
            }
            out
        }
    }
}

fn is_terminator(op: &IrOp) -> bool {
    matches!(op, IrOp::Ret(_) | IrOp::RetVoid | IrOp::Jump(_) | IrOp::BranchIf { .. })
}

/// Verifies strict SSA/CFG form: non-empty blocks, every operand defined
/// before use in layout order (a `Param` instruction counts as its
/// result's definition), every transfer targets an existing block, and
/// every block ends with exactly one terminator.
pub fn verify_func(func: &IrFunc) -> Result<(), IrError> {
    if func.blocks.is_empty() {
        return Err(IrError::EmptyFunction);
    }
    let mut block_ids: HashSet<u32> = HashSet::new();
    for block in &func.blocks {
        if !block_ids.insert(block.id) {
            return Err(IrError::DuplicateBlock(block.id));
        }
    }
    let mut defined: HashSet<IrValue> = HashSet::new();
    for block in &func.blocks {
        if block.insts.is_empty() {
            return Err(IrError::EmptyBlock(block.id));
        }
        let last = block.insts.len() - 1;
        for (idx, inst) in block.insts.iter().enumerate() {
            for operand in operands(&inst.op) {
                if !defined.contains(&operand) {
                    return Err(IrError::UndefinedValue {
                        value: operand,
                        block: block.id,
                    });
                }
            }
            match inst.op {
                IrOp::Jump(target) => {
                    if !block_ids.contains(&target) {
                        return Err(IrError::InvalidJumpTarget {
                            block: block.id,
                            target,
                        });
                    }
                }
                IrOp::BranchIf {
                    then_block,
                    else_block,
                    ..
                } => {
                    for target in [then_block, else_block] {
                        if !block_ids.contains(&target) {
                            return Err(IrError::InvalidJumpTarget {
                                block: block.id,
                                target,
                            });
                        }
                    }
                }
                _ => {}
            }
            if let Some(result) = inst.result
                && !defined.insert(result)
            {
                return Err(IrError::DuplicateValue(result));
            }
            if is_terminator(&inst.op) && idx != last {
                return Err(IrError::TerminatorNotLast(block.id));
            }
        }
        if !is_terminator(&block.insts[last].op) {
            return Err(IrError::UnterminatedBlock(block.id));
        }
    }
    Ok(())
}

/// FNV-1a 32-bit hash of a host-hook name (deterministic across runs).
pub fn hook_id(name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn fnv_byte(hash: &mut u64, byte: u8) {
    *hash ^= u64::from(byte);
    *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
}

fn fnv_u64(hash: &mut u64, value: u64) {
    let mut v = value;
    for _ in 0..8 {
        fnv_byte(hash, (v & 0xff) as u8);
        v >>= 8;
    }
}

fn type_tag(ty: IrType) -> u64 {
    match ty {
        IrType::Void => 0,
        IrType::Bool => 1,
        IrType::I32 => 2,
        IrType::I64 => 3,
        IrType::F64 => 4,
        IrType::Ref => 5,
    }
}

fn op_tag(op: &IrOp) -> (u64, u64, [u64; 2]) {
    // (tag, scalar payload, transfer targets)
    match *op {
        IrOp::ConstBool(_) => (1, 0, [0, 0]),
        IrOp::ConstI32(_) => (2, 0, [0, 0]),
        IrOp::Add(..) => (3, 0, [0, 0]),
        IrOp::Sub(..) => (4, 0, [0, 0]),
        IrOp::Mul(..) => (5, 0, [0, 0]),
        IrOp::Eq(..) => (6, 0, [0, 0]),
        IrOp::Ret(..) => (7, 0, [0, 0]),
        IrOp::Param(index) => (8, u64::from(index), [0, 0]),
        IrOp::ConstI64(_) => (9, 0, [0, 0]),
        IrOp::Div(..) => (10, 0, [0, 0]),
        IrOp::Rem(..) => (11, 0, [0, 0]),
        IrOp::Ne(..) => (12, 0, [0, 0]),
        IrOp::Lt(..) => (13, 0, [0, 0]),
        IrOp::Le(..) => (14, 0, [0, 0]),
        IrOp::Gt(..) => (15, 0, [0, 0]),
        IrOp::Ge(..) => (16, 0, [0, 0]),
        IrOp::Jump(target) => (17, 0, [u64::from(target), 0]),
        IrOp::BranchIf {
            then_block,
            else_block,
            ..
        } => (18, 0, [u64::from(then_block), u64::from(else_block)]),
        IrOp::ListNew => (19, 0, [0, 0]),
        IrOp::ListPush { .. } => (20, 0, [0, 0]),
        IrOp::ListContains { .. } => (21, 0, [0, 0]),
        IrOp::ListIndexOf { .. } => (22, 0, [0, 0]),
        IrOp::ListLen(_) => (23, 0, [0, 0]),
        IrOp::CallHost { hook_id, .. } => (24, u64::from(hook_id), [0, 0]),
        IrOp::RetVoid => (25, 0, [0, 0]),
        IrOp::BitAnd(..) => (26, 0, [0, 0]),
        IrOp::BitOr(..) => (27, 0, [0, 0]),
        IrOp::BitXor(..) => (28, 0, [0, 0]),
        IrOp::Shl(..) => (29, 0, [0, 0]),
        IrOp::Shr(..) => (30, 0, [0, 0]),
        IrOp::Ushr(..) => (31, 0, [0, 0]),
        IrOp::Neg(..) => (32, 0, [0, 0]),
        IrOp::ConstF64(_) => (33, 0, [0, 0]),
        IrOp::FAdd(..) => (34, 0, [0, 0]),
        IrOp::FSub(..) => (35, 0, [0, 0]),
        IrOp::FMul(..) => (36, 0, [0, 0]),
        IrOp::FDiv(..) => (37, 0, [0, 0]),
        IrOp::FNeg(..) => (38, 0, [0, 0]),
        IrOp::CastI32ToI64(..) => (39, 0, [0, 0]),
        IrOp::CastI64ToI32(..) => (40, 0, [0, 0]),
        IrOp::CastI32ToF64(..) => (41, 0, [0, 0]),
        IrOp::CastI64ToF64(..) => (42, 0, [0, 0]),
        IrOp::CastF64ToI32(..) => (43, 0, [0, 0]),
        IrOp::CastF64ToI64(..) => (44, 0, [0, 0]),
        IrOp::TruncByte(..) => (45, 0, [0, 0]),
        IrOp::TruncChar(..) => (46, 0, [0, 0]),
        IrOp::TruncShort(..) => (47, 0, [0, 0]),
        IrOp::CmpThreeWay(_, _, nan_greater) => (48, u64::from(nan_greater), [0, 0]),
        IrOp::ConstNull => (49, 0, [0, 0]),
        IrOp::GetField { field_cp, .. } => (50, u64::from(field_cp), [0, 0]),
        IrOp::PutField { field_cp, .. } => (51, u64::from(field_cp), [0, 0]),
        IrOp::GetStatic { field_cp } => (52, u64::from(field_cp), [0, 0]),
        IrOp::PutStatic { field_cp, .. } => (53, u64::from(field_cp), [0, 0]),
        IrOp::ConstString { cp_idx } => (54, u64::from(cp_idx), [0, 0]),
        IrOp::NewObj { class_cp } => (55, u64::from(class_cp), [0, 0]),
        IrOp::ArrayLen(..) => (56, 0, [0, 0]),
        IrOp::ArrayGet { .. } => (57, 0, [0, 0]),
        IrOp::ArraySet { .. } => (58, 0, [0, 0]),
        IrOp::NewArray { elem_kind, .. } => (59, u64::from(elem_kind), [0, 0]),
        IrOp::InvokeMethod { kind, method_cp, .. } => {
            (60, (u64::from(kind) << 16) | u64::from(method_cp), [0, 0])
        }
    }
}

/// Deterministic 64-bit FNV-1a structural hash over block/op topology
/// and result types. Independent of the function name and of literal
/// constant-pool layout. Non-empty functions never hash to
/// [`ShapeHash::ZERO`].
pub fn compute_ir_shape_hash(func: &IrFunc) -> ShapeHash {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    fnv_u64(&mut hash, type_tag(func.ret));
    fnv_u64(&mut hash, func.blocks.len() as u64);
    // Map each value to the global ordinal of its defining instruction
    // so operand topology contributes without depending on the raw
    // allocation ids a particular frontend happened to emit first.
    let mut def_ordinal: std::collections::HashMap<IrValue, u64> = std::collections::HashMap::new();
    let mut ordinal: u64 = 0;
    for block in &func.blocks {
        fnv_u64(&mut hash, u64::from(block.id));
        fnv_u64(&mut hash, block.insts.len() as u64);
        for inst in &block.insts {
            if let Some(result) = inst.result {
                def_ordinal.entry(result).or_insert(ordinal);
            }
            let (tag, payload, targets) = op_tag(&inst.op);
            fnv_u64(&mut hash, tag);
            fnv_u64(&mut hash, payload);
            fnv_u64(&mut hash, type_tag(inst.ty));
            for target in targets {
                fnv_u64(&mut hash, target);
            }
            for operand in operands(&inst.op) {
                fnv_u64(&mut hash, def_ordinal.get(&operand).copied().unwrap_or(u64::MAX));
            }
            ordinal += 1;
        }
    }
    if func.inst_count() > 0 && hash == 0 {
        hash = 0x9e37_79b9_7f4a_7c15;
    }
    ShapeHash::new(hash.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IrInst, IrType};

    #[test]
    fn hook_id_is_deterministic_and_name_sensitive() {
        assert_eq!(hook_id("add"), hook_id("add"));
        assert_ne!(hook_id("add"), hook_id("contains"));
    }

    #[test]
    fn verifier_rejects_use_before_def_and_bad_jumps() {
        let mut func = IrFunc::new("bad", IrType::I32, ShapeHash::new([1; 8]));
        let entry = func.add_block();
        let out = func.alloc_value();
        func.push_inst(
            entry,
            IrInst::new(Some(out), IrType::I32, IrOp::Add(IrValue::new(9), IrValue::new(9))),
        );
        func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(out)));
        assert!(matches!(verify_func(&func), Err(IrError::UndefinedValue { .. })));

        let mut func = IrFunc::new("bad2", IrType::Void, ShapeHash::new([1; 8]));
        let entry = func.add_block();
        func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Jump(99)));
        assert!(matches!(
            verify_func(&func),
            Err(IrError::InvalidJumpTarget { .. })
        ));
    }
}
