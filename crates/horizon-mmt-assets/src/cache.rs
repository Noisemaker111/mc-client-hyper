//! Content-addressed baked asset cache keyed by `(pack_sha256, mmt_fingerprint, mc_version, loader)`.
//! Warm launches verify the single cache key and stream pre-baked data straight from disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use horizon_assets::zip::Zip;
use horizon_mmt::{MmtSnapshot, client_cache_key, sha256};
use serde::{Deserialize, Serialize};

use crate::atlas::{AtlasPlan, SpriteSpec};
use crate::model::{BakedModel, RawModelJson, bake_model};
use crate::recipes::{BakedRecipeEntry, RecipeIndex};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BakedPackBundle {
    pub cache_key: String,
    pub mmt_fingerprint: String,
    pub mc_version: String,
    pub loader: String,
    pub mod_jar_count: usize,
    pub models: Vec<BakedModel>,
    pub atlas: AtlasPlan,
    pub recipes: RecipeIndex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackBakeStats {
    pub cache_hit: bool,
    pub cache_key_short: String,
    pub mmt_fingerprint_short: String,
    pub mod_jar_count: usize,
    pub baked_models: usize,
    pub baked_quads: usize,
    pub atlas_width: u16,
    pub atlas_height: u16,
    pub recipe_count: usize,
    pub elapsed_us: u64,
    pub cache_file_bytes: u64,
}

pub struct BakeOutcome {
    pub bundle: BakedPackBundle,
    pub stats: PackBakeStats,
}

pub struct PackAssetCache {
    cache_dir: PathBuf,
}

impl PackAssetCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    pub fn cache_path_for_key(&self, cache_key: &str) -> PathBuf {
        self.cache_dir.join(format!("pack-{cache_key}.json"))
    }

    /// Hash a modpack directory read-only (`mods/*.jar`, `assets/**/*.json`) without mutating
    /// a single byte inside `pack_dir`, then return either a warm disk cache hit or perform a
    /// cold bake and persist it atomically.
    pub fn load_or_bake_pack(
        &self,
        snapshot: &MmtSnapshot,
        pack_dir: &Path,
        mc_version: &str,
        loader: &str,
    ) -> Result<BakeOutcome, String> {
        let start = Instant::now();
        let (pack_sha256, mod_jar_count, raw_models, sprites, recipes) = scan_pack_read_only(pack_dir)?;
        let cache_key = client_cache_key(snapshot, &pack_sha256, mc_version, loader);
        let cache_path = self.cache_path_for_key(&cache_key);

        if cache_path.is_file() {
            let raw = fs::read(&cache_path)
                .map_err(|e| format!("failed reading cache {}: {e}", cache_path.display()))?;
            let bundle: BakedPackBundle = serde_json::from_slice(&raw)
                .map_err(|e| format!("corrupt cache {}: {e}", cache_path.display()))?;
            if bundle.cache_key == cache_key
                && bundle.mmt_fingerprint == snapshot.fingerprint.sha256_hex
            {
                let quads = bundle.models.iter().map(|m| m.quads.len()).sum();
                let stats = PackBakeStats {
                    cache_hit: true,
                    cache_key_short: cache_key[..16].to_string(),
                    mmt_fingerprint_short: snapshot.fingerprint.sha256_hex[..16].to_string(),
                    mod_jar_count: bundle.mod_jar_count,
                    baked_models: bundle.models.len(),
                    baked_quads: quads,
                    atlas_width: bundle.atlas.atlas_width,
                    atlas_height: bundle.atlas.atlas_height,
                    recipe_count: bundle.recipes.len(),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    cache_file_bytes: raw.len() as u64,
                };
                return Ok(BakeOutcome { bundle, stats });
            }
        }

        // Cold bake path: bake concrete models (skip abstract parent templates with unresolved `#` vars),
        // shelf-pack atlas, index recipes, and persist atomically.
        let mut baked_models = Vec::new();
        for model_id in raw_models.keys() {
            if let Ok(m) = bake_model(model_id, &raw_models)
                && !m.quads.is_empty()
                && m.quads.iter().all(|q| !q.texture_id.starts_with('#'))
            {
                baked_models.push(m);
            }
        }
        let atlas = AtlasPlan::pack(sprites, 4096)?;
        let recipe_index = RecipeIndex::from_entries(recipes);

        let bundle = BakedPackBundle {
            cache_key: cache_key.clone(),
            mmt_fingerprint: snapshot.fingerprint.sha256_hex.clone(),
            mc_version: mc_version.to_string(),
            loader: loader.to_string(),
            mod_jar_count,
            models: baked_models,
            atlas,
            recipes: recipe_index,
        };

        fs::create_dir_all(&self.cache_dir)
            .map_err(|e| format!("failed creating cache dir {}: {e}", self.cache_dir.display()))?;
        let encoded = serde_json::to_vec(&bundle)
            .map_err(|e| format!("failed serializing baked bundle: {e}"))?;
        let tmp_path = cache_path.with_extension("tmp");
        fs::write(&tmp_path, &encoded)
            .map_err(|e| format!("failed writing cache tmp {}: {e}", tmp_path.display()))?;
        fs::rename(&tmp_path, &cache_path)
            .map_err(|e| format!("failed committing cache {}: {e}", cache_path.display()))?;

        let quads = bundle.models.iter().map(|m| m.quads.len()).sum();
        let stats = PackBakeStats {
            cache_hit: false,
            cache_key_short: cache_key[..16].to_string(),
            mmt_fingerprint_short: snapshot.fingerprint.sha256_hex[..16].to_string(),
            mod_jar_count: bundle.mod_jar_count,
            baked_models: bundle.models.len(),
            baked_quads: quads,
            atlas_width: bundle.atlas.atlas_width,
            atlas_height: bundle.atlas.atlas_height,
            recipe_count: bundle.recipes.len(),
            elapsed_us: start.elapsed().as_micros() as u64,
            cache_file_bytes: encoded.len() as u64,
        };

        Ok(BakeOutcome { bundle, stats })
    }
}

type PackScan = (
    String,
    usize,
    BTreeMap<String, RawModelJson>,
    Vec<SpriteSpec>,
    Vec<BakedRecipeEntry>,
);

fn scan_pack_read_only(pack_dir: &Path) -> Result<PackScan, String> {
    if !pack_dir.is_dir() {
        return Err(format!("pack dir does not exist: {}", pack_dir.display()));
    }

    let mut hasher = sha256::Sha256::new();
    // Older caches hashed jar files but never read the resources inside them.
    hasher.update(b"pack-jar-resources-v1");
    let mut raw_models = BTreeMap::new();
    let mut recipes = BTreeMap::new();
    let mut mod_jar_count = 0usize;

    // Hash mod jars deterministically (sorted by filename).
    let mods_dir = pack_dir.join("mods");
    if mods_dir.is_dir() {
        let mut jars = collect_files(&mods_dir, "jar")?;
        jars.sort();
        mod_jar_count = jars.len();
        for jar in jars {
            let name = jar.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            hasher.update(b"jar:");
            hasher.update(name.as_bytes());
            hasher.update(b"\0");
            let bytes = fs::read(&jar).map_err(|e| format!("read {}: {e}", jar.display()))?;
            hasher.update(&bytes);
            hasher.update(b"\0");
            let Ok(zip) = Zip::from_bytes(bytes) else {
                eprintln!("Ignoring unreadable resource archive {}", jar.display());
                continue;
            };
            for entry in zip.names().filter(|entry| entry.ends_with(".json")) {
                if let Some(id) = entry.strip_prefix("assets/").and_then(rel_to_model_id) {
                    let bytes = zip.read_limited(entry, 16 << 20).map_err(|e| format!("{name} {entry}: {e}"))?;
                    if let Ok(model) = serde_json::from_slice(&bytes) {
                        raw_models.insert(id, model);
                    }
                } else if let Some(id) = entry.strip_prefix("data/").and_then(recipe_id) {
                    let bytes = zip.read_limited(entry, 16 << 20).map_err(|e| format!("{name} {entry}: {e}"))?;
                    if let Some(recipe) = recipe_entry(&id, &bytes) {
                        recipes.insert(id, recipe);
                    }
                }
            }
        }
    }

    // Load loose model JSON files under assets/<ns>/models/*.json if present.
    let mut sprites: Vec<SpriteSpec> = Vec::new();

    let assets_dir = pack_dir.join("assets");
    if assets_dir.is_dir() {
        let mut jsons = collect_files(&assets_dir, "json")?;
        jsons.sort();
        for path in jsons {
            let rel = path
                .strip_prefix(&assets_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            hasher.update(b"asset:");
            hasher.update(rel.as_bytes());
            hasher.update(b"\0");
            hasher.update(&bytes);
            hasher.update(b"\0");

            if let Some(model_id) = rel_to_model_id(&rel)
                && let Ok(parsed) = serde_json::from_slice::<RawModelJson>(&bytes)
            {
                raw_models.insert(model_id, parsed);
            }
        }
    }

    // Load recipe JSONs under data/<ns>/recipe/*.json or recipes/*.json if present.
    let data_dir = pack_dir.join("data");
    if data_dir.is_dir() {
        let mut jsons = collect_files(&data_dir, "json")?;
        jsons.sort();
        for path in jsons {
            let rel = path
                .strip_prefix(&data_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            hasher.update(b"data:");
            hasher.update(rel.as_bytes());
            hasher.update(b"\0");
            hasher.update(&bytes);
            hasher.update(b"\0");

            if let Some(id) = recipe_id(&rel)
                && let Some(recipe) = recipe_entry(&id, &bytes)
            {
                recipes.insert(id, recipe);
            }
        }
    }

    for (id, json) in crate::per_jar::VANILLA_PARENT_MODELS {
        raw_models.entry((*id).to_string()).or_insert_with(|| {
            serde_json::from_str(json).expect("built-in vanilla parent parses")
        });
    }
    for raw in raw_models.values_mut() {
        if let Some(parent) = &mut raw.parent {
            *parent = crate::per_jar::normalize_id(parent);
        }
        for tex in raw.textures.values().filter(|t| !t.starts_with('#')) {
            sprites.push(SpriteSpec { id: tex.clone(), width: 16, height: 16 });
        }
    }

    // Deduplicate sprites by id so atlas packing is deterministic.
    sprites.sort_by(|a, b| a.id.cmp(&b.id));
    sprites.dedup_by(|a, b| a.id == b.id);

    Ok((hasher.finalize_hex(), mod_jar_count, raw_models, sprites, recipes.into_values().collect()))
}

fn recipe_id(rel: &str) -> Option<String> {
    let mut parts = rel.splitn(3, '/');
    let namespace = parts.next()?;
    if !matches!(parts.next()?, "recipe" | "recipes") { return None; }
    Some(format!("{namespace}:{}", parts.next()?.strip_suffix(".json")?))
}

fn recipe_entry(id: &str, bytes: &[u8]) -> Option<BakedRecipeEntry> {
    use serde_json::Value;
    fn collect(value: &Value, inputs: &mut Vec<String>) {
        match value {
            Value::String(s) => inputs.push(s.clone()),
            Value::Array(values) => {
                for v in values { collect(v, inputs); }
            }
            Value::Object(map) => {
                if let Some(item) = map.get("item").and_then(Value::as_str) {
                    inputs.push(item.to_string());
                } else if let Some(tag) = map.get("tag").and_then(Value::as_str) {
                    inputs.push(format!("#{tag}"));
                }
            }
            _ => {}
        }
    }
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let result = value.get("result")?;
    let output = result.as_str().or_else(|| result.get("id").or_else(|| result.get("item"))?.as_str())?;
    let mut inputs = Vec::new();
    if let Some(key) = value.get("key").and_then(Value::as_object) {
        for ingredient in key.values() { collect(ingredient, &mut inputs); }
    }
    for field in ["ingredients", "ingredient", "base", "addition", "template"] {
        if let Some(ingredient) = value.get(field) { collect(ingredient, &mut inputs); }
    }
    Some(BakedRecipeEntry {
        id: id.to_owned(),
        recipe_type: value.get("type")?.as_str()?.to_owned(),
        output_item: output.to_owned(),
        inputs,
    })
}

fn rel_to_model_id(rel: &str) -> Option<String> {
    let mut parts = rel.splitn(3, '/');
    let ns = parts.next()?;
    let kind = parts.next()?;
    let rest = parts.next()?;
    if kind != "models" {
        return None;
    }
    let stem = rest.strip_suffix(".json")?;
    Some(format!("{ns}:{stem}"))
}

fn collect_files(dir: &Path, ext: &str) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            out.extend(collect_files(&path, ext)?);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_mmt::{MmtRoot, RuntimeSide, load_client_layer};

    #[test]
    fn jar_only_pack_bakes_parent_geometry_and_invalidates_on_removal() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("jar-bake-{}", std::process::id()));
        let pack = base.join("pack");
        let mods = pack.join("mods");
        fs::create_dir_all(&mods).unwrap();
        let path = mods.join("probe.jar");
        let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (entry, value) in [
            ("assets/probe/models/block/panel.json",
             r#"{"parent":"block/cube_all","textures":{"all":"probe:block/tile"}}"#),
            ("data/probe/recipe/nested/panel.json",
             r#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"probe:tile"}],"result":{"id":"probe:panel"}}"#),
            ("data/probe/advancement/ignored.json",
             r#"{"type":"unrelated","result":{"id":"probe:panel"}}"#),
        ] {
            writer.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(value.as_bytes()).unwrap();
        }
        drop(writer.finish().unwrap());
        let snap = load_client_layer(None).unwrap();
        let cache = PackAssetCache::new(base.join("cache"));
        let bake = || cache.load_or_bake_pack(&snap, &pack, "1.21.1", "neoforge").unwrap();
        let cold = bake();
        let model = cold.bundle.models.iter().find(|m| m.id == "probe:block/panel").unwrap();
        assert_eq!(model.quads.len(), 6);
        assert!(model.quads.iter().all(|q| q.texture_id == "probe:block/tile"));
        let found = cold.bundle.recipes.find_by_output("probe:panel");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "probe:nested/panel");
        assert_eq!(found[0].inputs, ["probe:tile"]);
        let warm = bake();
        assert!(warm.stats.cache_hit);
        assert_eq!(warm.bundle, cold.bundle);
        fs::remove_file(path).unwrap();
        let removed = bake();
        assert_ne!(removed.bundle.cache_key, cold.bundle.cache_key);
        assert!(removed.bundle.recipes.is_empty());
        assert!(removed.bundle.models.iter().all(|m| m.id != "probe:block/panel"));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn cold_bake_then_warm_hit_then_invalidation_on_mmt_update() {
        let base = std::env::temp_dir().join(format!("mcclient-assets-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let pack = base.join("pack");
        let cache_dir = base.join("cache");
        fs::create_dir_all(pack.join("mods")).unwrap();
        fs::create_dir_all(pack.join("assets/minecraft/models/block")).unwrap();
        fs::create_dir_all(pack.join("data/minecraft/recipe")).unwrap();

        fs::write(pack.join("mods/example.jar"), b"fake-mod-jar-bytes").unwrap();
        fs::write(
            pack.join("assets/minecraft/models/block/cube_all.json"),
            r##"{"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##,
        )
        .unwrap();
        fs::write(
            pack.join("assets/minecraft/models/block/stone.json"),
            r#"{"parent":"minecraft:block/cube_all","textures":{"all":"minecraft:block/stone"}}"#,
        )
        .unwrap();
        fs::write(
            pack.join("data/minecraft/recipe/chest.json"),
            r#"{"type":"minecraft:crafting_shaped","result":{"id":"minecraft:chest"}}"#,
        )
        .unwrap();

        let snap = load_client_layer(None).expect("load upstream mmt");
        let cache = PackAssetCache::new(cache_dir.clone());

        let cold = cache.load_or_bake_pack(&snap, &pack, "1.21.1", "neoforge").unwrap();
        assert!(!cold.stats.cache_hit);
        assert_eq!(cold.stats.mod_jar_count, 1);
        assert_eq!(cold.stats.baked_models, 1);
        assert_eq!(cold.stats.recipe_count, 1);

        let warm = cache.load_or_bake_pack(&snap, &pack, "1.21.1", "neoforge").unwrap();
        assert!(warm.stats.cache_hit);
        assert_eq!(warm.bundle, cold.bundle);

        // Simulate upstream modding-accelerator update -> cache must miss and re-bake automatically!
        let mmt_copy = base.join("mmt-copy");
        let real = MmtRoot::discover(None).unwrap();
        fs::create_dir_all(mmt_copy.join("knowledge")).unwrap();
        fs::create_dir_all(mmt_copy.join("coverage/changes")).unwrap();
        for f in [
            "loaders.json",
            "fixes.json",
            "renames.json",
            "structural.json",
            "perf-patterns.json",
            "pack-fixes.json",
        ] {
            fs::copy(real.knowledge_dir().join(f), mmt_copy.join("knowledge").join(f)).unwrap();
        }
        for f in ["versions.json", "index.json", "1.21__1.21.1.json"] {
            fs::copy(real.changes_dir().join(f), mmt_copy.join("coverage/changes").join(f)).unwrap();
        }
        let s1 = MmtSnapshot::load(MmtRoot::discover(Some(&mmt_copy)).unwrap(), RuntimeSide::Client).unwrap();
        let r1 = cache.load_or_bake_pack(&s1, &pack, "1.21.1", "neoforge").unwrap();
        assert!(!r1.stats.cache_hit);

        let mut renames = fs::read_to_string(mmt_copy.join("knowledge/renames.json")).unwrap();
        renames.push('\n');
        fs::write(mmt_copy.join("knowledge/renames.json"), renames).unwrap();

        let s2 = MmtSnapshot::load(MmtRoot::discover(Some(&mmt_copy)).unwrap(), RuntimeSide::Client).unwrap();
        let r2 = cache.load_or_bake_pack(&s2, &pack, "1.21.1", "neoforge").unwrap();
        assert!(!r2.stats.cache_hit, "MMT update must invalidate client baked cache");
        assert_ne!(r1.bundle.cache_key, r2.bundle.cache_key);

        let _ = fs::remove_dir_all(&base);
    }
}
