//! Direct in-memory native object loader (`.o` ELF x86-64 / COFF
//! x86-64 -> W^X executable pages, zero Cranelift).
//!
//! Loads cached `.o` files produced by [`crate::object_aot`] directly
//! from disk bytes without invoking Cranelift:
//! 1. Parses sections and symbols via `object::File::parse`.
//! 2. Lays out `.text`, an adjacent x86-64 trampoline table (`movabs rax,
//!    addr; jmp rax`), `.rodata`/`.rdata`, and writable `.data`/`.bss`
//!    inside one contiguous page-aligned `region::Allocation` so every
//!    32-bit PC-relative relocation stays within +/-2 GiB.
//! 3. Resolves internal symbols and `mchyper_hook_<id>` external C-ABI
//!    imports, applying ELF and COFF x86-64 relocations in RW pages.
//! 4. Flips code + trampoline + read-only pages strictly to
//!    `Protection::READ_EXECUTE` (W^X — never `READ_WRITE_EXECUTE`).

use std::collections::HashMap;
use std::fmt;

use object::{
    Architecture, BinaryFormat, File, Object, ObjectSection, ObjectSymbol, Relocation,
    RelocationEncoding, RelocationKind, RelocationTarget, SectionIndex, SectionKind, SymbolKind,
    SymbolSection,
};
use region::{Allocation, Protection};

use crate::cranelift_jit::{HostHookFn, NativeThrow, builtin_runtime_symbol, run_native};

const TRAMPOLINE_STRIDE: usize = 16;
const MIN_SECTION_ALIGN: usize = 16;

/// Errors produced while parsing, relocating, protecting, or invoking a
/// [`LoadedObject`]. Fail-closed before any code pages become executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectLoadError {
    /// Failed to parse the object file structure or section bytes.
    Parse(String),
    /// Object architecture or binary format is not supported by this loader.
    UnsupportedArchitecture(String),
    /// Encountered an unsupported relocation kind or encoding.
    UnsupportedRelocation {
        /// Name of the section containing the relocation.
        section: String,
        /// Human-readable relocation kind/encoding description.
        kind: String,
    },
    /// An external symbol referenced by a relocation was absent from [`HookSymbolTable`].
    UnresolvedSymbol(String),
    /// Relocation offset falls outside its section or overflows a 32-bit slot.
    OutOfBoundsRelocation {
        /// Name of the section containing the relocation.
        section: String,
        /// Byte offset inside the section.
        offset: u64,
    },
    /// OS memory allocation or `region::protect` failed.
    MemoryProtect(String),
    /// Object contains no non-empty executable (`SectionKind::Text`) sections.
    NoExecutableSections,
    /// Requested exported symbol was not found in the loaded object.
    SymbolNotFound(String),
    /// The native call completed abruptly with a Java exception
    /// (JVMS 2.10); no return value exists.
    JavaThrow(NativeThrow),
}

impl fmt::Display for ObjectLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(msg) => write!(f, "object parse error: {msg}"),
            Self::UnsupportedArchitecture(arch) => {
                write!(f, "unsupported object architecture/format: {arch}")
            }
            Self::UnsupportedRelocation { section, kind } => {
                write!(f, "unsupported relocation `{kind}` in section `{section}`")
            }
            Self::UnresolvedSymbol(sym) => write!(f, "unresolved external symbol `{sym}`"),
            Self::OutOfBoundsRelocation { section, offset } => {
                write!(f, "out-of-bounds relocation at {section}+0x{offset:x}")
            }
            Self::MemoryProtect(msg) => write!(f, "memory protection failed: {msg}"),
            Self::NoExecutableSections => {
                write!(f, "object file contains no executable code sections")
            }
            Self::SymbolNotFound(sym) => write!(f, "symbol `{sym}` not found in loaded object"),
            Self::JavaThrow(thrown) => write!(f, "java exception {thrown}"),
        }
    }
}

impl std::error::Error for ObjectLoadError {}

/// Host C-ABI symbol table mapping external symbol names (such as
/// `"mchyper_hook_520"`) to live function pointers.
#[derive(Debug, Clone, Default)]
pub struct HookSymbolTable {
    symbols: HashMap<String, usize>,
}

impl HookSymbolTable {
    /// Creates an empty symbol table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts an arbitrary symbol name -> pointer mapping.
    pub fn insert(&mut self, name: impl Into<String>, ptr: *const u8) {
        self.symbols.insert(name.into(), ptr as usize);
    }

    /// Registers canonical MC Hyper hook `"mchyper_hook_{hook_id}"`.
    pub fn insert_hook(&mut self, hook_id: u32, ptr: *const u8) {
        self.insert(format!("mchyper_hook_{hook_id}"), ptr);
    }

    /// Bulk-registers `(hook_id, *const u8)` pairs as `"mchyper_hook_{id}"`.
    pub fn insert_ptr_hooks(&mut self, hooks: &[(u32, *const u8)]) {
        for &(id, ptr) in hooks {
            self.insert_hook(id, ptr);
        }
    }

    /// Bulk-registers `(hook_id, HostHookFn)` pairs as `"mchyper_hook_{id}"`.
    pub fn insert_fn_hooks(&mut self, hooks: &[(u32, HostHookFn)]) {
        for &(id, func) in hooks {
            self.insert_hook(id, func as usize as *const u8);
        }
    }

    /// Looks up a symbol pointer by exact name. Built-in runtime
    /// symbols (the implicit-exception exit) resolve without an entry.
    pub fn get(&self, name: &str) -> Option<*const u8> {
        self.symbols
            .get(name)
            .map(|&addr| addr as *const u8)
            .or_else(|| builtin_runtime_symbol(name))
    }

    /// Number of registered symbols.
    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    /// Whether the symbol table is empty.
    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }
}

#[derive(Clone, Copy)]
enum SectionRegion {
    Exec,
    ReadOnly,
    ReadWrite,
    Bss,
}

struct SectionMeta {
    index: SectionIndex,
    name: String,
    region: SectionRegion,
    align: usize,
    size: usize,
    offset_in_alloc: usize,
}

struct TrampolineSpec {
    target_addr: usize,
    offset_in_alloc: usize,
}

#[derive(Hash, PartialEq, Eq, Clone)]
enum GotKey {
    External(String),
    InternalSymbol(usize),
    Section(usize),
}

struct GotEntrySpec {
    target_addr: u64,
    offset_in_alloc: usize,
}

/// An in-memory relocated native `.o` image backed by W^X virtual memory.
///
/// Dropping [`LoadedObject`] automatically releases the underlying
/// `region::Allocation` pages cleanly with zero leaks.
pub struct LoadedObject {
    _allocation: Allocation,
    symbols: HashMap<String, usize>,
    sorted_names: Vec<String>,
    code_bytes: usize,
    trampolines_built: usize,
}

impl fmt::Debug for LoadedObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedObject")
            .field("symbol_count", &self.symbols.len())
            .field("code_bytes", &self.code_bytes)
            .field("trampolines_built", &self.trampolines_built)
            .finish_non_exhaustive()
    }
}

const fn align_up(value: usize, align: usize) -> usize {
    let mask = align - 1;
    (value + mask) & !mask
}

fn classify_section(kind: SectionKind) -> Option<SectionRegion> {
    match kind {
        SectionKind::Text => Some(SectionRegion::Exec),
        SectionKind::ReadOnlyData | SectionKind::ReadOnlyString => Some(SectionRegion::ReadOnly),
        SectionKind::Data => Some(SectionRegion::ReadWrite),
        SectionKind::UninitializedData => Some(SectionRegion::Bss),
        _ => None,
    }
}

fn relocation_width_bytes(reloc: &Relocation) -> Option<usize> {
    match (reloc.kind(), reloc.size()) {
        (RelocationKind::None, _) => Some(0),
        (_, 64) | (RelocationKind::Absolute, 0) => Some(8),
        (_, 32) => Some(4),
        (_, 16) => Some(2),
        (_, 8) => Some(1),
        _ => None,
    }
}

fn validate_relocation(
    section: &str,
    sec_size: u64,
    offset: u64,
    reloc: &Relocation,
    is_bss: bool,
) -> Result<usize, ObjectLoadError> {
    if is_bss {
        return Err(ObjectLoadError::UnsupportedRelocation {
            section: section.to_string(),
            kind: "relocation inside uninitialized BSS section".to_string(),
        });
    }
    let width = relocation_width_bytes(reloc).ok_or_else(|| ObjectLoadError::UnsupportedRelocation {
        section: section.to_string(),
        kind: format!("{:?}/{:?}/size={}", reloc.kind(), reloc.encoding(), reloc.size()),
    })?;
    if reloc.subtractor().is_some() {
        return Err(ObjectLoadError::UnsupportedRelocation {
            section: section.to_string(),
            kind: format!("subtractor relocation {:?}", reloc.kind()),
        });
    }
    let supported = match reloc.kind() {
        RelocationKind::None => true,
        RelocationKind::Relative | RelocationKind::PltRelative => {
            (reloc.size() == 32 || reloc.size() == 64)
                && matches!(
                    reloc.encoding(),
                    RelocationEncoding::Generic
                        | RelocationEncoding::X86Branch
                        | RelocationEncoding::X86RipRelative
                        | RelocationEncoding::X86RipRelativeMovq
                )
        }
        RelocationKind::Absolute => {
            (reloc.size() == 64 && reloc.encoding() == RelocationEncoding::Generic)
                || (reloc.size() == 32
                    && matches!(
                        reloc.encoding(),
                        RelocationEncoding::Generic | RelocationEncoding::X86Signed
                    ))
        }
        RelocationKind::ImageOffset => {
            reloc.size() == 32 && reloc.encoding() == RelocationEncoding::Generic
        }
        RelocationKind::GotRelative => {
            reloc.size() == 32
                && matches!(
                    reloc.encoding(),
                    RelocationEncoding::Generic | RelocationEncoding::Unknown
                )
        }
        _ => false,
    };
    if !supported {
        return Err(ObjectLoadError::UnsupportedRelocation {
            section: section.to_string(),
            kind: format!(
                "{:?}/{:?}/{:?}",
                reloc.kind(),
                reloc.encoding(),
                reloc.flags()
            ),
        });
    }
    let end = offset
        .checked_add(width as u64)
        .ok_or_else(|| ObjectLoadError::OutOfBoundsRelocation {
            section: section.to_string(),
            offset,
        })?;
    if end > sec_size {
        return Err(ObjectLoadError::OutOfBoundsRelocation {
            section: section.to_string(),
            offset,
        });
    }
    Ok(width)
}

fn needs_trampoline(reloc: &Relocation) -> bool {
    match reloc.kind() {
        RelocationKind::Relative
        | RelocationKind::PltRelative
        | RelocationKind::ImageOffset => true,
        RelocationKind::Absolute => reloc.size() < 64,
        _ => false,
    }
}

fn read_implicit_addend(buf: &[u8], offset: usize, width: usize) -> i128 {
    match width {
        8 => i64::from_le_bytes([
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
            buf[offset + 4],
            buf[offset + 5],
            buf[offset + 6],
            buf[offset + 7],
        ]) as i128,
        4 => i32::from_le_bytes([
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ]) as i128,
        2 => i16::from_le_bytes([buf[offset], buf[offset + 1]]) as i128,
        1 => (buf[offset] as i8) as i128,
        _ => 0,
    }
}

impl LoadedObject {
    /// Parses an ELF or COFF x86-64 `.o` byte buffer, resolves all
    /// internal and [`HookSymbolTable`] symbols, builds an adjacent
    /// x86-64 trampoline table for external calls, applies relocations,
    /// and flips code/trampoline/rodata pages to `Protection::READ_EXECUTE`.
    pub fn from_bytes(bytes: &[u8], hooks: &HookSymbolTable) -> Result<Self, ObjectLoadError> {
        let file = File::parse(bytes).map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
        if file.architecture() != Architecture::X86_64 {
            return Err(ObjectLoadError::UnsupportedArchitecture(format!(
                "{:?}",
                file.architecture()
            )));
        }
        if !matches!(file.format(), BinaryFormat::Elf | BinaryFormat::Coff) {
            return Err(ObjectLoadError::UnsupportedArchitecture(format!(
                "{:?} ({:?})",
                file.format(),
                file.architecture()
            )));
        }

        let mut sections: Vec<SectionMeta> = Vec::new();
        let mut code_bytes: usize = 0;
        for sec in file.sections() {
            let Some(region) = classify_section(sec.kind()) else {
                continue;
            };
            let sec_size = usize::try_from(sec.size()).map_err(|_| {
                ObjectLoadError::Parse(format!("section size overflow: {}", sec.size()))
            })?;
            let raw_align = usize::try_from(sec.align().max(1)).unwrap_or(MIN_SECTION_ALIGN);
            let align = raw_align.max(MIN_SECTION_ALIGN).next_power_of_two();
            let name = sec
                .name()
                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?
                .to_string();
            if matches!(region, SectionRegion::Exec) {
                code_bytes = code_bytes.saturating_add(sec_size);
            }
            sections.push(SectionMeta {
                index: sec.index(),
                name,
                region,
                align,
                size: sec_size,
                offset_in_alloc: 0,
            });
        }

        if code_bytes == 0 {
            return Err(ObjectLoadError::NoExecutableSections);
        }

        // Pre-scan all relocations across loaded sections BEFORE touching memory
        // protection so unsupported relocations or missing hooks fail closed early
        // and we know the exact trampoline & GOT table sizes.
        let mut trampolines: Vec<TrampolineSpec> = Vec::new();
        let mut trampoline_by_name: HashMap<String, usize> = HashMap::new();
        let mut got_entries: Vec<(GotKey, GotEntrySpec)> = Vec::new();
        let mut got_by_key: HashMap<GotKey, usize> = HashMap::new();
        for meta in &sections {
            let sec = file
                .section_by_index(meta.index)
                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
            let is_bss = matches!(meta.region, SectionRegion::Bss);
            for (offset, reloc) in sec.relocations() {
                validate_relocation(&meta.name, sec.size(), offset, &reloc, is_bss)?;
                if reloc.kind() == RelocationKind::None {
                    continue;
                }
                match reloc.target() {
                    RelocationTarget::Symbol(sym_idx) => {
                        let sym = file
                            .symbol_by_index(sym_idx)
                            .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                        if sym.is_undefined() || sym.section() == SymbolSection::Undefined {
                            let sym_name = sym
                                .name()
                                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                            let ptr = hooks
                                .get(sym_name)
                                .ok_or_else(|| {
                                    ObjectLoadError::UnresolvedSymbol(sym_name.to_string())
                                })?;
                            if reloc.kind() == RelocationKind::GotRelative {
                                let key = GotKey::External(sym_name.to_string());
                                if !got_by_key.contains_key(&key) {
                                    let idx = got_entries.len();
                                    got_by_key.insert(key.clone(), idx);
                                    got_entries.push((
                                        key,
                                        GotEntrySpec {
                                            target_addr: ptr as usize as u64,
                                            offset_in_alloc: 0,
                                        },
                                    ));
                                }
                            } else if needs_trampoline(&reloc)
                                && !trampoline_by_name.contains_key(sym_name)
                            {
                                let idx = trampolines.len();
                                trampoline_by_name.insert(sym_name.to_string(), idx);
                                trampolines.push(TrampolineSpec {
                                    target_addr: ptr as usize,
                                    offset_in_alloc: 0,
                                });
                            }
                        } else if reloc.kind() == RelocationKind::GotRelative {
                            let key = GotKey::InternalSymbol(sym_idx.0);
                            if !got_by_key.contains_key(&key) {
                                let idx = got_entries.len();
                                got_by_key.insert(key.clone(), idx);
                                got_entries.push((
                                    key,
                                    GotEntrySpec {
                                        target_addr: 0,
                                        offset_in_alloc: 0,
                                    },
                                ));
                            }
                        }
                    }
                    RelocationTarget::Section(sec_idx)
                        if reloc.kind() == RelocationKind::GotRelative =>
                    {
                        let key = GotKey::Section(sec_idx.0);
                        if !got_by_key.contains_key(&key) {
                            let idx = got_entries.len();
                            got_by_key.insert(key.clone(), idx);
                            got_entries.push((
                                key,
                                GotEntrySpec {
                                    target_addr: 0,
                                    offset_in_alloc: 0,
                                },
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }

        // Compute contiguous page-aligned layout:
        //   [Exec (.text*)] [Trampolines] [ReadOnly (.rodata/.rdata)] |page| [RW (.data/.bss)]
        let page_size = region::page::size().max(4096);
        let mut cursor: usize = 0;

        for meta in &mut sections {
            if matches!(meta.region, SectionRegion::Exec) {
                cursor = align_up(cursor, meta.align);
                meta.offset_in_alloc = cursor;
                cursor = cursor.checked_add(meta.size).ok_or_else(|| {
                    ObjectLoadError::MemoryProtect("exec layout overflow".to_string())
                })?;
            }
        }

        if !trampolines.is_empty() {
            cursor = align_up(cursor, MIN_SECTION_ALIGN);
            for tramp in &mut trampolines {
                tramp.offset_in_alloc = cursor;
                cursor = cursor.checked_add(TRAMPOLINE_STRIDE).ok_or_else(|| {
                    ObjectLoadError::MemoryProtect("trampoline layout overflow".to_string())
                })?;
            }
        }

        if !got_entries.is_empty() {
            cursor = align_up(cursor, 8);
            for (_, entry) in &mut got_entries {
                entry.offset_in_alloc = cursor;
                cursor = cursor.checked_add(8).ok_or_else(|| {
                    ObjectLoadError::MemoryProtect("GOT layout overflow".to_string())
                })?;
            }
        }

        for meta in &mut sections {
            if matches!(meta.region, SectionRegion::ReadOnly) {
                cursor = align_up(cursor, meta.align);
                meta.offset_in_alloc = cursor;
                cursor = cursor.checked_add(meta.size).ok_or_else(|| {
                    ObjectLoadError::MemoryProtect("rodata layout overflow".to_string())
                })?;
            }
        }

        let rx_len = align_up(cursor.max(1), page_size);
        cursor = rx_len;

        let mut has_rw = false;
        for meta in &mut sections {
            if matches!(meta.region, SectionRegion::ReadWrite | SectionRegion::Bss) {
                has_rw = true;
                cursor = align_up(cursor, meta.align);
                meta.offset_in_alloc = cursor;
                cursor = cursor.checked_add(meta.size).ok_or_else(|| {
                    ObjectLoadError::MemoryProtect("data layout overflow".to_string())
                })?;
            }
        }

        let total_len = if has_rw {
            align_up(cursor, page_size)
        } else {
            rx_len
        };

        let mut allocation = region::alloc(total_len, Protection::READ_WRITE)
            .map_err(|e| ObjectLoadError::MemoryProtect(e.to_string()))?;
        let base_ptr = allocation.as_mut_ptr::<u8>();
        let base_addr = base_ptr as usize;
        // SAFETY: `allocation` owns `total_len` contiguous RW bytes starting at `base_ptr`.
        let buf = unsafe { std::slice::from_raw_parts_mut(base_ptr, total_len) };

        let mut section_offsets: HashMap<SectionIndex, usize> = HashMap::with_capacity(sections.len());
        for meta in &sections {
            section_offsets.insert(meta.index, meta.offset_in_alloc);
            if matches!(meta.region, SectionRegion::Bss) {
                continue;
            }
            let sec = file
                .section_by_index(meta.index)
                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
            let data = sec
                .data()
                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
            let copy_len = data.len().min(meta.size);
            buf[meta.offset_in_alloc..meta.offset_in_alloc + copy_len]
                .copy_from_slice(&data[..copy_len]);
        }

        // Emit 16-byte x86-64 absolute jump stubs in the trampoline table:
        //   48 B8 <u64 le target_addr>   (movabs rax, target_addr)
        //   FF E0                        (jmp rax)
        //   CC CC CC CC                  (int3 padding)
        for tramp in &trampolines {
            let off = tramp.offset_in_alloc;
            buf[off] = 0x48;
            buf[off + 1] = 0xB8;
            buf[off + 2..off + 10].copy_from_slice(&(tramp.target_addr as u64).to_le_bytes());
            buf[off + 10] = 0xFF;
            buf[off + 11] = 0xE0;
            buf[off + 12..off + 16].copy_from_slice(&[0xCC, 0xCC, 0xCC, 0xCC]);
        }

        // Apply all relocations while memory is RW.
        for meta in &sections {
            if matches!(meta.region, SectionRegion::Bss) {
                continue;
            }
            let sec = file
                .section_by_index(meta.index)
                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
            for (offset, reloc) in sec.relocations() {
                if reloc.kind() == RelocationKind::None {
                    continue;
                }
                let width = relocation_width_bytes(&reloc).unwrap_or(0);
                let patch_off = meta.offset_in_alloc + (offset as usize);
                let patch_addr = (base_addr + patch_off) as i128;

                let target_addr: u64 = match reloc.target() {
                    RelocationTarget::Symbol(sym_idx) => {
                        let sym = file
                            .symbol_by_index(sym_idx)
                            .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                        if sym.is_undefined() || sym.section() == SymbolSection::Undefined {
                            let sym_name = sym
                                .name()
                                .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                            if needs_trampoline(&reloc) {
                                let idx = trampoline_by_name.get(sym_name).ok_or_else(|| {
                                    ObjectLoadError::UnresolvedSymbol(sym_name.to_string())
                                })?;
                                (base_addr + trampolines[*idx].offset_in_alloc) as u64
                            } else {
                                let ptr = hooks.get(sym_name).ok_or_else(|| {
                                    ObjectLoadError::UnresolvedSymbol(sym_name.to_string())
                                })?;
                                ptr as usize as u64
                            }
                        } else {
                            match sym.section() {
                                SymbolSection::Section(target_sec_idx) => {
                                    let target_sec = file
                                        .section_by_index(target_sec_idx)
                                        .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                                    let target_sec_off =
                                        section_offsets.get(&target_sec_idx).ok_or_else(|| {
                                            ObjectLoadError::UnresolvedSymbol(format!(
                                                "symbol in unloaded section `{}`",
                                                target_sec.name().unwrap_or("<unknown>")
                                            ))
                                        })?;
                                    let sym_in_sec = sym.address().wrapping_sub(target_sec.address());
                                    ((base_addr + *target_sec_off) as u64).wrapping_add(sym_in_sec)
                                }
                                SymbolSection::Absolute => sym.address(),
                                other => {
                                    let sym_name = sym.name().unwrap_or("<unnamed>");
                                    return Err(ObjectLoadError::UnresolvedSymbol(format!(
                                        "{sym_name} ({other:?})"
                                    )));
                                }
                            }
                        }
                    }
                    RelocationTarget::Section(target_sec_idx) => {
                        let target_sec_off =
                            section_offsets.get(&target_sec_idx).ok_or_else(|| {
                                ObjectLoadError::UnresolvedSymbol(format!(
                                    "unloaded target section {target_sec_idx:?}"
                                ))
                            })?;
                        (base_addr + *target_sec_off) as u64
                    }
                    RelocationTarget::Absolute => 0,
                    _ => {
                        return Err(ObjectLoadError::UnsupportedRelocation {
                            section: meta.name.clone(),
                            kind: format!("unknown target {:?}", reloc.target()),
                        });
                    }
                };

                let implicit = if reloc.has_implicit_addend() {
                    read_implicit_addend(buf, patch_off, width)
                } else {
                    0
                };
                let addend = (reloc.addend() as i128) + implicit;

                match reloc.kind() {
                    RelocationKind::Relative | RelocationKind::PltRelative => {
                        let val = (target_addr as i128) + addend - patch_addr;
                        if reloc.size() == 64 {
                            buf[patch_off..patch_off + 8]
                                .copy_from_slice(&(val as i64).to_le_bytes());
                        } else {
                            let disp = i32::try_from(val).map_err(|_| {
                                ObjectLoadError::OutOfBoundsRelocation {
                                    section: meta.name.clone(),
                                    offset,
                                }
                            })?;
                            buf[patch_off..patch_off + 4].copy_from_slice(&disp.to_le_bytes());
                        }
                    }
                    RelocationKind::Absolute => {
                        let val = (target_addr as i128) + addend;
                        if reloc.size() == 64 || reloc.size() == 0 {
                            buf[patch_off..patch_off + 8]
                                .copy_from_slice(&(val as u64).to_le_bytes());
                        } else if reloc.encoding() == RelocationEncoding::X86Signed {
                            let v32 = i32::try_from(val).map_err(|_| {
                                ObjectLoadError::OutOfBoundsRelocation {
                                    section: meta.name.clone(),
                                    offset,
                                }
                            })?;
                            buf[patch_off..patch_off + 4].copy_from_slice(&v32.to_le_bytes());
                        } else {
                            let v32 = u32::try_from(val).map_err(|_| {
                                ObjectLoadError::OutOfBoundsRelocation {
                                    section: meta.name.clone(),
                                    offset,
                                }
                            })?;
                            buf[patch_off..patch_off + 4].copy_from_slice(&v32.to_le_bytes());
                        }
                    }
                    RelocationKind::ImageOffset => {
                        let val = (target_addr as i128) + addend - (base_addr as i128);
                        let v32 = i32::try_from(val).map_err(|_| {
                            ObjectLoadError::OutOfBoundsRelocation {
                                section: meta.name.clone(),
                                offset,
                            }
                        })?;
                        buf[patch_off..patch_off + 4].copy_from_slice(&v32.to_le_bytes());
                    }
                    RelocationKind::GotRelative => {
                        let key = match reloc.target() {
                            RelocationTarget::Symbol(sym_idx) => {
                                let sym = file
                                    .symbol_by_index(sym_idx)
                                    .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                                if sym.is_undefined() || sym.section() == SymbolSection::Undefined
                                {
                                    let sym_name = sym
                                        .name()
                                        .map_err(|e| ObjectLoadError::Parse(e.to_string()))?;
                                    GotKey::External(sym_name.to_string())
                                } else {
                                    GotKey::InternalSymbol(sym_idx.0)
                                }
                            }
                            RelocationTarget::Section(sec_idx) => GotKey::Section(sec_idx.0),
                            _ => {
                                return Err(ObjectLoadError::UnsupportedRelocation {
                                    section: meta.name.clone(),
                                    kind: format!("GotRelative target {:?}", reloc.target()),
                                });
                            }
                        };
                        let got_idx = *got_by_key.get(&key).ok_or_else(|| {
                            ObjectLoadError::UnresolvedSymbol("missing GOT slot".to_string())
                        })?;
                        let got_off = got_entries[got_idx].1.offset_in_alloc;
                        got_entries[got_idx].1.target_addr = target_addr;
                        buf[got_off..got_off + 8].copy_from_slice(&target_addr.to_le_bytes());
                        let got_addr = (base_addr + got_off) as i128;
                        let val = got_addr + addend - patch_addr;
                        let disp = i32::try_from(val).map_err(|_| {
                            ObjectLoadError::OutOfBoundsRelocation {
                                section: meta.name.clone(),
                                offset,
                            }
                        })?;
                        buf[patch_off..patch_off + 4].copy_from_slice(&disp.to_le_bytes());
                    }
                    other => {
                        return Err(ObjectLoadError::UnsupportedRelocation {
                            section: meta.name.clone(),
                            kind: format!("{other:?}"),
                        });
                    }
                }
            }
        }

        // Strict W^X: flip executable/trampoline/rodata pages to READ_EXECUTE
        // (never READ_WRITE_EXECUTE).
        // SAFETY: `[base_ptr .. base_ptr + rx_len)` is page-aligned and owned by `allocation`.
        unsafe { region::protect(base_ptr, rx_len, Protection::READ_EXECUTE) }
            .map_err(|e| ObjectLoadError::MemoryProtect(e.to_string()))?;

        // Index exported symbols inside loaded sections.
        let mut symbols: HashMap<String, usize> = HashMap::new();
        for sym in file.symbols() {
            if !sym.is_definition() || !sym.is_global() {
                continue;
            }
            if matches!(sym.kind(), SymbolKind::Section | SymbolKind::File) {
                continue;
            }
            if let SymbolSection::Section(sec_idx) = sym.section()
                && let Some(&sec_off) = section_offsets.get(&sec_idx)
                && let Ok(sec) = file.section_by_index(sec_idx)
                && let Ok(name) = sym.name()
                && !name.is_empty()
            {
                let sym_in_sec = sym.address().wrapping_sub(sec.address());
                let addr = ((base_addr + sec_off) as u64).wrapping_add(sym_in_sec) as usize;
                symbols.insert(name.to_string(), addr);
            }
        }

        let mut sorted_names: Vec<String> = symbols.keys().cloned().collect();
        sorted_names.sort();

        let trampolines_built = trampolines.len() + got_entries.len();

        Ok(Self {
            _allocation: allocation,
            symbols,
            sorted_names,
            code_bytes,
            trampolines_built,
        })
    }

    /// Sorted exported symbol names resolved in this object.
    pub fn symbol_names(&self) -> Vec<&str> {
        self.sorted_names.iter().map(String::as_str).collect()
    }

    /// Number of exported symbols resolved in this object.
    pub fn symbol_count(&self) -> usize {
        self.symbols.len()
    }

    /// Total bytes across loaded `SectionKind::Text` code sections.
    pub fn code_bytes(&self) -> usize {
        self.code_bytes
    }

    /// Number of external-hook jump trampolines emitted adjacent to `.text`.
    pub fn trampolines_built(&self) -> usize {
        self.trampolines_built
    }

    /// Looks up the executable address of an exported symbol by exact name.
    pub fn lookup_ptr(&self, name: &str) -> Option<*const u8> {
        self.symbols.get(name).map(|&addr| addr as *const u8)
    }

    fn require_ptr(&self, name: &str) -> Result<*const u8, ObjectLoadError> {
        self.lookup_ptr(name)
            .ok_or_else(|| ObjectLoadError::SymbolNotFound(name.to_string()))
    }

    /// Invokes an `extern "C" fn(*mut u8) -> i64` symbol with `ctx`.
    ///
    /// # Safety
    /// Caller must ensure `name` refers to a function matching the
    /// `extern "C" fn(*mut u8) -> i64` ABI and `ctx` is valid for it.
    pub unsafe fn call_ctx_i64(&self, name: &str, ctx: *mut u8) -> Result<i64, ObjectLoadError> {
        let ptr = self.require_ptr(name)?;
        // SAFETY: guaranteed by caller; code pages are live and READ_EXECUTE.
        let func: extern "C" fn(*mut u8) -> i64 = unsafe { std::mem::transmute(ptr) };
        run_native(|| func(ctx)).map_err(ObjectLoadError::JavaThrow)
    }

    /// Invokes an `extern "C" fn(*mut u8, i64) -> i64` symbol with `(ctx, arg1)`.
    ///
    /// # Safety
    /// Caller must ensure `name` refers to a function matching the
    /// `extern "C" fn(*mut u8, i64) -> i64` ABI and `ctx` is valid for it.
    pub unsafe fn call_ctx_i64_arg1(
        &self,
        name: &str,
        ctx: *mut u8,
        arg1: i64,
    ) -> Result<i64, ObjectLoadError> {
        let ptr = self.require_ptr(name)?;
        // SAFETY: guaranteed by caller; code pages are live and READ_EXECUTE.
        let func: extern "C" fn(*mut u8, i64) -> i64 = unsafe { std::mem::transmute(ptr) };
        run_native(|| func(ctx, arg1)).map_err(ObjectLoadError::JavaThrow)
    }

    /// Invokes an `extern "C" fn(i32, i32) -> i32` symbol with `(a, b)`.
    ///
    /// # Safety
    /// Caller must ensure `name` refers to a function matching the
    /// `extern "C" fn(i32, i32) -> i32` ABI.
    pub unsafe fn call_i32_i32_to_i32(
        &self,
        name: &str,
        a: i32,
        b: i32,
    ) -> Result<i32, ObjectLoadError> {
        let ptr = self.require_ptr(name)?;
        // SAFETY: guaranteed by caller; code pages are live and READ_EXECUTE.
        let func: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(ptr) };
        run_native(|| func(a, b)).map_err(ObjectLoadError::JavaThrow)
    }

    /// Invokes an `extern "C" fn(*mut u8) -> i32` symbol with `ctx`.
    ///
    /// # Safety
    /// Caller must ensure `name` refers to a function matching the
    /// `extern "C" fn(*mut u8) -> i32` ABI and `ctx` is valid for it.
    pub unsafe fn call_ctx_i32(&self, name: &str, ctx: *mut u8) -> Result<i32, ObjectLoadError> {
        let ptr = self.require_ptr(name)?;
        // SAFETY: guaranteed by caller; code pages are live and READ_EXECUTE.
        let func: extern "C" fn(*mut u8) -> i32 = unsafe { std::mem::transmute(ptr) };
        run_native(|| func(ctx)).map_err(ObjectLoadError::JavaThrow)
    }

    /// Invokes an `extern "C" fn(*mut u8, i32) -> i32` symbol with `(ctx, arg0)`.
    ///
    /// # Safety
    /// Caller must ensure `name` refers to a function matching the
    /// `extern "C" fn(*mut u8, i32) -> i32` ABI and `ctx` is valid for it.
    pub unsafe fn call_ctx_i32_arg1(
        &self,
        name: &str,
        ctx: *mut u8,
        arg0: i32,
    ) -> Result<i32, ObjectLoadError> {
        let ptr = self.require_ptr(name)?;
        // SAFETY: guaranteed by caller; code pages are live and READ_EXECUTE.
        let func: extern "C" fn(*mut u8, i32) -> i32 = unsafe { std::mem::transmute(ptr) };
        run_native(|| func(ctx, arg0)).map_err(ObjectLoadError::JavaThrow)
    }

    /// Invokes an `extern "C" fn(*mut u8, i32, i32) -> i32` symbol with `(ctx, arg0, arg1)`.
    ///
    /// # Safety
    /// Caller must ensure `name` refers to a function matching the
    /// `extern "C" fn(*mut u8, i32, i32) -> i32` ABI and `ctx` is valid for it.
    pub unsafe fn call_ctx_i32_arg2(
        &self,
        name: &str,
        ctx: *mut u8,
        arg0: i32,
        arg1: i32,
    ) -> Result<i32, ObjectLoadError> {
        let ptr = self.require_ptr(name)?;
        // SAFETY: guaranteed by caller; code pages are live and READ_EXECUTE.
        let func: extern "C" fn(*mut u8, i32, i32) -> i32 = unsafe { std::mem::transmute(ptr) };
        run_native(|| func(ctx, arg0, arg1)).map_err(ObjectLoadError::JavaThrow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cranelift_codegen::control::ControlPlane;
    use cranelift_codegen::ir::{AbiParam, InstBuilder, UserFuncName, types};
    use cranelift_codegen::isa;
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_module::{Linkage, Module, default_libcall_names};
    use cranelift_object::{ObjectBuilder, ObjectModule};

    extern "C" fn dummy_hook(_ctx: *mut (), a: i32, b: i32) -> i32 {
        a.wrapping_add(b)
    }

    fn build_x86_64_object(triple_str: &str) -> Vec<u8> {
        let mut flag_builder = settings::builder();
        flag_builder.set("is_pic", "true").expect("is_pic");
        flag_builder
            .set("use_colocated_libcalls", "false")
            .expect("colocated");
        let isa = isa::lookup_by_name(triple_str)
            .expect("x86_64 isa")
            .finish(settings::Flags::new(flag_builder))
            .expect("finish isa");
        let builder =
            ObjectBuilder::new(isa, "elf_coff_cross_test".to_string(), default_libcall_names())
                .expect("object builder");
        let mut module = ObjectModule::new(builder);

        let mut hook_sig = module.make_signature();
        hook_sig.params.push(AbiParam::new(types::I64));
        hook_sig.params.push(AbiParam::new(types::I32));
        hook_sig.params.push(AbiParam::new(types::I32));
        hook_sig.returns.push(AbiParam::new(types::I32));
        let hook_id = module
            .declare_function("mchyper_hook_520", Linkage::Import, &hook_sig)
            .expect("declare hook");

        let mut fn_sig = module.make_signature();
        fn_sig.params.push(AbiParam::new(types::I32));
        fn_sig.params.push(AbiParam::new(types::I32));
        fn_sig.returns.push(AbiParam::new(types::I32));
        let fn_id = module
            .declare_function("cross_add_hook", Linkage::Export, &fn_sig)
            .expect("declare fn");

        let mut ctx = module.make_context();
        ctx.func.signature = fn_sig;
        ctx.func.name = UserFuncName::user(0, fn_id.as_u32());
        let mut fb_ctx = FunctionBuilderContext::new();
        {
            let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
            let entry = bcx.create_block();
            bcx.append_block_params_for_function_params(entry);
            bcx.switch_to_block(entry);
            let a = bcx.block_params(entry)[0];
            let b = bcx.block_params(entry)[1];
            let fref = module.declare_func_in_func(hook_id, bcx.func);
            let zero_ptr = bcx.ins().iconst(types::I64, 0);
            let call = bcx.ins().call(fref, &[zero_ptr, a, b]);
            let res = bcx.inst_results(call)[0];
            bcx.ins().return_(&[res]);
            bcx.seal_all_blocks();
            bcx.finalize(module.target_config());
        }
        let mut ctrl = ControlPlane::default();
        ctx.compile(module.isa(), &mut ctrl).expect("compile");
        module.define_function(fn_id, &mut ctx).expect("define");
        module.clear_context(&mut ctx);

        // Also add a zero-arg pure function executable on both ELF & COFF hosts.
        let mut pure_sig = module.make_signature();
        pure_sig.returns.push(AbiParam::new(types::I32));
        let pure_id = module
            .declare_function("pure_magic", Linkage::Export, &pure_sig)
            .expect("declare pure");
        ctx.func.signature = pure_sig;
        ctx.func.name = UserFuncName::user(0, pure_id.as_u32());
        {
            let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
            let entry = bcx.create_block();
            bcx.switch_to_block(entry);
            let v = bcx.ins().iconst(types::I32, 424_242);
            bcx.ins().return_(&[v]);
            bcx.seal_all_blocks();
            bcx.finalize(module.target_config());
        }
        ctx.compile(module.isa(), &mut ctrl).expect("compile pure");
        module.define_function(pure_id, &mut ctx).expect("define pure");

        module.finish().emit().expect("emit")
    }

    #[test]
    fn loads_and_relocates_both_elf_and_coff_x86_64_objects() {
        let mut hooks = HookSymbolTable::new();
        hooks.insert_hook(520, dummy_hook as *const u8);

        for triple in ["x86_64-unknown-linux-elf", "x86_64-pc-windows-msvc"] {
            let bytes = build_x86_64_object(triple);
            let loaded = LoadedObject::from_bytes(&bytes, &hooks)
                .unwrap_or_else(|e| panic!("load {triple}: {e}"));
            assert!(loaded.code_bytes() > 0);
            assert_eq!(loaded.symbol_count(), 2);
            assert_eq!(
                loaded.symbol_names(),
                vec!["cross_add_hook", "pure_magic"]
            );

            // `pure_magic() -> i32` has zero parameters so SysV and Win64 ABIs are identical.
            let pure_ptr = loaded.lookup_ptr("pure_magic").expect("pure_magic ptr");
            let pure_fn: extern "C" fn() -> i32 = unsafe { std::mem::transmute(pure_ptr) };
            assert_eq!(pure_fn(), 424_242);

            // Execute the host-ABI object's external-hook call (trampoline on COFF, GOT/PLT on ELF).
            let is_host = (cfg!(target_os = "windows") && triple.contains("windows"))
                || (cfg!(target_os = "linux") && triple.contains("linux"));
            if is_host {
                let res = unsafe { loaded.call_i32_i32_to_i32("cross_add_hook", 19, 23) }
                    .expect("call cross_add_hook");
                assert_eq!(res, 42);
            }

            // Verify W^X: code pages are READ_EXECUTE (never writable).
            let reg = region::query(pure_ptr).expect("query code page");
            assert_eq!(reg.protection(), Protection::READ_EXECUTE);
        }
    }
}
