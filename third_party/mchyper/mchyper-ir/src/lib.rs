//! A minimal typed IR skeleton for MC Hyper: SSA-style values, basic
//! blocks, and functions keyed by the structural shape hash of the method
//! they were lifted from. This is the contract the AOT crate consumes;
//! op semantics grow wave by wave, but the types are stable from day one.

pub mod call_census;
pub mod classfile;
pub mod inline_pass;
pub mod java_src;
pub mod lower;
pub mod pack_cache;
pub mod sha256;

pub use lower::{compute_ir_shape_hash, verify_func, IrError};
pub use mchyper_core::ShapeHash;

/// The type of an IR value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IrType {
    /// No value.
    #[default]
    Void,
    /// Boolean.
    Bool,
    /// 32-bit integer (Minecraft's workhorse coordinate/id type).
    I32,
    /// 64-bit integer.
    I64,
    /// 64-bit float.
    F64,
    /// An opaque reference/handle to a JVM-side object.
    Ref,
}

/// An SSA value identifier, unique within its function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct IrValue(u32);

impl IrValue {
    /// Creates a value id from a raw index.
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The raw index.
    pub const fn get(&self) -> u32 {
        self.0
    }
}

/// One IR operation. Variants carry their operands explicitly; an
/// instruction's result (if any) lives on [`IrInst`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrOp {
    /// A constant boolean.
    ConstBool(bool),
    /// A constant 32-bit integer.
    ConstI32(i32),
    /// `a + b` (32-bit, wrapping at the IR level).
    Add(IrValue, IrValue),
    /// `a - b` (32-bit).
    Sub(IrValue, IrValue),
    /// `a * b` (32-bit).
    Mul(IrValue, IrValue),
    /// `a == b`.
    Eq(IrValue, IrValue),
    /// Return the operand from the function.
    Ret(IrValue),
    /// The `index`-th function parameter (0-based, counting `this`).
    Param(u32),
    /// A constant 64-bit integer.
    ConstI64(i64),
    /// `a / b` (32-bit, wrapping at the IR level).
    Div(IrValue, IrValue),
    /// `a % b` (32-bit).
    Rem(IrValue, IrValue),
    /// `a != b`.
    Ne(IrValue, IrValue),
    /// `a < b`.
    Lt(IrValue, IrValue),
    /// `a <= b`.
    Le(IrValue, IrValue),
    /// `a > b`.
    Gt(IrValue, IrValue),
    /// `a >= b`.
    Ge(IrValue, IrValue),
    /// Unconditionally transfer to the named block.
    Jump(u32),
    /// Conditionally transfer to `then_block` or `else_block`.
    BranchIf {
        /// The boolean condition value.
        cond: IrValue,
        /// Block taken when `cond` is true.
        then_block: u32,
        /// Block taken when `cond` is false.
        else_block: u32,
    },
    /// Allocate a new growable list.
    ListNew,
    /// Append `elem` to `list`.
    ListPush {
        /// The list value.
        list: IrValue,
        /// The element value.
        elem: IrValue,
    },
    /// Test whether `list` contains `elem`.
    ListContains {
        /// The list value.
        list: IrValue,
        /// The element value.
        elem: IrValue,
    },
    /// Index of `elem` in `list`, or -1.
    ListIndexOf {
        /// The list value.
        list: IrValue,
        /// The element value.
        elem: IrValue,
    },
    /// Length of `list`.
    ListLen(IrValue),
    /// Call a host hook (2-arg maximum keeps `IrOp: Copy`).
    CallHost {
        /// Interned hook id (see `lower::hook_id`).
        hook_id: u32,
        /// First argument, if any.
        arg0: Option<IrValue>,
        /// Second argument, if any.
        arg1: Option<IrValue>,
    },
    /// Return with no value.
    RetVoid,
    /// `a & b` (32- or 64-bit via `inst.ty`).
    BitAnd(IrValue, IrValue),
    /// `a | b` (32- or 64-bit via `inst.ty`).
    BitOr(IrValue, IrValue),
    /// `a ^ b` (32- or 64-bit via `inst.ty`).
    BitXor(IrValue, IrValue),
    /// `a << b` (shift amount masked to 5/6 bits by result width).
    Shl(IrValue, IrValue),
    /// `a >> b` arithmetic right shift (sign-extending).
    Shr(IrValue, IrValue),
    /// `a >>> b` logical right shift (zero-extending).
    Ushr(IrValue, IrValue),
    /// `-a` (wrapping two's complement negation).
    Neg(IrValue),
    /// A constant IEEE-754 double, stored as its raw bit pattern so
    /// `IrOp` stays `Copy + Eq`.
    ConstF64(u64),
    /// `a + b` (IEEE-754 `f64`).
    FAdd(IrValue, IrValue),
    /// `a - b` (IEEE-754 `f64`).
    FSub(IrValue, IrValue),
    /// `a * b` (IEEE-754 `f64`).
    FMul(IrValue, IrValue),
    /// `a / b` (IEEE-754 `f64`).
    FDiv(IrValue, IrValue),
    /// `-a` (IEEE-754 `f64`).
    FNeg(IrValue),
    /// Sign-extend `i32` to `i64` (`i2l`).
    CastI32ToI64(IrValue),
    /// Narrow `i64` to low 32 bits (`l2i`).
    CastI64ToI32(IrValue),
    /// Convert signed `i32` to `f64` (`i2f` / `i2d`).
    CastI32ToF64(IrValue),
    /// Convert signed `i64` to `f64` (`l2f` / `l2d`).
    CastI64ToF64(IrValue),
    /// Saturating `f64` to signed `i32` (`f2i` / `d2i`, NaN -> 0).
    CastF64ToI32(IrValue),
    /// Saturating `f64` to signed `i64` (`f2l` / `d2l`, NaN -> 0).
    CastF64ToI64(IrValue),
    /// Truncate to signed byte and sign-extend (`i2b`).
    TruncByte(IrValue),
    /// Truncate to unsigned char and zero-extend (`i2c`).
    TruncChar(IrValue),
    /// Truncate to signed short and sign-extend (`i2s`).
    TruncShort(IrValue),
    /// Three-way comparison (`lcmp` / `fcmpl` / `fcmpg` / `dcmpl` /
    /// `dcmpg`): yields `I32` in `{-1, 0, 1}`. The boolean is the NaN
    /// result selector: `false` yields `-1` for NaN (`*cmpl`),
    /// `true` yields `1` (`*cmpg`).
    CmpThreeWay(IrValue, IrValue, bool),
    /// The null reference handle (`0`), typed `Ref` (`aconst_null`).
    ConstNull,
    /// Read a field from a heap object (`getfield`); `field_cp` is the
    /// exact constant-pool index in the defining class.
    GetField {
        /// The receiver object value.
        obj: IrValue,
        /// Constant-pool index of the field reference.
        field_cp: u16,
    },
    /// Write a field on a heap object (`putfield`).
    PutField {
        /// The receiver object value.
        obj: IrValue,
        /// The value to store.
        val: IrValue,
        /// Constant-pool index of the field reference.
        field_cp: u16,
    },
    /// Read a static field (`getstatic`).
    GetStatic {
        /// Constant-pool index of the field reference.
        field_cp: u16,
    },
    /// Write a static field (`putstatic`).
    PutStatic {
        /// The value to store.
        val: IrValue,
        /// Constant-pool index of the field reference.
        field_cp: u16,
    },
    /// A string constant (`ldc`/`ldc_w` on a `String` pool entry);
    /// typed `Ref`.
    ConstString {
        /// Constant-pool index of the `String` entry.
        cp_idx: u16,
    },
    /// Allocate an instance without running `<init>` (`new`); typed `Ref`.
    NewObj {
        /// Constant-pool index of the `Class` entry.
        class_cp: u16,
    },
    /// `arraylength`; typed `I32`.
    ArrayLen(IrValue),
    /// Element load (`iaload`..`saload`); result type follows `inst.ty`.
    ArrayGet {
        /// The array value.
        arr: IrValue,
        /// The index value.
        idx: IrValue,
    },
    /// Element store (`iastore`..`sastore`); typed `Void`.
    ArraySet {
        /// The array value.
        arr: IrValue,
        /// The index value.
        idx: IrValue,
        /// The value to store.
        val: IrValue,
    },
    /// Array allocation (`newarray`/`anewarray`); typed `Ref`.
    /// `elem_kind = 0` denotes a reference array (`anewarray`).
    NewArray {
        /// JVM `atype` byte, or `0` for a reference array.
        elem_kind: u8,
        /// The length value.
        len: IrValue,
    },
    /// A method call with at most three stack operands (receiver
    /// included) so `IrOp` stays `Copy`: `kind` is `0=static`,
    /// `1=virtual`, `2=special`, `3=interface`.
    InvokeMethod {
        /// Invocation kind: 0 static, 1 virtual, 2 special, 3 interface.
        kind: u8,
        /// Constant-pool index of the method reference.
        method_cp: u16,
        /// First operand (receiver for instance calls), if any.
        arg0: Option<IrValue>,
        /// Second operand, if any.
        arg1: Option<IrValue>,
        /// Third operand, if any.
        arg2: Option<IrValue>,
    },
}

/// One IR instruction: an optional SSA result, its type, and its operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrInst {
    /// The value this instruction defines, if any (`None` for `Ret`).
    pub result: Option<IrValue>,
    /// The result type (`Void` iff `result` is `None`).
    pub ty: IrType,
    /// The operation being performed.
    pub op: IrOp,
}

impl IrInst {
    /// Creates an instruction.
    pub const fn new(result: Option<IrValue>, ty: IrType, op: IrOp) -> Self {
        Self { result, ty, op }
    }
}

/// A basic block: a straight-line instruction sequence with an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrBlock {
    /// Block id, unique within its function.
    pub id: u32,
    /// Instructions in execution order.
    pub insts: Vec<IrInst>,
}

impl IrBlock {
    /// Creates an empty block.
    pub fn new(id: u32) -> Self {
        Self {
            id,
            insts: Vec::new(),
        }
    }
}

/// An IR function lifted from one structurally matched method. The
/// [`ShapeHash`] pins which original shape this function stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrFunc {
    /// Function name (diagnostics only; matching is by shape, never name).
    pub name: String,
    /// Return type.
    pub ret: IrType,
    /// Structural hash of the source method's shape.
    pub shape: ShapeHash,
    /// Basic blocks in layout order; block 0 is the entry block.
    pub blocks: Vec<IrBlock>,
    next_value: u32,
}

impl IrFunc {
    /// Creates an empty function with no blocks.
    pub fn new(name: impl Into<String>, ret: IrType, shape: ShapeHash) -> Self {
        Self {
            name: name.into(),
            ret,
            shape,
            blocks: Vec::new(),
            next_value: 0,
        }
    }

    /// Allocates the next SSA value id.
    pub fn alloc_value(&mut self) -> IrValue {
        let value = IrValue(self.next_value);
        self.next_value += 1;
        value
    }

    /// How many values have been allocated so far.
    pub const fn value_count(&self) -> u32 {
        self.next_value
    }

    /// Appends a new empty block and returns its id.
    pub fn add_block(&mut self) -> u32 {
        let id = u32::try_from(self.blocks.len()).unwrap_or(u32::MAX);
        self.blocks.push(IrBlock::new(id));
        id
    }

    /// Appends an instruction to the named block. Returns `false` (and
    /// changes nothing) when no block has that id.
    pub fn push_inst(&mut self, block_id: u32, inst: IrInst) -> bool {
        match self.blocks.iter_mut().find(|b| b.id == block_id) {
            Some(block) => {
                block.insts.push(inst);
                true
            }
            None => false,
        }
    }

    /// Total instruction count across all blocks.
    pub fn inst_count(&self) -> usize {
        self.blocks.iter().map(|b| b.insts.len()).sum()
    }

    /// Verifies strict SSA/CFG invariants for this function.
    pub fn verify(&self) -> Result<(), IrError> {
        crate::lower::verify_func(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_func() -> IrFunc {
        let mut func = IrFunc::new("add", IrType::I32, ShapeHash::new([9; 8]));
        let entry = func.add_block();
        let a = func.alloc_value();
        let b = func.alloc_value();
        let sum = func.alloc_value();
        assert!(func.push_inst(entry, IrInst::new(Some(a), IrType::I32, IrOp::ConstI32(2))));
        assert!(func.push_inst(entry, IrInst::new(Some(b), IrType::I32, IrOp::ConstI32(3))));
        assert!(func.push_inst(entry, IrInst::new(Some(sum), IrType::I32, IrOp::Add(a, b))));
        assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(sum))));
        func
    }

    #[test]
    fn func_allocates_monotonic_value_ids() {
        let func = sample_func();
        assert_eq!(func.value_count(), 3);
        assert_eq!(func.blocks[0].insts[2].result, Some(IrValue::new(2)));
    }

    #[test]
    fn func_counts_blocks_and_instructions() {
        let func = sample_func();
        assert_eq!(func.blocks.len(), 1);
        assert_eq!(func.blocks[0].id, 0);
        assert_eq!(func.inst_count(), 4);
        assert_eq!(func.ret, IrType::I32);
        assert_eq!(func.shape, ShapeHash::new([9; 8]));
    }

    #[test]
    fn push_inst_to_unknown_block_is_rejected_without_mutation() {
        let mut func = sample_func();
        let before = func.inst_count();
        assert!(!func.push_inst(
            99,
            IrInst::new(None, IrType::Void, IrOp::Ret(IrValue::new(0)))
        ));
        assert_eq!(func.inst_count(), before);
    }

    #[test]
    fn op_and_type_equality_is_structural() {
        assert_eq!(
            IrOp::Add(IrValue::new(1), IrValue::new(2)),
            IrOp::Add(IrValue::new(1), IrValue::new(2))
        );
        assert_ne!(IrType::I32, IrType::I64);
        assert_eq!(IrType::default(), IrType::Void);
    }
}
