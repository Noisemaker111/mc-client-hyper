//! Mount artwork for executed registrations as a read-only Horizon asset
//! layer. Java classes and data files never enter this archive.
use crate::PerJarContentMod;
use horizon_assets::zip::Zip;
use horizon_mmt::sha256::Sha256;
use horizon_mod_package::{
    Manifest,
    content::{self, Content},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::Path,
};

/// 1.21.1 addresses item models directly. Newer clients need a definition
/// pointing to that model. An explicit definition always wins.
pub fn attach(
    cache: &Path,
    jars: &[PerJarContentMod],
    namespace: &str,
    declarations: &mut Content,
) -> Result<(), String> {
    let prefix = format!("assets/{namespace}/");
    content::check_path(&format!("{prefix}items/index.json"))?;
    let blocks: BTreeSet<_> = declarations.blocks.iter().map(|block| block.id.as_str()).collect();
    let items: BTreeSet<_> = declarations
        .items
        .iter()
        .map(|v| v.id.as_str())
        .chain(
            declarations
                .blocks
                .iter()
                .filter(|v| v.item)
                .map(|v| v.id.as_str()),
        )
        .collect();
    let mut key = Sha256::new();
    key.update(b"art-v2\0");
    key.update(namespace.as_bytes());
    key.update(b"\0blocks");
    for id in &blocks {
        key.update(b"\0");
        key.update(id.as_bytes());
    }
    key.update(b"\0items");
    for id in &items {
        key.update(b"\0");
        key.update(id.as_bytes());
    }
    let sources: Vec<_> = jars
        .iter()
        .filter(|j| j.namespaces.iter().any(|ns| ns == namespace))
        .collect();
    key.update(b"\0");
    for jar in &sources {
        key.update(jar.jar.sha256_hex.as_bytes());
    }
    let archive = cache.join(format!("{}.zip", key.finalize_hex()));
    if !archive.is_file() {
        let mut layers = Vec::new();
        let mut files = BTreeMap::new();
        for jar in sources {
            let zip = Zip::open_exact(&jar.jar.path).map_err(|e| e.to_string())?;
            for name in zip.names() {
                let Some(relative) = name.strip_prefix(&prefix) else {
                    continue;
                };
                if (relative.starts_with("textures/")
                    && (relative.ends_with(".png") || relative.ends_with(".png.mcmeta")))
                    || (relative.ends_with(".json")
                        && ["models/", "items/", "blockstates/", "lang/"]
                            .iter()
                            .any(|p| relative.starts_with(p)))
                {
                    content::check_path(name)?;
                    files.insert(name.to_string(), layers.len());
                }
            }
            layers.push(zip);
        }
        if files.len() > content::max_files() {
            return Err("Too many mod assets".into());
        }
        fs::create_dir_all(cache).map_err(|e| e.to_string())?;
        let tmp = archive.with_extension(format!("{}.tmp", std::process::id()));
        let mut writer = zip::ZipWriter::new(fs::File::create(&tmp).map_err(|e| e.to_string())?);
        let mut size = 0;
        let mut add = |name: &str, data: &[u8]| -> Result<(), String> {
            content::check_path(name)?;
            content::check_bytes(name, data)?;
            size += data.len() as u64;
            if size > content::MAX_TOTAL {
                return Err("Mod assets exceed the content limit".into());
            }
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .map_err(|e| e.to_string())?;
            writer.write_all(data).map_err(|e| e.to_string())
        };
        for (name, &index) in &files {
            let bytes = layers[index]
                .read_limited(name, content::MAX_FILE)
                .map_err(|e| format!("{name}: {e}"))?;
            add(name, &bytes)?;
        }
        for id in blocks {
            let Some((_, path)) = id.split_once(':') else {
                continue;
            };
            let state = format!("{prefix}blockstates/{path}.json");
            if !files.contains_key(&state) {
                add(&state, br#"{"variants":{"":{"model":"minecraft:builtin/missing"}}}"#)?;
            }
        }
        for id in items {
            let Some((_, path)) = id.split_once(':') else {
                continue;
            };
            let definition = format!("{prefix}items/{path}.json");
            if !files.contains_key(&definition) {
                let model = if files.contains_key(&format!("{prefix}models/item/{path}.json")) {
                    format!("{namespace}:item/{path}")
                } else {
                    "minecraft:builtin/missing".to_owned()
                };
                let json = serde_json::json!({"model":{"type":"minecraft:model","model":model}});
                add(&definition, json.to_string().as_bytes())?;
            }
        }
        drop(writer.finish().map_err(|e| e.to_string())?);
        if let Err(e) = fs::rename(&tmp, &archive) {
            if !archive.is_file() {
                return Err(e.to_string());
            }
            let _ = fs::remove_file(tmp);
        }
    }

    // Reuse the engine's namespace, path and content validation, including
    // warm starts. Registry declarations still come exclusively from the JVM.
    let mut manifest = Manifest::parse(
        "id = \"asset_layer\"\nname = \"Java assets\"\nversion = \"1.0.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]",
    )?;
    manifest.id = namespace.to_owned();
    let mut layer = Content::read(&archive, &manifest)?;
    layer.blocks = std::mem::take(&mut declarations.blocks);
    layer.items = std::mem::take(&mut declarations.items);
    *declarations = layer;
    Ok(())
}

#[test]
fn registered_identity_with_no_art_uses_the_builtin_missing_model() {
    use horizon_mod_package::content::{Block, Item};
    let cache = std::env::temp_dir().join(format!("horizon-missing-art-{}", std::process::id()));
    let mut declarations = Content::declared("fixture");
    declarations.blocks.push(Block { id: "fixture:stateful".into(), ..Default::default() });
    declarations.items.push(Item { id: "fixture:separate".into(), ..Default::default() });
    attach(&cache, &[], "fixture", &mut declarations).unwrap();
    let mut reader = declarations.reader().unwrap();
    let parsed = |reader: &mut content::FileReader<'_>, path| -> serde_json::Value {
        serde_json::from_slice(&reader.read(path).unwrap()).unwrap()
    };
    assert_eq!(parsed(&mut reader, "assets/fixture/blockstates/stateful.json")["variants"][""]["model"],
        "minecraft:builtin/missing");
    assert_eq!(parsed(&mut reader, "assets/fixture/items/separate.json")["model"]["model"],
        "minecraft:builtin/missing");
    assert_eq!(declarations.files, [
        "assets/fixture/blockstates/stateful.json",
        "assets/fixture/items/separate.json",
    ]);
    drop(reader);
    assert_eq!(declarations.blocks[0].id, "fixture:stateful");
    assert_eq!(declarations.items[0].id, "fixture:separate");
    fs::remove_dir_all(cache).unwrap();
}
