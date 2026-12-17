//! General structural `.jar` client-shim resolver.
//!
//! Reads any mod `.jar` read-only, discovers its namespace structurally from
//! loader metadata (`META-INF/neoforge.mods.toml`, `META-INF/mods.toml`,
//! `fabric.mod.json`, or `assets/<ns>/`), scans `.class` constant-pool UTF-8
//! entries through `mchyper-ir::classfile::parse_class`, and resolves client
//! API references onto `ClientHostAbi` subsystems. Zero hardcoded mod names.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::Path;

use flate2::read::DeflateDecoder;
use mchyper_ir::classfile::{CpEntry, extract_jar_classes, parse_class};
use serde::{Deserialize, Serialize};

/// Client API shim families resolved onto `ClientHostAbi` + `horizon-mmt-render`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ShimFamily {
    ScreenGui,
    MenuScreens,
    GuiGraphics,
    Renderer,
    BakedModel,
    BlockEntityRenderer,
    KeyMapping,
}

/// Structural constant-pool UTF-8 match patterns for client shim families.
const SHIM_PATTERNS: &[(&str, ShimFamily)] = &[
    ("AbstractContainerScreen", ShimFamily::ScreenGui),
    ("MenuScreens", ShimFamily::MenuScreens),
    ("GuiGraphics", ShimFamily::GuiGraphics),
    ("client/gui/", ShimFamily::ScreenGui),
    ("BlockEntityRenderer", ShimFamily::BlockEntityRenderer),
    ("BakedModel", ShimFamily::BakedModel),
    ("client/renderer/", ShimFamily::Renderer),
    ("KeyMapping", ShimFamily::KeyMapping),
];

/// One resolved client-API constant-pool reference from a mod jar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedShim {
    pub namespace: String,
    pub symbol: String,
    pub family: ShimFamily,
}

/// Transcript format consumed by `tools/hyper/oracle-diff.ts --shims`
/// (`{"entries": ["<namespace>:<symbol>", ...]}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShimTranscript {
    pub entries: Vec<String>,
}

/// Full structural resolution report across one or more mod jars.
#[derive(Debug, Clone, Default)]
pub struct ShimResolutionReport {
    pub jars_scanned: usize,
    pub classes_scanned: usize,
    pub resolved: Vec<ResolvedShim>,
    pub transcript: ShimTranscript,
}

/// Classifies a constant-pool UTF-8 reference into a client shim family if it
/// touches a client GUI, renderer, model, block-entity renderer, or keybinding API.
pub fn classify_shim_ref(utf8: &str) -> Option<ShimFamily> {
    for &(pattern, family) in SHIM_PATTERNS {
        if utf8.contains(pattern) {
            return Some(family);
        }
    }
    None
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn find_eocd(buf: &[u8]) -> Option<usize> {
    if buf.len() < 22 {
        return None;
    }
    let start = buf.len().saturating_sub(65_557);
    (start..=buf.len() - 22)
        .rev()
        .find(|&pos| read_u32_le(buf, pos) == Some(0x0605_4b50))
}

fn inflate_zip_entry(
    buf: &[u8],
    method: u16,
    comp_size: usize,
    local_offset: usize,
) -> Option<Vec<u8>> {
    if read_u32_le(buf, local_offset) != Some(0x0403_4b50) {
        return None;
    }
    let name_len = usize::from(read_u16_le(buf, local_offset + 26)?);
    let extra_len = usize::from(read_u16_le(buf, local_offset + 28)?);
    let data_off = local_offset.checked_add(30)?.checked_add(name_len)?.checked_add(extra_len)?;
    let comp = buf.get(data_off..data_off.checked_add(comp_size)?)?;
    match method {
        0 => Some(comp.to_vec()),
        8 => {
            let mut decoder = DeflateDecoder::new(comp);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out).ok()?;
            Some(out)
        }
        _ => None,
    }
}

/// Parses `modId = "..."` from the first `[[mods]]` section of a NeoForge/Forge
/// `mods.toml` file.
fn parse_mods_toml_id(toml_text: &str) -> Option<String> {
    let mut in_mods_table = false;
    for raw_line in toml_text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_mods_table = line == "[[mods]]";
            continue;
        }
        if !in_mods_table {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim() == "modId"
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

/// Structurally detects a mod jar's namespace from its loader metadata or `assets/<ns>/`.
pub fn detect_jar_namespace(jar_bytes: &[u8], fallback_stem: &str) -> String {
    let Some(eocd) = find_eocd(jar_bytes) else {
        return fallback_stem.to_string();
    };
    let Some(total) = read_u16_le(jar_bytes, eocd + 10) else {
        return fallback_stem.to_string();
    };
    let Some(cd_off) = read_u32_le(jar_bytes, eocd + 16).map(|v| v as usize) else {
        return fallback_stem.to_string();
    };

    let mut off = cd_off;
    let mut neoforge_toml: Option<Vec<u8>> = None;
    let mut forge_toml: Option<Vec<u8>> = None;
    let mut fabric_json: Option<Vec<u8>> = None;
    let mut asset_ns: Option<String> = None;

    for _ in 0..total {
        if read_u32_le(jar_bytes, off) != Some(0x0201_4b50) {
            break;
        }
        let Some(method) = read_u16_le(jar_bytes, off + 10) else {
            break;
        };
        let Some(comp_size) = read_u32_le(jar_bytes, off + 20).map(|v| v as usize) else {
            break;
        };
        let Some(name_len) = read_u16_le(jar_bytes, off + 28).map(usize::from) else {
            break;
        };
        let Some(extra_len) = read_u16_le(jar_bytes, off + 30).map(usize::from) else {
            break;
        };
        let Some(comment_len) = read_u16_le(jar_bytes, off + 32).map(usize::from) else {
            break;
        };
        let Some(local_off) = read_u32_le(jar_bytes, off + 42).map(|v| v as usize) else {
            break;
        };
        let Some(name_bytes) = jar_bytes.get(off + 46..off + 46 + name_len) else {
            break;
        };
        let name = String::from_utf8_lossy(name_bytes);
        if name == "META-INF/neoforge.mods.toml" {
            neoforge_toml = inflate_zip_entry(jar_bytes, method, comp_size, local_off);
        } else if name == "META-INF/mods.toml" {
            forge_toml = inflate_zip_entry(jar_bytes, method, comp_size, local_off);
        } else if name == "fabric.mod.json" {
            fabric_json = inflate_zip_entry(jar_bytes, method, comp_size, local_off);
        } else if asset_ns.is_none()
            && let Some(rest) = name.strip_prefix("assets/")
            && let Some((ns, _)) = rest.split_once('/')
            && !ns.is_empty()
            && ns != "minecraft"
        {
            asset_ns = Some(ns.to_string());
        }
        off += 46 + name_len + extra_len + comment_len;
    }

    if let Some(bytes) = neoforge_toml.or(forge_toml)
        && let Ok(text) = std::str::from_utf8(&bytes)
        && let Some(id) = parse_mods_toml_id(text)
    {
        return id;
    }
    if let Some(bytes) = fabric_json
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(id) = val.get("id").and_then(serde_json::Value::as_str)
        && !id.is_empty()
    {
        return id.to_string();
    }
    asset_ns.unwrap_or_else(|| fallback_stem.to_string())
}

/// Structurally resolves all client shim references across the provided `.jar` files.
pub fn resolve_shims_from_jars(jar_paths: &[&Path]) -> Result<ShimResolutionReport, String> {
    let mut report = ShimResolutionReport::default();
    let mut entries = BTreeSet::new();

    for jar_path in jar_paths {
        let jar_bytes =
            fs::read(jar_path).map_err(|e| format!("read jar {}: {e}", jar_path.display()))?;
        let fallback_stem = jar_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        let namespace = detect_jar_namespace(&jar_bytes, fallback_stem);
        let classes = extract_jar_classes(&jar_bytes)
            .map_err(|e| format!("extract classes from {}: {e}", jar_path.display()))?;
        report.jars_scanned += 1;

        for (_entry_name, class_bytes) in classes {
            let Ok(parsed) = parse_class(&class_bytes) else {
                continue;
            };
            report.classes_scanned += 1;
            for cp in &parsed.cp {
                if let CpEntry::Utf8(text) = cp
                    && let Some(family) = classify_shim_ref(text)
                {
                    let transcript_entry = format!("{namespace}:{text}");
                    if entries.insert(transcript_entry) {
                        report.resolved.push(ResolvedShim {
                            namespace: namespace.clone(),
                            symbol: text.clone(),
                            family,
                        });
                    }
                }
            }
        }
    }

    report.transcript.entries = entries.into_iter().collect();
    Ok(report)
}

/// Writes `shims.json` (`{"entries": [...]}`) into `out_dir`.
pub fn write_shims_transcript(out_dir: &Path, transcript: &ShimTranscript) -> Result<(), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("create output dir {}: {e}", out_dir.display()))?;
    let json = serde_json::to_string_pretty(transcript)
        .map_err(|e| format!("serialize shim transcript: {e}"))?;
    let out_path = out_dir.join("shims.json");
    fs::write(&out_path, json).map_err(|e| format!("write {}: {e}", out_path.display()))
}
