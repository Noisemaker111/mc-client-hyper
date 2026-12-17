//! The ahead-of-time compiler contract for MC Hyper: a [`CompileUnit`]
//! goes in, a [`CompileResult`] comes out. The contract is fail-closed —
//! anything the compiler cannot prove safe is `Rejected` with a reason,
//! and the caller falls back to stock bytecode. This wave ships a
//! counting compiler that exercises the contract end to end; real
//! lowering lands in later waves behind the same trait.

pub mod cached_executor;
pub mod cranelift_jit;
pub mod interp;
pub mod mod_executor;
pub mod object_aot;
pub mod object_loader;
pub mod real_mod_aot;
pub mod real_mod_runner;

pub use mchyper_ir::IrFunc;

/// One unit of compilation: a single IR function plus (later) the target
/// facts lowering needs. Kept as a struct so new facts slot in without
/// changing the trait signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileUnit {
    /// The function to compile.
    pub func: IrFunc,
}

impl CompileUnit {
    /// Creates a compile unit from a function.
    pub fn new(func: IrFunc) -> Self {
        Self { func }
    }
}

/// The outcome of compiling one unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileResult {
    /// Compilation succeeded; the artifact holds this many instructions'
    /// worth of lowered code (the counting compiler reports the IR count).
    Compiled {
        /// Instructions in the compiled artifact.
        instruction_count: usize,
    },
    /// Compilation refused: the caller must fall back to stock bytecode.
    Rejected {
        /// Why the unit was refused.
        reason: String,
    },
}

impl CompileResult {
    /// Whether compilation succeeded.
    pub const fn is_compiled(&self) -> bool {
        matches!(self, Self::Compiled { .. })
    }

    /// The rejection reason, if compilation was refused.
    pub fn rejection_reason(&self) -> Option<&str> {
        match self {
            Self::Compiled { .. } => None,
            Self::Rejected { reason } => Some(reason),
        }
    }
}

/// Anything that can lower an [`IrFunc`] into a compiled artifact.
pub trait Compiler {
    /// Compiles one unit. Implementations must refuse (return
    /// [`CompileResult::Rejected`]) anything they cannot prove safe;
    /// there is no "compile anyway" path in this contract.
    fn compile(&self, unit: &CompileUnit) -> CompileResult;
}

/// A compiler that validates the unit's shape and reports its size.
/// Empty functions (no blocks) are rejected; everything else compiles
/// with `instruction_count` set to the IR instruction count. It exists
/// to prove the contract, not to produce artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CountingCompiler;

impl Compiler for CountingCompiler {
    fn compile(&self, unit: &CompileUnit) -> CompileResult {
        if unit.func.blocks.is_empty() {
            return CompileResult::Rejected {
                reason: format!("function `{}` has no blocks", unit.func.name),
            };
        }
        CompileResult::Compiled {
            instruction_count: unit.func.inst_count(),
        }
    }
}

/// Compiles through a trait object, for callers holding a boxed compiler.
pub fn compile_dyn(compiler: &dyn Compiler, unit: &CompileUnit) -> CompileResult {
    compiler.compile(unit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mchyper_ir::{IrInst, IrOp, IrType, IrValue};

    fn unit_with_two_insts() -> CompileUnit {
        let mut func = IrFunc::new("f", IrType::I32, mchyper_ir::ShapeHash::new([1; 8]));
        let entry = func.add_block();
        let a = func.alloc_value();
        assert!(func.push_inst(entry, IrInst::new(Some(a), IrType::I32, IrOp::ConstI32(1))));
        assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(a))));
        CompileUnit::new(func)
    }

    #[test]
    fn counting_compiler_compiles_a_nonempty_unit() {
        let result = CountingCompiler.compile(&unit_with_two_insts());
        assert_eq!(
            result,
            CompileResult::Compiled {
                instruction_count: 2
            }
        );
        assert!(result.is_compiled());
        assert_eq!(result.rejection_reason(), None);
        assert_eq!(IrValue::new(0).get(), 0);
    }

    #[test]
    fn counting_compiler_rejects_an_empty_function() {
        let func = IrFunc::new("empty", IrType::Void, mchyper_ir::ShapeHash::ZERO);
        let result = CountingCompiler.compile(&CompileUnit::new(func));
        assert!(!result.is_compiled());
        let reason = result.rejection_reason().expect("reason");
        assert!(
            reason.contains("empty"),
            "reason names the function: {reason}"
        );
    }

    #[test]
    fn compile_dyn_dispatches_through_the_trait_object() {
        let boxed: Box<dyn Compiler> = Box::new(CountingCompiler);
        let result = compile_dyn(&*boxed, &unit_with_two_insts());
        assert!(result.is_compiled());
    }
}
