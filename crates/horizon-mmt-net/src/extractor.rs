//! General structural jar wire-surface extractor: ZIP container + Java class
//! constant-pool parser.
//!
//! Zero hardcoded mod names: the mod namespace is read from the jar's own
//! metadata (`META-INF/neoforge.mods.toml` / `META-INF/mods.toml` `modId`,
//! `fabric.mod.json` `"id"`), and wire fingerprints are the constant-pool
//! UTF8 refs + resolved `Class` names that mention the NeoForge 1.21.1
//! custom-payload API surface (`CustomPacketPayload`, `PayloadRegistrar`,
//! `PacketDistributor`). Any jar is handled by the same rule.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use horizon_protocol::buf::java_utf8;
use serde::Serialize;

/// API type names that mark a constant-pool ref as part of the wire surface.
pub const WIRE_PATTERNS: [&str; 3] = ["CustomPacketPayload", "PayloadRegistrar", "PacketDistributor"];

/// Loader flavour discovered from jar metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum JarLoader {
    /// `META-INF/neoforge.mods.toml` present.
    NeoForge,
    /// `fabric.mod.json` present.
    Fabric,
    /// Neither metadata file recognised.
    Unknown,
}

/// Structured wire surface discovered in one jar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JarWireSurface {
    /// Mod namespace (`modId`), or a sanitised jar stem when metadata is absent.
    pub namespace: String,
    pub loader: JarLoader,
    /// Root descriptor retained for launch so the host need not reopen the jar.
    #[serde(skip)]
    pub fabric_descriptor: Option<String>,
    /// Minecraft version range declared for the `minecraft` dependency, if parseable.
    pub source_mc_version: Option<String>,
    /// Sorted unique filtered constant-pool refs (UTF8 constants + `Class` names).
    pub references: Vec<String>,
    /// Classes with a registration event descriptor. Calls still need bytecode validation.
    pub registration_owners: Vec<String>,
    /// Payload type owners found in generic signatures and descriptors.
    pub payload_type_owners: Vec<String>,
    /// Raw `CustomPacketPayload$Type` descriptors (with or without a generic owner).
    pub payload_types: Vec<String>,
    pub uses_payload_registrar: bool,
    pub uses_packet_distributor: bool,
    /// Class entries scanned.
    pub classes_scanned: usize,
}

impl JarWireSurface {
    pub fn registrations<T>(&self, jar:&Path, mut decode:impl FnMut(&[u8],&mut dyn FnMut(&str)->Option<Vec<u8>>)->Vec<T>) -> Result<Vec<T>,ExtractorError> {
        let mut entries=Vec::new();
        if self.registration_owners.is_empty(){return Ok(entries)}
        let mut zip=zip::ZipArchive::new(File::open(jar)?).map_err(|e|ExtractorError::Zip(e.to_string()))?;
        let mut read=|name:&str| {
            let mut bytes=Vec::new();
            zip.by_name(&format!("{name}.class")).ok()?.take(16<<20).read_to_end(&mut bytes).ok()?;
            Some(bytes)
        };
        for owner in &self.registration_owners {
            if let Some(bytes)=read(owner){entries.extend(decode(&bytes,&mut read));}
        }
        Ok(entries)
    }

    /// Golden-transcript entries: `"<namespace>:<ref>"` for every reference.
    pub fn wire_entries(&self) -> Vec<String> {
        self.references
            .iter()
            .map(|r| format!("{}:{r}", self.namespace))
            .collect()
    }

    /// Read only the classes referenced by payload declarations and their
    /// factories. Class names are never themselves network identifiers.
    pub fn resolve_payloads(
        &self, jar: &Path,
        mut resolve: impl FnMut(&str, &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Option<String>,
    ) -> Result<Vec<String>, ExtractorError> {
        if self.payload_type_owners.is_empty() { return Ok(Vec::new()); }
        let mut zip = zip::ZipArchive::new(File::open(jar)?)
            .map_err(|e| ExtractorError::Zip(e.to_string()))?;
        let mut read = |owner: &str| {
            let mut bytes = Vec::new();
            zip.by_name(&format!("{owner}.class")).ok()?.take(16 << 20).read_to_end(&mut bytes).ok()?;
            Some(bytes)
        };
        Ok(self.payload_type_owners.iter().filter_map(|owner| resolve(owner, &mut read))
            .collect::<BTreeSet<_>>().into_iter().collect())
    }
}

#[derive(Debug)]
pub enum ExtractorError {
    Zip(String),
    Io(String),
    BadClass(&'static str),
}

impl std::fmt::Display for ExtractorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Zip(m) => write!(f, "zip: {m}"),
            Self::Io(m) => write!(f, "io: {m}"),
            Self::BadClass(m) => write!(f, "bad class file: {m}"),
        }
    }
}
impl std::error::Error for ExtractorError {}
impl From<std::io::Error> for ExtractorError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// Every UTF8 constant and resolved `Class` name of one `.class` file
/// (constant pool only). Handles the full tag set, including two-slot
/// `long`/`double` entries and `String` (8) entries interleaved before the
/// descriptors later in the pool — skipping tag 8 would silently truncate.
pub fn parse_class_refs(bytes: &[u8]) -> Result<Vec<String>, ExtractorError> {
    if bytes.len() < 10 || bytes[0..4] != [0xCA, 0xFE, 0xBA, 0xBE] {
        return Err(ExtractorError::BadClass("not a class file"));
    }
    let u2 = |off: usize| -> Result<u16, ExtractorError> {
        bytes
            .get(off..off + 2)
            .map(|s| u16::from_be_bytes([s[0], s[1]]))
            .ok_or(ExtractorError::BadClass("truncated constant pool"))
    };
    let count = usize::from(u2(8)?);
    let mut utf8: Vec<Option<String>> = vec![None; count];
    let mut class_name_idx: Vec<Option<u16>> = vec![None; count];
    let mut out: Vec<String> = Vec::new();
    let mut off = 10usize;
    let mut i = 1usize;
    while i < count {
        let tag = *bytes
            .get(off)
            .ok_or(ExtractorError::BadClass("truncated constant pool"))?;
        off += 1;
        match tag {
            1 => {
                let len = usize::from(u2(off)?);
                off += 2;
                let raw = bytes
                    .get(off..off + len)
                    .ok_or(ExtractorError::BadClass("truncated utf8"))?;
                let s = java_utf8(raw);
                if i < count {
                    utf8[i] = Some(s.clone());
                }
                out.push(s);
                off += len;
            }
            7 => {
                let idx = u2(off)?;
                if i < count {
                    class_name_idx[i] = Some(idx);
                }
                off += 2;
            }
            5 | 6 => {
                off += 8;
                i += 1; // two slots
            }
            15 => off += 3,
            8 | 16 | 19 | 20 | 21 | 22 => off += 2,
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => off += 4,
            _ => return Err(ExtractorError::BadClass("unknown constant pool tag")),
        }
        i += 1;
    }
    for idx in class_name_idx.iter().flatten() {
        if let Some(Some(name)) = utf8.get(usize::from(*idx)) {
            out.push(name.clone());
        }
    }
    Ok(out)
}

fn is_wire_ref(r: &str) -> bool {
    WIRE_PATTERNS.iter().any(|p| r.contains(p))
}

/// Generic owner classes inside `CustomPacketPayload$Type<Lowner;>;` refs.
fn payload_owners(refs: &BTreeSet<String>) -> (Vec<String>, Vec<String>) {
    let mut owners = BTreeSet::new();
    let mut types = BTreeSet::new();
    for r in refs {
        if !r.contains("CustomPacketPayload$Type") {
            continue;
        }
        types.insert(r.clone());
        let mut rest = r.as_str();
        while let Some(pos) = rest.find("CustomPacketPayload$Type<") {
            let tail = &rest[pos + "CustomPacketPayload$Type<".len()..];
            if let Some(end) = tail.find(";>") {
                let inner = &tail[..end];
                if let Some(owner) = inner.strip_prefix('L')
                    && !owner.starts_with('T')
                {
                    owners.insert(owner.to_string());
                }
            }
            rest = &tail[end_or_len(tail)..];
            if rest.is_empty() {
                break;
            }
        }
    }
    (owners.into_iter().collect(), types.into_iter().collect())
}

fn end_or_len(s: &str) -> usize {
    s.find(";>").map(|e| e + 2).unwrap_or(s.len())
}

/// Quoted value after the first `=` on a line, ignoring trailing comments.
fn toml_quoted_value(after_key: &str) -> Option<String> {
    let v = after_key.trim().trim_start_matches('=').trim();
    for q in ['"', '\''] {
        if let Some(rest) = v.strip_prefix(q)
            && let Some(end) = rest.find(q)
            && !rest[..end].is_empty()
        {
            return Some(rest[..end].to_string());
        }
    }
    None
}

/// First `modId = "..."` value under a `[[mods]]` table.
fn toml_mod_id(text: &str) -> Option<String> {
    let mut in_mods = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("[") {
            in_mods = t == "[[mods]]";
            continue;
        }
        if in_mods && let Some(v) = t.strip_prefix("modId") {
            return toml_quoted_value(v);
        }
    }
    // Fallback: any modId assignment (single-mod jars).
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("modId")
            && let Some(id) = toml_quoted_value(v)
        {
            return Some(id);
        }
    }
    None
}

fn toml_minecraft_range(text: &str) -> Option<String> {
    // [[dependencies.<mod>]] blocks with modId = "minecraft": grab its versionRange.
    let mut pending_minecraft = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            pending_minecraft = false;
        }
        if t.contains("\"minecraft\"") || t.contains("'minecraft'") {
            pending_minecraft = true;
        }
        if pending_minecraft && let Some(v) = t.strip_prefix("versionRange") {
            return toml_quoted_value(v);
        }
    }
    None
}

fn fabric_id(text: &str) -> Option<String> {
    // Minimal structural scan: first "id" : "..." string value.
    let pos = text.find("\"id\"")?;
    let rest = &text[pos + 4..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn sanitise_namespace(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    while out.starts_with('_') {
        out.remove(0);
    }
    if out.is_empty() {
        out.push_str("unknown");
    }
    out
}

/// Extract the wire surface from any jar reader.
pub fn extract_wire_surface_from_reader<R: Read + Seek>(
    mut reader: R,
    fallback_namespace: Option<&str>,
) -> Result<JarWireSurface, ExtractorError> {
    let mut zip = zip::ZipArchive::new(&mut reader).map_err(|e| ExtractorError::Zip(e.to_string()))?;
    let mut namespace: Option<String> = None;
    let mut loader = JarLoader::Unknown;
    let mut fabric_descriptor = None;
    let mut source_mc_version: Option<String> = None;
    let mut refs: BTreeSet<String> = BTreeSet::new();
    let mut registration_owners = BTreeSet::new();
    let mut classes_scanned = 0usize;

    let mut names: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        if let Ok(f) = zip.by_index(i)
            && let Ok(n) = f.name()
        {
            names.push(n.into_owned());
        }
    }
    for name in &names {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with("neoforge.mods.toml") || lower.ends_with("mods.toml") {
            loader = JarLoader::NeoForge;
            if let Ok(mut f) = zip.by_name(name) {
                let mut text = String::new();
                let _ = f.read_to_string(&mut text);
                if namespace.is_none() {
                    namespace = toml_mod_id(&text);
                }
                if source_mc_version.is_none() {
                    source_mc_version = toml_minecraft_range(&text);
                }
            }
        } else if name == "fabric.mod.json" {
            loader = JarLoader::Fabric;
            let mut f = zip.by_name(name).map_err(|e| ExtractorError::Zip(e.to_string()))?;
            let mut text = String::new();
            f.read_to_string(&mut text)?;
            if namespace.is_none() {
                namespace = fabric_id(&text);
            }
            fabric_descriptor = Some(text);
        }
    }
    for idx in 0..zip.len() {
        let is_class = {
            let f = zip.by_index(idx).map_err(|e| ExtractorError::Zip(e.to_string()))?;
            f.name().map(|n| n.ends_with(".class")).unwrap_or(false)
        };
        if !is_class {
            continue;
        }
        let mut bytes = Vec::new();
        {
            let mut f = zip.by_index(idx).map_err(|e| ExtractorError::Zip(e.to_string()))?;
            f.read_to_end(&mut bytes).map_err(|e| ExtractorError::Io(e.to_string()))?;
        }
        classes_scanned += 1;
        if let Ok(class_refs) = parse_class_refs(&bytes) {
            if class_refs.iter().any(|s|s=="(Lnet/neoforged/neoforge/network/event/RegisterPayloadHandlersEvent;)V") {
                let file = zip.by_index(idx).map_err(|e| ExtractorError::Zip(e.to_string()))?;
                if let Ok(name) = file.name() && !name.starts_with("META-INF/") {
                    registration_owners.insert(name.trim_end_matches(".class").to_owned());
                }
            }
            for r in class_refs {
                if is_wire_ref(&r) {
                    refs.insert(r);
                }
            }
        }
    }
    let namespace = sanitise_namespace(
        &namespace
            .or_else(|| fallback_namespace.map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string()),
    );
    let (payload_type_owners, payload_types) = payload_owners(&refs);
    Ok(JarWireSurface {
        namespace,
        loader,
        fabric_descriptor,
        source_mc_version,
        uses_payload_registrar: refs.iter().any(|r| r.contains("PayloadRegistrar")),
        uses_packet_distributor: refs.iter().any(|r| r.contains("PacketDistributor")),
        references: refs.into_iter().collect(),
        registration_owners:registration_owners.into_iter().collect(),
        payload_type_owners,
        payload_types,
        classes_scanned,
    })
}

/// Extract from a jar on disk.
pub fn extract_wire_surface(jar: &Path) -> Result<JarWireSurface, ExtractorError> {
    let stem = jar
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let file = File::open(jar)?;
    extract_wire_surface_from_reader(file, Some(&stem))
}

/// Extract from in-memory jar bytes.
pub fn extract_wire_surface_from_bytes(bytes: &[u8]) -> Result<JarWireSurface, ExtractorError> {
    extract_wire_surface_from_reader(Cursor::new(bytes), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Build a minimal class file: CP with Utf8 entries, a String (tag 8)
    /// entry deliberately placed before later Utf8 payload descriptors, a
    /// two-slot long, and a Class ref — regression for truncated pools.
    fn synthetic_class() -> Vec<u8> {
        let mut cp: Vec<u8> = Vec::new();
        let push_utf8 = |s: &str, cp: &mut Vec<u8>| {
            cp.push(1);
            cp.extend_from_slice(&(s.len() as u16).to_be_bytes());
            cp.extend_from_slice(s.as_bytes());
        };
        // #1 String "hello" (tag 8, 2-byte payload) — must not truncate the walk.
        push_utf8("hello", &mut cp);
        // indices: 1=Utf8 hello ... we need String referencing it; build manually below.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
        bytes.extend_from_slice(&0u16.to_be_bytes()); // minor
        bytes.extend_from_slice(&52u16.to_be_bytes()); // major
        // Entries: 1 Utf8 hello, 2 String->1, 3 Long (2 slots: 3,4),
        // 5 Utf8 descriptor-with-PayloadRegistrar, 6 Utf8 CustomPacketPayload class name,
        // 7 Class->6. Count = 8.
        bytes.extend_from_slice(&8u16.to_be_bytes());
        bytes.extend_from_slice(&cp); // #1
        bytes.push(8);
        bytes.extend_from_slice(&1u16.to_be_bytes()); // #2 String
        bytes.push(5); // #3 Long
        bytes.extend_from_slice(&8u8.to_be_bytes().repeat(8)); // slots 3,4
        let mut e = Vec::new();
        push_utf8(
            "(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;",
            &mut e,
        );
        bytes.extend_from_slice(&e); // #5
        let mut e = Vec::new();
        push_utf8(
            "net/minecraft/network/protocol/common/custom/CustomPacketPayload",
            &mut e,
        );
        bytes.extend_from_slice(&e); // #6
        bytes.push(7);
        bytes.extend_from_slice(&6u16.to_be_bytes()); // #7 Class -> 6
        // access/this/super/interfaces (not parsed, but keep file well-formed-ish)
        bytes.extend_from_slice(&0x0021u16.to_be_bytes());
        bytes.extend_from_slice(&7u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes
    }

    #[test]
    fn constant_pool_walk_survives_string_and_long_entries() {
        let refs = parse_class_refs(&synthetic_class()).unwrap();
        assert!(refs.contains(&"(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;".to_string()), "{refs:?}");
        assert!(refs.contains(&"net/minecraft/network/protocol/common/custom/CustomPacketPayload".to_string()), "{refs:?}");
    }

    #[test]
    fn only_root_fabric_descriptor_can_supply_launch_entries() {
        let root = r#"{"id":"active","entrypoints":{"client":["sample.Start"]}}"#;
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            for (name, json) in [
                ("example/fabric.mod.json", r#"{"id":"example"}"#),
                ("fabric.mod.json", root),
                ("docs/fabric.mod.json", r#"{"id":"docs"}"#),
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(json.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        let surface = extract_wire_surface_from_bytes(buf.get_ref()).unwrap();
        assert_eq!(surface.namespace, "active");
        assert_eq!(surface.fabric_descriptor.as_deref(), Some(root));
    }

    fn synthetic_jar() -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            zw.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"demo_mod\"\nversion=\"1.0\"\n[[dependencies.demo_mod]]\nmodId=\"minecraft\"\nversionRange=\"[1.21.1,1.21.2)\"\n").unwrap();
            zw.start_file("com/example/Packet.class", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(&synthetic_class()).unwrap();
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn extractor_discovers_surface_from_synthetic_jar_without_hardcoded_names() {
        let s = extract_wire_surface_from_bytes(&synthetic_jar()).unwrap();
        assert_eq!(s.namespace, "demo_mod");
        assert_eq!(s.loader, JarLoader::NeoForge);
        assert_eq!(s.source_mc_version.as_deref(), Some("[1.21.1,1.21.2)"));
        assert!(s.uses_payload_registrar);
        assert_eq!(
            s.wire_entries(),
            vec![
                "demo_mod:(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;".to_string(),
                "demo_mod:net/minecraft/network/protocol/common/custom/CustomPacketPayload".to_string(),
            ]
        );
    }

    #[test]
    fn bad_class_bytes_are_rejected_not_panicked() {
        assert!(parse_class_refs(b"nope").is_err());
        assert!(parse_class_refs(&synthetic_class()[..12]).is_err());
    }
}
