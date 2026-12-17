//! Live native mod tick executor over the Cranelift JIT: lifted mod
//! handlers (from `.java` source or `.jar`/`.class` bytecode, both
//! landing as [`IrFunc`]) are compiled to genuine in-memory native
//! machine code and stepped deterministically every server tick with
//! zero JVM.
//!
//! MC Hyper Trumps: classes on the executor's suppression list are
//! skipped *before* any compilation is attempted (zero native bytes
//! emitted for them) and never run. Unsupported handlers fail closed
//! as [`LoadOutcome::Skipped`] — a bad mod method never crashes the
//! server.
//!
//! Crate-boundary note: `mchyper-aot` does not depend on
//! `mchyper-jvmrt` (its hooks live there), so the hook table is
//! injected by the caller ([`NativeModExecutor::with_host_hooks`],
//! typically built with
//! [`crate::cranelift_jit::register_mc_and_extended_hooks`] covering
//! `1..=532`) and the tick runtime is a generic `&mut T` cast to the
//! uniform `*mut ()` host context — which is exactly how a live
//! `McRuntime` is handed to every hook.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;
use std::time::Instant;

use mchyper_ir::IrFunc;
use mchyper_ir::IrOp;
use mchyper_ir::IrType;
use mchyper_ir::classfile::{extract_jar_classes, lift_class_method, parse_class};

use crate::cranelift_jit::{CompiledNativeFn, CraneliftCompiler};

/// Native calling shape of a loaded handler, matched automatically
/// from the largest `Param(idx)` used by its IR function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModHandlerKind {
    /// `extern "C" fn(*mut ()) -> i32` (no `i32` parameters).
    Tick0,
    /// `extern "C" fn(*mut (), i32) -> i32` (one parameter).
    Tick1,
    /// `extern "C" fn(*mut (), i32, i32) -> i32` (two parameters).
    Tick2,
}

impl ModHandlerKind {
    /// Number of `i32` parameters after the host context pointer.
    pub const fn param_count(self) -> usize {
        match self {
            Self::Tick0 => 0,
            Self::Tick1 => 1,
            Self::Tick2 => 2,
        }
    }
}

/// One live compiled mod handler plus its registration metadata.
pub struct LoadedModHandler {
    /// Owning class name (internal `a/b/C` form for jar classes).
    pub class_name: String,
    /// Method name inside [`Self::class_name`].
    pub method_name: String,
    /// Provenance label supplied at load (`"java_source"`,
    /// `"jar_bytecode"`, ...).
    pub source_kind: &'static str,
    /// First `i32` argument passed on every tick (`Tick1`/`Tick2`).
    pub arg0: i32,
    /// Second `i32` argument passed on every tick (`Tick2`).
    pub arg1: i32,
    /// Emitted native machine-code length in bytes (> 0).
    pub native_code_bytes: usize,
    /// Native calling shape of this handler.
    pub kind: ModHandlerKind,
    compiled: CompiledNativeFn,
}

impl fmt::Debug for LoadedModHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedModHandler")
            .field("class_name", &self.class_name)
            .field("method_name", &self.method_name)
            .field("source_kind", &self.source_kind)
            .field("arg0", &self.arg0)
            .field("arg1", &self.arg1)
            .field("native_code_bytes", &self.native_code_bytes)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl LoadedModHandler {
    /// The live compiled native function behind this handler.
    pub const fn compiled(&self) -> &CompiledNativeFn {
        &self.compiled
    }
}

/// Outcome of loading one handler into a [`NativeModExecutor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// Compiled to native machine code with this many emitted bytes.
    Compiled {
        /// Emitted native machine-code length in bytes (> 0).
        native_code_bytes: usize,
    },
    /// Class matched the MC Hyper Trumps suppression list: skipped
    /// before compilation, zero native bytes emitted, never runs.
    SuppressedByTrumps,
    /// Fail-closed rejection (unsupported shape/hook/op): the server
    /// keeps running without this handler.
    Skipped {
        /// Why the handler was refused.
        reason: String,
    },
}

/// Exact per-tick execution record for one executor step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickStepReport {
    /// Monotonic tick counter (first step is tick 0).
    pub tick: u64,
    /// Number of loaded native handlers invoked this tick.
    pub handlers_called: usize,
    /// Exact return value of every handler, in registration order
    /// (`-1` only when a native call itself refused, e.g. a
    /// signature mismatch — compiled handlers return their value).
    pub return_values: Vec<i32>,
    /// Wall-clock microseconds spent stepping this tick.
    pub elapsed_us: u64,
}

/// Per-call summary returned by [`NativeModExecutor::load_jar_safe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JarLoadSummary {
    /// Handlers compiled to native code by this call.
    pub compiled: usize,
    /// Handlers/methods suppressed by MC Hyper Trumps by this call.
    pub suppressed: usize,
    /// Handlers fail-closed skipped by this call.
    pub skipped: usize,
    /// Native machine-code bytes added by this call (delta).
    pub total_native_bytes: usize,
}

/// Why a whole-jar load could not proceed (per-method failures are
/// counted in [`JarLoadSummary::skipped`] instead, never errors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JarLoadError {
    /// The jar file could not be read.
    Io(String),
    /// The jar bytes are not a readable archive of classes.
    Class(String),
}

impl fmt::Display for JarLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "jar read failed: {msg}"),
            Self::Class(msg) => write!(f, "jar class extraction failed: {msg}"),
        }
    }
}

impl std::error::Error for JarLoadError {}

/// Largest `Param(idx)` used by `func`, mapped to a handler kind.
/// Returns `None` when the function needs more than two `i32`
/// parameters (fail-closed: outside the tick-handler shapes).
fn handler_kind_for(func: &IrFunc) -> Option<ModHandlerKind> {
    let mut max_param: Option<u32> = None;
    for block in &func.blocks {
        for inst in &block.insts {
            if let IrOp::Param(idx) = inst.op {
                max_param = Some(max_param.map_or(idx, |m: u32| m.max(idx)));
            }
        }
    }
    match max_param.map_or(0, |m| m + 1) {
        0 => Some(ModHandlerKind::Tick0),
        1 => Some(ModHandlerKind::Tick1),
        2 => Some(ModHandlerKind::Tick2),
        _ => None,
    }
}

/// Normalizes a class name for suppression matching: dotted and
/// internal (`/`) forms compare equal.
fn normalize_class_name(name: &str) -> String {
    name.replace('.', "/")
}

/// The live native mod executor: suppression list + injected host
/// hook table + handlers in deterministic registration order.
pub struct NativeModExecutor {
    suppressed_classes: BTreeSet<String>,
    host_hooks: Vec<(u32, *const u8)>,
    fallback: Option<*const u8>,
    handlers: Vec<LoadedModHandler>,
    suppressed_count: usize,
    skipped_count: usize,
    tick_counter: u64,
}

impl fmt::Debug for NativeModExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeModExecutor")
            .field("suppressed_classes", &self.suppressed_classes)
            .field("host_hooks", &self.host_hooks.len())
            .field("handlers", &self.handlers.len())
            .field("suppressed_count", &self.suppressed_count)
            .field("skipped_count", &self.skipped_count)
            .field("tick_counter", &self.tick_counter)
            .finish_non_exhaustive()
    }
}

impl Default for NativeModExecutor {
    fn default() -> Self {
        Self::new(BTreeSet::new())
    }
}

impl NativeModExecutor {
    /// An executor with no registered host hooks: handlers that need
    /// hooks fail closed as [`LoadOutcome::Skipped`], pure handlers
    /// still compile. Prefer [`Self::with_host_hooks`] for live mods.
    pub fn new(suppressed_classes: BTreeSet<String>) -> Self {
        Self {
            suppressed_classes,
            host_hooks: Vec::new(),
            fallback: None,
            handlers: Vec::new(),
            suppressed_count: 0,
            skipped_count: 0,
            tick_counter: 0,
        }
    }

    /// An executor bound to the given merged host hook table — pass
    /// [`crate::cranelift_jit::register_mc_and_extended_hooks`] over
    /// the MC runtime (`301..=334`), Server Map opt (`402..=411`),
    /// and extended stdlib/capability (`501..=532`) hooks so every
    /// `1..=532` hook a mod needs is bound at compile time.
    pub fn with_host_hooks(
        suppressed_classes: BTreeSet<String>,
        host_hooks: Vec<(u32, *const u8)>,
    ) -> Self {
        Self {
            suppressed_classes,
            host_hooks,
            fallback: None,
            handlers: Vec::new(),
            suppressed_count: 0,
            skipped_count: 0,
            tick_counter: 0,
        }
    }

    /// Like [`Self::with_host_hooks`], but hook ids absent from the
    /// table route to `fallback` (a uniform
    /// `extern "C" fn(*mut (), i32, i32) -> i32` dispatcher) instead
    /// of failing compilation closed.
    pub fn with_host_hooks_and_fallback(
        suppressed_classes: BTreeSet<String>,
        host_hooks: Vec<(u32, *const u8)>,
        fallback: *const u8,
    ) -> Self {
        Self {
            suppressed_classes,
            host_hooks,
            fallback: Some(fallback).filter(|p| !p.is_null()),
            handlers: Vec::new(),
            suppressed_count: 0,
            skipped_count: 0,
            tick_counter: 0,
        }
    }

    /// Replaces the registered host hook table (strict mode: any
    /// previously set fallback is cleared).
    pub fn set_host_hooks(&mut self, host_hooks: Vec<(u32, *const u8)>) {
        self.host_hooks = host_hooks;
        self.fallback = None;
    }

    /// Whether `class_name` is on the MC Hyper Trumps suppression
    /// list: exact match, or suffix match after normalizing `.` to
    /// `/` (so `"PerfLightingOverwriteMixin"` suppresses
    /// `"com/example/PerfLightingOverwriteMixin"`).
    pub fn is_suppressed(&self, class_name: &str) -> bool {
        let normalized = normalize_class_name(class_name);
        self.suppressed_classes.iter().any(|entry| {
            let entry = normalize_class_name(entry);
            normalized == entry || normalized.ends_with(&entry)
        })
    }

    /// Loaded handlers in deterministic registration order.
    pub fn handlers(&self) -> &[LoadedModHandler] {
        &self.handlers
    }

    /// Loads and natively compiles one lifted handler.
    ///
    /// Suppression is checked FIRST: a suppressed class returns
    /// [`LoadOutcome::SuppressedByTrumps`] with zero native bytes
    /// compiled. Otherwise the function compiles via
    /// [`CraneliftCompiler`] with every registered hook bound;
    /// unsupported shapes (more than two parameters, non-`i32`/`Void`
    /// return, unregistered hook, unsupported op) fail closed as
    /// [`LoadOutcome::Skipped`].
    pub fn load_ir_handler(
        &mut self,
        class_name: &str,
        func: &IrFunc,
        source_kind: &'static str,
        arg0: i32,
        arg1: i32,
    ) -> LoadOutcome {
        if self.is_suppressed(class_name) {
            self.suppressed_count += 1;
            return LoadOutcome::SuppressedByTrumps;
        }
        let Some(kind) = handler_kind_for(func) else {
            self.skipped_count += 1;
            return LoadOutcome::Skipped {
                reason: format!(
                    "handler `{}` needs more than 2 i32 params (outside Tick0/Tick1/Tick2 shapes)",
                    func.name
                ),
            };
        };
        if !matches!(func.ret, IrType::I32 | IrType::Void) {
            self.skipped_count += 1;
            return LoadOutcome::Skipped {
                reason: format!(
                    "handler `{}` returns {:?}; tick handlers must return I32 or Void",
                    func.name, func.ret
                ),
            };
        }
        let compiler = match self.fallback {
            Some(fallback) => {
                CraneliftCompiler::with_host_hooks_and_fallback(self.host_hooks.clone(), fallback)
            }
            None => CraneliftCompiler::with_host_hooks(self.host_hooks.clone()),
        };
        match compiler.compile_with_ctx(func, kind.param_count()) {
            Ok(compiled) => {
                let native_code_bytes = compiled.machine_code_bytes;
                self.handlers.push(LoadedModHandler {
                    class_name: class_name.to_string(),
                    method_name: func.name.clone(),
                    source_kind,
                    arg0,
                    arg1,
                    native_code_bytes,
                    kind,
                    compiled,
                });
                LoadOutcome::Compiled { native_code_bytes }
            }
            Err(err) => {
                self.skipped_count += 1;
                LoadOutcome::Skipped {
                    reason: err.to_string(),
                }
            }
        }
    }

    /// Safely loads up to `max_methods` coded methods from a real
    /// `.jar`: classes are extracted and lifted, suppressed classes
    /// never compile, and every method either compiles natively,
    /// is suppressed, or is skipped fail-closed — this never
    /// panics on mod content.
    pub fn load_jar_safe(
        &mut self,
        jar_path: &Path,
        max_methods: usize,
    ) -> Result<JarLoadSummary, JarLoadError> {
        let jar_bytes =
            std::fs::read(jar_path).map_err(|e| JarLoadError::Io(e.to_string()))?;
        let classes =
            extract_jar_classes(&jar_bytes).map_err(|e| JarLoadError::Class(e.to_string()))?;
        let bytes_before = self.total_native_bytes();
        let mut summary = JarLoadSummary::default();
        let mut attempted = 0usize;
        'classes: for (entry_name, class_bytes) in &classes {
            if attempted >= max_methods {
                break;
            }
            let Ok(class) = parse_class(class_bytes) else {
                summary.skipped += 1;
                self.skipped_count += 1;
                continue;
            };
            let class_name = if class.name.is_empty() {
                let trimmed = entry_name.strip_suffix(".class").unwrap_or(entry_name);
                trimmed.to_string()
            } else {
                class.name.clone()
            };
            let mut seen: BTreeSet<String> = BTreeSet::new();
            let mut method_names: Vec<String> = Vec::new();
            for method in &class.methods {
                if method.code.is_some() && seen.insert(method.name.clone()) {
                    method_names.push(method.name.clone());
                }
            }
            method_names.sort();
            for method_name in &method_names {
                if attempted >= max_methods {
                    break 'classes;
                }
                attempted += 1;
                match lift_class_method(&class, method_name) {
                    Ok(func) => {
                        match self.load_ir_handler(
                            &class_name,
                            &func,
                            "jar_bytecode",
                            0,
                            0,
                        ) {
                            LoadOutcome::Compiled { .. } => summary.compiled += 1,
                            LoadOutcome::SuppressedByTrumps => summary.suppressed += 1,
                            LoadOutcome::Skipped { .. } => summary.skipped += 1,
                        }
                    }
                    Err(_err) => {
                        summary.skipped += 1;
                        self.skipped_count += 1;
                    }
                }
            }
        }
        summary.total_native_bytes =
            self.total_native_bytes().saturating_sub(bytes_before);
        Ok(summary)
    }

    /// Steps every loaded native handler once, in deterministic
    /// registration order, against `runtime` handed to hooks as the
    /// uniform `*mut ()` host context (`runtime as *mut T as *mut ()`
    /// — a live `McRuntime` is the intended `T`).
    pub fn step_tick<T>(&mut self, runtime: &mut T) -> TickStepReport {
        let ctx = std::ptr::from_mut(runtime).cast::<()>();
        self.step_tick_ctx(ctx)
    }

    /// Steps every loaded native handler once against the raw host
    /// context pointer, in deterministic registration order.
    pub fn step_tick_ctx(&mut self, ctx: *mut ()) -> TickStepReport {
        let started = Instant::now();
        let tick = self.tick_counter;
        self.tick_counter = self.tick_counter.wrapping_add(1);
        let mut return_values: Vec<i32> = Vec::with_capacity(self.handlers.len());
        for handler in &self.handlers {
            let result = match handler.kind {
                ModHandlerKind::Tick0 => handler.compiled.call_ctx_0(ctx),
                ModHandlerKind::Tick1 => handler.compiled.call_ctx_1(ctx, handler.arg0),
                ModHandlerKind::Tick2 => {
                    handler.compiled.call_ctx_2(ctx, handler.arg0, handler.arg1)
                }
            };
            return_values.push(result.unwrap_or(-1));
        }
        TickStepReport {
            tick,
            handlers_called: return_values.len(),
            return_values,
            elapsed_us: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        }
    }

    /// Total emitted native machine-code bytes across live handlers.
    pub fn total_native_bytes(&self) -> usize {
        self.handlers.iter().map(|h| h.native_code_bytes).sum()
    }

    /// Number of live loaded handlers.
    pub const fn compiled_count(&self) -> usize {
        self.handlers.len()
    }

    /// Handlers suppressed by MC Hyper Trumps so far.
    pub const fn suppressed_count(&self) -> usize {
        self.suppressed_count
    }

    /// Handlers fail-closed skipped so far.
    pub const fn skipped_count(&self) -> usize {
        self.skipped_count
    }

    /// Monotonic tick counter: ticks stepped so far.
    pub const fn tick_count(&self) -> u64 {
        self.tick_counter
    }
}
