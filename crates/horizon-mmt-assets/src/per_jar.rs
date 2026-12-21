//! Per-jar content mounting: ONE [`PerJarContentMod`] per source `.jar`
//! (never one `.hmod` per pack). A pack is a list of [`JarRef`]s mounted
//! independently, so a single jar can be re-baked, re-ported or dropped
//! without touching its neighbours.
//!
//! Structural extraction rules only (no mod names anywhere): blocks come
//! from `assets/<ns>/blockstates/<path>.json`, items from
//! `assets/<ns>/models/item/<path>.json`, recipes from
//! `data/<ns>/recipe(s)/**/*.json`, tags from `data/<ns>/tags/**`, and
//! baked block geometry from the models each blockstate references
//! (variants and multipart alike). Geometry is baked twice — once through
//! `horizon-assets` (`ModelLibrary` + `bake_block_model`) and once through
//! this crate's own baker — and the two quad sets must agree (count,
//! facing multiset and resolved texture/sprite multiset) before a block
//! counts as model-baked. Jar identity/census and recipe carrying come
//! from `horizon-port-pack` (`jar`, `carry`, `classes`); the version
//! bridge comes from the live `mmt-layer` snapshot (`1.7.10 -> 26.3`
//! route, plus the jar's own source-version route).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use horizon_assets::bake::{BlockModelTransform, bake_block_model};
use horizon_assets::blockstate::{BlockStateDefinition, VariantSet};
use horizon_assets::model::CuboidModel;
use horizon_assets::resolve::ModelLibrary;
use horizon_assets::zip::Zip;
use horizon_mmt::{MmtSnapshot, sha256};
use horizon_mod_package::content::{Block, Item};
use horizon_port_pack::carry;
use horizon_port_pack::classes::{self, Code as ClassCode};
use horizon_port_pack::jar::{self, JarInfo};
use serde::Serialize;
use serde_json::Value;

use crate::model::{BakedQuad, RawModelJson, bake_model};
use crate::recipes::BakedRecipeEntry;

/// The engine's native Minecraft version every jar is bridged to.
pub const TARGET_MC_VERSION: &str = horizon_mmt::HORIZON_MC_VERSION;
/// Legacy floor of the live mmt-layer route table.
pub const LEGACY_MC_VERSION: &str = "1.7.10";

/// One source jar on disk: its path plus content hash, so a mounted
/// [`PerJarContentMod`] is keyed by the exact bytes it was baked from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JarRef {
    pub path: PathBuf,
    pub file_name: String,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

impl JarRef {
    pub fn from_path(path: &Path) -> Result<Self, String> {
        let mut file =
            fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut hasher = sha256::Sha256::new();
        let mut size_bytes = 0u64;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            size_bytes += n as u64;
        }
        Ok(Self {
            path: path.to_path_buf(),
            file_name: path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            sha256_hex: hasher.finalize_hex(),
            size_bytes,
        })
    }
}

/// One stepped hop of an mmt-layer route (`StepEdge` is not `Serialize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouteHop {
    pub from: String,
    pub to: String,
    pub file_name: String,
    pub reversed: bool,
}

/// The live mmt-layer bridge recorded for one jar.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MmtBridge {
    pub fingerprint_sha256: String,
    pub source_version: String,
    pub target_version: String,
    /// Shortest stepped route `source_version -> target_version`.
    pub route: Vec<RouteHop>,
    /// Hops of the full legacy route `1.7.10 -> 26.3` in the same snapshot.
    pub legacy_route_hops_1_7_10_to_26_3: usize,
}

/// Horizon-assets vs local-baker comparison for one block's geometry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QuadParity {
    pub horizon_quads: usize,
    pub local_quads: usize,
    pub parity_ok: bool,
    pub divergences: Vec<String>,
}

/// One block's extracted identity, template guess and baked geometry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BakedBlockModel {
    pub block_id: String,
    /// Distinct model ids the blockstate references (state rotations are
    /// applied by the engine at render time, not baked here).
    pub model_ids: Vec<String>,
    pub quads: Vec<BakedQuad>,
    pub parity: QuadParity,
}

/// Everything structurally extracted from ONE jar. Mounting a pack is a
/// `Vec<PerJarContentMod>` — one entry per jar, never merged.
/// (`Block`/`Item` declarations are not `Serialize`, so neither is this.)
#[derive(Debug, Clone)]
pub struct PerJarContentMod {
    pub jar: JarRef,
    pub info: JarInfo,
    /// Non-shared (`minecraft`/`c` excluded) content namespaces in the jar.
    pub namespaces: Vec<String>,
    /// Block declarations (`item` set when the jar carries a block item).
    pub blocks: Vec<Block>,
    /// Standalone item declarations (block items ride on their block).
    pub items: Vec<Item>,
    pub recipes: Vec<BakedRecipeEntry>,
    /// Recipes `horizon-port-pack::carry::upgrade_recipe` rewrote to 26.3 shape.
    pub recipes_upgraded_to_26_3: usize,
    /// Tag id (`<ns>:<kind>/<path>`) -> member ids, structural strings only.
    pub tags: BTreeMap<String, Vec<String>>,
    pub baked_blocks: Vec<BakedBlockModel>,
    pub code: ClassCode,
    pub bridge: Option<MmtBridge>,
}

impl PerJarContentMod {
    /// Mount one jar. `source_version` is the jar's Minecraft version
    /// (e.g. `"1.21.1"`); pass a live snapshot to record the mmt route.
    pub fn mount(
        jar_ref: JarRef,
        snapshot: Option<&MmtSnapshot>,
        source_version: &str,
    ) -> Result<Self, String> {
        let path = &jar_ref.path;
        let info =
            jar::read(path).map_err(|e| format!("{}: port-pack jar read: {e}", path.display()))?;
        let zip = Zip::open(path)
            .map_err(|e| format!("{}: horizon-assets zip open: {e}", path.display()))?;
        let names: Vec<String> = zip.names().map(str::to_owned).collect();

        // --- structural census over entry names (general rules only) ---
        let mut blockstate_ids: BTreeMap<String, String> = BTreeMap::new(); // id -> entry
        let mut item_model_ids: BTreeMap<String, String> = BTreeMap::new();
        let mut model_entries: Vec<(String, String)> = Vec::new(); // model id -> entry
        let mut recipe_entries: Vec<(String, String)> = Vec::new();
        let mut tag_entries: Vec<(String, String)> = Vec::new(); // tag kind -> entry
        let mut namespaces: BTreeSet<String> = BTreeSet::new();
        let mut classes: Vec<Vec<u8>> = Vec::new();

        for name in &names {
            let parts: Vec<&str> = name.split('/').collect();
            if name.ends_with(".class") {
                if let Ok(bytes) = zip.read(name) {
                    classes.push(bytes);
                }
                continue;
            }
            if parts.len() < 3 || (parts[0] != "assets" && parts[0] != "data") {
                continue;
            }
            let ns = parts[1];
            if ns != "minecraft" && ns != "c" {
                namespaces.insert(ns.to_string());
            }
            let stem = name.strip_suffix(".json");
            match (parts[0], parts[2]) {
                ("assets", "blockstates") if stem.is_some() => {
                    let path = name
                        .strip_prefix(&format!("assets/{ns}/blockstates/"))
                        .and_then(|r| r.strip_suffix(".json"))
                        .unwrap_or_default();
                    blockstate_ids.insert(format!("{ns}:{path}"), name.clone());
                }
                ("assets", "models") if stem.is_some() => {
                    let rel = name
                        .strip_prefix(&format!("assets/{ns}/models/"))
                        .and_then(|r| r.strip_suffix(".json"))
                        .unwrap_or_default();
                    model_entries.push((format!("{ns}:{rel}"), name.clone()));
                    if let Some(item_path) = rel.strip_prefix("item/") {
                        item_model_ids.insert(format!("{ns}:{item_path}"), name.clone());
                    }
                }
                ("data", "recipe" | "recipes") if stem.is_some() => {
                    recipe_entries.push((ns.to_string(), name.clone()));
                }
                ("data", "tags") if stem.is_some() && parts.len() >= 5 => {
                    tag_entries.push((parts[3].to_string(), name.clone()));
                }
                _ => {}
            }
        }
        let code = classes::census(classes.iter().map(Vec::as_slice));

        // --- models: horizon-assets library + local raw map, with the
        // canonical vanilla parents synthesised when no jar provides them
        // (structural ids, e.g. `block/cube_all` -> `minecraft:block/cube_all`).
        let mut cuboid_models: BTreeMap<String, CuboidModel> = BTreeMap::new();
        let mut raw_models: BTreeMap<String, RawModelJson> = BTreeMap::new();
        for (model_id, entry) in &model_entries {
            let Ok(bytes) = zip.read(entry) else { continue };
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            if let Ok(model) = CuboidModel::from_json(&text) {
                cuboid_models.insert(model_id.clone(), model);
            }
            if let Ok(mut raw) = serde_json::from_str::<RawModelJson>(&text) {
                if let Some(parent) = &raw.parent {
                    raw.parent = Some(normalize_id(parent));
                }
                raw_models.insert(model_id.clone(), raw);
            }
        }
        for (vanilla_id, json) in VANILLA_PARENT_MODELS {
            cuboid_models
                .entry((*vanilla_id).to_string())
                .or_insert_with(|| {
                    CuboidModel::from_json(json).expect("built-in vanilla parent parses")
                });
            raw_models.entry((*vanilla_id).to_string()).or_insert_with(|| {
                let mut raw: RawModelJson =
                    serde_json::from_str(json).expect("built-in vanilla parent parses");
                if let Some(parent) = &raw.parent {
                    raw.parent = Some(normalize_id(parent));
                }
                raw
            });
        }
        let library = ModelLibrary::with_item_generator(cuboid_models)
            .map_err(|e| format!("{}: model library: {e}", path.display()))?;

        // --- blocks, baked geometry and quad parity ---
        let mut blocks: Vec<Block> = Vec::new();
        let mut baked_blocks: Vec<BakedBlockModel> = Vec::new();
        for (block_id, entry) in &blockstate_ids {
            let bytes = zip
                .read(entry)
                .map_err(|e| format!("{}: read {entry}: {e}", path.display()))?;
            let text = String::from_utf8_lossy(&bytes);
            let mut model_ids: Vec<String> = Vec::new();
            if let Ok(def) = BlockStateDefinition::from_json(&text) {
                let mut seen: BTreeSet<String> = BTreeSet::new();
                let mut collect = |set: &VariantSet| {
                    let variants: Vec<&horizon_assets::blockstate::Variant> = match set {
                        VariantSet::Single(v) => vec![v],
                        VariantSet::Weighted(w) => w.iter().map(|(v, _)| v).collect(),
                    };
                    for v in variants {
                        let id = normalize_id(&v.model);
                        if seen.insert(id.clone()) {
                            model_ids.push(id);
                        }
                    }
                };
                if let Some(variants) = &def.variants {
                    for (_, set) in variants {
                        collect(set);
                    }
                }
                if let Some(parts) = &def.multipart {
                    for part in parts {
                        collect(&part.variant);
                    }
                }
            }
            model_ids.sort();

            let block_name = block_id.split(':').nth(1).unwrap_or(block_id);
            let state = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
            let (template, state_properties) = variant_template(block_name, &state);
            let has_item = item_model_ids.contains_key(block_id);
            blocks.push(Block {
                id: block_id.clone(),
                template: template.to_owned(),
                state_properties,
                item: has_item,
                ..Default::default()
            });

            // Bake every referenced model on both bakers and compare.
            let mut quads: Vec<BakedQuad> = Vec::new();
            let mut divergences: Vec<String> = Vec::new();
            let (mut horizon_total, mut local_total) = (0usize, 0usize);
            let mut horizon_sprites: Vec<String> = Vec::new();
            let mut horizon_faces: Vec<String> = Vec::new();
            let mut local_textures: Vec<String> = Vec::new();
            let mut local_faces: Vec<String> = Vec::new();
            for model_id in &model_ids {
                match library.resolve(model_id) {
                    Ok(resolved) => match bake_block_model(
                        &resolved,
                        BlockModelTransform::new([0; 3], false),
                    ) {
                        Ok(hq) => {
                            horizon_total += hq.len();
                            for q in &hq {
                                horizon_sprites.push(q.material.sprite.clone());
                                horizon_faces.push(q.facing.name().to_string());
                            }
                        }
                        Err(e) => divergences.push(format!("{model_id}: horizon bake: {e}")),
                    },
                    Err(e) => divergences.push(format!("{model_id}: horizon resolve: {e}")),
                }
                match bake_model(model_id, &raw_models) {
                    Ok(local) => {
                        local_total += local.quads.len();
                        for q in &local.quads {
                            local_textures.push(normalize_id(&q.texture_id));
                            local_faces.push(face_dir_name(q.dir));
                        }
                        quads.extend(local.quads);
                    }
                    Err(e) => divergences.push(format!("{model_id}: local bake: {e}")),
                }
            }
            horizon_sprites.sort();
            local_textures.sort();
            horizon_faces.sort();
            local_faces.sort();
            if horizon_sprites != local_textures {
                divergences.push(format!(
                    "sprites differ: horizon={horizon_sprites:?} local={local_textures:?}"
                ));
            }
            if horizon_faces != local_faces {
                divergences.push(format!(
                    "facings differ: horizon={horizon_faces:?} local={local_faces:?}"
                ));
            }
            // A referenced model that neither baker knows is a divergence,
            // even when both sides agree on zero quads for the wrong reason.
            for model_id in &model_ids {
                if !library.resolves(model_id) && !raw_models.contains_key(model_id) {
                    divergences
                        .push(format!("{model_id}: referenced model absent from jar"));
                }
            }
            baked_blocks.push(BakedBlockModel {
                block_id: block_id.clone(),
                model_ids,
                quads,
                parity: QuadParity {
                    horizon_quads: horizon_total,
                    local_quads: local_total,
                    parity_ok: divergences.is_empty(),
                    divergences,
                },
            });
        }

        // --- items (standalone declarations; block items ride `Block.item`) ---
        let block_id_set: BTreeSet<&str> = blocks.iter().map(|b| b.id.as_str()).collect();
        let mut items: Vec<Item> = Vec::new();
        for item_id in item_model_ids.keys() {
            if block_id_set.contains(item_id.as_str()) {
                continue;
            }
            let parent = item_model_ids
                .get(item_id)
                .and_then(|entry| zip.read(entry).ok())
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .and_then(|v| v.get("parent").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            let template = if parent.contains("handheld") {
                "minecraft:iron_pickaxe"
            } else {
                "minecraft:paper"
            };
            items.push(Item {
                id: item_id.clone(),
                template: template.to_string(),
                ..Default::default()
            });
        }

        // --- recipes (carried toward 26.3 where carry knows the shape) ---
        let mut recipes: Vec<BakedRecipeEntry> = Vec::new();
        let mut recipes_upgraded_to_26_3 = 0usize;
        for (ns, entry) in &recipe_entries {
            let Ok(bytes) = zip.read(entry) else { continue };
            let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if carry::upgrade_recipe(&mut value) {
                recipes_upgraded_to_26_3 += 1;
            }
            let output = value
                .get("result")
                .and_then(|r| r.get("id").or_else(|| r.get("item")))
                .and_then(Value::as_str)
                .map(str::to_string);
            let Some(output_item) = output else {
                continue;
            };
            let mut inputs: Vec<String> = Vec::new();
            if let Some(key) = value.get("key").and_then(Value::as_object) {
                for v in key.values() {
                    // Re-derive the 1.21.1 ingredient before upgrade mutated it.
                    if let Ok(orig) = serde_json::from_slice::<Value>(&bytes)
                        && let Some(upgraded) = carry::ingredient(&orig)
                    {
                        collect_ingredient_strings(&upgraded, &mut inputs);
                    } else {
                        collect_ingredient_strings(v, &mut inputs);
                    }
                }
            }
            recipes.push(BakedRecipeEntry {
                id: entry
                    .strip_prefix(&format!("data/{ns}/"))
                    .unwrap_or(entry)
                    .trim_end_matches(".json")
                    .to_string(),
                recipe_type: value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                output_item,
                inputs,
            });
        }

        // --- tags ---
        let mut tags: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (kind, entry) in &tag_entries {
            let Ok(bytes) = zip.read(entry) else { continue };
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            let mut members: Vec<String> = Vec::new();
            if let Some(values) = value.get("values").and_then(Value::as_array) {
                for v in values {
                    match v {
                        Value::String(s) => members.push(s.clone()),
                        Value::Object(o) => {
                            if let Some(id) = o.get("id").and_then(Value::as_str) {
                                members.push(id.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            // data/<ns>/tags/<kind>/<path>.json -> "<ns>:<kind>/<path>"
            let _ = kind;
            let rel = entry
                .strip_prefix("data/")
                .and_then(|r| r.strip_suffix(".json"))
                .unwrap_or(entry);
            if let Some((ns, rest)) = rel.split_once('/')
                && let Some(tail) = rest.strip_prefix("tags/")
            {
                tags.insert(format!("{ns}:{tail}"), members);
            }
        }
        for members in tags.values_mut() {
            members.sort();
            members.dedup();
        }

        let bridge = snapshot.map(|snap| MmtBridge {
            fingerprint_sha256: snap.fingerprint.sha256_hex.clone(),
            source_version: source_version.to_string(),
            target_version: TARGET_MC_VERSION.to_string(),
            route: snap
                .changes
                .route(source_version, TARGET_MC_VERSION)
                .unwrap_or_default()
                .into_iter()
                .map(|e| RouteHop {
                    from: e.from,
                    to: e.to,
                    file_name: e.file_name,
                    reversed: e.reversed,
                })
                .collect(),
            legacy_route_hops_1_7_10_to_26_3: snap
                .changes
                .route(LEGACY_MC_VERSION, TARGET_MC_VERSION)
                .map(|r| r.len())
                .unwrap_or(0),
        });

        Ok(Self {
            jar: jar_ref,
            namespaces: namespaces.into_iter().collect(),
            info,
            blocks,
            items,
            recipes,
            recipes_upgraded_to_26_3,
            tags,
            baked_blocks,
            code,
            bridge,
        })
    }

    pub fn block_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.blocks.iter().map(|b| b.id.clone()).collect();
        ids.sort();
        ids
    }

    /// Block items (same id as their block) plus standalone items.
    pub fn item_ids(&self) -> Vec<String> {
        let mut ids: BTreeSet<String> = self
            .blocks
            .iter()
            .filter(|b| b.item)
            .map(|b| b.id.clone())
            .collect();
        ids.extend(self.items.iter().map(|i| i.id.clone()));
        ids.into_iter().collect()
    }

    /// Blocks whose baked geometry reached quad parity on both bakers.
    pub fn baked_block_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .baked_blocks
            .iter()
            .filter(|b| b.parity.parity_ok)
            .map(|b| b.block_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn total_quads(&self) -> usize {
        self.baked_blocks.iter().map(|b| b.quads.len()).sum()
    }
}

/// Mount a pack as one [`PerJarContentMod`] per jar — never merged into a
/// single bundle, so jars stay independent units.
pub fn mount_pack(
    jars: Vec<JarRef>,
    snapshot: Option<&MmtSnapshot>,
    source_version: &str,
) -> Result<Vec<PerJarContentMod>, String> {
    jars.into_iter()
        .map(|j| PerJarContentMod::mount(j, snapshot, source_version))
        .collect()
}

/// Write the oracle-diff outputs for a mounted pack: `registry.json`
/// (`{"blocks":[...],"items":[...]}`) and `models.json` (`{"models":[...]}`).
pub fn write_oracle_outputs(mods: &[PerJarContentMod], out_dir: &Path) -> Result<(), String> {
    let mut blocks: BTreeSet<String> = BTreeSet::new();
    let mut items: BTreeSet<String> = BTreeSet::new();
    let mut models: BTreeSet<String> = BTreeSet::new();
    for m in mods {
        blocks.extend(m.block_ids());
        items.extend(m.item_ids());
        models.extend(m.baked_block_ids());
    }
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("create {}: {e}", out_dir.display()))?;
    let registry = serde_json::json!({
        "blocks": blocks.into_iter().collect::<Vec<_>>(),
        "items": items.into_iter().collect::<Vec<_>>(),
    });
    let models_doc = serde_json::json!({
        "models": models.into_iter().collect::<Vec<_>>(),
    });
    fs::write(
        out_dir.join("registry.json"),
        serde_json::to_string_pretty(&registry).unwrap(),
    )
    .map_err(|e| format!("write registry.json: {e}"))?;
    fs::write(
        out_dir.join("models.json"),
        serde_json::to_string_pretty(&models_doc).unwrap(),
    )
    .map_err(|e| format!("write models.json: {e}"))?;
    Ok(())
}

pub(crate) fn normalize_id(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

fn face_dir_name(dir: crate::model::FaceDir) -> String {
    match dir {
        crate::model::FaceDir::Down => "down",
        crate::model::FaceDir::Up => "up",
        crate::model::FaceDir::North => "north",
        crate::model::FaceDir::South => "south",
        crate::model::FaceDir::West => "west",
        crate::model::FaceDir::East => "east",
    }
    .to_string()
}

fn collect_ingredient_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.trim_start_matches('#').to_string()),
        Value::Array(list) => {
            for v in list {
                collect_ingredient_strings(v, out);
            }
        }
        _ => {}
    }
}

/// Canonical vanilla model parents, synthesised only when no mounted jar
/// provides them. Geometry mirrors vanilla's own templates.
pub(crate) const VANILLA_PARENT_MODELS: &[(&str, &str)] = &[
    ("minecraft:block/block", "{}"),
    (
        "minecraft:block/cube_all",
        r##"{"textures":{"particle":"#all"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
            "down":{"uv":[0,0,16,16],"texture":"#all","cullface":"down"},
            "up":{"uv":[0,0,16,16],"texture":"#all","cullface":"up"},
            "north":{"uv":[0,0,16,16],"texture":"#all","cullface":"north"},
            "south":{"uv":[0,0,16,16],"texture":"#all","cullface":"south"},
            "west":{"uv":[0,0,16,16],"texture":"#all","cullface":"west"},
            "east":{"uv":[0,0,16,16],"texture":"#all","cullface":"east"}}}]}"##,
    ),
    (
        "minecraft:block/cube",
        r##"{"textures":{"particle":"#side"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
            "down":{"uv":[0,0,16,16],"texture":"#bottom","cullface":"down"},
            "up":{"uv":[0,0,16,16],"texture":"#top","cullface":"up"},
            "north":{"uv":[0,0,16,16],"texture":"#side","cullface":"north"},
            "south":{"uv":[0,0,16,16],"texture":"#side","cullface":"south"},
            "west":{"uv":[0,0,16,16],"texture":"#side","cullface":"west"},
            "east":{"uv":[0,0,16,16],"texture":"#side","cullface":"east"}}}]}"##,
    ),
    (
        "minecraft:block/cube_column",
        r##"{"textures":{"particle":"#side"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
            "down":{"uv":[0,0,16,16],"texture":"#end","cullface":"down"},
            "up":{"uv":[0,0,16,16],"texture":"#end","cullface":"up"},
            "north":{"uv":[0,0,16,16],"texture":"#side","cullface":"north"},
            "south":{"uv":[0,0,16,16],"texture":"#side","cullface":"south"},
            "west":{"uv":[0,0,16,16],"texture":"#side","cullface":"west"},
            "east":{"uv":[0,0,16,16],"texture":"#side","cullface":"east"}}}]}"##,
    ),
    (
        "minecraft:block/cube_bottom_top",
        r##"{"textures":{"particle":"#side"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{
            "down":{"uv":[0,0,16,16],"texture":"#bottom","cullface":"down"},
            "up":{"uv":[0,0,16,16],"texture":"#top","cullface":"up"},
            "north":{"uv":[0,0,16,16],"texture":"#side","cullface":"north"},
            "south":{"uv":[0,0,16,16],"texture":"#side","cullface":"south"},
            "west":{"uv":[0,0,16,16],"texture":"#side","cullface":"west"},
            "east":{"uv":[0,0,16,16],"texture":"#side","cullface":"east"}}}]}"##,
    ),
    (
        "minecraft:item/handheld",
        r#"{"parent":"minecraft:builtin/generated"}"#,
    ),
];

// A superset template multiplies unrelated states into the registry. Keep
// horizontal facing on a four-state base and add only proven boolean axes.
// Variant keys are render evidence, not proof of a Java default or behavior.
fn variant_template(
    name: &str,
    state: &Value,
) -> (
    &'static str,
    BTreeMap<String, horizon_mod_package::content::StateProperty>,
) {
    let fallback = carry::block_template(name, state).unwrap_or("minecraft:stone");
    let unchanged = || (fallback, BTreeMap::new());
    let Some(rows) = state["variants"].as_object() else {
        return unchanged();
    };
    if state.get("multipart").is_some()
        || !matches!(
            fallback,
            "minecraft:oak_stairs"
                | "minecraft:oak_trapdoor"
                | "minecraft:oak_door"
                | "minecraft:oak_fence_gate"
                | "minecraft:oak_button"
        )
    {
        return unchanged();
    }
    let keys = carry::properties(state);
    if !keys.contains("facing")
        || keys.len() < 2
        || keys.len() > 5
        || rows.len() != 4 << (keys.len() - 1)
    {
        return unchanged();
    }
    let mut seen = BTreeSet::new();
    for key in rows.keys() {
        let mut row = BTreeMap::new();
        for pair in key.split(',') {
            let Some((k, v)) = pair.split_once('=') else {
                return unchanged();
            };
            if !keys.contains(k) || row.insert(k, v).is_some() {
                return unchanged();
            }
            let valid = if k == "facing" {
                matches!(v, "east" | "west" | "north" | "south")
            } else {
                matches!(v, "true" | "false")
            };
            if !valid {
                return unchanged();
            }
        }
        if row.len() != keys.len() || !seen.insert(row) {
            return unchanged();
        }
    }
    let extra = keys
        .into_iter()
        .filter(|k| k != "facing")
        .map(|k| (k, horizon_mod_package::content::StateProperty::Boolean))
        .collect();
    ("minecraft:carved_pumpkin", extra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn complete_horizontal_variants_do_not_inherit_trapdoor_half_or_power() {
        let mut state = serde_json::json!({"variants":{}});
        for facing in ["east", "west", "north", "south"] {
            for open in [true, false] {
                for water in [true, false] {
                    state["variants"][format!("facing={facing},open={open},waterlogged={water}")] =
                        serde_json::json!({"model":"demo:block/case"});
                }
            }
        }
        let (template, axes) = variant_template("case", &state);
        assert_eq!(template, "minecraft:carved_pumpkin");
        assert_eq!(
            axes.keys().map(String::as_str).collect::<Vec<_>>(),
            ["open", "waterlogged"]
        );
        assert_eq!(
            4 * axes.values().map(|p| p.values().len()).product::<usize>(),
            16
        );
        state["multipart"] = serde_json::json!([]);
        assert!(variant_template("case", &state).1.is_empty());
        state.as_object_mut().unwrap().remove("multipart");
        state["variants"]
            .as_object_mut()
            .unwrap()
            .remove("facing=east,open=true,waterlogged=true");
        assert_eq!(variant_template("case", &state).0, "minecraft:oak_trapdoor");
    }

    #[test]
    #[ignore = "requires an isolated pack at MMT_VARIANT_MODS"]
    fn verify_pack_variant_grids() {
        let mut matched = BTreeMap::new();
        for jar in fs::read_dir(std::env::var_os("MMT_VARIANT_MODS").unwrap()).unwrap() {
            let path = jar.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "jar") {
                continue;
            }
            let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
            let names: Vec<_> = zip
                .file_names()
                .map(|v| v.unwrap().into_owned())
                .filter(|name| {
                    name.starts_with("assets/")
                        && name.contains("/blockstates/")
                        && name.ends_with(".json")
                })
                .collect();
            for name in names {
                let Ok(state) = serde_json::from_reader::<_, Value>(zip.by_name(&name).unwrap())
                else {
                    continue;
                };
                let (template, axes) = variant_template(&name, &state);
                if axes.is_empty() {
                    continue;
                }
                let expected = state["variants"].as_object().unwrap();
                assert_eq!(template, "minecraft:carved_pumpkin");
                let mut actual = vec![BTreeMap::new()];
                for (key, values) in axes
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.values()))
                    .chain([("facing", vec!["north", "south", "east", "west"])])
                {
                    actual = actual
                        .into_iter()
                        .flat_map(|row| {
                            values.iter().map(move |&value| {
                                let mut next = row.clone();
                                next.insert(key, value);
                                next
                            })
                        })
                        .collect();
                }
                let source: BTreeSet<_> = expected
                    .keys()
                    .map(|k| {
                        k.split(',')
                            .map(|p| p.split_once('=').unwrap())
                            .collect::<BTreeMap<_, _>>()
                    })
                    .collect();
                assert_eq!(
                    actual.iter().cloned().collect::<BTreeSet<_>>(),
                    source,
                    "{name}"
                );
                matched.insert(name, actual.len());
            }
        }
        assert!(!matched.is_empty());
        println!(
            "{} blockstate paths, {} exact variant combinations",
            matched.len(),
            matched.values().sum::<usize>()
        );
    }

    fn synthetic_jar(path: &Path) {
        let mut writer =
            zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        let add = |w: &mut zip::ZipWriter<fs::File>, name: &str, body: &str| {
            w.start_file(name, opts).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        };
        add(
            &mut writer,
            "META-INF/neoforge.mods.toml",
            "modLoader = \"javafml\"\nlicense = \"MIT\"\n[[mods]]\nmodId = \"synth\"\nversion = \"1.0\"\ndisplayName = \"Synth\"\n",
        );
        add(
            &mut writer,
            "assets/synth/blockstates/widget.json",
            r#"{"variants":{"":{"model":"synth:block/widget"}}}"#,
        );
        add(
            &mut writer,
            "assets/synth/models/block/widget.json",
            r#"{"parent":"block/cube_all","textures":{"all":"synth:block/widget"}}"#,
        );
        add(
            &mut writer,
            "assets/synth/models/item/widget.json",
            r#"{"parent":"synth:block/widget"}"#,
        );
        add(
            &mut writer,
            "assets/synth/models/item/gem.json",
            r#"{"parent":"item/generated","textures":{"layer0":"synth:item/gem"}}"#,
        );
        add(
            &mut writer,
            "data/synth/recipe/widget.json",
            r#"{"type":"minecraft:crafting_shaped","pattern":["I"],"key":{"I":{"item":"minecraft:iron_ingot"}},"result":{"id":"synth:widget"}}"#,
        );
        add(
            &mut writer,
            "data/synth/tags/block/widgets.json",
            r#"{"values":["synth:widget"]}"#,
        );
        writer.finish().unwrap();
    }

    #[test]
    fn execution_filters_unregistered_models_without_publishing_partial_content() {
        let path = std::env::temp_dir().join(format!("registration-{}.jar", std::process::id()));
        synthetic_jar(&path);
        let jar = JarRef::from_path(&path).unwrap();
        let mut content = [PerJarContentMod::mount(jar, None, "1.21.1").unwrap()];
        let owners = BTreeSet::from(["synth".to_owned()]);
        let block = ("minecraft:block".to_owned(), "synth:widget".to_owned());
        let missing = ("minecraft:item".to_owned(), "synth:absent".to_owned());
        let bad = [block.clone(), missing];
        assert!(crate::registrations::apply(&mut content, &owners, &bad).is_err());
        assert_eq!(content[0].item_ids(), ["synth:gem", "synth:widget"]);
        crate::registrations::apply(&mut content, &owners, &[block]).unwrap();
        assert_eq!(content[0].block_ids(), ["synth:widget"]);
        assert!(content[0].item_ids().is_empty());
        crate::registrations::apply(&mut content, &owners, &[]).unwrap();
        assert!(content[0].block_ids().is_empty());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn registered_artwork_tracks_enabled_items_and_preserves_input() {
        let dir = std::env::temp_dir().join(format!("java-art-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("synth.jar");
        synthetic_jar(&path);
        let jar = PerJarContentMod::mount(JarRef::from_path(&path).unwrap(), None, "1.21.1").unwrap();
        let before = fs::read(&path).unwrap();
        let layer = |gem| {
            let mut content = horizon_mod_package::content::Content::declared("synth");
            content.blocks = jar.blocks.clone();
            if gem {
                content.items = jar.items.clone();
            }
            crate::artwork::attach(&dir, std::slice::from_ref(&jar), "synth", &mut content).unwrap();
            assert_eq!(content.blocks[0].id, "synth:widget");
            assert!(!content.files.iter().any(|p| p.starts_with("data/")));
            let read = |name| serde_json::from_slice::<Value>(&content.file(name).unwrap()).unwrap();
            assert_eq!(read("assets/synth/items/widget.json")["model"]["model"], "synth:item/widget");
            assert_eq!(read("assets/synth/models/item/widget.json")["parent"], "synth:block/widget");
            assert_eq!(read("assets/synth/models/block/widget.json")["textures"]["all"], "synth:block/widget");
            assert_eq!(content.file("assets/synth/items/gem.json").is_ok(), gem);
            content.source().to_owned()
        };
        let full = layer(true);
        assert_eq!(full, layer(true));
        assert_ne!(full, layer(false));
        assert_eq!(before, fs::read(&path).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mounts_a_synthetic_jar_per_jar_with_quad_parity() {
        let dir = std::env::temp_dir()
            .join(format!("mcclient-perjar-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar_path = dir.join("synth-neoforge-1.21.1-1.0.jar");
        synthetic_jar(&jar_path);

        let jar_ref = JarRef::from_path(&jar_path).unwrap();
        assert_eq!(jar_ref.sha256_hex.len(), 64);
        let mounted = PerJarContentMod::mount(jar_ref, None, "1.21.1").unwrap();
        assert_eq!(mounted.info.mod_id, "synth");
        assert_eq!(mounted.block_ids(), ["synth:widget"]);
        // Block item rides the block; the gem is the standalone item.
        assert_eq!(mounted.item_ids(), ["synth:gem", "synth:widget"]);
        assert_eq!(mounted.items.len(), 1);
        assert_eq!(mounted.items[0].id, "synth:gem");
        assert_eq!(mounted.recipes.len(), 1);
        assert_eq!(mounted.recipes[0].output_item, "synth:widget");
        assert!(mounted.tags.values().flatten().any(|v| v == "synth:widget"));
        assert_eq!(mounted.baked_blocks.len(), 1);
        let baked = &mounted.baked_blocks[0];
        assert_eq!(baked.quads.len(), 6, "{baked:?}");
        assert!(baked.parity.parity_ok, "{baked:?}");
        assert_eq!(mounted.baked_block_ids(), ["synth:widget"]);

        let out = dir.join("out");
        write_oracle_outputs(std::slice::from_ref(&mounted), &out).unwrap();
        let registry: Value =
            serde_json::from_str(&fs::read_to_string(out.join("registry.json")).unwrap()).unwrap();
        assert_eq!(registry["blocks"], serde_json::json!(["synth:widget"]));
        assert_eq!(
            registry["items"],
            serde_json::json!(["synth:gem", "synth:widget"])
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Live Tier-1 scan: mounts the three real ATM10 jars per-jar, asserts
    /// structural counts, quad parity and the mmt bridge, then writes
    /// `.tmp/w1-1-out/{registry,models}.json` for `oracle-diff.ts`.
    /// Skips cleanly where the CurseForge instance is absent.
    #[test]
    fn tier1_atm10_jars_mount_with_quad_parity_and_write_oracle_outputs() {
        let jar_names = [
            "elevatorid-neoforge-1.21.1-1.11.4.jar",
            "pipez-neoforge-1.21.1-1.2.31.jar",
            "torchmaster-neoforge-1.21.1-21.1.13.jar",
        ];
        // Live instance first; staged copies under `.tmp/tier1-jars/` (the
        // compute-routed Linux runs cannot see the CurseForge tree).
        let curseforge_buf = std::env::var_os("HORIZON_MMT_TIER1_MODS")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    std::env::var_os("USERPROFILE")
                        .or_else(|| std::env::var_os("HOME"))
                        .unwrap_or_default(),
                )
                .join("curseforge/minecraft/Instances/All the Mods 10 - ATM10/mods")
            });
        let curseforge = curseforge_buf.as_path();
        let staged = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/tier1-jars");
        let mods_dir = if jar_names.iter().all(|n| curseforge.join(n).is_file()) {
            curseforge
        } else if jar_names.iter().all(|n| staged.join(n).is_file()) {
            staged.as_path()
        } else {
            eprintln!("tier-1 jars absent; skipping live scan");
            return;
        };
        let snapshot = horizon_mmt::load_client_layer(None).expect("load live mmt layer");
        let jars: Vec<JarRef> = jar_names
            .iter()
            .map(|n| JarRef::from_path(&mods_dir.join(n)).unwrap())
            .collect();
        let mods = mount_pack(jars, Some(&snapshot), "1.21.1").expect("mount tier-1 jars");
        assert_eq!(mods.len(), 3, "one ContentMod per jar, never merged");
        for m in &mods {
            eprintln!(
                "{} blocks={} items={} recipes={} upgraded={} tags={} quads={} classes={} route_hops={} legacy_hops={}",
                m.jar.file_name,
                m.block_ids().len(),
                m.item_ids().len(),
                m.recipes.len(),
                m.recipes_upgraded_to_26_3,
                m.tags.len(),
                m.total_quads(),
                m.code.classes,
                m.bridge.as_ref().map(|b| b.route.len()).unwrap_or(0),
                m.bridge
                    .as_ref()
                    .map(|b| b.legacy_route_hops_1_7_10_to_26_3)
                    .unwrap_or(0),
            );
            for b in &m.baked_blocks {
                assert!(
                    b.parity.parity_ok,
                    "{} {} divergences: {:?}",
                    m.jar.file_name,
                    b.block_id,
                    b.parity.divergences
                );
            }
            let bridge = m.bridge.as_ref().expect("mmt bridge recorded");
            assert!(!bridge.route.is_empty(), "1.21.1 -> 26.3 route via mmt");
            assert!(
                bridge.legacy_route_hops_1_7_10_to_26_3 > 0,
                "1.7.10 -> 26.3 legacy route via mmt"
            );
        }
        let blocks: Vec<String> = mods.iter().flat_map(|m| m.block_ids()).collect();
        let items: Vec<String> = mods.iter().flat_map(|m| m.item_ids()).collect();
        let models: Vec<String> = mods.iter().flat_map(|m| m.baked_block_ids()).collect();
        assert_eq!(blocks.len(), 25, "tier-1 blocks: {blocks:?}");
        assert_eq!(items.len(), 32, "tier-1 items: {items:?}");
        assert_eq!(models.len(), 25, "tier-1 baked models: {models:?}");

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/w1-1-out");
        write_oracle_outputs(&mods, &root).expect("write oracle outputs");
        eprintln!("wrote {}", root.display());
    }
}
