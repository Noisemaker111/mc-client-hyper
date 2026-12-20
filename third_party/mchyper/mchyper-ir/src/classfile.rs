//! Pure-Rust JVM `.class` / `.jar` frontend: a bounds-checked classfile
//! parser, a minimal ZIP reader for jar entries, and an abstract
//! stack-to-SSA bytecode lifter into the shared [`crate::IrFunc`].

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read as _;

use crate::lower::{compute_ir_shape_hash, hook_id, verify_func};
use crate::{IrFunc, IrInst, IrOp, IrType, IrValue};

/// Errors from the classfile/ZIP frontend. Malformed input always
/// returns one of these — never a panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassError {
    /// The classfile magic is not `0xCAFEBABE`.
    BadMagic(u32),
    /// Input ended before a required field.
    Truncated(String),
    /// Structurally invalid classfile/ZIP.
    Malformed(String),
    /// A byte offset/constant index is out of range.
    BadIndex(u16),
    /// The named method does not exist in the class.
    MethodNotFound(String),
    /// The method exists but has no `Code` attribute.
    NoCode(String),
    /// Unsupported JVM opcode at a pc.
    UnsupportedOpcode(u8, usize),
    /// The abstract operand stack underflowed.
    StackUnderflow(usize),
    /// A branch targets a non-instruction offset.
    InvalidTarget(usize),
    /// The lifted function failed verification.
    Verify(String),
}

impl fmt::Display for ClassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic(m) => write!(f, "bad classfile magic 0x{m:08x}"),
            Self::Truncated(what) => write!(f, "truncated input reading {what}"),
            Self::Malformed(what) => write!(f, "malformed input: {what}"),
            Self::BadIndex(i) => write!(f, "constant pool index {i} out of range"),
            Self::MethodNotFound(n) => write!(f, "method {n} not found"),
            Self::NoCode(n) => write!(f, "method {n} has no Code attribute"),
            Self::UnsupportedOpcode(op, pc) => write!(f, "unsupported opcode 0x{op:02x} at pc {pc}"),
            Self::StackUnderflow(pc) => write!(f, "operand stack underflow at pc {pc}"),
            Self::InvalidTarget(pc) => write!(f, "branch target {pc} is not an instruction"),
            Self::Verify(msg) => write!(f, "lifted function failed verification: {msg}"),
        }
    }
}

impl std::error::Error for ClassError {}

// ---------------------------------------------------------------- ZIP

fn u16le(bytes: &[u8], off: usize) -> Result<u16, ClassError> {
    let slice = bytes
        .get(off..off + 2)
        .ok_or_else(|| ClassError::Truncated("zip field".into()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32le(bytes: &[u8], off: usize) -> Result<u32, ClassError> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| ClassError::Truncated("zip field".into()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Extracts `.class` entries from a jar (ZIP) byte stream, supporting
/// Stored (0) and Deflated (8) entries via the central directory.
pub fn extract_jar_classes(jar_bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, ClassError> {
    if jar_bytes.len() < 22 {
        return Err(ClassError::Truncated("zip end-of-central-directory".into()));
    }
    // Find the EOCD record scanning backwards (record may have a comment).
    let window_start = jar_bytes.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    let mut pos = jar_bytes.len() - 22;
    loop {
        if u32le(jar_bytes, pos)? == 0x0605_4b50 {
            let comment_len = u16le(jar_bytes, pos + 20)? as usize;
            if pos + 22 + comment_len <= jar_bytes.len() {
                eocd = Some(pos);
                break;
            }
        }
        if pos == window_start {
            break;
        }
        pos -= 1;
    }
    let eocd = eocd.ok_or_else(|| ClassError::Malformed("zip EOCD record not found".into()))?;
    let count = u16le(jar_bytes, eocd + 10)? as usize;
    let mut cursor = u32le(jar_bytes, eocd + 16)? as usize;
    let mut out = Vec::new();
    for _ in 0..count {
        if u32le(jar_bytes, cursor)? != 0x0201_4b50 {
            return Err(ClassError::Malformed("bad central directory entry".into()));
        }
        let method = u16le(jar_bytes, cursor + 10)?;
        let compressed_size = u32le(jar_bytes, cursor + 20)? as usize;
        let uncompressed_size = u32le(jar_bytes, cursor + 24)? as usize;
        let name_len = u16le(jar_bytes, cursor + 28)? as usize;
        let extra_len = u16le(jar_bytes, cursor + 30)? as usize;
        let comment_len = u16le(jar_bytes, cursor + 32)? as usize;
        let local_offset = u32le(jar_bytes, cursor + 42)? as usize;
        let name_start = cursor + 46;
        let name_bytes = jar_bytes
            .get(name_start..name_start + name_len)
            .ok_or_else(|| ClassError::Truncated("zip entry name".into()))?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        cursor = name_start + name_len + extra_len + comment_len;
        if !name.ends_with(".class") {
            continue;
        }
        if u32le(jar_bytes, local_offset)? != 0x0403_4b50 {
            return Err(ClassError::Malformed("bad local file header".into()));
        }
        let local_name_len = u16le(jar_bytes, local_offset + 26)? as usize;
        let local_extra_len = u16le(jar_bytes, local_offset + 28)? as usize;
        let data_start = local_offset + 30 + local_name_len + local_extra_len;
        let data = jar_bytes
            .get(data_start..data_start + compressed_size)
            .ok_or_else(|| ClassError::Truncated("zip entry data".into()))?;
        let bytes = match method {
            0 => data.to_vec(),
            8 => {
                let mut decoder = flate2::read::DeflateDecoder::new(data);
                let mut buf = Vec::with_capacity(uncompressed_size);
                decoder
                    .read_to_end(&mut buf)
                    .map_err(|e| ClassError::Malformed(format!("deflate entry {name}: {e}")))?;
                buf
            }
            other => {
                return Err(ClassError::Malformed(format!(
                    "unsupported zip compression method {other} for {name}"
                )));
            }
        };
        if bytes.len() != uncompressed_size {
            return Err(ClassError::Malformed(format!(
                "zip entry {name} size mismatch: {} != {uncompressed_size}",
                bytes.len()
            )));
        }
        out.push((name, bytes));
    }
    Ok(out)
}

// ------------------------------------------------------------- parser

/// One constant-pool entry (index 0 and the second slot of
/// `Long`/`Double` are [`CpEntry::Unusable`]).
#[derive(Debug, Clone, PartialEq)]
pub enum CpEntry {
    /// Unusable slot.
    Unusable,
    /// Modified UTF-8 string constant.
    Utf8(String),
    /// 32-bit integer constant.
    Integer(i32),
    /// 32-bit float bits.
    Float(u32),
    /// 64-bit integer constant.
    Long(i64),
    /// 64-bit double bits.
    Double(u64),
    /// Class reference (index into a `Utf8` name).
    Class(u16),
    /// String constant (index into a `Utf8`).
    String(u16),
    /// Field reference.
    Fieldref { class: u16, name_and_type: u16 },
    /// Method reference.
    Methodref { class: u16, name_and_type: u16 },
    /// Interface method reference.
    InterfaceMethodref { class: u16, name_and_type: u16 },
    /// Name-and-type pair.
    NameAndType { name: u16, descriptor: u16 },
    /// Method handle.
    MethodHandle { kind: u8, reference: u16 },
    /// Method type (descriptor index).
    MethodType(u16),
    /// Dynamic constant (`invokedynamic` bootstrap pair).
    Dynamic { bootstrap: u16, name_and_type: u16 },
    /// Invoke-dynamic constant.
    InvokeDynamic { bootstrap: u16, name_and_type: u16 },
    /// Module reference.
    Module(u16),
    /// Package reference.
    Package(u16),
}

/// A parsed `Code` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCode {
    /// Maximum operand-stack depth.
    pub max_stack: u16,
    /// Maximum local-variable slots.
    pub max_locals: u16,
    /// Raw bytecode.
    pub code: Vec<u8>,
    /// Exception handler entry pcs (`handler_pc` of each exception-table
    /// entry), in table order.
    pub exception_handler_pcs: Vec<usize>,
}

impl ParsedCode {
    /// Binary32 arithmetic and narrowing conversions require rounding at
    /// this instruction, even when a later instruction widens the result.
    pub fn needs_float_rounding(&self) -> bool {
        let mut pc = 0;
        while pc < self.code.len() {
            if matches!(self.code[pc], 0x62 | 0x66 | 0x6a | 0x6e | 0x72 | 0x86 | 0x89 | 0x90) {
                return true;
            }
            let Ok(len) = instr_len(&self.code, pc) else { return true };
            if len == 0 || len > self.code.len() - pc { return true; }
            pc += len;
        }
        false
    }
}

/// A parsed class field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedField {
    /// Field name.
    pub name: String,
    /// Field descriptor.
    pub descriptor: String,
    /// Access flags.
    pub access: u16,
}

/// A parsed class method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMethod {
    /// Method name.
    pub name: String,
    /// Method descriptor.
    pub descriptor: String,
    /// Access flags.
    pub access: u16,
    /// `Code` attribute, when concrete.
    pub code: Option<ParsedCode>,
}

/// A parsed `.class` file.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedClass {
    /// Internal name of this class (`a/b/C`).
    pub name: String,
    /// Internal name of the superclass, when present.
    pub super_name: Option<String>,
    /// Internal names of direct interfaces.
    pub interfaces: Vec<String>,
    /// Declared fields.
    pub fields: Vec<ParsedField>,
    /// Declared methods.
    pub methods: Vec<ParsedMethod>,
    /// Constant pool; index 0 is unused.
    pub cp: Vec<CpEntry>,
    /// Minor/major classfile version.
    pub version: (u16, u16),
    /// Class access flags.
    pub access: u16,
}

impl ParsedClass {
    /// The `Utf8` constant at `index`, if any.
    pub fn utf8(&self, index: u16) -> Option<&str> {
        match self.cp.get(usize::from(index)) {
            Some(CpEntry::Utf8(text)) => Some(text),
            _ => None,
        }
    }

    /// Internal class name for a `Class` constant index.
    pub fn class_name(&self, index: u16) -> Option<String> {
        match self.cp.get(usize::from(index)) {
            Some(CpEntry::Class(name_idx)) => self.utf8(*name_idx).map(ToOwned::to_owned),
            _ => None,
        }
    }

    /// `(name, descriptor)` for a `NameAndType` constant.
    pub fn name_and_type(&self, index: u16) -> Option<(String, String)> {
        match self.cp.get(usize::from(index)) {
            Some(CpEntry::NameAndType { name, descriptor }) => Some((
                self.utf8(*name)?.to_owned(),
                self.utf8(*descriptor)?.to_owned(),
            )),
            _ => None,
        }
    }

    /// `(owner, name, descriptor)` for a member reference constant.
    pub fn member_ref(&self, index: u16) -> Option<(String, String, String)> {
        let (class_idx, nat_idx) = match self.cp.get(usize::from(index)) {
            Some(CpEntry::Fieldref { class, name_and_type })
            | Some(CpEntry::Methodref { class, name_and_type })
            | Some(CpEntry::InterfaceMethodref { class, name_and_type }) => (*class, *name_and_type),
            _ => return None,
        };
        let owner = self.class_name(class_idx)?;
        let (name, descriptor) = self.name_and_type(nat_idx)?;
        Some((owner, name, descriptor))
    }

    /// Looks up a method by exact name.
    pub fn method(&self, name: &str) -> Option<&ParsedMethod> {
        self.methods.iter().find(|m| m.name == name)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], ClassError> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + n)
            .ok_or_else(|| ClassError::Truncated(what.into()))?;
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self, what: &str) -> Result<u8, ClassError> {
        Ok(self.take(1, what)?[0])
    }

    fn u16(&mut self, what: &str) -> Result<u16, ClassError> {
        let b = self.take(2, what)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self, what: &str) -> Result<u32, ClassError> {
        let b = self.take(4, what)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self, what: &str) -> Result<u64, ClassError> {
        let b = self.take(8, what)?;
        Ok(u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
}

/// Decodes JVM modified UTF-8 without panicking on malformed input.
fn decode_modified_utf8(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(char::from(b));
            i += 1;
        } else if b & 0xe0 == 0xc0 && i + 1 < bytes.len() {
            let cp = (u32::from(b & 0x1f) << 6) | u32::from(bytes[i + 1] & 0x3f);
            out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
            i += 2;
        } else if b & 0xf0 == 0xe0 && i + 2 < bytes.len() {
            let cp = (u32::from(b & 0x0f) << 12)
                | (u32::from(bytes[i + 1] & 0x3f) << 6)
                | u32::from(bytes[i + 2] & 0x3f);
            // Surrogate pair halves (supplementary characters).
            if (0xd800..0xdc00).contains(&cp)
                && i + 5 < bytes.len()
                && bytes[i + 3] & 0xf0 == 0xe0
            {
                let low = (u32::from(bytes[i + 3] & 0x0f) << 12)
                    | (u32::from(bytes[i + 4] & 0x3f) << 6)
                    | u32::from(bytes[i + 5] & 0x3f);
                if (0xdc00..0xe000).contains(&low) {
                    let combined = 0x1_0000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
                    out.push(char::from_u32(combined).unwrap_or('\u{fffd}'));
                    i += 6;
                    continue;
                }
            }
            out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
            i += 3;
        } else {
            out.push('\u{fffd}');
            i += 1;
        }
    }
    out
}

fn skip_attributes(reader: &mut Reader<'_>) -> Result<(), ClassError> {
    let count = reader.u16("attribute count")?;
    for _ in 0..count {
        reader.u16("attribute name index")?;
        let len = reader.u32("attribute length")? as usize;
        reader.take(len, "attribute body")?;
    }
    Ok(())
}

fn parse_code_attribute(body: &[u8]) -> Result<ParsedCode, ClassError> {
    let mut reader = Reader { bytes: body, pos: 0 };
    let max_stack = reader.u16("Code.max_stack")?;
    let max_locals = reader.u16("Code.max_locals")?;
    let code_len = reader.u32("Code.code_length")? as usize;
    let code = reader.take(code_len, "Code.code")?.to_vec();
    let exceptions = reader.u16("exception table length")?;
    let mut exception_handler_pcs = Vec::with_capacity(exceptions as usize);
    for _ in 0..exceptions {
        reader.u16("exception start_pc")?;
        reader.u16("exception end_pc")?;
        let handler_pc = reader.u16("exception handler_pc")?;
        reader.u16("exception catch_type")?;
        exception_handler_pcs.push(usize::from(handler_pc));
    }
    skip_attributes(&mut reader)?;
    Ok(ParsedCode { max_stack, max_locals, code, exception_handler_pcs })
}

/// Parses a complete `.class` file with strict bounds checks.
pub fn parse_class(bytes: &[u8]) -> Result<ParsedClass, ClassError> {
    let mut reader = Reader { bytes, pos: 0 };
    let magic = reader.u32("class magic")?;
    if magic != 0xcafe_babe {
        return Err(ClassError::BadMagic(magic));
    }
    let minor = reader.u16("minor version")?;
    let major = reader.u16("major version")?;
    let cp_count = reader.u16("constant_pool_count")? as usize;
    if cp_count == 0 {
        return Err(ClassError::Malformed("constant_pool_count is zero".into()));
    }
    let mut cp: Vec<CpEntry> = vec![CpEntry::Unusable];
    while cp.len() < cp_count {
        let tag = reader.u8("constant pool tag")?;
        let entry = match tag {
            1 => {
                let len = reader.u16("Utf8 length")? as usize;
                let raw = reader.take(len, "Utf8 bytes")?;
                CpEntry::Utf8(decode_modified_utf8(raw))
            }
            3 => CpEntry::Integer(reader.u32("Integer constant")? as i32),
            4 => CpEntry::Float(reader.u32("Float constant")?),
            5 => CpEntry::Long(reader.u64("Long constant")? as i64),
            6 => CpEntry::Double(reader.u64("Double constant")?),
            7 => CpEntry::Class(reader.u16("Class name index")?),
            8 => CpEntry::String(reader.u16("String index")?),
            9 => {
                let class = reader.u16("Fieldref.class")?;
                let name_and_type = reader.u16("Fieldref.name_and_type")?;
                CpEntry::Fieldref { class, name_and_type }
            }
            10 => {
                let class = reader.u16("Methodref.class")?;
                let name_and_type = reader.u16("Methodref.name_and_type")?;
                CpEntry::Methodref { class, name_and_type }
            }
            11 => {
                let class = reader.u16("InterfaceMethodref.class")?;
                let name_and_type = reader.u16("InterfaceMethodref.name_and_type")?;
                CpEntry::InterfaceMethodref { class, name_and_type }
            }
            12 => {
                let name = reader.u16("NameAndType.name")?;
                let descriptor = reader.u16("NameAndType.descriptor")?;
                CpEntry::NameAndType { name, descriptor }
            }
            15 => {
                let kind = reader.u8("MethodHandle.ref_kind")?;
                let reference = reader.u16("MethodHandle.reference")?;
                CpEntry::MethodHandle { kind, reference }
            }
            16 => CpEntry::MethodType(reader.u16("MethodType.descriptor")?),
            17 => {
                let bootstrap = reader.u16("Dynamic.bootstrap")?;
                let name_and_type = reader.u16("Dynamic.name_and_type")?;
                CpEntry::Dynamic { bootstrap, name_and_type }
            }
            18 => {
                let bootstrap = reader.u16("InvokeDynamic.bootstrap")?;
                let name_and_type = reader.u16("InvokeDynamic.name_and_type")?;
                CpEntry::InvokeDynamic { bootstrap, name_and_type }
            }
            19 => CpEntry::Module(reader.u16("Module index")?),
            20 => CpEntry::Package(reader.u16("Package index")?),
            other => {
                return Err(ClassError::Malformed(format!(
                    "unknown constant pool tag {other} at index {}",
                    cp.len()
                )));
            }
        };
        let two_slots = matches!(entry, CpEntry::Long(_) | CpEntry::Double(_));
        cp.push(entry);
        if two_slots {
            cp.push(CpEntry::Unusable);
        }
    }
    // Temporary class shell so helpers can resolve names mid-parse.
    let shell = ParsedClass {
        name: String::new(),
        super_name: None,
        interfaces: Vec::new(),
        fields: Vec::new(),
        methods: Vec::new(),
        cp,
        version: (minor, major),
        access: 0,
    };
    let access = reader.u16("class access flags")?;
    let this_class = reader.u16("this_class")?;
    let super_class = reader.u16("super_class")?;
    let name = shell
        .class_name(this_class)
        .ok_or(ClassError::BadIndex(this_class))?;
    let super_name = if super_class == 0 {
        None
    } else {
        Some(shell.class_name(super_class).ok_or(ClassError::BadIndex(super_class))?)
    };
    let interface_count = reader.u16("interfaces_count")?;
    let mut interfaces = Vec::new();
    for _ in 0..interface_count {
        let idx = reader.u16("interface index")?;
        interfaces.push(shell.class_name(idx).ok_or(ClassError::BadIndex(idx))?);
    }
    let field_count = reader.u16("fields_count")?;
    let mut fields = Vec::new();
    for _ in 0..field_count {
        let flags = reader.u16("field access")?;
        let name_idx = reader.u16("field name index")?;
        let desc_idx = reader.u16("field descriptor index")?;
        let field_name = shell.utf8(name_idx).ok_or(ClassError::BadIndex(name_idx))?.to_owned();
        let descriptor = shell.utf8(desc_idx).ok_or(ClassError::BadIndex(desc_idx))?.to_owned();
        fields.push(ParsedField { name: field_name, descriptor, access: flags });
        skip_attributes(&mut reader)?;
    }
    let method_count = reader.u16("methods_count")?;
    let mut methods = Vec::new();
    for _ in 0..method_count {
        let flags = reader.u16("method access")?;
        let name_idx = reader.u16("method name index")?;
        let desc_idx = reader.u16("method descriptor index")?;
        let method_name = shell.utf8(name_idx).ok_or(ClassError::BadIndex(name_idx))?.to_owned();
        let descriptor = shell.utf8(desc_idx).ok_or(ClassError::BadIndex(desc_idx))?.to_owned();
        let attr_count = reader.u16("method attribute count")?;
        let mut code = None;
        for _ in 0..attr_count {
            let attr_name_idx = reader.u16("method attribute name")?;
            let attr_len = reader.u32("method attribute length")? as usize;
            let body = reader.take(attr_len, "method attribute body")?;
            if shell.utf8(attr_name_idx) == Some("Code") {
                code = Some(parse_code_attribute(body)?);
            }
        }
        methods.push(ParsedMethod { name: method_name, descriptor, access: flags, code });
    }
    skip_attributes(&mut reader)?;
    Ok(ParsedClass { name, super_name, interfaces, fields, methods, cp: shell.cp, version: (minor, major), access })
}

// ---------------------------------------------------------- descriptors

struct DescriptorInfo {
    params: Vec<(IrType, usize)>,
    param_slots: usize,
    ret: IrType,
}

fn parse_field_type(bytes: &[u8], pos: &mut usize) -> Result<(IrType, usize), ClassError> {
    let b = *bytes
        .get(*pos)
        .ok_or_else(|| ClassError::Malformed("truncated descriptor".into()))?;
    *pos += 1;
    match b {
        b'Z' => Ok((IrType::Bool, 1)),
        b'B' | b'C' | b'S' | b'I' => Ok((IrType::I32, 1)),
        b'J' => Ok((IrType::I64, 2)),
        b'F' => Ok((IrType::F64, 1)),
        b'D' => Ok((IrType::F64, 2)),
        b'V' => Ok((IrType::Void, 0)),
        b'L' => {
            while *pos < bytes.len() && bytes[*pos] != b';' {
                *pos += 1;
            }
            if *pos >= bytes.len() {
                return Err(ClassError::Malformed("unterminated descriptor type".into()));
            }
            *pos += 1;
            Ok((IrType::Ref, 1))
        }
        b'[' => {
            let (_, _) = parse_field_type(bytes, pos)?;
            Ok((IrType::Ref, 1))
        }
        _ => Err(ClassError::Malformed(format!(
            "bad descriptor byte {}",
            char::from(b)
        ))),
    }
}

fn parse_method_descriptor(descriptor: &str) -> Result<DescriptorInfo, ClassError> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return Err(ClassError::Malformed(format!("bad method descriptor {descriptor}")));
    }
    let mut pos = 1;
    let mut params = Vec::new();
    let mut slots = 0;
    while bytes.get(pos) != Some(&b')') {
        if pos >= bytes.len() {
            return Err(ClassError::Malformed("unterminated descriptor params".into()));
        }
        let (ty, n) = parse_field_type(bytes, &mut pos)?;
        params.push((ty, n));
        slots += n;
    }
    pos += 1;
    let (ret, _) = parse_field_type(bytes, &mut pos)?;
    Ok(DescriptorInfo { params, param_slots: slots, ret })
}

fn type_from_descriptor(descriptor: &str) -> IrType {
    let mut pos = 0;
    parse_field_type(descriptor.as_bytes(), &mut pos).map(|(ty, _)| ty).unwrap_or(IrType::Ref)
}

// -------------------------------------------------------------- lifter

fn instr_len(code: &[u8], pc: usize) -> Result<usize, ClassError> {
    let op = *code.get(pc).ok_or(ClassError::Truncated("bytecode".into()))?;
    let need = |n: usize| -> Result<usize, ClassError> {
        if pc + n <= code.len() {
            Ok(n)
        } else {
            Err(ClassError::Truncated("bytecode instruction".into()))
        }
    };
    match op {
        0x10 | 0x12 | 0x15..=0x19 | 0x36..=0x3a | 0xa9 | 0xbc => need(2),
        0x11 | 0x13 | 0x14 | 0xb2..=0xb8 | 0xbb | 0xbd
        | 0xc0 | 0xc1 | 0xc6 | 0xc7 | 0x99..=0xa8 => need(3),
        0x84 => need(3),
        0xb9 | 0xba | 0xc8 | 0xc9 => need(5),
        0xc5 => need(4),
        0xc4 => {
            // wide
            let sub = *code.get(pc + 1).ok_or(ClassError::Truncated("wide".into()))?;
            if sub == 0x84 {
                need(6)
            } else {
                need(4)
            }
        }
        0xaa => {
            let pad = (4 - ((pc + 1) % 4)) % 4;
            let base = pc + 1 + pad;
            let low = i32::from_be_bytes(b4(code, base + 4)?);
            let high = i32::from_be_bytes(b4(code, base + 8)?);
            let count = (high - low).saturating_add(1).max(0) as usize;
            need(base - pc + 12 + count * 4)
        }
        0xab => {
            let pad = (4 - ((pc + 1) % 4)) % 4;
            let base = pc + 1 + pad;
            let pairs = i32::from_be_bytes(b4(code, base + 4)?).max(0) as usize;
            need(base - pc + 8 + pairs * 8)
        }
        _ => Ok(1),
    }
}

fn b4(code: &[u8], off: usize) -> Result<[u8; 4], ClassError> {
    let slice = code
        .get(off..off + 4)
        .ok_or_else(|| ClassError::Truncated("switch header".into()))?;
    Ok([slice[0], slice[1], slice[2], slice[3]])
}

fn be_i16(code: &[u8], off: usize) -> i16 {
    i16::from_be_bytes([code.get(off).copied().unwrap_or(0), code.get(off + 1).copied().unwrap_or(0)])
}

fn be_u16(code: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([code.get(off).copied().unwrap_or(0), code.get(off + 1).copied().unwrap_or(0)])
}

fn be_i32(code: &[u8], pc: usize) -> Result<i32, ClassError> {
    Ok(i32::from_be_bytes(b4(code, pc)?))
}

fn branch_targets(code: &[u8], pc: usize) -> Vec<usize> {
    let op = code.get(pc).copied().unwrap_or(0);
    let target_of = |off: i32| pc.wrapping_add(off as usize);
    match op {
        0x99..=0xa8 | 0xc6 | 0xc7 => vec![target_of(i32::from(be_i16(code, pc + 1)))],
        0xaa => {
            let pad = (4 - ((pc + 1) % 4)) % 4;
            let base = pc + 1 + pad;
            let default = be_i32(code, base).unwrap_or(0);
            let low = be_i32(code, base + 4).unwrap_or(0);
            let high = be_i32(code, base + 8).unwrap_or(0);
            let mut targets = vec![target_of(default)];
            let mut value = low;
            while value <= high {
                if let Ok(case) = be_i32(code, base + 12 + (value - low) as usize * 4) {
                    targets.push(target_of(case));
                }
                value = value.wrapping_add(1);
                if value == i32::MAX {
                    break;
                }
            }
            targets
        }
        0xab => {
            let pad = (4 - ((pc + 1) % 4)) % 4;
            let base = pc + 1 + pad;
            let default = be_i32(code, base).unwrap_or(0);
            let pairs = be_i32(code, base + 4).unwrap_or(0).max(0);
            let mut targets = vec![target_of(default)];
            for i in 0..pairs {
                if let Ok(case) = be_i32(code, base + 8 + i as usize * 8 + 4) {
                    targets.push(target_of(case));
                }
            }
            targets
        }
        0xc8 | 0xc9 => match be_i32(code, pc + 1) {
            Ok(off) => vec![target_of(off)],
            Err(_) => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn is_branch_like(op: u8) -> bool {
    matches!(op, 0x99..=0xa8 | 0xaa | 0xab | 0xc6..=0xc9)
}

fn is_terminating_opcode(op: u8) -> bool {
    is_branch_like(op)
        // `ret` (0xa9) ends a legacy subroutine like a return.
        || matches!(op, 0xa9 | 0xac..=0xb1 | 0xbf) // ret + returns + athrow
}

// A local-to-local copy emits no instruction. Both source values may
// dominate a join even though the slot has a different meaning on each
// incoming edge. Remember that distinction until a read or overwrite.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Local {
    Unset,
    Value(IrValue),
    Merged(IrValue),
}

impl Local {
    fn join(&mut self, incoming: Self) {
        if *self != incoming {
            *self = match (*self, incoming) {
                (Self::Unset, Self::Unset) => Self::Unset,
                (Self::Value(v) | Self::Merged(v), _)
                | (_, Self::Value(v) | Self::Merged(v)) => Self::Merged(v),
            };
        }
    }
}

struct Lifter<'a> {
    class: &'a ParsedClass,
    code: &'a [u8],
    func: IrFunc,
    current: u32,
    terminated: bool,
    /// Abstract operand stack, one entry per JVM value (a category-2
    /// long/double is a single entry here; see `cats`).
    stack: Vec<IrValue>,
    /// Parallel to `stack`: whether each entry is a category-2
    /// (long/double) JVM value. Drives correct `dup*`/`pop2`/`swap`
    /// unit semantics.
    cats: Vec<bool>,
    locals: Vec<Local>,
    forward_locals: HashMap<u32, Vec<Local>>,
    pc_to_block: HashMap<usize, u32>,
    leaders: HashSet<usize>,
    /// Exception-handler entry pcs; entering one resets the abstract
    /// stack to just the thrown exception reference.
    handler_pcs: HashSet<usize>,
    /// Abstract-stack snapshots recorded at each branch/goto/switch/jsr
    /// emission, keyed by target block. A merge block reached linearly
    /// from a predecessor whose stack is shallower than the branching
    /// predecessor's (classic `dup; ifnonnull` null-check pattern)
    /// would otherwise underflow; the first recorded snapshot restores
    /// the deeper branch-edge stack on linear arrival.
    branch_snapshots: HashMap<u32, (Vec<IrValue>, Vec<bool>)>,
    /// True when reading a divergent local or when two CFG edges have different
    /// non-empty operand stacks (e.g. Java ternary `c ? a : b` or `&&`/`||`),
    /// which requires SSA block-parameter phis and must not be natively
    /// compiled by a non-phi single-pass backend.
    needs_phi: bool,
    ret_ty: IrType,
}

/// Canonical `String`/`HashSet` hook ids (501..=515, matching
/// `mchyper-jvmrt` stdlib thunks), world/capability hook ids
/// (520..=531), and FE/RF energy, fluid, redstone, and dirty-wake
/// hook ids (541..=563), returned for structurally recognized calls
/// so both frontends emit the exact same `CallHost` ids. `Set`-interface
/// `add`/`contains`/`size` intentionally keep the historical list
/// lowering (existing fixtures/`dual_frontend` depend on it); only
/// `remove`/`clear` on `Set` map here, plus the exact `HashSet` owner.
fn canonical_hook_id(owner: &str, name: &str) -> Option<u32> {
    match owner {
        "java/lang/String" => return Some(match name {
            "length" => 501,
            "equals" => 502,
            "hashCode" => 503,
            "concat" => 504,
            "contains" => 505,
            _ => return None,
        }),
        "java/util/HashSet" => return Some(match name {
            "add" => 511,
            "contains" => 512,
            "remove" => 513,
            "size" => 514,
            "clear" => 515,
            _ => return None,
        }),
        "java/util/Set" => return Some(match name {
            "remove" => 513,
            "clear" => 515,
            _ => return None,
        }),
        _ => {}
    }
    if is_stdlib_owner(owner) {
        return None;
    }
    // World/capability/energy/fluid/redstone methods: distinctive names across eras/loaders.
    Some(match name {
        "getBlockState" => 520,
        "setBlock" | "setBlockState" => 521,
        "getCapability" | "getItemHandler" => 526,
        "getSlots" => 527,
        "getStackInSlot" => 528,
        "insertItem" => 530,
        "extractItem" => 531,
        "getEnergyHandler" | "getEnergyCapability" => 541,
        "getEnergyStored" => 542,
        "getMaxEnergyStored" => 543,
        "receiveEnergy" => 544,
        "extractEnergy" => 545,
        "getFluidHandler" | "getFluidCapability" => 551,
        "getFluidId" => 552,
        "getFluidAmount" => 553,
        "fill" | "fillFluid" => 554,
        "drain" | "drainFluid" => 555,
        "getBestNeighborSignal" | "getSignal" | "getRedstoneSignal" => 560,
        "setRedstoneSignal" => 561,
        "setChanged" | "markDirty" => 562,
        "getDirtyVersion" | "getStateVersion" => 563,
        _ => return canonical_gameplay_hook_id(owner, name),
    })
}

/// Canonical Entity AI (`570..=579`), Crafting Station (`580..=586`), and
/// Multiblock Controller (`590..=596`) hook ids, shared between `.class`
/// and `.java` frontends for both instance and static invocations.
fn canonical_gameplay_hook_id(owner: &str, name: &str) -> Option<u32> {
    if is_stdlib_owner(owner) {
        return None;
    }
    Some(match name {
        "spawnEntity" => 570,
        "entityGetX" => 571,
        "entityGetY" => 572,
        "entityGetZ" => 573,
        "stepMove" => 574,
        "queryNearbyEntities" => 575,
        "pathStep" => 576,
        "getBackoffTicks" => 577,
        "getSkippedPathEvals" => 578,
        "setEntityHealth" => 579,
        "registerRecipe" => 580,
        "setRecipeCost" => 581,
        "matchRecipe" => 582,
        "createCraftingStation" => 583,
        "tickCraftingStation" => 584,
        "getCraftingProgress" => 585,
        "getCompletedCrafts" => 586,
        "createMultiblock" => 590,
        "validateMultiblock" => 591,
        "attachMultiblockPorts" => 592,
        "tickMultiblock" => 593,
        "isMultiblockFormed" => 594,
        "getMultiblockTotalFe" => 595,
        "getMultiblockValidations" => 596,
        _ => return None,
    })
}

fn is_stdlib_owner(owner: &str) -> bool {
    owner.starts_with("java/lang/") || owner.starts_with("java/util/") || is_collection_owner(owner)
}

fn is_collection_owner(owner: &str) -> bool {
    matches!(
        owner,
        "java/util/List"
            | "java/util/Collection"
            | "java/util/Set"
            | "java/util/ArrayList"
            | "java/util/LinkedList"
            | "java/util/HashSet"
            | "java/util/ArrayDeque"
    ) || owner.contains("List")
        || owner.contains("Collection")
}

impl<'a> Lifter<'a> {
    fn emit_value(&mut self, op: IrOp, ty: IrType) -> IrValue {
        let result = self.func.alloc_value();
        self.func.push_inst(self.current, IrInst::new(Some(result), ty, op));
        result
    }

    fn emit_no_result(&mut self, op: IrOp, ty: IrType) {
        self.func.push_inst(self.current, IrInst::new(None, ty, op));
    }

    fn emit_term(&mut self, op: IrOp) {
        self.emit_no_result(op, IrType::Void);
        self.terminated = true;
    }

    fn push_const_i32(&mut self, value: i32) -> IrValue {
        self.emit_value(IrOp::ConstI32(value), IrType::I32)
    }

    fn push_stack(&mut self, value: IrValue, cat2: bool) {
        self.stack.push(value);
        self.cats.push(cat2);
    }

    fn pop_full(&mut self, pc: usize) -> Result<(IrValue, bool), ClassError> {
        let value = self.stack.pop().ok_or(ClassError::StackUnderflow(pc))?;
        let cat2 = self.cats.pop().unwrap_or(false);
        Ok((value, cat2))
    }

    fn pop(&mut self, pc: usize) -> Result<IrValue, ClassError> {
        Ok(self.pop_full(pc)?.0)
    }

    /// Implements the JVM `dup*` family on abstract value units: the top
    /// unit(s) (one category-2 value, or two category-1 values for the
    /// `dup2*` forms) are duplicated and inserted below the group.
    /// `below` is 0 for `dup`/`dup2` in place, 1 for the `_x1` forms,
    /// and 2 for the `_x2` forms (reduced to 1 when a single
    /// category-2 unit follows the group).
    fn dup_insert(&mut self, pc: usize, dup2_family: bool, below: u8) -> Result<(), ClassError> {
        let top_cat2 = *self.cats.last().ok_or(ClassError::StackUnderflow(pc))?;
        let dup_n = if dup2_family {
            if top_cat2 { 1 } else { 2 }
        } else {
            // `dup` on a category-2 top is not emitted by javac, but a
            // single-unit copy still yields valid SSA, so stay lenient
            // rather than rejecting the whole method.
            1
        };
        if self.stack.len() < dup_n {
            return Err(ClassError::StackUnderflow(pc));
        }
        let start = self.stack.len() - dup_n;
        let segment: Vec<(IrValue, bool)> =
            self.stack[start..].iter().copied().zip(self.cats[start..].iter().copied()).collect();
        self.stack.truncate(start);
        self.cats.truncate(start);
        // Depth below the duplicated group: 0 for dup/dup2, 1 for
        // dup_x1/dup2_x1, and 2 for dup_x2/dup2_x2 — or 1 there when a
        // single category-2 unit follows the duplicated group.
        let depth = match below {
            0 => 0,
            1 => 1,
            _ => match self.cats.last() {
                Some(false) => 2,
                Some(true) => 1,
                None => return Err(ClassError::StackUnderflow(pc)),
            },
        };
        if self.stack.len() < depth {
            return Err(ClassError::StackUnderflow(pc));
        }
        let insert_at = self.stack.len() - depth;
        for (i, (value, cat2)) in segment.iter().enumerate() {
            self.stack.insert(insert_at + i, *value);
            self.cats.insert(insert_at + i, *cat2);
        }
        for (value, cat2) in segment {
            self.push_stack(value, cat2);
        }
        Ok(())
    }

    fn pop_binary(&mut self, pc: usize) -> Result<(IrValue, IrValue), ClassError> {
        let b = self.pop(pc)?;
        let a = self.pop(pc)?;
        Ok((a, b))
    }

    fn ensure_locals(&mut self, slot: usize) {
        while self.locals.len() <= slot {
            self.locals.push(Local::Unset);
        }
    }

    fn local_get(&mut self, slot: usize, ty: IrType, _pc: usize) -> IrValue {
        self.ensure_locals(slot);
        match self.locals[slot] {
            Local::Value(value) => return value,
            Local::Merged(value) => {
                self.needs_phi = true;
                return value;
            }
            Local::Unset => {}
        }
        let value = match ty {
            IrType::Bool => self.emit_value(IrOp::ConstBool(false), ty),
            IrType::I64 => self.emit_value(IrOp::ConstI64(0), ty),
            IrType::F64 => self.emit_value(IrOp::ConstF64(0), ty),
            IrType::Ref => self.emit_value(IrOp::ConstNull, ty),
            _ => self.emit_value(IrOp::ConstI32(0), ty),
        };
        self.locals[slot] = Local::Value(value);
        value
    }

    fn local_set(&mut self, slot: usize, value: IrValue) {
        self.ensure_locals(slot);
        self.locals[slot] = Local::Value(value);
    }

    fn block_for(&self, pc: usize) -> Result<u32, ClassError> {
        self.pc_to_block.get(&pc).copied().ok_or(ClassError::InvalidTarget(pc))
    }

    fn switch_to(&mut self, pc: usize) -> Result<(), ClassError> {
        let target = self.block_for(pc)?;
        if target == self.current {
            return Ok(());
        }
        if !self.terminated {
            self.emit_term(IrOp::Jump(target));
        }
        self.current = target;
        self.terminated = false;
        Ok(())
    }

    fn const_for(&mut self, ty: IrType) -> IrValue {
        match ty {
            IrType::Bool => self.emit_value(IrOp::ConstBool(false), ty),
            IrType::I64 => self.emit_value(IrOp::ConstI64(0), ty),
            IrType::F64 => self.emit_value(IrOp::ConstF64(0), ty),
            IrType::Ref => self.emit_value(IrOp::ConstNull, ty),
            _ => self.emit_value(IrOp::ConstI32(0), ty),
        }
    }

    fn hook(&mut self, name: &str, ty: IrType, arg0: Option<IrValue>, arg1: Option<IrValue>) -> IrValue {
        self.emit_value(IrOp::CallHost { hook_id: hook_id(name), arg0, arg1 }, ty)
    }

    fn list_op_for(&mut self, owner: &str, name: &str, receiver: IrValue, arg: Option<IrValue>, _ret: IrType) -> Option<IrValue> {
        if !is_collection_owner(owner) {
            return None;
        }
        let elem = arg.unwrap_or(receiver);
        match name {
            "add" => Some(self.emit_value(IrOp::ListPush { list: receiver, elem }, IrType::Bool)),
            "contains" => Some(self.emit_value(IrOp::ListContains { list: receiver, elem }, IrType::Bool)),
            "indexOf" => Some(self.emit_value(IrOp::ListIndexOf { list: receiver, elem }, IrType::I32)),
            "size" => Some(self.emit_value(IrOp::ListLen(receiver), IrType::I32)),
            _ => None,
        }
    }

    // The existing native loop guard handles back-edges. Keep only
    // outstanding forward targets and trim unassigned trailing slots.
    fn snapshot_locals(&mut self, target: u32) {
        if target <= self.current {
            return;
        }
        let Some(frame) = self.forward_locals.get_mut(&target) else {
            self.forward_locals.insert(target, self.locals.clone());
            return;
        };
        frame.resize(frame.len().max(self.locals.len()), Local::Unset);
        for (slot, local) in frame.iter_mut().enumerate() {
            local.join(self.locals.get(slot).copied().unwrap_or(Local::Unset));
        }
    }

    /// Records the current abstract stack as the branch-edge stack for
    /// `target` (first recording wins), for merge-block restoration.
    fn snapshot_to(&mut self, target: u32) {
        self.snapshot_locals(target);
        if let Some((prev_values, _)) = self.branch_snapshots.get(&target) {
            if (!prev_values.is_empty() || !self.stack.is_empty()) && *prev_values != self.stack {
                self.needs_phi = true;
            }
            return;
        }
        self.branch_snapshots
            .insert(target, (self.stack.clone(), self.cats.clone()));
    }

    /// Default return terminator: `RetVoid` for void methods, otherwise
    /// `Ret` of a zero constant of the return type. Used for legacy
    /// `ret`, whose return address selects a continuation this lifter
    /// represents as the function fallthrough instead.
    fn emit_default_ret(&mut self) {
        if self.ret_ty == IrType::Void {
            self.emit_term(IrOp::RetVoid);
        } else {
            let zero = self.const_for(self.ret_ty);
            self.emit_term(IrOp::Ret(zero));
        }
    }

    fn execute_branch(&mut self, pc: usize, next_pc: usize, cmp: IrOp) -> Result<(), ClassError> {
        let target = self.block_for(branch_targets(self.code, pc).into_iter().next().unwrap_or(usize::MAX))?;
        let fallthrough = self.block_for(next_pc)?;
        self.snapshot_to(target);
        self.snapshot_locals(fallthrough);
        let cond = self.emit_value(cmp, IrType::Bool);
        self.emit_term(IrOp::BranchIf { cond, then_block: target, else_block: fallthrough });
        Ok(())
    }

    /// Lowers `tableswitch`/`lookupswitch` at `pc` to a chain of
    /// `Eq(key, case)` + `BranchIf` tests (first in the current block,
    /// the rest in fresh intermediate blocks appended after the leader
    /// blocks) ending in a `Jump` to the default block.
    fn switch_chain(&mut self, pc: usize, _next_pc: usize) -> Result<(), ClassError> {
        let code = self.code;
        let key = self.pop(pc)?;
        let pad = (4 - ((pc + 1) % 4)) % 4;
        let base = pc + 1 + pad;
        let default_off = be_i32(code, base)?;
        let default_block = self.block_for(pc.wrapping_add(default_off as usize))?;
        let cases: Vec<(i32, u32)> = if code[pc] == 0xaa {
            let low = be_i32(code, base + 4)?;
            let high = be_i32(code, base + 8)?;
            let mut out = Vec::new();
            let mut value = i64::from(low);
            while value <= i64::from(high) {
                let off = be_i32(code, base + 12 + (value - i64::from(low)) as usize * 4)?;
                out.push((value as i32, self.block_for(pc.wrapping_add(off as usize))?));
                value += 1;
            }
            out
        } else {
            let pairs = be_i32(code, base + 4)?.max(0);
            let mut out = Vec::new();
            for i in 0..pairs {
                let match_off = be_i32(code, base + 8 + i as usize * 8)?;
                let case_off = be_i32(code, base + 8 + i as usize * 8 + 4)?;
                out.push((match_off, self.block_for(pc.wrapping_add(case_off as usize))?));
            }
            out
        };
        self.snapshot_to(default_block);
        for &(_, case_block) in &cases {
            self.snapshot_to(case_block);
        }
        if cases.is_empty() {
            self.emit_term(IrOp::Jump(default_block));
            return Ok(());
        }
        let jump_block = self.func.add_block();
        self.func.push_inst(
            jump_block,
            IrInst::new(None, IrType::Void, IrOp::Jump(default_block)),
        );
        let mut inters: Vec<u32> = vec![jump_block; cases.len()];
        for slot in inters.iter_mut().skip(1) {
            *slot = self.func.add_block();
        }
        for i in 1..cases.len() {
            let blk = inters[i];
            let k = self.func.alloc_value();
            self.func.push_inst(blk, IrInst::new(Some(k), IrType::I32, IrOp::ConstI32(cases[i].0)));
            let cond = self.func.alloc_value();
            self.func.push_inst(blk, IrInst::new(Some(cond), IrType::Bool, IrOp::Eq(key, k)));
            let else_block = if i + 1 < cases.len() { inters[i + 1] } else { jump_block };
            self.func.push_inst(
                blk,
                IrInst::new(
                    None,
                    IrType::Void,
                    IrOp::BranchIf { cond, then_block: cases[i].1, else_block },
                ),
            );
        }
        let k0 = self.push_const_i32(cases[0].0);
        let cond0 = self.emit_value(IrOp::Eq(key, k0), IrType::Bool);
        let else0 = if cases.len() > 1 { inters[1] } else { jump_block };
        self.emit_term(IrOp::BranchIf { cond: cond0, then_block: cases[0].1, else_block: else0 });
        Ok(())
    }

    fn run(&mut self) -> Result<(), ClassError> {
        let code = self.code;
        let mut pc = 0usize;
        while pc < code.len() {
            if pc != 0 && self.leaders.contains(&pc) {
                let fell_through = !self.terminated;
                if fell_through {
                    self.snapshot_locals(self.block_for(pc)?);
                }
                self.switch_to(pc)?;
                if let Some(locals) = self.forward_locals.remove(&self.current) {
                    self.locals = locals;
                }
                if !self.handler_pcs.contains(&pc)
                    && let Some((values, cats)) = self.branch_snapshots.get(&self.current)
                {
                    if fell_through
                        && (!values.is_empty() || !self.stack.is_empty())
                        && *values != self.stack
                    {
                        self.needs_phi = true;
                    }
                    if values.len() > self.stack.len() {
                        // Merge block: restore the deeper branch-edge stack
                        // (see `branch_snapshots`); agreeing stacks are
                        // left untouched so previously lifted IR is stable.
                        self.stack = values.clone();
                        self.cats = cats.clone();
                    }
                }
                if self.handler_pcs.contains(&pc) {
                    // Exception handlers are entered with exactly the
                    // thrown exception on the operand stack, regardless
                    // of the linear predecessor's abstract stack.
                    self.stack.clear();
                    self.cats.clear();
                    let exception = self.hook("exception", IrType::Ref, None, None);
                    self.push_stack(exception, false);
                }
            }
            let op = code[pc];
            let len = instr_len(code, pc)?;
            let next_pc = pc + len;
            self.step(op, pc, next_pc)?;
            pc = next_pc;
        }
        if !self.terminated {
            if self.ret_ty == IrType::Void {
                self.emit_term(IrOp::RetVoid);
            } else {
                let zero = self.const_for(self.ret_ty);
                self.emit_term(IrOp::Ret(zero));
            }
        }
        Ok(())
    }

    fn step(&mut self, op: u8, pc: usize, next_pc: usize) -> Result<(), ClassError> {
        let code = self.code;
        match op {
            0x01 => {
                // aconst_null: the null reference.
                let value = self.emit_value(IrOp::ConstNull, IrType::Ref);
                self.push_stack(value, false);
            }
            0x02..=0x08 => {
                let value = self.push_const_i32(i32::from(op) - 3);
                self.push_stack(value, false);
            }
            0x09 | 0x0a => {
                let value = self.emit_value(IrOp::ConstI64(i64::from(op - 0x09)), IrType::I64);
                self.push_stack(value, true);
            }
            0x0b..=0x0d => {
                // fconst_0..2
                let value = f64::from(op - 0x0b).to_bits();
                let value = self.emit_value(IrOp::ConstF64(value), IrType::F64);
                self.push_stack(value, false);
            }
            0x0e | 0x0f => {
                // dconst_0..1 (category-2)
                let value = f64::from(op - 0x0e).to_bits();
                let value = self.emit_value(IrOp::ConstF64(value), IrType::F64);
                self.push_stack(value, true);
            }
            0x10 => {
                let value = self.push_const_i32(i32::from(code[pc + 1] as i8));
                self.push_stack(value, false);
            }
            0x11 => {
                let value = self.push_const_i32(i32::from(be_i16(code, pc + 1)));
                self.push_stack(value, false);
            }
            0x12..=0x14 => {
                let idx = if op == 0x12 { u16::from(code[pc + 1]) } else { be_u16(code, pc + 1) };
                let (value, cat2) = match self.class.cp.get(usize::from(idx)) {
                    Some(CpEntry::Integer(v)) => (self.emit_value(IrOp::ConstI32(*v), IrType::I32), false),
                    Some(CpEntry::Long(v)) => (self.emit_value(IrOp::ConstI64(*v), IrType::I64), true),
                    Some(CpEntry::String(_)) => {
                        (self.emit_value(IrOp::ConstString { cp_idx: idx }, IrType::Ref), false)
                    }
                    Some(CpEntry::Float(bits)) => {
                        let widened = f64::from(f32::from_bits(*bits)).to_bits();
                        (self.emit_value(IrOp::ConstF64(widened), IrType::F64), false)
                    }
                    Some(CpEntry::Double(bits)) => (
                        self.emit_value(IrOp::ConstF64(*bits), IrType::F64),
                        true,
                    ),
                    _ => (self.hook("const.ref", IrType::Ref, None, None), false),
                };
                self.push_stack(value, cat2);
            }
            0x15..=0x19 => {
                let slot = usize::from(code[pc + 1]);
                let (ty, cat2) = match op {
                    0x15 => (IrType::I32, false),
                    0x16 => (IrType::I64, true),
                    0x17 => (IrType::F64, false),
                    0x18 => (IrType::F64, true),
                    _ => (IrType::Ref, false),
                };
                let value = self.local_get(slot, ty, pc);
                self.push_stack(value, cat2);
            }
            0x1a..=0x1d => {
                let value = self.local_get(usize::from(op - 0x1a), IrType::I32, pc);
                self.push_stack(value, false);
            }
            0x1e..=0x21 => {
                // JVMS 6.5: the suffix already names the first local slot.
                // Category-2 width affects allocation, never the slot index.
                let slot = usize::from(op - 0x1e);
                let value = self.local_get(slot, IrType::I64, pc);
                self.push_stack(value, true);
            }
            0x22..=0x25 => {
                let value = self.local_get(usize::from(op - 0x22), IrType::F64, pc);
                self.push_stack(value, false);
            }
            0x26..=0x29 => {
                let slot = usize::from(op - 0x26);
                let value = self.local_get(slot, IrType::F64, pc);
                self.push_stack(value, true);
            }
            0x2a..=0x2d => {
                let value = self.local_get(usize::from(op - 0x2a), IrType::Ref, pc);
                self.push_stack(value, false);
            }
            0x2e..=0x35 => {
                // iaload..saload: pops index + arrayref, pushes element.
                let index = self.pop(pc)?;
                let array = self.pop(pc)?;
                let (ty, cat2) = match op {
                    0x2f => (IrType::I64, true),
                    0x30 => (IrType::F64, false),
                    0x31 => (IrType::F64, true),
                    0x32 => (IrType::Ref, false),
                    _ => (IrType::I32, false),
                };
                let value = self.emit_value(IrOp::ArrayGet { arr: array, idx: index }, ty);
                self.push_stack(value, cat2);
            }
            0x36..=0x3a => {
                let slot = usize::from(code[pc + 1]);
                let value = self.pop(pc)?;
                self.local_set(slot, value);
            }
            0x3b..=0x3e => {
                let value = self.pop(pc)?;
                self.local_set(usize::from(op - 0x3b), value);
            }
            0x3f..=0x42 => {
                let slot = usize::from(op - 0x3f);
                let value = self.pop(pc)?;
                self.local_set(slot, value);
            }
            0x43..=0x46 => {
                // fstore_0 through fstore_3.
                let slot = usize::from(op - 0x43);
                let value = self.pop(pc)?;
                self.local_set(slot, value);
            }
            0x47..=0x4a => {
                let value = self.pop(pc)?;
                self.local_set(usize::from(op - 0x47), value);
            }
            0x4b..=0x4e => {
                let value = self.pop(pc)?;
                self.local_set(usize::from(op - 0x4b), value);
            }
            0x4f..=0x56 => {
                // iastore..sastore: pops value, index, arrayref.
                let value = self.pop(pc)?;
                let index = self.pop(pc)?;
                let array = self.pop(pc)?;
                self.emit_no_result(
                    IrOp::ArraySet { arr: array, idx: index, val: value },
                    IrType::Void,
                );
            }
            0x84 => {
                let slot = usize::from(code[pc + 1]);
                let delta = i32::from(code[pc + 2] as i8);
                self.iinc(slot, delta, pc);
            }
            0x57 => {
                self.pop(pc)?;
            }
            0x58 => {
                // pop2: one category-2 unit, or two category-1 units.
                let (_, top_cat2) = self.pop_full(pc)?;
                if !top_cat2 {
                    self.pop(pc)?;
                }
            }
            0x59 => self.dup_insert(pc, false, 0)?,
            0x5a => self.dup_insert(pc, false, 1)?,
            0x5b => self.dup_insert(pc, false, 2)?,
            0x5c => self.dup_insert(pc, true, 0)?,
            0x5d => self.dup_insert(pc, true, 1)?,
            0x5e => self.dup_insert(pc, true, 2)?,
            0x5f => {
                // swap: top two category-1 units exchange places.
                if self.stack.len() < 2 || self.cats[self.cats.len() - 1] || self.cats[self.cats.len() - 2] {
                    return Err(ClassError::StackUnderflow(pc));
                }
                let n = self.stack.len();
                self.stack.swap(n - 2, n - 1);
                self.cats.swap(n - 2, n - 1);
            }
            0x60 => self.arith(pc, IrOp::Add, IrType::I32, false)?,
            0x61 => self.arith(pc, IrOp::Add, IrType::I64, true)?,
            0x62 => self.arith(pc, IrOp::FAdd, IrType::F64, false)?,
            0x63 => self.arith(pc, IrOp::FAdd, IrType::F64, true)?,
            0x64 => self.arith(pc, IrOp::Sub, IrType::I32, false)?,
            0x65 => self.arith(pc, IrOp::Sub, IrType::I64, true)?,
            0x66 => self.arith(pc, IrOp::FSub, IrType::F64, false)?,
            0x67 => self.arith(pc, IrOp::FSub, IrType::F64, true)?,
            0x68 => self.arith(pc, IrOp::Mul, IrType::I32, false)?,
            0x69 => self.arith(pc, IrOp::Mul, IrType::I64, true)?,
            0x6a => self.arith(pc, IrOp::FMul, IrType::F64, false)?,
            0x6b => self.arith(pc, IrOp::FMul, IrType::F64, true)?,
            0x6c => self.arith(pc, IrOp::Div, IrType::I32, false)?,
            0x6d => self.arith(pc, IrOp::Div, IrType::I64, true)?,
            0x6e => self.arith(pc, IrOp::FDiv, IrType::F64, false)?,
            0x6f => self.arith(pc, IrOp::FDiv, IrType::F64, true)?,
            0x70 => self.arith(pc, IrOp::Rem, IrType::I32, false)?,
            0x71 => self.arith(pc, IrOp::Rem, IrType::I64, true)?,
            0x72 => self.hook_arith(pc, "frem", IrType::F64, false)?,
            0x73 => self.hook_arith(pc, "drem", IrType::F64, true)?,
            0x74 => {
                let x = self.pop(pc)?;
                let value = self.emit_value(IrOp::Neg(x), IrType::I32);
                self.push_stack(value, false);
            }
            0x75 => {
                let x = self.pop(pc)?;
                let value = self.emit_value(IrOp::Neg(x), IrType::I64);
                self.push_stack(value, true);
            }
            0x76 => {
                let x = self.pop(pc)?;
                let value = self.emit_value(IrOp::FNeg(x), IrType::F64);
                self.push_stack(value, false);
            }
            0x77 => {
                let x = self.pop(pc)?;
                let value = self.emit_value(IrOp::FNeg(x), IrType::F64);
                self.push_stack(value, true);
            }
            0x78..=0x83 => {
                // Shifts and bitwise ops (ishl..lxor): result type and
                // category follow the value operand (long forms are
                // category-2).
                let (a, b) = self.pop_binary(pc)?;
                let (make, ty, cat2): (fn(IrValue, IrValue) -> IrOp, IrType, bool) = match op {
                    0x78 => (IrOp::Shl, IrType::I32, false),
                    0x79 => (IrOp::Shl, IrType::I64, true),
                    0x7a => (IrOp::Shr, IrType::I32, false),
                    0x7b => (IrOp::Shr, IrType::I64, true),
                    0x7c => (IrOp::Ushr, IrType::I32, false),
                    0x7d => (IrOp::Ushr, IrType::I64, true),
                    0x7e => (IrOp::BitAnd, IrType::I32, false),
                    0x7f => (IrOp::BitAnd, IrType::I64, true),
                    0x80 => (IrOp::BitOr, IrType::I32, false),
                    0x81 => (IrOp::BitOr, IrType::I64, true),
                    0x82 => (IrOp::BitXor, IrType::I32, false),
                    _ => (IrOp::BitXor, IrType::I64, true),
                };
                let value = self.emit_value(make(a, b), ty);
                self.push_stack(value, cat2);
            }
            0x94..=0x98 => {
                // lcmp/fcmpl/fcmpg/dcmpl/dcmpg -> I32 three-way compare.
                let (a, b) = self.pop_binary(pc)?;
                let nan_greater = matches!(op, 0x96 | 0x98);
                let value = self.emit_value(IrOp::CmpThreeWay(a, b, nan_greater), IrType::I32);
                self.push_stack(value, false);
            }
            0x00 => {}
            0x99..=0x9e => {
                let v = self.pop(pc)?;
                let zero = self.push_const_i32(0);
                let cmp = match op {
                    0x99 => IrOp::Eq(v, zero),
                    0x9a => IrOp::Ne(v, zero),
                    0x9b => IrOp::Lt(v, zero),
                    0x9c => IrOp::Ge(v, zero),
                    0x9d => IrOp::Gt(v, zero),
                    _ => IrOp::Le(v, zero),
                };
                self.execute_branch(pc, next_pc, cmp)?;
            }
            0x9f..=0xa4 => {
                let (a, b) = self.pop_binary(pc)?;
                let cmp = match op {
                    0x9f => IrOp::Eq(a, b),
                    0xa0 => IrOp::Ne(a, b),
                    0xa1 => IrOp::Lt(a, b),
                    0xa2 => IrOp::Ge(a, b),
                    0xa3 => IrOp::Gt(a, b),
                    _ => IrOp::Le(a, b),
                };
                self.execute_branch(pc, next_pc, cmp)?;
            }
            0xa5 | 0xa6 => {
                let (a, b) = self.pop_binary(pc)?;
                let cmp = if op == 0xa5 { IrOp::Eq(a, b) } else { IrOp::Ne(a, b) };
                self.execute_branch(pc, next_pc, cmp)?;
            }
            0xa7 | 0xc8 => {
                let target_pc = branch_targets(code, pc).into_iter().next().unwrap_or(usize::MAX);
                let target = self.block_for(target_pc)?;
                self.snapshot_to(target);
                self.emit_term(IrOp::Jump(target));
            }
            0xc6 | 0xc7 => {
                let v = self.pop(pc)?;
                let zero = self.emit_value(IrOp::ConstNull, IrType::Ref);
                let cmp = if op == 0xc6 { IrOp::Eq(v, zero) } else { IrOp::Ne(v, zero) };
                self.execute_branch(pc, next_pc, cmp)?;
            }
            0xaa | 0xab => {
                self.switch_chain(pc, next_pc)?;
            }
            0xc4 => {
                let sub = code[pc + 1];
                match sub {
                    0x15..=0x19 => {
                        let slot = usize::from(be_u16(code, pc + 2));
                        let (ty, cat2) = match sub {
                            0x15 => (IrType::I32, false),
                            0x16 => (IrType::I64, true),
                            0x18 => (IrType::F64, true),
                            0x19 => (IrType::Ref, false),
                            _ => (IrType::F64, false),
                        };
                        let value = self.local_get(slot, ty, pc);
                        self.push_stack(value, cat2);
                    }
                    0x36..=0x3a => {
                        let slot = usize::from(be_u16(code, pc + 2));
                        let value = self.pop(pc)?;
                        self.local_set(slot, value);
                    }
                    0x84 => {
                        let slot = usize::from(be_u16(code, pc + 2));
                        let delta = i32::from(be_i16(code, pc + 4));
                        self.iinc(slot, delta, pc);
                    }
                    0xa9 => {
                        // `wide ret` (4 bytes): same subroutine exit as
                        // plain `ret`, with a 16-bit local index.
                        self.emit_default_ret();
                    }
                    _ => return Err(ClassError::UnsupportedOpcode(sub, pc)),
                }
            }
            0xac..=0xb0 => {
                let value = self.pop(pc)?;
                self.emit_term(IrOp::Ret(value));
            }
            0xb1 => {
                self.emit_term(IrOp::RetVoid);
            }
            0xbf => {
                let value = self.pop(pc)?;
                self.hook("athrow", IrType::Ref, Some(value), None);
                if self.ret_ty == IrType::Void {
                    self.emit_term(IrOp::RetVoid);
                } else {
                    let zero = self.const_for(self.ret_ty);
                    self.emit_term(IrOp::Ret(zero));
                }
            }
            0xbb => {
                let idx = be_u16(code, pc + 1);
                let class_name = self.class.class_name(idx).unwrap_or_default();
                let value = if class_name == "java/util/HashSet" {
                    self.emit_value(
                        IrOp::CallHost { hook_id: 510, arg0: None, arg1: None },
                        IrType::Ref,
                    )
                } else if matches!(class_name.as_str(), "java/util/ArrayList" | "java/util/LinkedList") {
                    self.emit_value(IrOp::ListNew, IrType::Ref)
                } else {
                    self.emit_value(IrOp::NewObj { class_cp: idx }, IrType::Ref)
                };
                self.push_stack(value, false);
            }
            0xb2 => {
                let idx = be_u16(code, pc + 1);
                let (_, _, desc) = self.class.member_ref(idx).ok_or(ClassError::BadIndex(idx))?;
                let ty = type_from_descriptor(&desc);
                let cat2 = matches!(desc.as_bytes().first(), Some(b'J') | Some(b'D'));
                let value = self.emit_value(IrOp::GetStatic { field_cp: idx }, ty);
                self.push_stack(value, cat2);
            }
            0xb3 => {
                let idx = be_u16(code, pc + 1);
                let _ = self.class.member_ref(idx).ok_or(ClassError::BadIndex(idx))?;
                let value = self.pop(pc)?;
                self.emit_no_result(IrOp::PutStatic { val: value, field_cp: idx }, IrType::Void);
            }
            0xb4 => {
                let idx = be_u16(code, pc + 1);
                let (_, _, desc) = self.class.member_ref(idx).ok_or(ClassError::BadIndex(idx))?;
                let receiver = self.pop(pc)?;
                let ty = type_from_descriptor(&desc);
                let cat2 = matches!(desc.as_bytes().first(), Some(b'J') | Some(b'D'));
                let value = self.emit_value(IrOp::GetField { obj: receiver, field_cp: idx }, ty);
                self.push_stack(value, cat2);
            }
            0xb5 => {
                let idx = be_u16(code, pc + 1);
                let _ = self.class.member_ref(idx).ok_or(ClassError::BadIndex(idx))?;
                let value = self.pop(pc)?;
                let receiver = self.pop(pc)?;
                self.emit_no_result(
                    IrOp::PutField { obj: receiver, val: value, field_cp: idx },
                    IrType::Void,
                );
            }
            0xb6..=0xba => {
                self.invoke(op, pc)?;
            }
            0xbd => {
                let _idx = be_u16(code, pc + 1);
                let count = self.pop(pc)?;
                let value = self.emit_value(
                    IrOp::NewArray { elem_kind: 0, len: count },
                    IrType::Ref,
                );
                self.push_stack(value, false);
            }
            0xbc => {
                let atype = code[pc + 1];
                let count = self.pop(pc)?;
                let value = self.emit_value(
                    IrOp::NewArray { elem_kind: atype, len: count },
                    IrType::Ref,
                );
                self.push_stack(value, false);
            }
            0xc5 => {
                // multianewarray: pops `dimensions` counts, pushes array.
                let _idx = be_u16(code, pc + 1);
                let dims = usize::from(code[pc + 3]);
                let mut first = None;
                let mut last = None;
                for _ in 0..dims {
                    let v = self.pop(pc)?;
                    if first.is_none() {
                        first = Some(v);
                    }
                    last = Some(v);
                }
                let value = self.hook("multianewarray", IrType::Ref, first, last);
                self.push_stack(value, false);
            }
            0xc2 | 0xc3 => {
                let value = self.pop(pc)?;
                self.emit_no_result(
                    IrOp::CallHost { hook_id: hook_id("monitor"), arg0: Some(value), arg1: None },
                    IrType::Void,
                );
            }
            0xc0 => {
                // checkcast: value passes through unchanged
            }
            0xc1 => {
                let value = self.pop(pc)?;
                let result = self.hook("instanceof", IrType::Bool, Some(value), None);
                self.push_stack(result, false);
            }
            0xbe => {
                let value = self.pop(pc)?;
                let result = self.emit_value(IrOp::ArrayLen(value), IrType::I32);
                self.push_stack(result, false);
            }
            // Numeric conversions i2l..i2s lowered to first-class IR
            // ops with the exact result type/category of each conversion.
            0x85..=0x93 => {
                let value = self.pop(pc)?;
                let (result, _ty, cat2) = match op {
                    0x85 => (
                        self.emit_value(IrOp::CastI32ToI64(value), IrType::I64),
                        IrType::I64,
                        true,
                    ),
                    0x86 => (
                        self.emit_value(IrOp::CastI32ToF64(value), IrType::F64),
                        IrType::F64,
                        false,
                    ),
                    0x87 => (
                        self.emit_value(IrOp::CastI32ToF64(value), IrType::F64),
                        IrType::F64,
                        true,
                    ),
                    0x88 => (
                        self.emit_value(IrOp::CastI64ToI32(value), IrType::I32),
                        IrType::I32,
                        false,
                    ),
                    0x89 => (
                        self.emit_value(IrOp::CastI64ToF64(value), IrType::F64),
                        IrType::F64,
                        false,
                    ),
                    0x8a => (
                        self.emit_value(IrOp::CastI64ToF64(value), IrType::F64),
                        IrType::F64,
                        true,
                    ),
                    0x8b => (
                        self.emit_value(IrOp::CastF64ToI32(value), IrType::I32),
                        IrType::I32,
                        false,
                    ),
                    0x8c => (
                        self.emit_value(IrOp::CastF64ToI64(value), IrType::I64),
                        IrType::I64,
                        true,
                    ),
                    0x8d => (value, IrType::F64, true),
                    0x8e => (
                        self.emit_value(IrOp::CastF64ToI32(value), IrType::I32),
                        IrType::I32,
                        false,
                    ),
                    0x8f => (
                        self.emit_value(IrOp::CastF64ToI64(value), IrType::I64),
                        IrType::I64,
                        true,
                    ),
                    0x90 => (value, IrType::F64, false),
                    0x91 => (
                        self.emit_value(IrOp::TruncByte(value), IrType::I32),
                        IrType::I32,
                        false,
                    ),
                    0x92 => (
                        self.emit_value(IrOp::TruncChar(value), IrType::I32),
                        IrType::I32,
                        false,
                    ),
                    _ => (
                        self.emit_value(IrOp::TruncShort(value), IrType::I32),
                        IrType::I32,
                        false,
                    ),
                };
                self.push_stack(result, cat2);
            }
            0xa8 | 0xc9 => {
                // Legacy subroutine call (`jsr`/`jsr_w`, pre-Java-6
                // `finally` blocks): push a dummy return-address value
                // (the continuation pc as I32, which the subroutine's
                // leading `astore` consumes) and jump to the subroutine
                // block. The fallthrough block is entered linearly
                // after the subroutine's `ret` terminator, mirroring
                // the classic subroutine layout.
                let target_pc = branch_targets(code, pc).into_iter().next().unwrap_or(usize::MAX);
                let target = self.block_for(target_pc)?;
                let ret_addr = self.push_const_i32(next_pc as i32);
                self.push_stack(ret_addr, false);
                self.snapshot_to(target);
                self.emit_term(IrOp::Jump(target));
            }
            0xa9 => {
                // Legacy `ret`: subroutine exit. The addressed local
                // holds the dummy return address `jsr` pushed; this
                // lifter ends the subroutine block with the function's
                // default return instead of chasing the continuation.
                self.emit_default_ret();
            }
            _ => {
                return Err(ClassError::UnsupportedOpcode(op, pc));
            }
        }
        Ok(())
    }

    fn arith<F>(&mut self, pc: usize, make: F, ty: IrType, cat2: bool) -> Result<(), ClassError>
    where
        F: FnOnce(IrValue, IrValue) -> IrOp,
    {
        let (a, b) = self.pop_binary(pc)?;
        let value = self.emit_value(make(a, b), ty);
        self.push_stack(value, cat2);
        Ok(())
    }

    /// Binary float/double arithmetic lowered to a host hook (the IR has
    /// no float arithmetic operator), preserving exact stack counts.
    fn hook_arith(&mut self, pc: usize, name: &str, ty: IrType, cat2: bool) -> Result<(), ClassError> {
        let (a, b) = self.pop_binary(pc)?;
        let value = self.hook(name, ty, Some(a), Some(b));
        self.push_stack(value, cat2);
        Ok(())
    }

    fn iinc(&mut self, slot: usize, delta: i32, pc: usize) {
        let old = self.local_get(slot, IrType::I32, pc);
        let amount = self.push_const_i32(delta);
        let value = self.emit_value(IrOp::Add(old, amount), IrType::I32);
        self.local_set(slot, value);
    }

    fn invoke(&mut self, op: u8, pc: usize) -> Result<(), ClassError> {
        let code = self.code;
        let idx = be_u16(code, pc + 1);
        let (owner, name, descriptor) = if op == 0xba {
            match self.class.cp.get(usize::from(idx)) {
                Some(CpEntry::InvokeDynamic { name_and_type, .. }) => {
                    let (n, d) = self.class.name_and_type(*name_and_type).ok_or(ClassError::BadIndex(idx))?;
                    (String::new(), n, d)
                }
                _ => return Err(ClassError::BadIndex(idx)),
            }
        } else {
            self.class.member_ref(idx).ok_or(ClassError::BadIndex(idx))?
        };
        let info = parse_method_descriptor(&descriptor)?;
        // invokedynamic has no receiver: only its descriptor arguments
        // are on the stack (treating it as a virtual call wrongly pops
        // an extra value and underflows/corrupts the abstract stack).
        let static_call = op == 0xb8 || op == 0xba;
        // Pop arguments (reverse order), then the receiver.
        let mut args: Vec<IrValue> = Vec::new();
        for _ in 0..info.params.len() {
            args.push(self.pop(pc)?);
        }
        args.reverse();
        let receiver = if static_call { None } else { Some(self.pop(pc)?) };

        // Constructor: the `new` value below the dup stays on the stack.
        // `ArrayList.<init>()V` and `LinkedList.<init>()V` were already
        // materialized by `IrOp::ListNew` when lowering `new`, so keep
        // their no-arg constructor as a pure no-op instead of emitting
        // a heap `InvokeMethod` trampoline call on a list handle.
        if name == "<init>" {
            let list_noarg_init =
                matches!(owner.as_str(), "java/util/ArrayList" | "java/util/LinkedList")
                    && descriptor == "()V";
            if list_noarg_init {
                return Ok(());
            }
            let total = usize::from(receiver.is_some()) + args.len();
            if op != 0xba && total <= 3 {
                let kind = match op {
                    0xb8 => 0u8,
                    0xb6 => 1,
                    0xb9 => 3,
                    _ => 2,
                };
                let mut operands: Vec<IrValue> = Vec::with_capacity(total);
                if let Some(recv) = receiver {
                    operands.push(recv);
                }
                operands.extend(args.iter().copied());
                self.emit_invoke_method(kind, idx, &operands, IrType::Void, &descriptor);
            } else {
                // Wide constructor (>3 operands including receiver): emit a
                // CallHost barrier so Cranelift native AOT falls back to the
                // full bytecode interpreter instead of silently dropping `<init>`.
                let arg0 = receiver.or_else(|| args.first().copied());
                let arg1 = if receiver.is_some() {
                    args.first().copied()
                } else {
                    args.get(1).copied()
                };
                self.emit_no_result(
                    IrOp::CallHost {
                        hook_id: hook_id(&format!("{owner}.<init>")),
                        arg0,
                        arg1,
                    },
                    IrType::Void,
                );
            }
            return Ok(());
        }
        if let Some(recv) = receiver {
            if name == "isEmpty" && is_collection_owner(&owner) {
                let len = self.emit_value(IrOp::ListLen(recv), IrType::I32);
                let zero = self.push_const_i32(0);
                let empty = self.emit_value(IrOp::Eq(len, zero), IrType::Bool);
                self.push_stack(empty, false);
                return Ok(());
            }
            if let Some(hook_id) = canonical_hook_id(&owner, &name) {
                let arg0 = Some(recv);
                let arg1 = args.first().copied();
                self.emit_call_host_result(hook_id, arg0, arg1, info.ret, &descriptor);
                return Ok(());
            }
            if let Some(value) = self.list_op_for(&owner, &name, recv, args.first().copied(), info.ret) {
                if info.ret != IrType::Void {
                    self.push_stack(value, false);
                }
                return Ok(());
            }
        } else if let Some(hook_id) = canonical_gameplay_hook_id(&owner, &name) {
            let arg0 = args.first().copied();
            let arg1 = args.get(1).copied();
            self.emit_call_host_result(hook_id, arg0, arg1, info.ret, &descriptor);
            return Ok(());
        }
        // Generic calls with at most three stack operands (receiver
        // included) lower to the first-class `InvokeMethod` trampoline;
        // wider calls keep the legacy two-operand `CallHost` lowering.
        if op != 0xba {
            let total = usize::from(receiver.is_some()) + args.len();
            if total <= 3 {
                let kind = match op {
                    0xb8 => 0u8,
                    0xb6 => 1,
                    0xb9 => 3,
                    _ => 2,
                };
                let mut operands: Vec<IrValue> = Vec::with_capacity(total);
                if let Some(recv) = receiver {
                    operands.push(recv);
                }
                operands.extend(args.iter().copied());
                self.emit_invoke_method(kind, idx, &operands, info.ret, &descriptor);
                return Ok(());
            }
        }
        let arg0 = receiver.or_else(|| args.first().copied());
        let arg1 = if receiver.is_some() {
            args.first().copied()
        } else {
            args.get(1).copied()
        };
        self.emit_call_host_result(
            hook_id(&format!("call:{owner}.{name}")),
            arg0,
            arg1,
            info.ret,
            &descriptor,
        );
        Ok(())
    }

    fn emit_invoke_method(
        &mut self,
        kind: u8,
        method_cp: u16,
        operands: &[IrValue],
        ret: IrType,
        descriptor: &str,
    ) {
        let op = IrOp::InvokeMethod {
            kind,
            method_cp,
            arg0: operands.first().copied(),
            arg1: operands.get(1).copied(),
            arg2: operands.get(2).copied(),
        };
        if ret == IrType::Void {
            self.emit_no_result(op, IrType::Void);
        } else {
            let ret_cat2 = descriptor
                .split(')')
                .nth(1)
                .map(|r| matches!(r.as_bytes().first(), Some(b'J') | Some(b'D')))
                .unwrap_or(false);
            let value = self.emit_value(op, ret);
            self.push_stack(value, ret_cat2);
        }
    }

    fn emit_call_host_result(
        &mut self,
        hook_id: u32,
        arg0: Option<IrValue>,
        arg1: Option<IrValue>,
        ret: IrType,
        descriptor: &str,
    ) {
        if ret == IrType::Void {
            self.emit_no_result(IrOp::CallHost { hook_id, arg0, arg1 }, IrType::Void);
        } else {
            let ret_cat2 = descriptor
                .split(')')
                .nth(1)
                .map(|r| matches!(r.as_bytes().first(), Some(b'J') | Some(b'D')))
                .unwrap_or(false);
            let value = self.emit_value(IrOp::CallHost { hook_id, arg0, arg1 }, ret);
            self.push_stack(value, ret_cat2);
        }
    }
}

// ------------------------------------------- canonical bytecode ShapeHash
// Bit-identical port of `tools/map/bytecode.ts:shapeHash` (and
// `agent/.../ShapeHash.java`): every constant-pool reference is spelled
// out symbolically, branch targets are relative deltas, and all other
// operand bytes are emitted as unsigned decimals, `;`-joined per
// instruction under the opcode's decimal string.

fn cp_tag(entry: &CpEntry) -> u16 {
    match entry {
        CpEntry::Unusable => 0,
        CpEntry::Utf8(_) => 1,
        CpEntry::Integer(_) => 3,
        CpEntry::Float(_) => 4,
        CpEntry::Long(_) => 5,
        CpEntry::Double(_) => 6,
        CpEntry::Class(_) => 7,
        CpEntry::String(_) => 8,
        CpEntry::Fieldref { .. } => 9,
        CpEntry::Methodref { .. } => 10,
        CpEntry::InterfaceMethodref { .. } => 11,
        CpEntry::NameAndType { .. } => 12,
        CpEntry::MethodHandle { .. } => 15,
        CpEntry::MethodType(_) => 16,
        CpEntry::Dynamic { .. } => 17,
        CpEntry::InvokeDynamic { .. } => 18,
        CpEntry::Module(_) => 19,
        CpEntry::Package(_) => 20,
    }
}

/// Port of `ConstPool.constant(idx)` in `tools/lib/jar.ts`.
fn cp_constant(class: &ParsedClass, idx: u16) -> String {
    match class.cp.get(usize::from(idx)) {
        Some(CpEntry::Utf8(text)) => text.clone(),
        Some(CpEntry::Integer(v)) => format!("i{v}"),
        Some(CpEntry::Float(bits)) => {
            format!("f{}", js_number_to_string(f64::from(f32::from_bits(*bits))))
        }
        Some(CpEntry::Long(v)) => format!("l{v}"),
        Some(CpEntry::Double(bits)) => {
            format!("d{}", js_number_to_string(f64::from_bits(*bits)))
        }
        Some(CpEntry::Class(name_idx)) => format!("c{}", class.utf8(*name_idx).unwrap_or("")),
        Some(CpEntry::String(str_idx)) => format!("s{}", class.utf8(*str_idx).unwrap_or("")),
        Some(CpEntry::MethodHandle { kind, reference }) => {
            match class.member_ref(*reference) {
                Some((owner, name, desc)) => format!("h{kind}:{owner}.{name}{desc}"),
                None => format!("h{kind}:"),
            }
        }
        Some(CpEntry::MethodType(desc_idx)) => {
            format!("t{}", class.utf8(*desc_idx).unwrap_or(""))
        }
        Some(CpEntry::Dynamic { name_and_type, .. }) => match class.name_and_type(*name_and_type) {
            Some((name, desc)) => format!("y{name}{desc}"),
            None => "y".to_string(),
        },
        Some(entry) => format!("?{}", cp_tag(entry)),
        None => "?0".to_string(),
    }
}

/// Port of `ConstPool.ref(idx)` formatted as `owner.name` + desc.
fn cp_ref_string(class: &ParsedClass, idx: u16) -> String {
    match class.member_ref(idx) {
        Some((owner, name, desc)) => format!("{owner}.{name}{desc}"),
        None => cp_constant(class, idx),
    }
}

fn decrement_digits(digits: &str) -> String {
    let mut bytes: Vec<u8> = digits.bytes().collect();
    let mut i = bytes.len();
    loop {
        if i == 0 {
            return String::new();
        }
        i -= 1;
        if bytes[i] > b'0' {
            bytes[i] -= 1;
            break;
        }
        bytes[i] = b'9';
    }
    String::from_utf8(bytes).unwrap_or_default()
}

fn increment_digits(digits: &str) -> String {
    let mut bytes: Vec<u8> = digits.bytes().collect();
    let mut i = bytes.len();
    loop {
        if i == 0 {
            return String::new();
        }
        i -= 1;
        if bytes[i] < b'9' {
            bytes[i] += 1;
            break;
        }
        bytes[i] = b'0';
    }
    String::from_utf8(bytes).unwrap_or_default()
}

/// Whether the decimal `digits * 10^(n - digits.len())` parses back to
/// exactly `x`.
fn decimal_round_trips(digits: &str, n: i32, x: f64) -> bool {
    let sci = format!("{digits}e{}", n - digits.len() as i32);
    sci.parse::<f64>() == Ok(x)
}

/// ECMAScript `Number.prototype.toString()` (radix 10), as used by the
/// TS `readFloatBE`/`readDoubleBE` template interpolation in
/// `ConstPool.constant`. Shortest round-tripping decimal digits are
/// taken from Rust's `{e}` formatting, then re-laid out with the JS
/// plain-vs-exponential thresholds (`k <= n <= 21`, `-6 < n <= 0`).
fn js_number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    if x == 0.0 {
        return "0".to_string();
    }
    if x < 0.0 {
        return format!("-{}", js_number_to_string(-x));
    }
    let exp_str = format!("{x:e}");
    let Some((mantissa, exp_part)) = exp_str.split_once('e') else {
        return exp_str;
    };
    let exp: i32 = exp_part.parse().unwrap_or(0);
    let mut digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    if digits.is_empty() {
        digits.push('0');
    }
    // ECMAScript chooses the closest shortest candidate that
    // round-trips, ties to the even last digit; Rust's shortest
    // formatting rounds ties up. A precision format is correctly
    // rounded (half-even), so when it yields a neighbouring candidate
    // at the same exponent that also round-trips to `x`, that
    // candidate is the JS choice. The round-trip guard matters for
    // powers of two, where the closer-looking neighbour lies outside
    // the binary rounding interval (e.g. 2^-24) and JS keeps Rust's
    // candidate.
    let rounded = format!("{:.*e}", digits.len() - 1, x);
    if let Some((rmantissa, rexp_part)) = rounded.split_once('e')
        && rexp_part.parse::<i32>().ok() == Some(exp)
    {
        let rdigits: String = rmantissa.chars().filter(|c| *c != '.').collect();
        if rdigits.len() == digits.len()
            && rdigits != digits
            && (decrement_digits(&digits) == rdigits
                || increment_digits(&digits) == rdigits)
            && decimal_round_trips(&rdigits, exp + 1, x)
        {
            digits = rdigits;
        }
    }
    let k = digits.len() as i32;
    let n = exp + 1;
    if k <= n && n <= 21 {
        let mut out = digits.clone();
        for _ in 0..(n - k) {
            out.push('0');
        }
        out
    } else if 0 < n && n <= 21 {
        let n = n as usize;
        format!("{}.{}", &digits[..n], &digits[n..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{}", "0".repeat((-n) as usize), digits)
    } else if k == 1 {
        format!("{digits}e{:+}", n - 1)
    } else {
        format!("{}.{}e{:+}", &digits[..1], &digits[1..], n - 1)
    }
}

fn ts_insn_len(code: &[u8], pc: usize) -> usize {
    let op = code.get(pc).copied().unwrap_or(0);
    let len = match op {
        16 | 18 | 21..=25 | 54..=58 | 169 | 188 => 2,
        17 | 19 | 20 | 132 | 167 | 168 | 178..=184 | 187 | 189 | 192 | 193 | 198 | 199
        | 153..=166 => 3,
        197 => 4,
        185 | 186 | 200 | 201 => 5,
        170 => {
            let p = (pc + 4) & !3;
            let lo = be_i32(code, p + 4).unwrap_or(0);
            let hi = be_i32(code, p + 8).unwrap_or(0);
            let count = i64::from(hi) - i64::from(lo) + 1;
            if count <= 0 {
                p - pc + 12
            } else {
                (p - pc + 12).saturating_add((count as usize).saturating_mul(4))
            }
        }
        171 => {
            let p = (pc + 4) & !3;
            let n = be_i32(code, p + 4).unwrap_or(0);
            if n <= 0 {
                p - pc + 8
            } else {
                (p - pc + 8).saturating_add((n as usize).saturating_mul(8))
            }
        }
        196 => {
            if code.get(pc + 1).copied() == Some(132) {
                6
            } else {
                4
            }
        }
        _ => 1,
    };
    len.max(1)
}

fn ts_target_deltas(code: &[u8], pc: usize, op: u8) -> Vec<i32> {
    match op {
        153..=168 | 198 | 199 => vec![i32::from(be_i16(code, pc + 1))],
        200 | 201 => vec![be_i32(code, pc + 1).unwrap_or(0)],
        170 => {
            let p = (pc + 4) & !3;
            let mut out = vec![be_i32(code, p).unwrap_or(0)];
            let lo = be_i32(code, p + 4).unwrap_or(0);
            let hi = be_i32(code, p + 8).unwrap_or(0);
            let i_lo = i64::from(lo);
            let mut i = 0i64;
            while i <= i64::from(hi) - i_lo {
                let off = p + 12 + (i as usize).saturating_mul(4);
                out.push(be_i32(code, off).unwrap_or(0));
                i += 1;
            }
            out
        }
        171 => {
            let p = (pc + 4) & !3;
            let mut out = vec![be_i32(code, p).unwrap_or(0)];
            let n = be_i32(code, p + 4).unwrap_or(0);
            for i in 0..n.max(0) {
                let off = p + 12 + (i as usize).saturating_mul(8);
                out.push(be_i32(code, off).unwrap_or(0));
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Canonical JVM bytecode `ShapeHash` of `code` in `class`: the exact
/// `;`-joined token stream of `tools/map/bytecode.ts:shapeHash`,
/// SHA-256'd, first 8 digest bytes kept. Survives constant-pool
/// reshuffling because every reference is spelled out symbolically.
pub fn bytecode_shape_hash(class: &ParsedClass, code: &[u8]) -> crate::ShapeHash {
    let mut parts: Vec<String> = Vec::with_capacity(code.len());
    let mut pc = 0usize;
    while pc < code.len() {
        let op = code[pc];
        let ilen = ts_insn_len(code, pc);
        let mut s = op.to_string();
        if op == 18 {
            let idx = u16::from(code.get(pc + 1).copied().unwrap_or(0));
            s.push_str(&cp_constant(class, idx));
        } else if matches!(op, 19 | 20 | 178..=184 | 187 | 189 | 192 | 193) {
            let idx = be_u16(code, pc + 1);
            let tag = class
                .cp
                .get(usize::from(idx))
                .map_or(0, cp_tag);
            if matches!(tag, 9..=11) {
                s.push_str(&cp_ref_string(class, idx));
            } else {
                s.push_str(&cp_constant(class, idx));
            }
        } else if op == 185 {
            s.push_str(&cp_ref_string(class, be_u16(code, pc + 1)));
        } else if op == 186 {
            s.push_str(&cp_constant(class, be_u16(code, pc + 1)));
        } else if op == 197 {
            s.push_str(&cp_constant(class, be_u16(code, pc + 1)));
            s.push_str(&code.get(pc + 3).copied().unwrap_or(0).to_string());
        } else if matches!(op, 153..=168 | 198 | 199 | 200 | 201 | 170 | 171) {
            s.push(':');
            let deltas = ts_target_deltas(code, pc, op);
            let joined = deltas.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
            s.push_str(&joined);
        } else {
            for k in 1..ilen {
                s.push(',');
                s.push_str(&code.get(pc + k).copied().unwrap_or(0).to_string());
            }
        }
        parts.push(s);
        pc += ilen;
    }
    let joined = parts.join(";");
    let digest = crate::sha256::sha256(joined.as_bytes());
    crate::ShapeHash::new(digest[0..8].try_into().unwrap())
}

/// Lifts one concrete method of a parsed class into verified SSA IR.
pub fn lift_class_method(class: &ParsedClass, method_name: &str) -> Result<IrFunc, ClassError> {
    // Prefer the first overload that actually has a `Code` attribute:
    // name-only lookup in the presence of a codeless (abstract/native)
    // overload of the same name would otherwise always fail.
    let method = class
        .methods
        .iter()
        .find(|m| m.name == method_name && m.code.is_some())
        .or_else(|| class.method(method_name))
        .ok_or_else(|| ClassError::MethodNotFound(method_name.to_string()))?;
    lift_selected_class_method(class, method)
}

/// Lifts the concrete method of `class` matching both `method_name` and
/// exact JVM `descriptor` into verified SSA IR.
pub fn lift_class_method_with_descriptor(
    class: &ParsedClass,
    method_name: &str,
    descriptor: &str,
) -> Result<IrFunc, ClassError> {
    let method = class
        .methods
        .iter()
        .find(|m| m.name == method_name && m.descriptor == descriptor)
        .ok_or_else(|| {
            ClassError::MethodNotFound(format!("{method_name}{descriptor}"))
        })?;
    lift_selected_class_method(class, method)
}

fn lift_selected_class_method(
    class: &ParsedClass,
    method: &ParsedMethod,
) -> Result<IrFunc, ClassError> {
    let method_name = method.name.as_str();
    let code_attr = method.code.as_ref().ok_or_else(|| ClassError::NoCode(method_name.to_string()))?;
    if code_attr.code.is_empty() {
        return Err(ClassError::Malformed("empty Code attribute".into()));
    }
    let info = parse_method_descriptor(&method.descriptor)?;
    let is_static = method.access & 0x0008 != 0;
    let code = &code_attr.code;

    // Pre-scan: instruction starts, leaders, branch targets.
    let mut starts: HashSet<usize> = HashSet::new();
    let mut leaders: HashSet<usize> = HashSet::from([0usize]);
    let mut pc = 0usize;
    while pc < code.len() {
        starts.insert(pc);
        let op = code[pc];
        let len = instr_len(code, pc)?;
        for target in branch_targets(code, pc) {
            leaders.insert(target);
        }
        let wide_ret = op == 0xc4 && code.get(pc + 1) == Some(&0xa9);
        if (is_terminating_opcode(op) || wide_ret) && pc + len < code.len() {
            leaders.insert(pc + len);
        }
        pc += len;
    }
    for &handler_pc in &code_attr.exception_handler_pcs {
        leaders.insert(handler_pc);
    }
    for &target in &leaders {
        if target != 0 && !starts.contains(&target) {
            return Err(ClassError::InvalidTarget(target));
        }
    }
    let mut sorted_leaders: Vec<usize> = leaders.into_iter().filter(|&p| starts.contains(&p)).collect();
    sorted_leaders.sort_unstable();
    let mut pc_to_block: HashMap<usize, u32> = HashMap::new();
    for (i, leader) in sorted_leaders.iter().enumerate() {
        pc_to_block.insert(*leader, i as u32);
    }

    let mut func = IrFunc::new(method_name, info.ret, crate::ShapeHash::ZERO);
    for _ in 0..sorted_leaders.len() {
        func.add_block();
    }

    let max_locals = usize::from(code_attr.max_locals).max(info.param_slots + usize::from(!is_static)).max(1);
    let mut lifter = Lifter {
        class,
        code,
        func,
        current: 0,
        terminated: false,
        stack: Vec::new(),
        cats: Vec::new(),
        locals: Vec::with_capacity(max_locals),
        forward_locals: HashMap::new(),
        pc_to_block,
        leaders: sorted_leaders.iter().copied().collect(),
        handler_pcs: code_attr.exception_handler_pcs.iter().copied().collect(),
        branch_snapshots: HashMap::new(),
        needs_phi: false,
        ret_ty: info.ret,
    };

    // Emit Param definitions for `this` + declared parameters.
    let mut slot = 0usize;
    let mut param_index = 0u32;
    if !is_static {
        let value = lifter.emit_value(IrOp::Param(0), IrType::Ref);
        lifter.local_set(0, value);
        slot = 1;
        param_index = 1;
    }
    for (ty, slots) in &info.params {
        let value = lifter.emit_value(IrOp::Param(param_index), *ty);
        lifter.local_set(slot, value);
        let slots = *slots;
        if slots == 2 {
            lifter.local_set(slot + 1, value);
        }
        slot += slots;
        param_index += 1;
    }
    lifter.run()?;
    let needs_phi = lifter.needs_phi;
    let mut func = lifter.func;
    if needs_phi && let Some(entry) = func.blocks.first_mut() {
        let insert_at = entry
            .insts
            .iter()
            .take_while(|inst| matches!(inst.op, IrOp::Param(_)))
            .count();
        entry.insts.insert(
            insert_at,
            IrInst::new(
                None,
                IrType::Void,
                IrOp::CallHost {
                    hook_id: hook_id("phi_stack_merge_barrier"),
                    arg0: None,
                    arg1: None,
                },
            ),
        );
    }
    let canonical = if code.is_empty() {
        crate::ShapeHash::ZERO
    } else {
        bytecode_shape_hash(class, code)
    };
    func.shape = if canonical.is_zero() {
        compute_ir_shape_hash(&func)
    } else {
        canonical
    };
    if func.shape.is_zero() {
        return Err(ClassError::Malformed("zero shape hash for non-empty function".into()));
    }
    verify_func(&func).map_err(|e| ClassError::Verify(e.to_string()))?;
    Ok(func)
}

#[cfg(test)]
mod shape_hash_tests {
    use super::js_number_to_string;

    #[test]
    fn js_number_formatting_matches_ecmascript() {
        assert_eq!(js_number_to_string(0.0), "0");
        assert_eq!(js_number_to_string(-0.0), "0");
        assert_eq!(js_number_to_string(0.1), "0.1");
        assert_eq!(js_number_to_string(f64::from(0.1f32)), "0.10000000149011612");
        // Exact halfway ties (f32 widened): JS picks the even last digit.
        assert_eq!(
            js_number_to_string(f64::from(f32::from_bits(1_118_481_940))),
            "85.33999633789062"
        );
        assert_eq!(
            js_number_to_string(f64::from(f32::from_bits(1_098_963_432))),
            "16.106399536132812"
        );
        // 2^-24: the even neighbour does not round-trip (power-of-two
        // interval), so JS keeps the odd upper candidate.
        assert_eq!(
            js_number_to_string(f64::from_bits(4_499_096_027_743_125_504)),
            "5.960464477539063e-8"
        );
        assert_eq!(js_number_to_string(123.456), "123.456");
        assert_eq!(js_number_to_string(100.0), "100");
        assert_eq!(js_number_to_string(-2.5), "-2.5");
        assert_eq!(js_number_to_string(1e20), "100000000000000000000");
        assert_eq!(js_number_to_string(1e21), "1e+21");
        assert_eq!(js_number_to_string(1e-6), "0.000001");
        assert_eq!(js_number_to_string(1e-7), "1e-7");
        assert_eq!(js_number_to_string(0.000001234), "0.000001234");
        assert_eq!(js_number_to_string(1e15), "1000000000000000");
        assert_eq!(js_number_to_string(f64::from_bits(1)), "5e-324");
        assert_eq!(
            js_number_to_string(1.7976931348623157e308),
            "1.7976931348623157e+308"
        );
        assert_eq!(js_number_to_string(f64::NAN), "NaN");
        assert_eq!(js_number_to_string(f64::INFINITY), "Infinity");
        assert_eq!(js_number_to_string(f64::NEG_INFINITY), "-Infinity");
    }
}
