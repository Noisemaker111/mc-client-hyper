//! Pure-Rust `.java` source frontend: a dependency-free lexer and
//! recursive-descent parser plus a lifter into the same typed SSA IR
//! the bytecode frontend produces.

use std::collections::{HashMap, HashSet};
use std::fmt;

/// Canonical hook id for `new BlockPos(x, y, z)`.
pub const HOOK_BLOCKPOS_NEW: u32 = 310;
/// Canonical hook id for `pos.above(...)`.
pub const HOOK_BLOCKPOS_ABOVE: u32 = 311;
/// Canonical hook id for `pos.below(...)`.
pub const HOOK_BLOCKPOS_BELOW: u32 = 312;
/// Canonical hook id for `pos.x()` / x-coordinate reads.
pub const HOOK_BLOCKPOS_X: u32 = 313;
/// Canonical hook id for `pos.y()` / y-coordinate reads.
pub const HOOK_BLOCKPOS_Y: u32 = 314;
/// Canonical hook id for `pos.z()` / z-coordinate reads.
pub const HOOK_BLOCKPOS_Z: u32 = 315;
/// Canonical hook id for `new ItemStack(id, count)`.
pub const HOOK_ITEMSTACK_NEW: u32 = 320;
/// Canonical hook id for `stack.grow(n)`.
pub const HOOK_ITEMSTACK_GROW: u32 = 321;
/// Canonical hook id for `stack.shrink(n)`.
pub const HOOK_ITEMSTACK_SHRINK: u32 = 322;
/// Canonical hook id for `stack.copy()`.
pub const HOOK_ITEMSTACK_COPY: u32 = 323;
/// Canonical hook id for `new HashMap<>()`.
pub const HOOK_HASHMAP_NEW: u32 = 330;
/// Canonical hook id for `map.put(k, v)`.
pub const HOOK_HASHMAP_PUT: u32 = 331;
/// Canonical hook id for `map.get(k)`.
pub const HOOK_HASHMAP_GET: u32 = 332;
/// Canonical hook id for `map.containsKey(k)`.
pub const HOOK_HASHMAP_CONTAINS_KEY: u32 = 333;
/// Canonical hook id for `map.size()`.
pub const HOOK_HASHMAP_SIZE: u32 = 334;
/// Canonical hook id for `String.length()` (matches `mchyper-jvmrt` stdlib thunks).
pub const HOOK_STRING_LENGTH: u32 = 501;
/// Canonical hook id for `String.equals(...)`.
pub const HOOK_STRING_EQUALS: u32 = 502;
/// Canonical hook id for `String.hashCode()`.
pub const HOOK_STRING_HASH_CODE: u32 = 503;
/// Canonical hook id for `String.concat(...)`.
pub const HOOK_STRING_CONCAT: u32 = 504;
/// Canonical hook id for `String.contains(...)`.
pub const HOOK_STRING_CONTAINS: u32 = 505;
/// Canonical hook id for `new HashSet<>()`.
pub const HOOK_HASHSET_NEW: u32 = 510;
/// Canonical hook id for `HashSet.add(k)`.
pub const HOOK_HASHSET_ADD: u32 = 511;
/// Canonical hook id for `HashSet.contains(k)`.
pub const HOOK_HASHSET_CONTAINS: u32 = 512;
/// Canonical hook id for `HashSet.remove(k)`.
pub const HOOK_HASHSET_REMOVE: u32 = 513;
/// Canonical hook id for `HashSet.size()`.
pub const HOOK_HASHSET_SIZE: u32 = 514;
/// Canonical hook id for `HashSet.clear()`.
pub const HOOK_HASHSET_CLEAR: u32 = 515;
/// Canonical hook id for `Level.getBlockState(pos)` (matches `mchyper-jvmrt` capability thunks).
pub const HOOK_LEVEL_GET_BLOCK_STATE: u32 = 520;
/// Canonical hook id for `Level.setBlock(pos, state)` / `setBlockState`.
pub const HOOK_LEVEL_SET_BLOCK: u32 = 521;
/// Canonical hook id for `Level.getCapability(pos)` / `getItemHandler(pos)`.
pub const HOOK_CAPABILITY_GET_HANDLER: u32 = 526;
/// Canonical hook id for `IItemHandler.getSlots()`.
pub const HOOK_ITEM_HANDLER_GET_SLOTS: u32 = 527;
/// Canonical hook id for `IItemHandler.getStackInSlot(slot)`.
pub const HOOK_ITEM_HANDLER_GET_STACK_IN_SLOT: u32 = 528;
/// Canonical hook id for `IItemHandler.insertItem(slot, ...)`.
pub const HOOK_ITEM_HANDLER_INSERT_ITEM: u32 = 530;
/// Canonical hook id for `IItemHandler.extractItem(slot, ...)`.
pub const HOOK_ITEM_HANDLER_EXTRACT_ITEM: u32 = 531;
/// Canonical hook id for `getEnergyHandler` / `getEnergyCapability`.
pub const HOOK_ENERGY_GET_HANDLER: u32 = 541;
/// Canonical hook id for `IEnergyStorage.getEnergyStored()`.
pub const HOOK_ENERGY_GET_STORED: u32 = 542;
/// Canonical hook id for `IEnergyStorage.getMaxEnergyStored()`.
pub const HOOK_ENERGY_GET_CAPACITY: u32 = 543;
/// Canonical hook id for `IEnergyStorage.receiveEnergy(amount, simulate)`.
pub const HOOK_ENERGY_RECEIVE: u32 = 544;
/// Canonical hook id for `IEnergyStorage.extractEnergy(amount, simulate)`.
pub const HOOK_ENERGY_EXTRACT: u32 = 545;
/// Canonical hook id for `getFluidHandler` / `getFluidCapability`.
pub const HOOK_FLUID_GET_HANDLER: u32 = 551;
/// Canonical hook id for `IFluidHandler.getFluidId()`.
pub const HOOK_FLUID_GET_ID: u32 = 552;
/// Canonical hook id for `IFluidHandler.getFluidAmount()`.
pub const HOOK_FLUID_GET_AMOUNT: u32 = 553;
/// Canonical hook id for `IFluidHandler.fill(...)` / `fillFluid(...)`.
pub const HOOK_FLUID_FILL: u32 = 554;
/// Canonical hook id for `IFluidHandler.drain(...)` / `drainFluid(...)`.
pub const HOOK_FLUID_DRAIN: u32 = 555;
/// Canonical hook id for `getBestNeighborSignal` / `getSignal` / `getRedstoneSignal`.
pub const HOOK_REDSTONE_GET: u32 = 560;
/// Canonical hook id for `setRedstoneSignal`.
pub const HOOK_REDSTONE_SET: u32 = 561;
/// Canonical hook id for `setChanged` / `markDirty`.
pub const HOOK_BE_MARK_DIRTY: u32 = 562;
/// Canonical hook id for `getDirtyVersion` / `getStateVersion`.
pub const HOOK_BE_GET_VERSION: u32 = 563;
/// Canonical hook id for `spawnEntity`.
pub const HOOK_ENTITY_SPAWN: u32 = 570;
/// Canonical hook id for `entityGetX`.
pub const HOOK_ENTITY_GET_X: u32 = 571;
/// Canonical hook id for `entityGetY`.
pub const HOOK_ENTITY_GET_Y: u32 = 572;
/// Canonical hook id for `entityGetZ`.
pub const HOOK_ENTITY_GET_Z: u32 = 573;
/// Canonical hook id for `stepMove`.
pub const HOOK_ENTITY_STEP_MOVE: u32 = 574;
/// Canonical hook id for `queryNearbyEntities`.
pub const HOOK_ENTITY_QUERY_NEARBY: u32 = 575;
/// Canonical hook id for `pathStep`.
pub const HOOK_ENTITY_PATH_STEP: u32 = 576;
/// Canonical hook id for `getBackoffTicks`.
pub const HOOK_ENTITY_GET_BACKOFF_TICKS: u32 = 577;
/// Canonical hook id for `getSkippedPathEvals`.
pub const HOOK_ENTITY_GET_SKIPPED_PATH_EVALS: u32 = 578;
/// Canonical hook id for `setEntityHealth`.
pub const HOOK_ENTITY_SET_HEALTH: u32 = 579;
/// Canonical hook id for `registerRecipe`.
pub const HOOK_RECIPE_REGISTER: u32 = 580;
/// Canonical hook id for `setRecipeCost`.
pub const HOOK_RECIPE_SET_COST: u32 = 581;
/// Canonical hook id for `matchRecipe`.
pub const HOOK_RECIPE_MATCH: u32 = 582;
/// Canonical hook id for `createCraftingStation`.
pub const HOOK_CRAFTING_STATION_CREATE: u32 = 583;
/// Canonical hook id for `tickCraftingStation`.
pub const HOOK_CRAFTING_STATION_TICK: u32 = 584;
/// Canonical hook id for `getCraftingProgress`.
pub const HOOK_CRAFTING_PROGRESS_GET: u32 = 585;
/// Canonical hook id for `getCompletedCrafts`.
pub const HOOK_CRAFTING_COMPLETED_GET: u32 = 586;
/// Canonical hook id for `createMultiblock`.
pub const HOOK_MULTIBLOCK_CREATE: u32 = 590;
/// Canonical hook id for `validateMultiblock`.
pub const HOOK_MULTIBLOCK_VALIDATE: u32 = 591;
/// Canonical hook id for `attachMultiblockPorts`.
pub const HOOK_MULTIBLOCK_ATTACH_PORTS: u32 = 592;
/// Canonical hook id for `tickMultiblock`.
pub const HOOK_MULTIBLOCK_TICK: u32 = 593;
/// Canonical hook id for `isMultiblockFormed`.
pub const HOOK_MULTIBLOCK_IS_FORMED: u32 = 594;
/// Canonical hook id for `getMultiblockTotalFe`.
pub const HOOK_MULTIBLOCK_GET_TOTAL_FE: u32 = 595;
/// Canonical hook id for `getMultiblockValidations`.
pub const HOOK_MULTIBLOCK_GET_VALIDATIONS: u32 = 596;

use crate::lower::{compute_ir_shape_hash, hook_id, verify_func};
use crate::{IrFunc, IrInst, IrOp, IrType, IrValue};

/// Errors from the Java source frontend.
#[derive(Debug, Clone, PartialEq)]
pub enum JavaError {
    /// Lexical error at a byte offset.
    Lex(String, usize),
    /// Parse error.
    Parse(String),
    /// The named method does not exist.
    MethodNotFound(String),
    /// The method exists but declares no body.
    NoBody(String),
    /// Lifting produced an invalid function or unsupported construct.
    Unsupported(String),
}

impl fmt::Display for JavaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lex(msg, pos) => write!(f, "lex error at {pos}: {msg}"),
            Self::Parse(msg) => write!(f, "parse error: {msg}"),
            Self::MethodNotFound(n) => write!(f, "method {n} not found"),
            Self::NoBody(n) => write!(f, "method {n} has no body"),
            Self::Unsupported(msg) => write!(f, "unsupported: {msg}"),
        }
    }
}

impl std::error::Error for JavaError {}

/// Kind of a parsed type declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    /// `class`
    Class,
    /// `interface`
    Interface,
    /// `record`
    Record,
    /// `enum`
    Enum,
    /// `@interface`
    Annotation,
}

/// A parsed method (or constructor).
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedMethod {
    /// Method name (type name for constructors).
    pub name: String,
    /// Return type string (`void`, `int`, `List<Pos>` base form, ...).
    pub return_type: String,
    /// `(type, name)` parameters in declaration order.
    pub params: Vec<(String, String)>,
    /// Whether `static` was present.
    pub is_static: bool,
    /// Whether this is a constructor.
    pub is_constructor: bool,
    /// Whether a `{...}` body was present.
    pub has_body: bool,
    /// Body statements.
    pub body: Vec<Stmt>,
    /// Rendered annotations (`@SubscribeEvent`, `@Inject(...)`, ...).
    pub annotations: Vec<String>,
}

/// Alias mirroring the brief's `JavaMethod` naming.
pub type JavaMethod = ParsedMethod;

/// A parsed type declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedTypeDecl {
    /// Simple type name.
    pub name: String,
    /// Declaration kind.
    pub kind: TypeKind,
    /// Declared methods.
    pub methods: Vec<ParsedMethod>,
    /// Declared fields as `(type, name)`.
    pub fields: Vec<(String, String)>,
    /// Declared fields with initializer exprs as `(type, name, init)`.
    pub field_inits: Vec<(String, String, Option<Expr>)>,
    /// Rendered annotations (`@Mod("...")`, `@Mixin(...)`, ...).
    pub annotations: Vec<String>,
}

/// Alias mirroring the brief's `JavaClass` naming.
pub type JavaClass = ParsedTypeDecl;

/// A whole parsed `.java` file.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedJavaFile {
    /// Package name, when declared.
    pub package: Option<String>,
    /// Imported qualified names.
    pub imports: Vec<String>,
    /// Top-level (and nested) type declarations.
    pub types: Vec<ParsedTypeDecl>,
}

impl ParsedJavaFile {
    /// Finds a method by name across all type declarations.
    pub fn method(&self, name: &str) -> Option<&ParsedMethod> {
        self.types.iter().flat_map(|t| t.methods.iter()).find(|m| m.name == name)
    }
}

/// A parsed statement.
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// `{ ... }`
    Block(Vec<Stmt>),
    /// `type name = init;` / `type name;`
    LocalDecl { ty: String, name: String, init: Option<Expr> },
    /// `name = expr;`, `name += expr;`, etc. (also field/index targets)
    Assign { target: Expr, op: String, value: Expr },
    /// An expression evaluated for side effects, e.g. `list.add(x);`.
    ExprStmt(Expr),
    /// `if (c) ... else ...`
    If { cond: Expr, then_stmts: Vec<Stmt>, else_stmts: Vec<Stmt> },
    /// `while (c) ...` and `do ... while (c);`
    While { cond: Expr, body: Vec<Stmt> },
    /// Classic `for (init; cond; update) body`.
    For { init: Box<Stmt>, cond: Option<Expr>, update: Vec<Expr>, body: Vec<Stmt> },
    /// Enhanced `for (Type name : iterable) body`.
    ForEach { ty: String, name: String, iterable: Box<Expr>, body: Vec<Stmt> },
    /// `return expr;` / `return;`
    Return(Option<Expr>),
    /// `break;` / `break label;`
    Break,
    /// `continue;` / `continue label;`
    Continue,
    /// `;`
    Empty,
}

/// A parsed expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Integer literal.
    Int(i64),
    /// Floating literal.
    Float(f64),
    /// String literal (contents).
    Str(String),
    /// `true` / `false`.
    Bool(bool),
    /// `null`
    Null,
    /// A variable / type / keyword name (`this`, `super`, ...).
    Var(String),
    /// Binary operation.
    Binary { op: String, left: Box<Expr>, right: Box<Expr> },
    /// Prefix unary operation.
    Unary { op: String, expr: Box<Expr> },
    /// Postfix `++` / `--`.
    Postfix { op: String, expr: Box<Expr> },
    /// Assignment expression.
    Assign { target: Box<Expr>, op: String, value: Box<Expr> },
    /// Method call (`receiver == None` for plain/static calls).
    Call { receiver: Option<Box<Expr>>, method: String, args: Vec<Expr> },
    /// `new Type(args)`.
    New { type_name: String, args: Vec<Expr> },
    /// Field access `receiver.name`.
    Field { receiver: Box<Expr>, name: String },
    /// Index access `receiver[index]`.
    Index { receiver: Box<Expr>, index: Box<Expr> },
    /// Cast `(type) expr`.
    Cast { ty: String, expr: Box<Expr> },
    /// Ternary conditional.
    Ternary { cond: Box<Expr>, then_expr: Box<Expr>, else_expr: Box<Expr> },
}

// --------------------------------------------------------------- lexer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    Sym(String),
}

fn lex(src: &str) -> Result<Vec<(Tok, usize)>, JavaError> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let start = i;
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(JavaError::Lex("unterminated block comment".into(), start));
            }
            continue;
        }
        if b == b'"' {
            // Text blocks and plain strings.
            let mut text = String::new();
            if bytes.get(i + 1) == Some(&b'"') && bytes.get(i + 2) == Some(&b'"') {
                i += 3;
                while i + 2 < bytes.len() && !(bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"') {
                    text.push(bytes[i] as char);
                    i += 1;
                }
                if i + 2 >= bytes.len() {
                    return Err(JavaError::Lex("unterminated text block".into(), start));
                }
                i += 3;
            } else {
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        text.push(bytes[i + 1] as char);
                        i += 2;
                    } else if bytes[i] == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    } else if bytes[i] == b'\n' {
                        break;
                    } else {
                        text.push(bytes[i] as char);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(JavaError::Lex("unterminated string".into(), start));
                }
            }
            tokens.push((Tok::Str(text), start));
            continue;
        }
        if b == b'\'' {
            i += 1;
            let mut value: i64 = 0;
            if i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
                if i < bytes.len() {
                    value = match bytes[i] {
                        b'n' => 10,
                        b't' => 9,
                        b'r' => 13,
                        other => i64::from(other),
                    };
                    i += 1;
                }
            } else if i < bytes.len() {
                value = i64::from(bytes[i]);
                i += 1;
            }
            if bytes.get(i) != Some(&b'\'') {
                return Err(JavaError::Lex("unterminated char literal".into(), start));
            }
            i += 1;
            tokens.push((Tok::Int(value), start));
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let begin = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                i += 1;
            }
            tokens.push((Tok::Ident(src[begin..i].to_string()), start));
            continue;
        }
        if b.is_ascii_digit() {
            let begin = i;
            let mut is_float = false;
            if bytes.get(i) == Some(&b'0') && matches!(bytes.get(i + 1), Some(b'x') | Some(b'X')) {
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                let cleaned: String = src[begin + 2..i].chars().filter(|c| *c != '_').collect();
                let value = i64::from_str_radix(&cleaned, 16).unwrap_or(0);
                tokens.push((Tok::Int(value), start));
                continue;
            }
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_digit() || c == b'_' {
                    i += 1;
                } else if c == b'.' && bytes.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
                    is_float = true;
                    i += 1;
                } else if c == b'e' || c == b'E' {
                    is_float = true;
                    i += 1;
                    if matches!(bytes.get(i), Some(b'+') | Some(b'-')) {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            let mut raw = src[begin..i].to_string();
            if matches!(bytes.get(i), Some(b'l') | Some(b'L') | Some(b'f') | Some(b'F') | Some(b'd') | Some(b'D')) {
                if matches!(bytes.get(i), Some(b'f') | Some(b'F') | Some(b'd') | Some(b'D')) {
                    is_float = true;
                }
                i += 1;
            }
            raw.retain(|c| c != '_');
            if is_float {
                let value = raw.parse::<f64>().unwrap_or(0.0);
                tokens.push((Tok::Float(value), start));
            } else {
                let value = raw.parse::<i64>().unwrap_or(0);
                tokens.push((Tok::Int(value), start));
            }
            continue;
        }
        let rest = &src[i..];
        const MULTI: [&str; 25] = [
            "...", "<<=", ">>=", ">>>=", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=",
            "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", ">>>", "->", "::",
        ];
        let mut matched = None;
        for candidate in MULTI {
            if rest.starts_with(candidate) {
                matched = Some(candidate);
                break;
            }
        }
        if let Some(symbol) = matched {
            tokens.push((Tok::Sym(symbol.to_string()), start));
            i += symbol.len();
        } else if (b as char).is_ascii_punctuation() {
            tokens.push((Tok::Sym((b as char).to_string()), start));
            i += 1;
        } else {
            return Err(JavaError::Lex(format!("unexpected byte 0x{b:02x}"), start));
        }
    }
    Ok(tokens)
}

// -------------------------------------------------------------- parser

const MODIFIERS: [&str; 14] = [
    "public", "private", "protected", "static", "final", "abstract", "synchronized", "volatile",
    "native", "transient", "strictfp", "default", "sealed", "non-sealed",
];

struct Parser {
    toks: Vec<(Tok, usize)>,
    pos: usize,
    nested: Vec<ParsedTypeDecl>,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|(t, _)| t)
    }

    fn peek_at(&self, off: usize) -> Option<&Tok> {
        self.toks.get(self.pos + off).map(|(t, _)| t)
    }

    fn bump(&mut self) -> Option<Tok> {
        let tok = self.toks.get(self.pos).map(|(t, _)| t.clone());
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn at_eof(&self) -> bool {
        self.pos >= self.toks.len()
    }

    fn sym_is(&self, text: &str) -> bool {
        matches!(self.peek(), Some(Tok::Sym(s)) if s == text)
    }

    fn accept_sym(&mut self, text: &str) -> bool {
        if self.sym_is(text) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, text: &str) -> Result<(), JavaError> {
        if self.accept_sym(text) {
            Ok(())
        } else {
            Err(JavaError::Parse(format!("expected '{text}' at token {}", self.pos)))
        }
    }

    fn ident_is(&self, text: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s == text)
    }

    fn accept_kw(&mut self, text: &str) -> bool {
        if self.ident_is(text) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_ident(&mut self) -> Result<String, JavaError> {
        match self.bump() {
            Some(Tok::Ident(name)) => Ok(name),
            other => Err(JavaError::Parse(format!("expected identifier, found {other:?}"))),
        }
    }

    fn skip_angle(&mut self) -> Result<(), JavaError> {
        // Current token is '<'; consume through the matching '>'.
        if !self.accept_sym("<") {
            return Ok(());
        }
        let mut depth = 1i32;
        while depth > 0 && !self.at_eof() {
            if let Some(Tok::Sym(s)) = self.bump() {
                match s.as_str() {
                    "<" => depth += 1,
                    ">" => depth -= 1,
                    ">>" => depth -= 2,
                    ">>>" => depth -= 3,
                    _ => {}
                }
            }
        }
        if depth > 0 {
            return Err(JavaError::Parse("unterminated generic arguments".into()));
        }
        Ok(())
    }

    fn skip_balanced_parens(&mut self) -> Result<(), JavaError> {
        if !self.accept_sym("(") {
            return Ok(());
        }
        let mut depth = 1i32;
        while depth > 0 && !self.at_eof() {
            match self.bump() {
                Some(Tok::Sym(s)) if s == "(" => depth += 1,
                Some(Tok::Sym(s)) if s == ")" => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn skip_balanced_braces(&mut self) -> Result<(), JavaError> {
        if !self.accept_sym("{") {
            return Ok(());
        }
        let mut depth = 1i32;
        while depth > 0 && !self.at_eof() {
            match self.bump() {
                Some(Tok::Sym(s)) if s == "{" => depth += 1,
                Some(Tok::Sym(s)) if s == "}" => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn at_annotation_interface(&self) -> bool {
        self.sym_is("@") && matches!(self.peek_at(1), Some(Tok::Ident(s)) if s == "interface")
    }

    fn parse_one_annotation(&mut self) -> Result<String, JavaError> {
        self.expect_sym("@")?;
        let name = self.parse_qualified_name()?;
        if !self.sym_is("(") {
            return Ok(format!("@{name}"));
        }
        self.bump();
        let mut depth = 1i32;
        let mut parts: Vec<String> = Vec::new();
        while depth > 0 && !self.at_eof() {
            match self.bump() {
                Some(Tok::Sym(s)) if s == "(" => {
                    depth += 1;
                    parts.push(s);
                }
                Some(Tok::Sym(s)) if s == ")" => {
                    depth -= 1;
                    if depth > 0 {
                        parts.push(s);
                    }
                }
                Some(Tok::Ident(s)) => parts.push(s),
                Some(Tok::Int(v)) => parts.push(v.to_string()),
                Some(Tok::Float(v)) => parts.push(v.to_string()),
                Some(Tok::Str(s)) => parts.push(format!("\"{s}\"")),
                Some(Tok::Sym(s)) => parts.push(s),
                None => break,
            }
        }
        if depth > 0 {
            return Err(JavaError::Parse("unterminated annotation arguments".into()));
        }
        Ok(format!("@{name}({})", parts.join("")))
    }

    /// Parses consecutive annotations, stopping before `@interface`.
    fn parse_annotations(&mut self) -> Result<Vec<String>, JavaError> {
        let mut annotations = Vec::new();
        while self.sym_is("@") && !self.at_annotation_interface() {
            annotations.push(self.parse_one_annotation()?);
        }
        Ok(annotations)
    }

    fn skip_annotations(&mut self) -> Result<(), JavaError> {
        self.parse_annotations()?;
        Ok(())
    }

    fn parse_qualified_name(&mut self) -> Result<String, JavaError> {
        let mut name = self.expect_ident()?;
        while self.accept_sym(".") {
            // `Foo.*` wildcard imports
            if self.accept_sym("*") {
                name.push_str(".*");
                break;
            }
            let part = self.expect_ident()?;
            name.push('.');
            name.push_str(&part);
        }
        Ok(name)
    }

    /// Parses a type spelling, dropping generic arguments (`List<Pos>` -> `List`).
    fn parse_type(&mut self) -> Result<String, JavaError> {
        let mut ty = self.parse_qualified_name()?;
        while self.sym_is("<") {
            self.skip_angle()?;
        }
        loop {
            if self.accept_sym("[") {
                self.expect_sym("]")?;
                ty.push_str("[]");
            } else if self.accept_sym("...") {
                ty.push_str("...");
                break;
            } else {
                break;
            }
        }
        Ok(ty)
    }

    fn consume_modifiers_capturing(&mut self) -> (bool, Vec<String>) {
        let mut is_static = false;
        let mut annotations = Vec::new();
        loop {
            annotations.extend(self.parse_annotations().unwrap_or_default());
            match self.peek() {
                Some(Tok::Ident(name)) if MODIFIERS.contains(&name.as_str()) => {
                    if name == "static" {
                        is_static = true;
                    }
                    self.pos += 1;
                }
                _ => break,
            }
        }
        annotations.extend(self.parse_annotations().unwrap_or_default());
        (is_static, annotations)
    }

    fn consume_modifiers(&mut self) -> bool {
        self.consume_modifiers_capturing().0
    }

    fn parse_params(&mut self) -> Result<Vec<(String, String)>, JavaError> {
        self.expect_sym("(")?;
        let mut params = Vec::new();
        if self.accept_sym(")") {
            return Ok(params);
        }
        loop {
            self.consume_modifiers();
            if self.sym_is("<") {
                self.skip_angle()?; // generic method type params (rare here)
            }
            let ty = self.parse_type()?;
            if self.accept_sym("...") && !ty.ends_with("...") {
                // varargs spelling already consumed by parse_type; tolerate
            }
            let name = self.expect_ident()?;
            let mut full_ty = ty;
            while self.accept_sym("[") {
                self.expect_sym("]")?;
                full_ty.push_str("[]");
            }
            params.push((full_ty, name));
            if self.accept_sym(",") {
                continue;
            }
            self.expect_sym(")")?;
            break;
        }
        Ok(params)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, JavaError> {
        self.expect_sym("{")?;
        let mut stmts = Vec::new();
        while !self.sym_is("}") && !self.at_eof() {
            stmts.push(self.parse_stmt()?);
        }
        self.expect_sym("}")?;
        Ok(stmts)
    }

    /// Parses one statement (also used for single-statement if/loop bodies).
    fn parse_stmt_as_one(&mut self) -> Result<Vec<Stmt>, JavaError> {
        Ok(vec![self.parse_stmt()?])
    }

    fn try_local_decls(&mut self) -> Result<Option<Vec<Stmt>>, JavaError> {
        let saved = self.pos;
        let ty = match self.parse_type() {
            Ok(ty) => ty,
            Err(_) => {
                self.pos = saved;
                return Ok(None);
            }
        };
        // A declaration needs `Type name` followed by =, ;, ,, or [
        let is_decl = matches!(self.peek(), Some(Tok::Ident(_)))
            && matches!(self.peek_at(1), Some(Tok::Sym(s)) if matches!(s.as_str(), "=" | ";" | "," | "["));
        if !is_decl {
            self.pos = saved;
            return Ok(None);
        }
        let mut decls = Vec::new();
        loop {
            let name = self.expect_ident()?;
            while self.accept_sym("[") {
                self.expect_sym("]")?;
            }
            let init = if self.accept_sym("=") { Some(self.parse_expr()?) } else { None };
            decls.push(Stmt::LocalDecl { ty: ty.clone(), name, init });
            if self.accept_sym(",") {
                continue;
            }
            break;
        }
        self.expect_sym(";")?;
        Ok(Some(decls))
    }

    /// Speculatively parses `Type name : expr) body` after `for (`.
    /// Restores the cursor and returns `None` for classic `for` headers.
    fn try_enhanced_for(&mut self) -> Result<Option<Stmt>, JavaError> {
        let saved = self.pos;
        let attempt = (|| -> Result<Stmt, JavaError> {
            self.consume_modifiers();
            let ty = self.parse_type()?;
            let name = self.expect_ident()?;
            if !self.accept_sym(":") {
                return Err(JavaError::Parse("not an enhanced for".into()));
            }
            let iterable = self.parse_expr()?;
            self.expect_sym(")")?;
            let body = self.parse_stmt_as_one()?;
            Ok(Stmt::ForEach { ty, name, iterable: Box::new(iterable), body })
        })();
        match attempt {
            Ok(stmt) => Ok(Some(stmt)),
            Err(_) => {
                self.pos = saved;
                Ok(None)
            }
        }
    }

    fn parse_stmt(&mut self) -> Result<Stmt, JavaError> {
        self.skip_annotations()?;
        if self.sym_is("{") {
            return Ok(Stmt::Block(self.parse_block()?));
        }
        if self.accept_sym(";") {
            return Ok(Stmt::Empty);
        }
        if self.accept_kw("if") {
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let then_stmts = self.parse_stmt_as_one()?;
            let else_stmts = if self.accept_kw("else") { self.parse_stmt_as_one()? } else { Vec::new() };
            return Ok(Stmt::If { cond, then_stmts, else_stmts });
        }
        if self.accept_kw("while") {
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let body = self.parse_stmt_as_one()?;
            return Ok(Stmt::While { cond, body });
        }
        if self.accept_kw("do") {
            let body = self.parse_stmt_as_one()?;
            if !self.accept_kw("while") {
                return Err(JavaError::Parse("expected 'while' after do".into()));
            }
            self.expect_sym("(")?;
            let cond = self.parse_expr()?;
            self.expect_sym(")")?;
            self.expect_sym(";")?;
            return Ok(Stmt::While { cond, body });
        }
        if self.accept_kw("for") {
            self.expect_sym("(")?;
            if let Some(stmt) = self.try_enhanced_for()? {
                return Ok(stmt);
            }
            let saved = self.pos;
            let init: Stmt = if self.accept_sym(";") {
                Stmt::Empty
            } else if let Some(mut decls) = self.try_local_decls()? {
                // try_local_decls consumed the ';' separator
                if decls.len() == 1 {
                    decls.remove(0)
                } else {
                    Stmt::Block(decls)
                }
            } else {
                self.pos = saved;
                let expr = self.parse_expr()?;
                self.expect_sym(";")?;
                Stmt::ExprStmt(expr)
            };
            let cond = if self.sym_is(";") {
                None
            } else {
                Some(self.parse_expr()?)
            };
            self.expect_sym(";")?;
            let mut update = Vec::new();
            while !self.sym_is(")") && !self.at_eof() {
                update.push(self.parse_expr()?);
                if !self.accept_sym(",") {
                    break;
                }
            }
            self.expect_sym(")")?;
            let body = self.parse_stmt_as_one()?;
            return Ok(Stmt::For { init: Box::new(init), cond, update, body });
        }
        if self.accept_kw("return") {
            if self.accept_sym(";") {
                return Ok(Stmt::Return(None));
            }
            let expr = self.parse_expr()?;
            self.expect_sym(";")?;
            return Ok(Stmt::Return(Some(expr)));
        }
        if self.accept_kw("break") {
            if matches!(self.peek(), Some(Tok::Ident(_))) {
                self.bump();
            }
            self.expect_sym(";")?;
            return Ok(Stmt::Break);
        }
        if self.accept_kw("continue") {
            if matches!(self.peek(), Some(Tok::Ident(_))) {
                self.bump();
            }
            self.expect_sym(";")?;
            return Ok(Stmt::Continue);
        }
        if self.accept_kw("throw") {
            let expr = self.parse_expr()?;
            self.expect_sym(";")?;
            return Ok(Stmt::ExprStmt(expr));
        }
        if self.accept_kw("synchronized") {
            self.expect_sym("(")?;
            let _cond = self.parse_expr()?;
            self.expect_sym(")")?;
            let body = self.parse_stmt_as_one()?;
            return Ok(Stmt::Block(body));
        }
        if self.accept_kw("try") {
            // try/catch/finally: merge all blocks into one sequential block
            let mut all = Vec::new();
            if self.sym_is("{") {
                all.extend(self.parse_block()?);
            }
            loop {
                if self.accept_kw("catch") {
                    if self.sym_is("(") {
                        self.skip_balanced_parens()?;
                    }
                    if self.sym_is("{") {
                        all.extend(self.parse_block()?);
                    }
                    continue;
                }
                if self.accept_kw("finally") {
                    if self.sym_is("{") {
                        all.extend(self.parse_block()?);
                    }
                    continue;
                }
                break;
            }
            return Ok(Stmt::Block(all));
        }
        if self.accept_kw("switch") {
            if self.sym_is("(") {
                self.skip_balanced_parens()?;
            }
            if self.sym_is("{") {
                self.skip_balanced_braces()?;
            }
            return Ok(Stmt::Empty);
        }
        if let Some(mut decls) = self.try_local_decls()? {
            if decls.len() == 1 {
                return Ok(decls.remove(0));
            }
            return Ok(Stmt::Block(decls));
        }
        // Labelled statement `label: stmt`
        if matches!(self.peek(), Some(Tok::Ident(_))) && matches!(self.peek_at(1), Some(Tok::Sym(s)) if s == ":") {
            self.pos += 2;
            return self.parse_stmt();
        }
        let expr = self.parse_expr()?;
        self.expect_sym(";")?;
        // `name = expr;` parses as an assignment expression; normalize.
        if let Expr::Assign { target, op, value } = expr {
            return Ok(Stmt::Assign { target: *target, op, value: *value });
        }
        Ok(Stmt::ExprStmt(expr))
    }

    fn parse_expr(&mut self) -> Result<Expr, JavaError> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<Expr, JavaError> {
        let lhs = self.parse_ternary()?;
        let op = match self.peek() {
            Some(Tok::Sym(s))
                if matches!(s.as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=") =>
            {
                s.clone()
            }
            _ => return Ok(lhs),
        };
        self.pos += 1;
        let value = self.parse_assignment()?;
        Ok(Expr::Assign { target: Box::new(lhs), op, value: Box::new(value) })
    }

    fn parse_ternary(&mut self) -> Result<Expr, JavaError> {
        let cond = self.parse_binary(0)?;
        if self.accept_sym("?") {
            let then_expr = self.parse_expr()?;
            self.expect_sym(":")?;
            let else_expr = self.parse_assignment()?;
            return Ok(Expr::Ternary { cond: Box::new(cond), then_expr: Box::new(then_expr), else_expr: Box::new(else_expr) });
        }
        Ok(cond)
    }

    fn parse_binary(&mut self, level: usize) -> Result<Expr, JavaError> {
        const LEVELS: [&[&str]; 6] = [
            &["||"],
            &["&&"],
            &["==", "!="],
            &["<", "<=", ">", ">=", "instanceof"],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        if level >= LEVELS.len() {
            return self.parse_unary();
        }
        let mut left = self.parse_binary(level + 1)?;
        loop {
            let op = match self.peek() {
                Some(Tok::Sym(s)) if LEVELS[level].contains(&s.as_str()) => s.clone(),
                Some(Tok::Ident(s)) if s == "instanceof" && LEVELS[level].contains(&"instanceof") => {
                    s.clone()
                }
                _ => break,
            };
            self.pos += 1;
            if op == "instanceof" {
                let _ty = self.parse_type()?;
                left = Expr::Binary { op, left: Box::new(left), right: Box::new(Expr::Null) };
                continue;
            }
            let right = self.parse_binary(level + 1)?;
            left = Expr::Binary { op, left: Box::new(left), right: Box::new(right) };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, JavaError> {
        for prefix in ["!", "-", "+", "++", "--", "~"] {
            if self.accept_sym(prefix) {
                let expr = self.parse_unary()?;
                return Ok(Expr::Unary { op: prefix.to_string(), expr: Box::new(expr) });
            }
        }
        self.parse_postfix()
    }

    fn parse_args(&mut self) -> Result<Vec<Expr>, JavaError> {
        self.expect_sym("(")?;
        let mut args = Vec::new();
        if self.accept_sym(")") {
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if self.accept_sym(",") {
                continue;
            }
            self.expect_sym(")")?;
            break;
        }
        Ok(args)
    }

    fn parse_postfix(&mut self) -> Result<Expr, JavaError> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.accept_sym(".") {
                // generic method call `x.<T>m(...)`
                if self.sym_is("<") {
                    self.skip_angle()?;
                }
                if self.accept_sym("<") {
                    // (already skipped above in one branch; tolerate)
                }
                if self.accept_sym("class") {
                    continue;
                }
                let name = self.expect_ident()?;
                if self.sym_is("(") {
                    let args = self.parse_args()?;
                    expr = Expr::Call { receiver: Some(Box::new(expr)), method: name, args };
                } else {
                    expr = Expr::Field { receiver: Box::new(expr), name };
                }
                continue;
            }
            if self.accept_sym("[") {
                let index = self.parse_expr()?;
                self.expect_sym("]")?;
                expr = Expr::Index { receiver: Box::new(expr), index: Box::new(index) };
                continue;
            }
            if self.accept_sym("++") {
                expr = Expr::Postfix { op: "++".to_string(), expr: Box::new(expr) };
                continue;
            }
            if self.accept_sym("--") {
                expr = Expr::Postfix { op: "--".to_string(), expr: Box::new(expr) };
                continue;
            }
            if self.sym_is("(") {
                if let Expr::Var(name) = expr {
                    let args = self.parse_args()?;
                    expr = Expr::Call { receiver: None, method: name, args };
                    continue;
                }
                let args = self.parse_args()?;
                expr = Expr::Call { receiver: Some(Box::new(expr)), method: String::new(), args };
                continue;
            }
            break;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, JavaError> {
        match self.bump() {
            Some(Tok::Int(v)) => Ok(Expr::Int(v)),
            Some(Tok::Float(v)) => Ok(Expr::Float(v)),
            Some(Tok::Str(s)) => Ok(Expr::Str(s)),
            Some(Tok::Ident(name)) => match name.as_str() {
                "true" => Ok(Expr::Bool(true)),
                "false" => Ok(Expr::Bool(false)),
                "null" => Ok(Expr::Null),
                "new" => {
                    // `new Type(args)`, `new Type<...>(args)`, `new Type[] {...}`
                    self.skip_annotations()?;
                    let type_name = self.parse_type()?;
                    if self.sym_is("[") {
                        // array creation: consume dimensions and optional init
                        let mut count = None;
                        while self.accept_sym("[") {
                            if !self.sym_is("]") {
                                count = Some(self.parse_expr()?);
                            }
                            self.expect_sym("]")?;
                        }
                        if self.sym_is("{") {
                            self.skip_balanced_braces()?;
                        }
                        if let Some(count_expr) = count {
                            return Ok(Expr::New { type_name, args: vec![count_expr] });
                        }
                        return Ok(Expr::New { type_name, args: Vec::new() });
                    }
                    let args = if self.sym_is("(") { self.parse_args()? } else { Vec::new() };
                    if self.sym_is("{") {
                        self.skip_balanced_braces()?; // anonymous class body
                    }
                    Ok(Expr::New { type_name, args })
                }
                _ => Ok(Expr::Var(name)),
            },
            Some(Tok::Sym(s)) if s == "(" => {
                // Cast `(type) unary` or parenthesized expression.
                let saved = self.pos;
                if let Ok(ty) = self.parse_type()
                    && self.accept_sym(")")
                {
                        // Only treat as cast when what follows can start a unary
                        // expression and the parens didn't wrap a plain variable:
                        // our parse_type would have consumed a single Var name,
                        // which is ambiguous; require the following token to
                        // start an operand and ty to look like a real type.
                        let looks_like_operand = matches!(
                            self.peek(),
                            Some(Tok::Int(_))
                                | Some(Tok::Float(_))
                                | Some(Tok::Str(_))
                                | Some(Tok::Ident(_))
                        ) || matches!(self.peek(), Some(Tok::Sym(s2)) if matches!(s2.as_str(), "(" | "-" | "+" | "!" | "~" | "++" | "--"));
                        let is_primitive = matches!(
                            ty.as_str(),
                            "int" | "long" | "boolean" | "double" | "float" | "char" | "byte" | "short" | "void"
                        );
                        if looks_like_operand && (is_primitive || ty.chars().next().is_some_and(|c| c.is_ascii_uppercase()) || ty.contains('.')) {
                            let expr = self.parse_unary()?;
                            return Ok(Expr::Cast { ty, expr: Box::new(expr) });
                    }
                }
                self.pos = saved;
                let expr = self.parse_expr()?;
                self.expect_sym(")")?;
                Ok(expr)
            }
            Some(Tok::Sym(s)) if s == "<" => {
                // Diamond handled in `new`; stray '<' here means a cast/generic
                // primary we do not model: consume to '>' and retry operand.
                self.pos -= 1;
                self.skip_angle()?;
                self.parse_unary()
            }
            other => Err(JavaError::Parse(format!("unexpected token {other:?} at token {}", self.pos))),
        }
    }

    fn parse_member(&mut self, type_name: &str, decl: &mut ParsedTypeDecl) -> Result<(), JavaError> {
        let (is_static, annotations) = self.consume_modifiers_capturing();
        if self.at_eof() || self.sym_is("}") {
            return Ok(());
        }
        if self.accept_sym(";") {
            return Ok(());
        }
        // Nested type declaration.
        if self.ident_is("class") || self.ident_is("interface") || self.ident_is("record") || self.ident_is("enum") {
            let nested_decl = self.parse_type_decl()?;
            self.nested.push(nested_decl);
            return Ok(());
        }
        if self.accept_sym("@") {
            // @interface nested
            let nested_decl = self.parse_type_decl_after_at()?;
            self.nested.push(nested_decl);
            return Ok(());
        }
        // Constructor: `TypeName(...)` with no return type.
        if matches!(self.peek(), Some(Tok::Ident(name)) if name == type_name)
            && matches!(self.peek_at(1), Some(Tok::Sym(s)) if s == "(")
        {
            self.bump();
            let params = self.parse_params()?;
            let (has_body, body) = self.parse_method_rest()?;
            decl.methods.push(ParsedMethod {
                name: type_name.to_string(),
                return_type: "void".to_string(),
                params,
                is_static,
                is_constructor: true,
                has_body,
                body,
                annotations,
            });
            return Ok(());
        }
        // Generic method prefix `<T> Ret name(...)`
        if self.sym_is("<") {
            self.skip_angle()?;
        }
        let saved = self.pos;
        let ty = match self.parse_type() {
            Ok(ty) => ty,
            Err(_) => {
                self.pos = saved;
                // Skip to next ';' or '}' to stay in sync.
                let before = self.pos;
                self.skip_to_member_end();
                if self.pos == before {
                    self.bump();
                }
                return Ok(());
            }
        };
        let name = match self.expect_ident() {
            Ok(n) => n,
            Err(_) => {
                self.skip_to_member_end();
                return Ok(());
            }
        };
        // Array brackets after the name (`int a[];`)
        let mut full_ty = ty.clone();
        while self.accept_sym("[") {
            self.expect_sym("]")?;
            full_ty.push_str("[]");
        }
        if self.sym_is("(") {
            let params = self.parse_params()?;
            let (has_body, body) = self.parse_method_rest()?;
            decl.methods.push(ParsedMethod {
                name,
                return_type: full_ty,
                params,
                is_static,
                is_constructor: false,
                has_body,
                body,
                annotations,
            });
            return Ok(());
        }
        // Field declarator(s): `Type a = ..., b;` keeping initializer exprs.
        let mut cur_ty = full_ty;
        let mut cur_name = name;
        loop {
            let init = if self.accept_sym("=") {
                if self.sym_is("{") {
                    self.skip_balanced_braces()?;
                    None
                } else {
                    Some(self.parse_expr()?)
                }
            } else {
                None
            };
            decl.fields.push((cur_ty.clone(), cur_name.clone()));
            decl.field_inits.push((cur_ty.clone(), cur_name, init));
            if !self.accept_sym(",") {
                break;
            }
            cur_name = self.expect_ident()?;
            while self.accept_sym("[") {
                self.expect_sym("]")?;
                cur_ty.push_str("[]");
            }
        }
        self.expect_sym(";")?;
        Ok(())
    }

    fn skip_to_member_end(&mut self) {
        let mut depth_paren = 0i32;
        loop {
            match self.bump() {
                None => break,
                Some(Tok::Sym(s)) if s == ";" && depth_paren == 0 => break,
                Some(Tok::Sym(s)) if s == "}" && depth_paren == 0 => {
                    self.pos -= 1;
                    break;
                }
                Some(Tok::Sym(s)) if s == "(" => depth_paren += 1,
                Some(Tok::Sym(s)) if s == ")" => depth_paren -= 1,
                Some(Tok::Sym(s)) if s == "{" => {
                    self.skip_balanced_braces_after_open().ok();
                    break;
                }
                _ => {}
            }
        }
    }

    fn skip_balanced_braces_after_open(&mut self) -> Result<(), JavaError> {
        let mut depth = 1i32;
        while depth > 0 && !self.at_eof() {
            match self.bump() {
                Some(Tok::Sym(s)) if s == "{" => depth += 1,
                Some(Tok::Sym(s)) if s == "}" => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn parse_method_rest(&mut self) -> Result<(bool, Vec<Stmt>), JavaError> {
        // Optional `throws ...` clause.
        if self.accept_kw("throws") {
            loop {
                self.parse_qualified_name().ok();
                if self.accept_sym(",") {
                    continue;
                }
                break;
            }
        }
        if self.accept_sym(";") {
            return Ok((false, Vec::new()));
        }
        if self.sym_is("{") {
            let body = self.parse_block()?;
            return Ok((true, body));
        }
        Err(JavaError::Parse(format!("expected method body or ';' at token {}", self.pos)))
    }

    fn parse_type_decl_after_at(&mut self) -> Result<ParsedTypeDecl, JavaError> {
        // Consumed '@' already; expect `interface Name { ... }`
        if !self.accept_kw("interface") {
            return Err(JavaError::Parse("expected 'interface' after '@'".into()));
        }
        let name = self.expect_ident()?;
        self.skip_to_open_brace()?;
        let mut decl = ParsedTypeDecl {
            name: name.clone(),
            kind: TypeKind::Annotation,
            methods: Vec::new(),
            fields: Vec::new(),
            field_inits: Vec::new(),
            annotations: Vec::new(),
        };
        self.expect_sym("{")?;
        while !self.sym_is("}") && !self.at_eof() {
            self.parse_member(&name, &mut decl)?;
        }
        self.expect_sym("}")?;
        Ok(decl)
    }

    fn skip_to_open_brace(&mut self) -> Result<(), JavaError> {
        // Skip type parameters, extends/implements/permits/record header.
        let mut paren = 0i32;
        loop {
            match self.peek() {
                None => return Err(JavaError::Parse("type declaration without body".into())),
                Some(Tok::Sym(s)) if s == "{" && paren == 0 => return Ok(()),
                Some(Tok::Sym(s)) if s == "(" => {
                    paren += 1;
                    self.pos += 1;
                }
                Some(Tok::Sym(s)) if s == ")" => {
                    paren -= 1;
                    self.pos += 1;
                }
                Some(Tok::Sym(s)) if s == "<" => {
                    self.skip_angle()?;
                }
                Some(Tok::Sym(s)) if s == ";" && paren == 0 => {
                    return Err(JavaError::Parse("type declaration without body".into()));
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
    }

    fn parse_type_decl(&mut self) -> Result<ParsedTypeDecl, JavaError> {
        let mut annotations = self.parse_annotations()?;
        let (_, modifier_annotations) = self.consume_modifiers_capturing();
        annotations.extend(modifier_annotations);
        let kind = if self.accept_kw("class") {
            TypeKind::Class
        } else if self.accept_kw("interface") {
            TypeKind::Interface
        } else if self.accept_kw("record") {
            TypeKind::Record
        } else if self.accept_kw("enum") {
            TypeKind::Enum
        } else if self.accept_sym("@") {
            if !self.accept_kw("interface") {
                return Err(JavaError::Parse("expected 'interface' after '@'".into()));
            }
            TypeKind::Annotation
        } else {
            return Err(JavaError::Parse(format!("expected type declaration at token {}", self.pos)));
        };
        let name = self.expect_ident()?;
        if kind == TypeKind::Record && self.sym_is("(") {
            self.skip_balanced_parens()?;
        }
        self.skip_to_open_brace()?;
        self.expect_sym("{")?;
        let mut decl = ParsedTypeDecl {
            name: name.clone(),
            kind,
            methods: Vec::new(),
            fields: Vec::new(),
            field_inits: Vec::new(),
            annotations,
        };
        while !self.sym_is("}") && !self.at_eof() {
            self.parse_member(&name, &mut decl)?;
        }
        self.expect_sym("}")?;
        Ok(decl)
    }
}

/// Parses a whole `.java` source file.
pub fn parse_java_source(src: &str) -> Result<ParsedJavaFile, JavaError> {
    let toks = lex(src)?;
    let mut parser = Parser { toks, pos: 0, nested: Vec::new() };
    let mut package = None;
    let mut imports = Vec::new();
    let mut types = Vec::new();
    loop {
        if parser.at_eof() {
            break;
        }
        if parser.accept_kw("package") {
            let name = parser.parse_qualified_name()?;
            parser.expect_sym(";")?;
            package = Some(name);
            continue;
        }
        if parser.accept_kw("import") {
            parser.accept_kw("static");
            let name = parser.parse_qualified_name()?;
            parser.expect_sym(";")?;
            imports.push(name);
            continue;
        }
        if parser.accept_sym(";") {
            continue;
        }
        let before = parser.pos;
        let decl = parser.parse_type_decl()?;
        types.push(decl);
        types.append(&mut parser.nested);
        if parser.pos == before {
            return Err(JavaError::Parse("parser made no progress at top level".into()));
        }
    }
    Ok(ParsedJavaFile { package, imports, types })
}

// -------------------------------------------------------------- lifter

fn simple_type_name(ty: &str) -> &str {
    let base = ty.rsplit('.').next().unwrap_or(ty);
    base.trim_end_matches("[]").trim_end_matches("...")
}

fn canonical_energy_fluid_redstone_hook(method: &str) -> Option<(u32, IrType)> {
    Some(match method {
        "getEnergyHandler" | "getEnergyCapability" => (HOOK_ENERGY_GET_HANDLER, IrType::Ref),
        "getEnergyStored" => (HOOK_ENERGY_GET_STORED, IrType::I32),
        "getMaxEnergyStored" => (HOOK_ENERGY_GET_CAPACITY, IrType::I32),
        "receiveEnergy" => (HOOK_ENERGY_RECEIVE, IrType::I32),
        "extractEnergy" => (HOOK_ENERGY_EXTRACT, IrType::I32),
        "getFluidHandler" | "getFluidCapability" => (HOOK_FLUID_GET_HANDLER, IrType::Ref),
        "getFluidId" => (HOOK_FLUID_GET_ID, IrType::I32),
        "getFluidAmount" => (HOOK_FLUID_GET_AMOUNT, IrType::I32),
        "fill" | "fillFluid" => (HOOK_FLUID_FILL, IrType::I32),
        "drain" | "drainFluid" => (HOOK_FLUID_DRAIN, IrType::Ref),
        "getBestNeighborSignal" | "getSignal" | "getRedstoneSignal" => {
            (HOOK_REDSTONE_GET, IrType::I32)
        }
        "setRedstoneSignal" => (HOOK_REDSTONE_SET, IrType::I32),
        "setChanged" | "markDirty" => (HOOK_BE_MARK_DIRTY, IrType::I32),
        "getDirtyVersion" | "getStateVersion" => (HOOK_BE_GET_VERSION, IrType::I32),
        _ => return None,
    })
}

fn canonical_gameplay_hook(method: &str) -> Option<(u32, IrType)> {
    Some(match method {
        "spawnEntity" => (HOOK_ENTITY_SPAWN, IrType::I32),
        "entityGetX" => (HOOK_ENTITY_GET_X, IrType::I32),
        "entityGetY" => (HOOK_ENTITY_GET_Y, IrType::I32),
        "entityGetZ" => (HOOK_ENTITY_GET_Z, IrType::I32),
        "stepMove" => (HOOK_ENTITY_STEP_MOVE, IrType::I32),
        "queryNearbyEntities" => (HOOK_ENTITY_QUERY_NEARBY, IrType::I32),
        "pathStep" => (HOOK_ENTITY_PATH_STEP, IrType::I32),
        "getBackoffTicks" => (HOOK_ENTITY_GET_BACKOFF_TICKS, IrType::I32),
        "getSkippedPathEvals" => (HOOK_ENTITY_GET_SKIPPED_PATH_EVALS, IrType::I32),
        "setEntityHealth" => (HOOK_ENTITY_SET_HEALTH, IrType::I32),
        "registerRecipe" => (HOOK_RECIPE_REGISTER, IrType::I32),
        "setRecipeCost" => (HOOK_RECIPE_SET_COST, IrType::I32),
        "matchRecipe" => (HOOK_RECIPE_MATCH, IrType::I32),
        "createCraftingStation" => (HOOK_CRAFTING_STATION_CREATE, IrType::I32),
        "tickCraftingStation" => (HOOK_CRAFTING_STATION_TICK, IrType::I32),
        "getCraftingProgress" => (HOOK_CRAFTING_PROGRESS_GET, IrType::I32),
        "getCompletedCrafts" => (HOOK_CRAFTING_COMPLETED_GET, IrType::I32),
        "createMultiblock" => (HOOK_MULTIBLOCK_CREATE, IrType::I32),
        "validateMultiblock" => (HOOK_MULTIBLOCK_VALIDATE, IrType::I32),
        "attachMultiblockPorts" => (HOOK_MULTIBLOCK_ATTACH_PORTS, IrType::I32),
        "tickMultiblock" => (HOOK_MULTIBLOCK_TICK, IrType::I32),
        "isMultiblockFormed" => (HOOK_MULTIBLOCK_IS_FORMED, IrType::Bool),
        "getMultiblockTotalFe" => (HOOK_MULTIBLOCK_GET_TOTAL_FE, IrType::I32),
        "getMultiblockValidations" => (HOOK_MULTIBLOCK_GET_VALIDATIONS, IrType::I32),
        _ => return None,
    })
}

fn type_to_ir(ty: &str) -> IrType {
    match simple_type_name(ty) {
        "void" => IrType::Void,
        "boolean" | "Boolean" => IrType::Bool,
        "int" | "short" | "byte" | "char" | "Integer" => IrType::I32,
        "long" | "Long" => IrType::I64,
        "double" | "float" | "Double" | "Float" => IrType::F64,
        _ => IrType::Ref,
    }
}

struct Builder {
    func: IrFunc,
    env: HashMap<String, IrValue>,
    current: u32,
    terminated: bool,
    loops: Vec<(u32, u32)>, // (header, end)
    var_types: HashMap<String, String>,
    field_types: HashMap<String, IrType>,
    field_type_names: HashMap<String, String>,
    field_names: HashSet<String>,
    local_names: HashSet<String>,
    foreach_seq: usize,
}

impl Builder {
    fn new(func: IrFunc, current: u32) -> Self {
        Self {
            func,
            env: HashMap::new(),
            current,
            terminated: false,
            loops: Vec::new(),
            var_types: HashMap::new(),
            field_types: HashMap::new(),
            field_type_names: HashMap::new(),
            field_names: HashSet::new(),
            local_names: HashSet::new(),
            foreach_seq: 0,
        }
    }

    fn is_field_var(&self, name: &str) -> bool {
        self.field_names.contains(name) && !self.local_names.contains(name)
    }

    fn get_field(&mut self, name: &str, ty: IrType) -> IrValue {
        let recv = self.env.get("this").copied();
        self.emit_value(
            IrOp::CallHost { hook_id: hook_id(&format!("getfield:{name}")), arg0: recv, arg1: None },
            ty,
        )
    }

    fn put_field(&mut self, name: &str, value: IrValue) {
        let recv = self.env.get("this").copied();
        self.emit_no_result(
            IrOp::CallHost { hook_id: hook_id(&format!("putfield:{name}")), arg0: recv, arg1: Some(value) },
            IrType::Void,
        );
    }

    fn declare_local(&mut self, ty: &str, name: &str, value: IrValue) {
        self.local_names.insert(name.to_string());
        self.var_types.insert(name.to_string(), simple_type_name(ty).to_string());
        self.env.insert(name.to_string(), value);
    }

    fn new_block(&mut self) -> u32 {
        self.func.add_block()
    }

    fn switch(&mut self, block: u32) {
        self.current = block;
        self.terminated = false;
    }

    fn ensure_live(&mut self) {
        if self.terminated {
            let block = self.new_block();
            self.switch(block);
        }
    }

    fn emit_value(&mut self, op: IrOp, ty: IrType) -> IrValue {
        self.ensure_live();
        let result = self.func.alloc_value();
        self.func.push_inst(self.current, IrInst::new(Some(result), ty, op));
        result
    }

    fn emit_no_result(&mut self, op: IrOp, ty: IrType) {
        self.ensure_live();
        self.func.push_inst(self.current, IrInst::new(None, ty, op));
    }

    fn term(&mut self, op: IrOp) {
        if self.terminated {
            let block = self.new_block();
            self.switch(block);
        }
        self.func.push_inst(self.current, IrInst::new(None, IrType::Void, op));
        self.terminated = true;
    }

    fn const_zero(&mut self, ty: IrType) -> IrValue {
        match ty {
            IrType::Bool => self.emit_value(IrOp::ConstBool(false), IrType::Bool),
            IrType::I64 => self.emit_value(IrOp::ConstI64(0), IrType::I64),
            _ => self.emit_value(IrOp::ConstI32(0), IrType::I32),
        }
    }

    fn var_or_zero(&mut self, name: &str, ty: IrType) -> IrValue {
        if let Some(value) = self.env.get(name) {
            return *value;
        }
        let value = self.const_zero(ty);
        self.env.insert(name.to_string(), value);
        value
    }

    fn binary_op(&mut self, op: &str, left: IrValue, right: IrValue) -> IrValue {
        match op {
            "+" => self.emit_value(IrOp::Add(left, right), IrType::I32),
            "-" => self.emit_value(IrOp::Sub(left, right), IrType::I32),
            "*" => self.emit_value(IrOp::Mul(left, right), IrType::I32),
            "/" => self.emit_value(IrOp::Div(left, right), IrType::I32),
            "%" => self.emit_value(IrOp::Rem(left, right), IrType::I32),
            "==" => self.emit_value(IrOp::Eq(left, right), IrType::Bool),
            "!=" => self.emit_value(IrOp::Ne(left, right), IrType::Bool),
            "<" => self.emit_value(IrOp::Lt(left, right), IrType::Bool),
            "<=" => self.emit_value(IrOp::Le(left, right), IrType::Bool),
            ">" => self.emit_value(IrOp::Gt(left, right), IrType::Bool),
            ">=" => self.emit_value(IrOp::Ge(left, right), IrType::Bool),
            "&&" => self.emit_value(
                IrOp::CallHost { hook_id: hook_id("and"), arg0: Some(left), arg1: Some(right) },
                IrType::Bool,
            ),
            "||" => self.emit_value(
                IrOp::CallHost { hook_id: hook_id("or"), arg0: Some(left), arg1: Some(right) },
                IrType::Bool,
            ),
            _ => self.emit_value(
                IrOp::CallHost { hook_id: hook_id(op), arg0: Some(left), arg1: Some(right) },
                IrType::Bool,
            ),
        }
    }

    fn eval(&mut self, expr: &Expr) -> IrValue {
        match expr {
            Expr::Int(v) => {
                if let Ok(v32) = i32::try_from(*v) {
                    self.emit_value(IrOp::ConstI32(v32), IrType::I32)
                } else {
                    self.emit_value(IrOp::ConstI64(*v), IrType::I64)
                }
            }
            Expr::Float(_) => self.emit_value(
                IrOp::CallHost { hook_id: hook_id("const.float"), arg0: None, arg1: None },
                IrType::F64,
            ),
            Expr::Str(_) => self.emit_value(
                IrOp::CallHost { hook_id: hook_id("const.string"), arg0: None, arg1: None },
                IrType::Ref,
            ),
            Expr::Bool(b) => self.emit_value(IrOp::ConstBool(*b), IrType::Bool),
            Expr::Null => self.emit_value(
                IrOp::CallHost { hook_id: hook_id("null"), arg0: None, arg1: None },
                IrType::Ref,
            ),
            Expr::Var(name) => {
                if let Some(value) = self.env.get(name) {
                    *value
                } else if self.is_field_var(name) {
                    let ty = self.field_types.get(name).copied().unwrap_or(IrType::I32);
                    self.get_field(name, ty)
                } else {
                    self.var_or_zero(name, IrType::I32)
                }
            }
            Expr::Binary { op, left, right } => {
                let l = self.eval(left);
                let r = self.eval(right);
                self.binary_op(op, l, r)
            }
            Expr::Unary { op, expr } => {
                let v = self.eval(expr);
                match op.as_str() {
                    "!" => {
                        let f = self.emit_value(IrOp::ConstBool(false), IrType::Bool);
                        self.emit_value(IrOp::Eq(v, f), IrType::Bool)
                    }
                    "-" => {
                        let z = self.emit_value(IrOp::ConstI32(0), IrType::I32);
                        self.emit_value(IrOp::Sub(z, v), IrType::I32)
                    }
                    "+" => v,
                    "++" | "--" => {
                        let delta = self.emit_value(IrOp::ConstI32(1), IrType::I32);
                        let new_value = if op == "++" {
                            self.emit_value(IrOp::Add(v, delta), IrType::I32)
                        } else {
                            self.emit_value(IrOp::Sub(v, delta), IrType::I32)
                        };
                        self.assign_to(expr, new_value);
                        new_value
                    }
                    _ => self.emit_value(
                        IrOp::CallHost { hook_id: hook_id("unary"), arg0: Some(v), arg1: None },
                        IrType::I32,
                    ),
                }
            }
            Expr::Postfix { op, expr } => {
                let old = self.eval(expr);
                let delta = self.emit_value(IrOp::ConstI32(1), IrType::I32);
                let new_value = if op == "++" {
                    self.emit_value(IrOp::Add(old, delta), IrType::I32)
                } else {
                    self.emit_value(IrOp::Sub(old, delta), IrType::I32)
                };
                self.assign_to(expr, new_value);
                old
            }
            Expr::Assign { target, op, value } => {
                let rhs = self.eval(value);
                let stored = if op == "=" {
                    rhs
                } else {
                    let current = self.eval(target);
                    let base_op = op.trim_end_matches('=');
                    self.binary_op(base_op, current, rhs)
                };
                self.assign_to(target, stored);
                stored
            }
            Expr::Call { receiver, method, args } => {
                let receiver_is_type = matches!(receiver.as_deref(), Some(Expr::Var(n)) if n.chars().next().is_some_and(|c| c.is_ascii_uppercase()));
                let recv_value = match receiver {
                    Some(inner) if !receiver_is_type => Some(self.eval(inner)),
                    _ => None,
                };
                let mut arg_values = Vec::new();
                for arg in args {
                    arg_values.push(self.eval(arg));
                }
                let arg0 = recv_value.or_else(|| arg_values.first().copied());
                let arg1 = if recv_value.is_some() {
                    arg_values.first().copied()
                } else {
                    arg_values.get(1).copied()
                };
                let recv_ty_name = match receiver.as_deref() {
                    Some(Expr::Var(n)) => self
                        .var_types
                        .get(n)
                        .cloned()
                        .or_else(|| self.field_type_names.get(n).cloned()),
                    _ => None,
                };
                let recv_simple = recv_ty_name.as_deref().map(simple_type_name);
                let is_map = matches!(recv_simple, Some("HashMap") | Some("Map"))
                    || (recv_simple.is_none() && matches!(method.as_str(), "put" | "containsKey"));
                let is_blockpos = recv_simple == Some("BlockPos");
                let is_itemstack = recv_simple == Some("ItemStack");
                // Structural stdlib/capability recognition (type + method
                // name only, never a mod name). `HashSet` must be the
                // tracked type itself: `Set`-typed locals keep the
                // historical list lowering. Capability/world method
                // names are distinctive, so they map by name.
                let is_string = recv_simple == Some("String")
                    || matches!(receiver.as_deref(), Some(Expr::Str(_)));
                let is_hashset = recv_simple == Some("HashSet");
                let is_level = matches!(
                    method.as_str(),
                    "getBlockState" | "setBlock" | "setBlockState"
                );
                let is_handler = matches!(
                    method.as_str(),
                    "getCapability" | "getItemHandler" | "getSlots" | "getStackInSlot" | "insertItem" | "extractItem"
                );
                let is_non_capability_stdlib = matches!(
                    recv_simple,
                    Some(
                        "String"
                            | "List"
                            | "ArrayList"
                            | "LinkedList"
                            | "ArrayDeque"
                            | "Set"
                            | "HashSet"
                            | "Map"
                            | "HashMap"
                            | "Arrays"
                            | "Collections"
                    )
                );
                let is_stdlib_type = receiver_is_type
                    && matches!(
                        receiver.as_deref(),
                        Some(Expr::Var(n))
                            if matches!(
                                simple_type_name(n),
                                "String"
                                    | "List"
                                    | "ArrayList"
                                    | "LinkedList"
                                    | "ArrayDeque"
                                    | "Set"
                                    | "HashSet"
                                    | "Map"
                                    | "HashMap"
                                    | "Arrays"
                                    | "Collections"
                                    | "Math"
                                    | "System"
                                    | "Objects"
                            )
                    );
                let canonical_call = if !receiver_is_type && !is_non_capability_stdlib {
                    canonical_energy_fluid_redstone_hook(method.as_str())
                        .or_else(|| canonical_gameplay_hook(method.as_str()))
                } else if receiver_is_type && !is_stdlib_type {
                    canonical_gameplay_hook(method.as_str())
                } else {
                    None
                };
                if let Some((hook_id, ret_ty)) = canonical_call {
                    let call_recv = if receiver_is_type {
                        None
                    } else {
                        recv_value.or_else(|| self.env.get("this").copied())
                    };
                    let call_arg0 = call_recv.or_else(|| arg_values.first().copied());
                    let call_arg1 = if call_recv.is_some() {
                        arg_values.first().copied()
                    } else {
                        arg_values.get(1).copied()
                    };
                    return self.emit_value(
                        IrOp::CallHost {
                            hook_id,
                            arg0: call_arg0,
                            arg1: call_arg1,
                        },
                        ret_ty,
                    );
                }
                match (method.as_str(), recv_value) {
                    ("put", Some(recv)) if is_map => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHMAP_PUT,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("get", Some(recv)) if is_map => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHMAP_GET,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("containsKey", Some(recv)) if is_map => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHMAP_CONTAINS_KEY,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Bool,
                    ),
                    ("size", Some(recv)) if is_map => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_HASHMAP_SIZE, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("above", Some(recv)) if is_blockpos => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_BLOCKPOS_ABOVE,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("below", Some(recv)) if is_blockpos => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_BLOCKPOS_BELOW,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("x", Some(recv)) if is_blockpos => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_BLOCKPOS_X, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("y", Some(recv)) if is_blockpos => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_BLOCKPOS_Y, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("z", Some(recv)) if is_blockpos => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_BLOCKPOS_Z, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("grow", Some(recv)) if is_itemstack => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_ITEMSTACK_GROW,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("shrink", Some(recv)) if is_itemstack => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_ITEMSTACK_SHRINK,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("copy", Some(recv)) if is_itemstack => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_ITEMSTACK_COPY, arg0: Some(recv), arg1: None },
                        IrType::Ref,
                    ),
                    ("length", Some(recv)) if is_string => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_STRING_LENGTH, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("equals", Some(recv)) if is_string => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_STRING_EQUALS,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Bool,
                    ),
                    ("hashCode", Some(recv)) if is_string => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_STRING_HASH_CODE, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("concat", Some(recv)) if is_string => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_STRING_CONCAT,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("contains", Some(recv)) if is_string => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_STRING_CONTAINS,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Bool,
                    ),
                    ("add", Some(recv)) if is_hashset => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHSET_ADD,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Bool,
                    ),
                    ("contains", Some(recv)) if is_hashset => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHSET_CONTAINS,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Bool,
                    ),
                    ("remove", Some(recv)) if is_hashset => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHSET_REMOVE,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Bool,
                    ),
                    ("size", Some(recv)) if is_hashset => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_HASHSET_SIZE, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("clear", Some(recv)) if is_hashset => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_HASHSET_CLEAR, arg0: Some(recv), arg1: None },
                        IrType::Ref,
                    ),
                    ("getBlockState", Some(recv)) if is_level => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_LEVEL_GET_BLOCK_STATE,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("setBlock", Some(recv)) if is_level => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_LEVEL_SET_BLOCK,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("setBlockState", Some(recv)) if is_level => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_LEVEL_SET_BLOCK,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("getCapability", Some(recv)) if is_handler => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_CAPABILITY_GET_HANDLER,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("getItemHandler", Some(recv)) if is_handler => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_CAPABILITY_GET_HANDLER,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("getSlots", Some(recv)) if is_handler => self.emit_value(
                        IrOp::CallHost { hook_id: HOOK_ITEM_HANDLER_GET_SLOTS, arg0: Some(recv), arg1: None },
                        IrType::I32,
                    ),
                    ("getStackInSlot", Some(recv)) if is_handler => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_ITEM_HANDLER_GET_STACK_IN_SLOT,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("insertItem", Some(recv)) if is_handler => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_ITEM_HANDLER_INSERT_ITEM,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("extractItem", Some(recv)) if is_handler => self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_ITEM_HANDLER_EXTRACT_ITEM,
                            arg0: Some(recv),
                            arg1: arg_values.first().copied(),
                        },
                        IrType::Ref,
                    ),
                    ("add", Some(list)) => {
                        let elem = arg_values.first().copied().unwrap_or(list);
                        self.emit_value(IrOp::ListPush { list, elem }, IrType::Bool)
                    }
                    ("contains", Some(list)) => {
                        let elem = arg_values.first().copied().unwrap_or(list);
                        self.emit_value(IrOp::ListContains { list, elem }, IrType::Bool)
                    }
                    ("indexOf", Some(list)) => {
                        let elem = arg_values.first().copied().unwrap_or(list);
                        self.emit_value(IrOp::ListIndexOf { list, elem }, IrType::I32)
                    }
                    ("size", Some(list)) => self.emit_value(IrOp::ListLen(list), IrType::I32),
                    ("isEmpty", Some(list)) => {
                        let len = self.emit_value(IrOp::ListLen(list), IrType::I32);
                        let zero = self.emit_value(IrOp::ConstI32(0), IrType::I32);
                        self.emit_value(IrOp::Eq(len, zero), IrType::Bool)
                    }
                    _ => {
                        let qualified = match receiver.as_deref() {
                            Some(Expr::Var(type_name)) if receiver_is_type => {
                                format!("{type_name}.{method}")
                            }
                            _ => method.clone(),
                        };
                        let ret_ty = match method.as_str() {
                            "abs" | "hashCode" => IrType::I32,
                            "equals" => IrType::Bool,
                            _ => IrType::Ref,
                        };
                        self.emit_value(
                            IrOp::CallHost { hook_id: hook_id(&qualified), arg0, arg1 },
                            ret_ty,
                        )
                    }
                }
            }
            Expr::New { type_name, args } => {
                let mut arg_values = Vec::new();
                for arg in args {
                    arg_values.push(self.eval(arg));
                }
                let simple = simple_type_name(type_name);
                if matches!(simple, "HashMap" | "Map") {
                    self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHMAP_NEW,
                            arg0: arg_values.first().copied(),
                            arg1: arg_values.get(1).copied(),
                        },
                        IrType::Ref,
                    )
                } else if simple == "BlockPos" {
                    self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_BLOCKPOS_NEW,
                            arg0: arg_values.first().copied(),
                            arg1: arg_values.get(1).copied(),
                        },
                        IrType::Ref,
                    )
                } else if simple == "ItemStack" {
                    self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_ITEMSTACK_NEW,
                            arg0: arg_values.first().copied(),
                            arg1: arg_values.get(1).copied(),
                        },
                        IrType::Ref,
                    )
                } else if simple == "HashSet" {
                    self.emit_value(
                        IrOp::CallHost {
                            hook_id: HOOK_HASHSET_NEW,
                            arg0: arg_values.first().copied(),
                            arg1: arg_values.get(1).copied(),
                        },
                        IrType::Ref,
                    )
                } else if matches!(simple, "ArrayList" | "LinkedList" | "ArrayDeque" | "List" | "Set") {
                    self.emit_value(IrOp::ListNew, IrType::Ref)
                } else {
                    self.emit_value(
                        IrOp::CallHost {
                            hook_id: hook_id(&format!("new:{type_name}")),
                            arg0: arg_values.first().copied(),
                            arg1: arg_values.get(1).copied(),
                        },
                        IrType::Ref,
                    )
                }
            }
            Expr::Field { receiver, name } => {
                let is_this = matches!(receiver.as_ref(), Expr::Var(n) if n == "this");
                let recv = self.eval(receiver);
                let ty = if is_this {
                    self.field_types.get(name).copied().unwrap_or(IrType::I32)
                } else {
                    IrType::I32
                };
                self.emit_value(
                    IrOp::CallHost { hook_id: hook_id(&format!("getfield:{name}")), arg0: Some(recv), arg1: None },
                    ty,
                )
            }
            Expr::Index { receiver, index } => {
                let recv = self.eval(receiver);
                let idx = self.eval(index);
                self.emit_value(
                    IrOp::CallHost { hook_id: hook_id("index"), arg0: Some(recv), arg1: Some(idx) },
                    IrType::Ref,
                )
            }
            Expr::Cast { expr, .. } => self.eval(expr),
            Expr::Ternary { cond, then_expr, else_expr } => {
                let _cond = self.eval(cond);
                let then_value = self.eval(then_expr);
                let _else_value = self.eval(else_expr);
                then_value
            }
        }
    }

    fn assign_to(&mut self, target: &Expr, value: IrValue) {
        match target {
            Expr::Var(name) => {
                if self.is_field_var(name) {
                    self.put_field(name, value);
                } else {
                    self.env.insert(name.clone(), value);
                }
            }
            Expr::Field { receiver, name } => {
                let recv = self.eval(receiver);
                self.emit_no_result(
                    IrOp::CallHost { hook_id: hook_id(&format!("putfield:{name}")), arg0: Some(recv), arg1: Some(value) },
                    IrType::Void,
                );
            }
            Expr::Index { receiver, index } => {
                let recv = self.eval(receiver);
                self.eval(index);
                self.emit_no_result(
                    IrOp::CallHost { hook_id: hook_id("index.store"), arg0: Some(recv), arg1: Some(value) },
                    IrType::Void,
                );
            }
            _ => {}
        }
    }

    fn exec_block(&mut self, stmts: &[Stmt]) {
        let last_index = stmts.len().saturating_sub(1);
        for (index, stmt) in stmts.iter().enumerate() {
            self.exec(stmt);
            if self.terminated && index < last_index {
                // Remaining statements go to a fresh unreachable block.
                let block = self.new_block();
                self.switch(block);
            }
        }
    }

    fn exec(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Empty => {}
            Stmt::Block(stmts) => self.exec_block(stmts),
            Stmt::LocalDecl { ty, name, init } => {
                let value = match init {
                    Some(expr) => self.eval(expr),
                    None => self.const_zero(type_to_ir(ty)),
                };
                self.declare_local(ty, name, value);
            }
            Stmt::Assign { target, op, value } => {
                let expr = Expr::Assign { target: Box::new(target.clone()), op: op.clone(), value: Box::new(value.clone()) };
                self.eval(&expr);
            }
            Stmt::ExprStmt(expr) => {
                self.eval(expr);
            }
            Stmt::Return(expr) => {
                match expr {
                    Some(inner) => {
                        let value = self.eval(inner);
                        self.term(IrOp::Ret(value));
                    }
                    None => self.term(IrOp::RetVoid),
                }
            }
            Stmt::Break => {
                if let Some((_, end)) = self.loops.last().copied() {
                    self.term(IrOp::Jump(end));
                } else {
                    self.term(IrOp::RetVoid);
                }
            }
            Stmt::Continue => {
                if let Some((header, _)) = self.loops.last().copied() {
                    self.term(IrOp::Jump(header));
                } else {
                    self.term(IrOp::RetVoid);
                }
            }
            Stmt::If { cond, then_stmts, else_stmts } => {
                let cond_value = self.eval(cond);
                let then_block = self.new_block();
                let else_block = self.new_block();
                let end_block = self.new_block();
                self.term(IrOp::BranchIf { cond: cond_value, then_block, else_block });
                let snapshot = self.env.clone();
                self.switch(then_block);
                self.exec_block(then_stmts);
                let env_then = self.env.clone();
                if !self.terminated {
                    self.term(IrOp::Jump(end_block));
                }
                self.switch(else_block);
                self.env = snapshot.clone();
                if !else_stmts.is_empty() {
                    self.exec_block(else_stmts);
                }
                if !self.terminated {
                    self.term(IrOp::Jump(end_block));
                }
                self.switch(end_block);
                self.env = if else_stmts.is_empty() { snapshot } else { env_then };
            }
            Stmt::ForEach { ty, name, iterable, body } => {
                // Indexed lowering: idx = 0; while (idx < list.size()) { item = list[idx]; ...; idx++ }
                let seq = self.foreach_seq;
                self.foreach_seq += 1;
                let idx_key = format!("__foreach_idx_{seq}");
                let list_key = format!("__foreach_list_{seq}");
                let list_val = self.eval(iterable);
                self.local_names.insert(list_key.clone());
                self.env.insert(list_key, list_val);
                let zero = self.emit_value(IrOp::ConstI32(0), IrType::I32);
                self.local_names.insert(idx_key.clone());
                self.env.insert(idx_key.clone(), zero);
                let after_init_env = self.env.clone();
                let header = self.new_block();
                let body_block = self.new_block();
                let end_block = self.new_block();
                if !self.terminated {
                    self.term(IrOp::Jump(header));
                }
                self.switch(header);
                let cur_idx = self.env.get(&idx_key).copied().unwrap_or(zero);
                let len = self.emit_value(IrOp::ListLen(list_val), IrType::I32);
                let cond_value = self.emit_value(IrOp::Lt(cur_idx, len), IrType::Bool);
                let header_env = self.env.clone();
                self.term(IrOp::BranchIf { cond: cond_value, then_block: body_block, else_block: end_block });
                self.switch(body_block);
                self.env = header_env;
                let item_idx = self.env.get(&idx_key).copied().unwrap_or(cur_idx);
                let item_val = self.emit_value(
                    IrOp::CallHost { hook_id: hook_id("index"), arg0: Some(list_val), arg1: Some(item_idx) },
                    IrType::Ref,
                );
                self.declare_local(ty, name, item_val);
                self.loops.push((header, end_block));
                self.exec_block(body);
                self.loops.pop();
                if !self.terminated {
                    let cur = self.env.get(&idx_key).copied().unwrap_or(cur_idx);
                    let delta = self.emit_value(IrOp::ConstI32(1), IrType::I32);
                    let next_idx = self.emit_value(IrOp::Add(cur, delta), IrType::I32);
                    self.env.insert(idx_key.clone(), next_idx);
                    self.term(IrOp::Jump(header));
                }
                self.switch(end_block);
                self.env = after_init_env;
            }
            Stmt::While { cond, body } => {
                let pre_env = self.env.clone();
                let body_block = self.new_block();
                let header = self.new_block();
                let end_block = self.new_block();
                let blocks_before_body = self.func.blocks.len();
                if !self.terminated {
                    self.term(IrOp::Jump(header));
                }
                self.switch(body_block);
                self.loops.push((header, end_block));
                self.exec_block(body);
                self.loops.pop();
                if !self.terminated {
                    self.term(IrOp::Jump(header));
                }
                self.switch(header);
                if self.func.blocks.len() != blocks_before_body {
                    self.env = pre_env.clone();
                }
                let cond_value = self.eval(cond);
                self.term(IrOp::BranchIf { cond: cond_value, then_block: body_block, else_block: end_block });
                self.switch(end_block);
                self.env = pre_env;
            }
            Stmt::For { init, cond, update, body } => {
                self.exec(init);
                let after_init_env = self.env.clone();
                let header = self.new_block();
                let body_block = self.new_block();
                let end_block = self.new_block();
                if !self.terminated {
                    self.term(IrOp::Jump(header));
                }
                self.switch(header);
                let cond_value = match cond {
                    Some(expr) => self.eval(expr),
                    None => self.emit_value(IrOp::ConstBool(true), IrType::Bool),
                };
                let header_env = self.env.clone();
                self.term(IrOp::BranchIf { cond: cond_value, then_block: body_block, else_block: end_block });
                self.switch(body_block);
                self.env = header_env;
                self.loops.push((header, end_block));
                self.exec_block(body);
                for expr in update {
                    if !self.terminated {
                        self.eval(expr);
                    }
                }
                self.loops.pop();
                if !self.terminated {
                    self.term(IrOp::Jump(header));
                }
                self.switch(end_block);
                self.env = after_init_env;
            }
        }
    }
}

/// Lifts one concrete method of a parsed Java file into verified SSA IR.
pub fn lift_java_method(file: &ParsedJavaFile, method_name: &str) -> Result<IrFunc, JavaError> {
    let method = file
        .method(method_name)
        .ok_or_else(|| JavaError::MethodNotFound(method_name.to_string()))?;
    if !method.has_body {
        return Err(JavaError::NoBody(method_name.to_string()));
    }
    let ret_ty = type_to_ir(&method.return_type);
    let mut func = IrFunc::new(method_name, ret_ty, crate::ShapeHash::ZERO);
    let entry = func.add_block();
    let mut builder = Builder::new(func, entry);

    // Owning type supplies instance fields for bare-name field access.
    let owner = file.types.iter().find(|t| {
        t.methods.iter().any(|m| m.name == method_name && m.params == method.params && m.is_constructor == method.is_constructor)
    });
    if let Some(owner) = owner {
        for (ty, name) in &owner.fields {
            builder.field_names.insert(name.clone());
            builder.field_types.insert(name.clone(), type_to_ir(ty));
            builder.field_type_names.insert(name.clone(), simple_type_name(ty).to_string());
        }
    }

    let mut param_index = 0u32;
    if !method.is_static || method.is_constructor {
        let this_value = builder.emit_value(IrOp::Param(0), IrType::Ref);
        builder.env.insert("this".to_string(), this_value);
        builder.var_types.insert("this".to_string(), "Ref".to_string());
        param_index = 1;
    }
    for (ty, name) in &method.params {
        let value = builder.emit_value(IrOp::Param(param_index), type_to_ir(ty));
        builder.declare_local(ty, name, value);
        param_index += 1;
    }

    // Constructors run field initializers before the explicit body.
    if method.is_constructor
        && let Some(owner) = owner
    {
        let inits = owner.field_inits.clone();
        for (_, name, init) in &inits {
            if let Some(init_expr) = init {
                let value = builder.eval(init_expr);
                builder.put_field(name, value);
            }
        }
    }

    builder.exec_block(&method.body);

    if !builder.terminated {
        if ret_ty == IrType::Void {
            builder.term(IrOp::RetVoid);
        } else {
            let value = builder.const_zero(ret_ty);
            builder.term(IrOp::Ret(value));
        }
    }
    let mut func = builder.func;
    func.shape = compute_ir_shape_hash(&func);
    if func.shape.is_zero() {
        return Err(JavaError::Unsupported("zero shape hash for non-empty function".into()));
    }
    verify_func(&func).map_err(|e| JavaError::Unsupported(e.to_string()))?;
    Ok(func)
}
