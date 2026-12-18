//! `emit-oracle`: run the real Wave 1-3 pipeline read-only over every `.jar`
//! in a directory and emit the four oracle-diff JSON files (`registry.json`,
//! `models.json`, `wire.json`, `shims.json`). Never writes inside `--jars`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use horizon_mmt::load_client_layer;
use horizon_mmt_assets::per_jar::{JarRef, mount_pack, write_oracle_outputs};
use horizon_mmt_net::extract_wire_surface;
use horizon_mmt_runtime::{resolve_shims_from_jars, write_shims_transcript};
use serde::Serialize;

use crate::is_inside_or_equal;

#[derive(Debug, Clone, Serialize)]
pub struct EmitOracleReport {
    pub jars_dir: PathBuf,
    pub out_dir: PathBuf,
    pub mc_version: String,
    pub jars: usize,
    pub blocks: usize,
    pub items: usize,
    pub models: usize,
    pub wire_entries: usize,
    pub shim_entries: usize,
    pub mount_ms: u128,
    pub wire_ms: u128,
    pub shims_ms: u128,
    pub total_ms: u128,
}

#[derive(Serialize)]
struct WireTranscript {
    entries: Vec<String>,
}

fn is_jar(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
}

/// Sorted `.jar` paths directly inside `jars` (or the file itself when `--jars`
/// names a single jar). Read-only: only directory listing / metadata.
fn collect_jars(jars: &Path) -> Result<Vec<PathBuf>, String> {
    if jars.is_file() {
        return if is_jar(jars) {
            Ok(vec![jars.to_path_buf()])
        } else {
            Err(format!("--jars file is not a .jar: {}", jars.display()))
        };
    }
    let mut out: Vec<PathBuf> = Vec::new();
    let rd = fs::read_dir(jars).map_err(|e| format!("read --jars {}: {e}", jars.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("read --jars {}: {e}", jars.display()))?;
        let path = entry.path();
        if path.is_file() && is_jar(&path) {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// Run mount + wire + shims over every jar in `jars_dir`, writing the four
/// oracle JSON files into `out_dir`. Fails before writing anything when
/// `out_dir` is inside (or equal to) `jars_dir`.
pub fn emit_oracle(jars_dir: &Path, out_dir: &Path, mc: &str) -> Result<EmitOracleReport, String> {
    let total_start = Instant::now();

    let guard_dir: PathBuf = if jars_dir.is_file() {
        jars_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        jars_dir.to_path_buf()
    };
    if is_inside_or_equal(out_dir, &guard_dir) {
        return Err(format!(
            "--out {} is inside --jars {}; refusing to write there",
            out_dir.display(),
            jars_dir.display()
        ));
    }

    let jar_paths = collect_jars(jars_dir)?;
    if jar_paths.is_empty() {
        return Err(format!("no .jar files found in {}", jars_dir.display()));
    }

    // --- Stage 1: mount (registry.json + models.json) ---
    let mount_start = Instant::now();
    let jar_refs: Vec<JarRef> = jar_paths
        .iter()
        .map(|p| JarRef::from_path(p))
        .collect::<Result<Vec<_>, String>>()?;
    // Bridge metadata is best-effort: the live mmt-layer may be absent on a
    // compute host, and registry/models extraction does not depend on it.
    let snapshot = load_client_layer(None).ok();
    let mods = mount_pack(jar_refs, snapshot.as_ref(), mc)?;
    let blocks: BTreeSet<String> = mods.iter().flat_map(|m| m.block_ids()).collect();
    let items: BTreeSet<String> = mods.iter().flat_map(|m| m.item_ids()).collect();
    let models: BTreeSet<String> = mods.iter().flat_map(|m| m.baked_block_ids()).collect();
    write_oracle_outputs(&mods, out_dir)?;
    let mount_ms = mount_start.elapsed().as_millis();

    // --- Stage 2: wire surface (wire.json) ---
    let wire_start = Instant::now();
    let mut wire_set: BTreeSet<String> = BTreeSet::new();
    for jar in &jar_paths {
        let surface = extract_wire_surface(jar)
            .map_err(|e| format!("wire extract {}: {e}", jar.display()))?;
        wire_set.extend(surface.wire_entries());
    }
    let wire_entries = wire_set.len();
    let wire_doc = WireTranscript {
        entries: wire_set.into_iter().collect(),
    };
    fs::create_dir_all(out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;
    fs::write(
        out_dir.join("wire.json"),
        serde_json::to_string_pretty(&wire_doc).map_err(|e| format!("serialize wire.json: {e}"))?,
    )
    .map_err(|e| format!("write wire.json: {e}"))?;
    let wire_ms = wire_start.elapsed().as_millis();

    // --- Stage 3: client shims (shims.json) ---
    let shims_start = Instant::now();
    let jar_refs_for_shims: Vec<&Path> = jar_paths.iter().map(|p| p.as_path()).collect();
    let shims = resolve_shims_from_jars(&jar_refs_for_shims)?;
    let shim_entries = shims.transcript.entries.len();
    write_shims_transcript(out_dir, &shims.transcript)?;
    let shims_ms = shims_start.elapsed().as_millis();

    Ok(EmitOracleReport {
        jars_dir: jars_dir.to_path_buf(),
        out_dir: out_dir.to_path_buf(),
        mc_version: mc.to_string(),
        jars: jar_paths.len(),
        blocks: blocks.len(),
        items: items.len(),
        models: models.len(),
        wire_entries,
        shim_entries,
        mount_ms,
        wire_ms,
        shims_ms,
        total_ms: total_start.elapsed().as_millis(),
    })
}

pub fn run(args: &[String], json_mode: bool) -> ExitCode {
    let mut jars: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut mc = String::from("1.21.1");

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        // Support both `--flag value` and `--flag=value`.
        let (flag, inline): (&str, Option<String>) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (arg, None),
        };
        let take_value = |i: &mut usize| -> Option<String> {
            if let Some(v) = &inline {
                Some(v.clone())
            } else if *i + 1 < args.len() {
                *i += 1;
                Some(args[*i].clone())
            } else {
                None
            }
        };
        match flag {
            "--jars" => {
                let Some(v) = take_value(&mut i) else {
                    eprintln!("--jars requires a value");
                    return ExitCode::from(2);
                };
                jars = Some(PathBuf::from(v));
            }
            "--out" => {
                let Some(v) = take_value(&mut i) else {
                    eprintln!("--out requires a value");
                    return ExitCode::from(2);
                };
                out = Some(PathBuf::from(v));
            }
            "--mc" => {
                let Some(v) = take_value(&mut i) else {
                    eprintln!("--mc requires a value");
                    return ExitCode::from(2);
                };
                mc = v;
            }
            "--json" => {}
            other => {
                eprintln!("unknown flag '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let (Some(jars_dir), Some(out_dir)) = (jars, out) else {
        eprintln!("--jars <dir> and --out <dir> are required");
        return ExitCode::from(2);
    };

    match emit_oracle(&jars_dir, &out_dir, &mc) {
        Ok(report) => {
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!(
                    "emit-oracle jars={} blocks={} items={} models={} wire={} shims={} mount={}ms wire={}ms shims={}ms total={}ms out={}",
                    report.jars,
                    report.blocks,
                    report.items,
                    report.models,
                    report.wire_entries,
                    report.shim_entries,
                    report.mount_ms,
                    report.wire_ms,
                    report.shims_ms,
                    report.total_ms,
                    report.out_dir.display()
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("emit-oracle failed: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn synthetic_jar(path: &Path) {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        let add = |w: &mut zip::ZipWriter<fs::File>, name: &str, body: &[u8]| {
            w.start_file(name, opts).unwrap();
            w.write_all(body).unwrap();
        };
        add(
            &mut writer,
            "META-INF/neoforge.mods.toml",
            b"modLoader = \"javafml\"\nlicense = \"MIT\"\n[[mods]]\nmodId = \"synth\"\nversion = \"1.0\"\ndisplayName = \"Synth\"\n",
        );
        add(
            &mut writer,
            "assets/synth/blockstates/widget.json",
            br#"{"variants":{"":{"model":"synth:block/widget"}}}"#,
        );
        add(
            &mut writer,
            "assets/synth/models/block/widget.json",
            br#"{"parent":"block/cube_all","textures":{"all":"synth:block/widget"}}"#,
        );
        add(
            &mut writer,
            "assets/synth/models/item/widget.json",
            br#"{"parent":"synth:block/widget"}"#,
        );
        add(
            &mut writer,
            "assets/synth/models/item/gem.json",
            br#"{"parent":"item/generated","textures":{"layer0":"synth:item/gem"}}"#,
        );
        // Minimal class file whose constant pool mentions the wire + shim APIs.
        add(&mut writer, "synth/Packet.class", &synthetic_class_bytes());
        writer.finish().unwrap();
    }

    fn synthetic_class_bytes() -> Vec<u8> {
        // CP: #1 Utf8 payload registrar descriptor, #2 Utf8 CustomPacketPayload,
        // #3 Class->2, #4 Utf8 GuiGraphics name, #5 Class->4. Count = 6.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&52u16.to_be_bytes());
        bytes.extend_from_slice(&6u16.to_be_bytes());
        let utf8 = |bytes: &mut Vec<u8>, s: &str| {
            bytes.push(1);
            bytes.extend_from_slice(&(s.len() as u16).to_be_bytes());
            bytes.extend_from_slice(s.as_bytes());
        };
        utf8(
            &mut bytes,
            "net/neoforged/neoforge/network/registration/PayloadRegistrar",
        );
        utf8(
            &mut bytes,
            "net/minecraft/network/protocol/common/custom/CustomPacketPayload",
        );
        bytes.push(7);
        bytes.extend_from_slice(&2u16.to_be_bytes());
        utf8(&mut bytes, "net/minecraft/client/gui/GuiGraphics");
        bytes.push(7);
        bytes.extend_from_slice(&4u16.to_be_bytes());
        bytes.extend_from_slice(&0x0021u16.to_be_bytes());
        bytes.extend_from_slice(&3u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&0u16.to_be_bytes()); // interfaces_count
        bytes.extend_from_slice(&0u16.to_be_bytes()); // fields_count
        bytes.extend_from_slice(&0u16.to_be_bytes()); // methods_count
        bytes.extend_from_slice(&0u16.to_be_bytes()); // attributes_count
        bytes
    }

    fn snapshot_tree(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    out.push((format!("{rel}/"), Vec::new()));
                    walk(&path, root, out);
                } else {
                    out.push((rel, fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn emit_oracle_writes_all_four_json_files_and_leaves_jars_untouched() {
        let base = std::env::temp_dir().join(format!(
            "horizon-mmt-cli-emit-oracle-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let jars_dir = base.join("jars");
        let out_dir = base.join("out");
        fs::create_dir_all(&jars_dir).unwrap();
        synthetic_jar(&jars_dir.join("synth-neoforge-1.21.1-1.0.jar"));
        let before = snapshot_tree(&jars_dir);

        let report =
            emit_oracle(&jars_dir, &out_dir, "1.21.1").expect("emit-oracle on synthetic jar");
        assert_eq!(report.jars, 1);
        assert_eq!(report.blocks, 1);
        assert_eq!(report.items, 2);
        assert_eq!(report.models, 1);
        assert!(report.wire_entries > 0);
        assert!(report.shim_entries > 0);

        for name in ["registry.json", "models.json", "wire.json", "shims.json"] {
            let text = fs::read_to_string(out_dir.join(name))
                .unwrap_or_else(|e| panic!("{name} must exist: {e}"));
            let _: serde_json::Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("{name} must be valid JSON: {e}"));
        }
        let registry: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("registry.json")).unwrap())
                .unwrap();
        assert_eq!(registry["blocks"], serde_json::json!(["synth:widget"]));
        let wire: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("wire.json")).unwrap()).unwrap();
        assert!(
            wire["entries"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v
                    .as_str()
                    .is_some_and(|s| s.contains("CustomPacketPayload")))),
            "wire.json must carry the class ref: {wire}"
        );
        let shims: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out_dir.join("shims.json")).unwrap()).unwrap();
        assert!(
            shims["entries"].as_array().is_some_and(|a| a
                .iter()
                .any(|v| v.as_str().is_some_and(|s| s.contains("GuiGraphics")))),
            "shims.json must carry the GuiGraphics ref: {shims}"
        );

        assert_eq!(
            snapshot_tree(&jars_dir),
            before,
            "--jars must be byte-identical after emit-oracle"
        );

        // Writing inside --jars is refused before anything is emitted.
        let sneaky = jars_dir.join("out");
        assert!(emit_oracle(&jars_dir, &sneaky, "1.21.1").is_err());
        assert!(!sneaky.exists(), "refused --out must not be created");
        assert_eq!(snapshot_tree(&jars_dir), before);

        let _ = fs::remove_dir_all(&base);
    }
}
