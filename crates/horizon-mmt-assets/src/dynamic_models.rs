//! Dynamic/multipart/OBJ/CTM/fluid model extraction and baking (Wave 3-2).
//!
//! General structural extraction only — zero hardcoded mod names. Everything
//! is keyed off universal NeoForge/Minecraft resource shapes:
//!
//! * **Multipart blockstates**: `assets/<ns>/blockstates/*.json` with a
//!   `multipart` list; each part's `when` condition (properties, `OR`, `AND`,
//!   `|` alternatives, `!` negation — as decoded by
//!   `horizon_assets::blockstate`) selects the parts applying to a property
//!   assignment, and the baked quad set is the exact union of those parts'
//!   models. Representative states are derived from the conditions (one per
//!   part plus the unconditional state), so every distinct combined set a
//!   block can show is baked once.
//! * **NeoForge custom model loaders**: `neoforge:obj`, `neoforge:composite`,
//!   `neoforge:elements`, `neoforge:fluid_container` and
//!   `neoforge:separate_transforms` (the last two are item-model `type`s).
//!   OBJ/composite/elements geometry is cross-checked against
//!   `horizon-assets` (`ModelLibrary` + `bake_block_model`, and
//!   `horizon_assets::obj` directly for OBJ files).
//! * **Connected textures**: CTM/Athena/Fusion metadata in
//!   `assets/<ns>/textures/**/*.png.mcmeta` (`ctm`/`athena`/`fusion` keys)
//!   and `assets/<ns>/ctm/**` (`.json` / `.properties`).
//! * **Fluid visuals**: `still_texture` / `flowing_texture` /
//!   `overlay_texture` / `tint_color` / `luminosity` (plus `textures.still`
//!   style nesting and `tint`/`color`/`luminance` aliases) from JSON under
//!   `data/<ns>/**/fluid*.json` and any `data/**` JSON carrying both a still
//!   and a flowing texture.
//!
//! Quad parity mirrors `per_jar`: horizon-assets and this crate's own baker
//! must agree on quad count and resolved texture/sprite multiset (and facing
//! multiset when no blockstate rotation applies).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use horizon_assets::bake::{BlockModelTransform, bake_block_model};
use horizon_assets::blockstate::{BlockStateDefinition, Condition, Term, VariantSet};
use horizon_assets::model::CuboidModel;
use horizon_assets::obj::{MtlTexture, parse_mtl, parse_obj};
use horizon_assets::resolve::{AssetReader, ModelLibrary};
use horizon_assets::zip::Zip;
use serde::Serialize;
use serde_json::Value;

use crate::model::{BakedQuad, FaceDir, RawModelJson, bake_model};

fn normalize_id(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

fn face_dir_name(dir: FaceDir) -> &'static str {
    match dir {
        FaceDir::Down => "down",
        FaceDir::Up => "up",
        FaceDir::North => "north",
        FaceDir::South => "south",
        FaceDir::West => "west",
        FaceDir::East => "east",
    }
}

// ------------------------------------------------------------ multipart states

/// One variant selected for a block state, with its blockstate rotation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectedVariant {
    pub model_id: String,
    /// Quarter turns `[x, y, z]`.
    pub rotations: [u8; 3],
    pub uv_lock: bool,
    /// Index of the multipart part (or `usize::MAX` for a `variants` entry).
    pub part_index: usize,
}

fn variants_of(set: &VariantSet) -> Vec<&horizon_assets::blockstate::Variant> {
    match set {
        VariantSet::Single(v) => vec![v],
        VariantSet::Weighted(w) => w.iter().map(|(v, _)| v).collect(),
    }
}

/// Whether every term test passes for `actual` (`None` = property absent).
fn term_matches(actual: Option<&String>, terms: &[Term]) -> bool {
    let Some(actual) = actual else { return false };
    terms.iter().any(|t| {
        if t.negated {
            actual != &t.value
        } else {
            actual == &t.value
        }
    })
}

/// Evaluates a multipart `when` condition against a property assignment.
/// `None` (unconditional part) always matches.
pub fn condition_matches(condition: Option<&Condition>, properties: &BTreeMap<String, String>) -> bool {
    match condition {
        None => true,
        Some(Condition::Or(parts)) => parts.iter().any(|c| condition_matches(Some(c), properties)),
        Some(Condition::And(parts)) => parts.iter().all(|c| condition_matches(Some(c), properties)),
        Some(Condition::Properties(tests)) => tests
            .iter()
            .all(|(prop, terms)| term_matches(properties.get(prop), terms)),
    }
}

/// Parses a `variants` key (`"facing=north,half=upper"`, `""` = any state).
fn variant_key_matches(key: &str, properties: &BTreeMap<String, String>) -> bool {
    if key.is_empty() {
        return true;
    }
    key.split(',').all(|pair| {
        let Some((prop, value)) = pair.split_once('=') else { return false };
        properties.get(prop).map(|v| v == value).unwrap_or(false)
    })
}

/// The exact set of variants a block state binds: for multipart, every part
/// whose `when` condition matches (weighted variants contribute each entry
/// once — the frame-time pick is random in vanilla, so the baked union keeps
/// all of them); for variants, every entry whose key matches.
pub fn selected_variants(def: &BlockStateDefinition, properties: &BTreeMap<String, String>) -> Vec<SelectedVariant> {
    let mut out = Vec::new();
    if let Some(parts) = &def.multipart {
        for (index, selector) in parts.iter().enumerate() {
            if condition_matches(selector.condition.as_ref(), properties) {
                for v in variants_of(&selector.variant) {
                    out.push(SelectedVariant {
                        model_id: normalize_id(&v.model),
                        rotations: v.rotations,
                        uv_lock: v.uv_lock,
                        part_index: index,
                    });
                }
            }
        }
    }
    if let Some(variants) = &def.variants {
        for (key, set) in variants {
            if variant_key_matches(key, properties) {
                for v in variants_of(set) {
                    out.push(SelectedVariant {
                        model_id: normalize_id(&v.model),
                        rotations: v.rotations,
                        uv_lock: v.uv_lock,
                        part_index: usize::MAX,
                    });
                }
            }
        }
    }
    out
}

/// A representative property assignment satisfying `condition` (first
/// non-negated term per property; first branch of `OR`), for state enumeration.
fn representative_props(condition: &Condition, props: &mut BTreeMap<String, String>) -> bool {
    match condition {
        Condition::Or(parts) => parts.first().is_some_and(|c| representative_props(c, props)),
        Condition::And(parts) => {
            let mut ok = true;
            for part in parts {
                ok &= representative_props(part, props);
            }
            ok
        }
        Condition::Properties(tests) => {
            let mut ok = true;
            for (prop, terms) in tests {
                match terms.iter().find(|t| !t.negated) {
                    Some(term) => {
                        props.entry(prop.clone()).or_insert_with(|| term.value.clone());
                    }
                    None => ok = false,
                }
            }
            ok
        }
    }
}

/// Distinct representative states of a definition: the unconditional (empty)
/// state plus one satisfying state per conditional part. A multipart block's
/// combined quad set only changes at these assignments.
pub fn representative_states(def: &BlockStateDefinition) -> Vec<BTreeMap<String, String>> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut states: Vec<BTreeMap<String, String>> = Vec::new();
    let mut push = |props: BTreeMap<String, String>| {
        let signature = props.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",");
        if seen.insert(signature) {
            states.push(props);
        }
    };
    push(BTreeMap::new());
    if let Some(parts) = &def.multipart {
        for part in parts {
            if let Some(condition) = &part.condition {
                let mut props = BTreeMap::new();
                if representative_props(condition, &mut props) {
                    push(props);
                }
            }
        }
    }
    if let Some(variants) = &def.variants {
        for (key, _) in variants {
            let mut props = BTreeMap::new();
            if !key.is_empty() {
                for pair in key.split(',') {
                    if let Some((k, v)) = pair.split_once('=') {
                        props.insert(k.to_string(), v.to_string());
                    }
                }
            }
            push(props);
        }
    }
    states
}

// ------------------------------------------------------------------- parity

fn compare_parity(
    horizon_sprites: &[String],
    horizon_facings: &[String],
    local_textures: &[String],
    local_facings: &[String],
    compare_facings: bool,
) -> Vec<String> {
    let mut divergences = Vec::new();
    let mut h = horizon_sprites.to_vec();
    let mut l = local_textures.to_vec();
    h.sort();
    l.sort();
    if h != l {
        divergences.push(format!("sprites differ: horizon={h:?} local={l:?}"));
    }
    if compare_facings {
        let mut hf = horizon_facings.to_vec();
        let mut lf = local_facings.to_vec();
        hf.sort();
        lf.sort();
        if hf != lf {
            divergences.push(format!("facings differ: horizon={hf:?} local={lf:?}"));
        }
    }
    divergences
}

/// Baked geometry for one concrete block state (exact combined quad set).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MultipartBake {
    pub block_id: String,
    pub properties: BTreeMap<String, String>,
    pub selected: Vec<SelectedVariant>,
    pub model_ids: Vec<String>,
    pub quads: Vec<BakedQuad>,
    pub horizon_quad_count: usize,
    pub parity_ok: bool,
    pub divergences: Vec<String>,
}

/// Bakes one concrete state: unions the local quads of every selected model
/// and cross-checks count/sprites (and facings for unrotated variants)
/// against `horizon-assets`.
pub fn bake_multipart_state(
    block_id: &str,
    properties: &BTreeMap<String, String>,
    def: &BlockStateDefinition,
    library: &ModelLibrary,
    raw_models: &BTreeMap<String, RawModelJson>,
) -> MultipartBake {
    let selected = selected_variants(def, properties);
    let mut model_ids: Vec<String> = Vec::new();
    let mut quads: Vec<BakedQuad> = Vec::new();
    let mut divergences: Vec<String> = Vec::new();
    let (mut horizon_total, mut compare_facings) = (0usize, true);
    let mut horizon_sprites: Vec<String> = Vec::new();
    let mut horizon_facings: Vec<String> = Vec::new();
    let mut local_textures: Vec<String> = Vec::new();
    let mut local_facings: Vec<String> = Vec::new();

    for variant in &selected {
        if !model_ids.contains(&variant.model_id) {
            model_ids.push(variant.model_id.clone());
        }
        match library.resolve(&variant.model_id) {
            Ok(resolved) => match bake_block_model(&resolved, BlockModelTransform::new(variant.rotations, variant.uv_lock)) {
                Ok(hq) => {
                    horizon_total += hq.len();
                    for q in &hq {
                        horizon_sprites.push(normalize_id(&q.material.sprite));
                        horizon_facings.push(q.facing.name().to_string());
                    }
                    if variant.rotations != [0; 3] {
                        compare_facings = false;
                    }
                }
                Err(e) => divergences.push(format!("{}: horizon bake: {e}", variant.model_id)),
            },
            Err(e) => divergences.push(format!("{}: horizon resolve: {e}", variant.model_id)),
        }
        match bake_model(&variant.model_id, raw_models) {
            Ok(local) => {
                for q in &local.quads {
                    local_textures.push(normalize_id(&q.texture_id));
                    local_facings.push(face_dir_name(q.dir).to_string());
                }
                quads.extend(local.quads);
            }
            Err(e) => divergences.push(format!("{}: local bake: {e}", variant.model_id)),
        }
    }
    for model_id in &model_ids {
        if !library.resolves(model_id) && !raw_models.contains_key(model_id) {
            divergences.push(format!("{model_id}: referenced model absent from jar"));
        }
    }
    divergences.extend(compare_parity(&horizon_sprites, &horizon_facings, &local_textures, &local_facings, compare_facings));
    // A weighted variant contributes every entry locally; horizon bakes the
    // same entries above, so counts must match too.
    if horizon_total != quads.len() && divergences.iter().all(|d| !d.contains("differ")) {
        divergences.push(format!("quad counts differ: horizon={horizon_total} local={}", quads.len()));
    }

    MultipartBake {
        block_id: block_id.to_string(),
        properties: properties.clone(),
        selected,
        model_ids,
        quads,
        horizon_quad_count: horizon_total,
        parity_ok: divergences.is_empty(),
        divergences,
    }
}

// --------------------------------------------------------------- loader kinds

/// Structural NeoForge loader kinds (block-model `loader:` and item-model `type:`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum LoaderKind {
    Obj,
    Composite,
    Elements,
    FluidContainer,
    SeparateTransforms,
    Empty,
    Unknown(String),
}

impl LoaderKind {
    pub fn parse(name: &str) -> Self {
        match name {
            "neoforge:obj" | "forge:obj" => Self::Obj,
            "neoforge:composite" | "forge:composite" => Self::Composite,
            "neoforge:elements" | "forge:elements" => Self::Elements,
            "neoforge:fluid_container" | "forge:fluid_container" => Self::FluidContainer,
            "neoforge:separate_transforms" | "forge:separate_transforms" => Self::SeparateTransforms,
            "neoforge:empty" | "forge:empty" => Self::Empty,
            other => Self::Unknown(other.to_string()),
        }
    }
    pub fn name(&self) -> String {
        match self {
            Self::Obj => "neoforge:obj".into(),
            Self::Composite => "neoforge:composite".into(),
            Self::Elements => "neoforge:elements".into(),
            Self::FluidContainer => "neoforge:fluid_container".into(),
            Self::SeparateTransforms => "neoforge:separate_transforms".into(),
            Self::Empty => "neoforge:empty".into(),
            Self::Unknown(name) => name.clone(),
        }
    }
}

/// `neoforge:fluid_container` item-model spec (`DynamicFluidContainerModel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FluidContainerSpec {
    pub fluid: String,
    pub cover_is_mask: bool,
    pub flip_gas: bool,
    pub apply_fluid_luminosity: bool,
    pub force_opaque_fluid: bool,
    pub base: Option<String>,
    pub fluid_texture: Option<String>,
    pub cover: Option<String>,
    pub particle: Option<String>,
}

/// Direct `horizon_assets::obj` parse of one `neoforge:obj` model, cross-checked
/// against the horizon-assets library bake of the same model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ObjBake {
    pub obj_location: String,
    pub direct_faces: usize,
    pub direct_texture_ids: Vec<String>,
    pub direct_quads: Vec<BakedQuad>,
    pub horizon_quads: usize,
    pub parity_ok: bool,
    pub divergences: Vec<String>,
}

/// One model whose JSON declares a (known or unknown) loader, baked and checked.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoaderModelBake {
    pub model_id: String,
    pub kind: LoaderKind,
    pub referenced_models: Vec<String>,
    pub quads: Vec<BakedQuad>,
    pub horizon_quad_count: usize,
    pub horizon_texture_ids: Vec<String>,
    pub parity_ok: bool,
    pub divergences: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub obj: Option<ObjBake>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fluid_container: Option<FluidContainerSpec>,
}

fn sprite_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(normalize_id)
}

fn parse_fluid_container(value: &Value) -> Option<FluidContainerSpec> {
    let textures = value.get("textures")?;
    let obj = textures.as_object()?;
    let flag = |key: &str, default: bool| value.get(key).and_then(Value::as_bool).unwrap_or(default);
    Some(FluidContainerSpec {
        fluid: value.get("fluid").and_then(Value::as_str).map(normalize_id).unwrap_or_else(|| "minecraft:empty".into()),
        cover_is_mask: flag("cover_is_mask", true),
        flip_gas: flag("flip_gas", false),
        apply_fluid_luminosity: flag("apply_fluid_luminosity", true),
        force_opaque_fluid: flag("force_opaque_fluid", true),
        base: sprite_of(obj.get("base")),
        fluid_texture: sprite_of(obj.get("fluid")),
        cover: sprite_of(obj.get("cover")),
        particle: sprite_of(obj.get("particle")),
    })
}

/// Collects model-id strings under a `separate_transforms` `models` value.
fn collect_transform_models(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            let id = normalize_id(s);
            if !out.contains(&id) {
                out.push(id);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_transform_models(item, out);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_transform_models(item, out);
            }
        }
        _ => {}
    }
}

/// Referenced model ids of a loader payload (composite children parents,
/// separate-transforms submodels, inherited parent).
fn loader_references(kind: &LoaderKind, value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match kind {
        LoaderKind::Composite => {
            if let Some(children) = value.get("children").and_then(Value::as_object) {
                for child in children.values() {
                    if let Some(parent) = child.get("parent").and_then(Value::as_str) {
                        let id = normalize_id(parent);
                        if !out.contains(&id) {
                            out.push(id);
                        }
                    }
                }
            }
        }
        LoaderKind::SeparateTransforms => {
            if let Some(models) = value.get("models") {
                collect_transform_models(models, &mut out);
            }
        }
        _ => {}
    }
    if let Some(parent) = value.get("parent").and_then(Value::as_str) {
        let id = normalize_id(parent);
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

fn facing_of(positions: &[[f32; 3]; 4]) -> FaceDir {
    // horizon-assets facing rule: cardinal direction closest to the normal.
    let a = [positions[1][0] - positions[0][0], positions[1][1] - positions[0][1], positions[1][2] - positions[0][2]];
    let b = [positions[2][0] - positions[0][0], positions[2][1] - positions[0][1], positions[2][2] - positions[0][2]];
    let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dirs = [FaceDir::Down, FaceDir::Up, FaceDir::North, FaceDir::South, FaceDir::West, FaceDir::East];
    let dots = [-n[1], n[1], -n[2], n[2], -n[0], n[0]];
    let mut best = 0.0f32;
    let mut result = FaceDir::Up;
    for (dir, dot) in dirs.into_iter().zip(dots) {
        if dot >= 0.0 && dot > best {
            best = dot;
            result = dir;
        }
    }
    result
}

/// Converts one directly-parsed OBJ face to a local [`BakedQuad`], resolving
/// its MTL texture the way horizon-assets' OBJ baker does.
fn obj_face_quad(face: &horizon_assets::obj::ObjFace, materials: &BTreeMap<String, MtlTexture>, textures: &BTreeMap<String, String>) -> BakedQuad {
    let texture_id = match materials.get(&face.material) {
        Some(MtlTexture::Sprite(sprite)) => normalize_id(sprite),
        Some(MtlTexture::Slot(slot)) => normalize_id(&resolve_texture_ref_textures(textures, &format!("#{slot}"))),
        None => {
            if face.material.is_empty() {
                "minecraft:missingno".to_string()
            } else {
                // No mtl entry: the material name itself is the slot (horizon rule).
                normalize_id(&resolve_texture_ref_textures(textures, &format!("#{}", face.material)))
            }
        }
    };
    let positions = face.vertices.map(|v| v.position);
    let mut from = [f32::MAX; 3];
    let mut to = [f32::MIN; 3];
    for p in positions {
        for i in 0..3 {
            from[i] = from[i].min(p[i]);
            to[i] = to[i].max(p[i]);
        }
    }
    BakedQuad {
        dir: facing_of(&positions),
        from,
        to,
        uv: [face.vertices[0].uv[0], face.vertices[0].uv[1], face.vertices[2].uv[0], face.vertices[2].uv[1]],
        texture_id,
        cull_face: None,
        tint_index: -1,
    }
}

fn resolve_texture_ref_textures(textures: &BTreeMap<String, String>, raw: &str) -> String {
    crate::model::resolve_texture_ref(textures, raw)
}

/// Entry lookup for the horizon-assets `AssetReader` (jar text entries).
struct EntryReader {
    entries: Arc<BTreeMap<String, String>>,
}

impl AssetReader for EntryReader {
    fn read_text(&self, location: &str) -> Option<String> {
        let entry = location_to_entry(location);
        self.entries.get(&entry).cloned()
    }
}

fn location_to_entry(location: &str) -> String {
    let id = normalize_id(location);
    match id.split_once(':') {
        Some((ns, path)) => format!("assets/{ns}/{path}"),
        None => format!("assets/minecraft/{id}"),
    }
}

/// Bakes the direct OBJ parse and cross-checks it with the library bake.
fn bake_obj_direct(
    model_id: &str,
    value: &Value,
    entries: &BTreeMap<String, String>,
    library: &ModelLibrary,
) -> Option<ObjBake> {
    let obj_location_raw = value.get("model").and_then(Value::as_str)?;
    let obj_location = normalize_id(obj_location_raw);
    let text = entries.get(&location_to_entry(&obj_location))?;
    let parsed = parse_obj(text).ok()?;
    let flip_v = value.get("flip_v").and_then(Value::as_bool).unwrap_or(false);
    let _ = flip_v; // direct quads keep authored UVs; horizon applies flip_v in parity compare by texture/count only
    let mtl_location = match value.get("mtl_override").and_then(Value::as_str) {
        Some(mtl) => Some(normalize_id(mtl)),
        None => parsed.mtllib.as_deref().map(|file| {
            if file.contains(':') {
                normalize_id(file)
            } else {
                let (ns, path) = obj_location.split_once(':').unwrap_or(("minecraft", &obj_location));
                match path.rsplit_once('/') {
                    Some((dir, _)) => format!("{ns}:{dir}/{file}"),
                    None => format!("{ns}:{file}"),
                }
            }
        }),
    };
    let materials = match &mtl_location {
        Some(loc) => entries
            .get(&location_to_entry(loc))
            .map(|t| parse_mtl(t))
            .unwrap_or_default(),
        None => BTreeMap::new(),
    };
    let mut textures: BTreeMap<String, String> = BTreeMap::new();
    if let Some(map) = value.get("textures").and_then(Value::as_object) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                textures.insert(k.clone(), s.to_string());
            }
        }
    }
    let direct_quads: Vec<BakedQuad> = parsed.faces.iter().map(|f| obj_face_quad(f, &materials, &textures)).collect();
    let direct_texture_ids: Vec<String> = direct_quads.iter().map(|q| q.texture_id.clone()).collect();

    let (horizon_quads, mut divergences) = match library.resolve(model_id) {
        Ok(resolved) => match bake_block_model(&resolved, BlockModelTransform::new([0; 3], false)) {
            Ok(hq) => (hq.len(), Vec::new()),
            Err(e) => (0, vec![format!("{model_id}: horizon bake: {e}")]),
        },
        Err(e) => (0, vec![format!("{model_id}: horizon resolve: {e}")]),
    };
    if horizon_quads != direct_quads.len() {
        divergences.push(format!("obj faces differ: horizon={horizon_quads} direct={}", direct_quads.len()));
    }
    Some(ObjBake {
        obj_location,
        direct_faces: parsed.faces.len(),
        direct_texture_ids,
        direct_quads,
        horizon_quads,
        parity_ok: divergences.is_empty(),
        divergences,
    })
}

/// Bakes one loader-carrying model and cross-checks it with horizon-assets.
pub fn bake_loader_model(
    model_id: &str,
    value: &Value,
    entries: &BTreeMap<String, String>,
    library: &ModelLibrary,
    raw_models: &BTreeMap<String, RawModelJson>,
) -> LoaderModelBake {
    let loader_name = value
        .get("loader")
        .and_then(Value::as_str)
        .or_else(|| value.get("type").and_then(Value::as_str))
        .unwrap_or("");
    let kind = LoaderKind::parse(loader_name);
    let referenced = loader_references(&kind, value);
    let fluid_container = (kind == LoaderKind::FluidContainer).then(|| parse_fluid_container(value)).flatten();
    let obj = (kind == LoaderKind::Obj).then(|| bake_obj_direct(model_id, value, entries, library)).flatten();

    let mut divergences: Vec<String> = Vec::new();
    let mut horizon_textures: Vec<String> = Vec::new();
    let mut horizon_facings: Vec<String> = Vec::new();
    let mut horizon_count = 0usize;
    match library.resolve(model_id) {
        Ok(resolved) => match bake_block_model(&resolved, BlockModelTransform::new([0; 3], false)) {
            Ok(hq) => {
                horizon_count = hq.len();
                for q in &hq {
                    horizon_textures.push(normalize_id(&q.material.sprite));
                    horizon_facings.push(q.facing.name().to_string());
                }
            }
            Err(e) => divergences.push(format!("{model_id}: horizon bake: {e}")),
        },
        Err(e) => divergences.push(format!("{model_id}: horizon resolve: {e}")),
    }

    // Local quads: referenced children for composite/separate-transforms,
    // the model's own elements otherwise. OBJ uses the direct parse above.
    let mut quads: Vec<BakedQuad> = Vec::new();
    let mut local_textures: Vec<String> = Vec::new();
    let mut local_facings: Vec<String> = Vec::new();
    let local_targets: Vec<String> = match &kind {
        LoaderKind::Composite | LoaderKind::SeparateTransforms => referenced.clone(),
        LoaderKind::Obj => Vec::new(),
        _ => vec![model_id.to_string()],
    };
    for target in &local_targets {
        match bake_model(target, raw_models) {
            Ok(local) => {
                for q in &local.quads {
                    local_textures.push(normalize_id(&q.texture_id));
                    local_facings.push(face_dir_name(q.dir).to_string());
                }
                quads.extend(local.quads);
            }
            Err(e) => {
                // Composite children may be inline-only (no jar model id);
                // their geometry already showed up in the horizon bake.
                if !matches!(kind, LoaderKind::Composite | LoaderKind::SeparateTransforms) {
                    divergences.push(format!("{target}: local bake: {e}"));
                }
            }
        }
    }
    if kind == LoaderKind::Obj
        && let Some(obj) = &obj
    {
        quads = obj.direct_quads.clone();
        local_textures = obj.direct_texture_ids.clone();
        local_facings = quads.iter().map(|q| face_dir_name(q.dir).to_string()).collect();
        if !obj.parity_ok {
            divergences.extend(obj.divergences.iter().cloned());
        }
    }
    if !matches!(kind, LoaderKind::FluidContainer | LoaderKind::SeparateTransforms) {
        divergences.extend(compare_parity(&horizon_textures, &horizon_facings, &local_textures, &local_facings, true));
    } else if kind == LoaderKind::FluidContainer {
        // Item-model loaders draw no block quads; horizon block-bakes empty.
        if horizon_count != 0 {
            divergences.push(format!("fluid_container horizon block quads={horizon_count}, expected 0"));
        }
    }

    LoaderModelBake {
        model_id: model_id.to_string(),
        kind,
        referenced_models: referenced,
        quads,
        horizon_quad_count: horizon_count,
        horizon_texture_ids: horizon_textures,
        parity_ok: divergences.is_empty(),
        divergences,
        obj,
        fluid_container,
    }
}

// ------------------------------------------------------------------- CTM

/// Which connected-texture metadata dialect a spec came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CtmKind {
    Ctm,
    Athena,
    Fusion,
    Properties,
}

impl CtmKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ctm => "ctm",
            Self::Athena => "athena",
            Self::Fusion => "fusion",
            Self::Properties => "properties",
        }
    }
}

/// One connected-texture spec extracted from a jar entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CtmSpec {
    /// Texture id the spec applies to (`<ns>:<path>`, no `.png`).
    pub texture_id: String,
    pub entry: String,
    pub kind: CtmKind,
    pub method: Option<String>,
    pub tiles: Vec<String>,
    /// Full parsed metadata (JSON value, or key=value map for `.properties`).
    pub raw: Value,
}

fn ctm_texture_id(entry: &str) -> Option<String> {
    let rest = entry.strip_prefix("assets/")?;
    let (ns, tail) = rest.split_once('/')?;
    let path = tail
        .strip_prefix("textures/")
        .or_else(|| tail.strip_prefix("ctm/"))?;
    let path = path.strip_suffix(".png.mcmeta").unwrap_or(path);
    let path = path.strip_suffix(".png").unwrap_or(path);
    let path = path.strip_suffix(".json").unwrap_or(path);
    let path = path.strip_suffix(".properties").unwrap_or(path);
    Some(format!("{ns}:{path}"))
}

fn collect_tiles(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => {
            for item in items {
                collect_tiles(item, out);
            }
        }
        _ => {}
    }
}

fn tiles_of(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(tiles) = value.get("tiles") {
        collect_tiles(tiles, &mut out);
    }
    out
}

/// Extracts CTM/Athena/Fusion specs from `assets/<ns>/textures/**/*.png.mcmeta`
/// and `assets/<ns>/ctm/**` entries.
pub fn extract_ctm_specs(entries: &BTreeMap<String, String>) -> Vec<CtmSpec> {
    let mut specs = Vec::new();
    for (entry, text) in entries {
        let Some(texture_id) = ctm_texture_id(entry) else { continue };
        if entry.ends_with(".properties") {
            let mut map = serde_json::Map::new();
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    map.insert(k.trim().to_string(), Value::String(v.trim().to_string()));
                }
            }
            if map.is_empty() {
                continue;
            }
            let raw = Value::Object(map);
            specs.push(CtmSpec {
                texture_id,
                entry: entry.clone(),
                kind: CtmKind::Properties,
                method: raw.get("method").and_then(Value::as_str).map(str::to_string),
                tiles: tiles_of(&raw),
                raw,
            });
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(text) else { continue };
        for (kind, key) in [(CtmKind::Ctm, "ctm"), (CtmKind::Athena, "athena"), (CtmKind::Fusion, "fusion")] {
            if let Some(meta) = value.get(key) {
                specs.push(CtmSpec {
                    texture_id: texture_id.clone(),
                    entry: entry.clone(),
                    kind,
                    method: meta.get("method").and_then(Value::as_str).map(str::to_string),
                    tiles: tiles_of(meta),
                    raw: meta.clone(),
                });
            }
        }
    }
    specs.sort_by(|a, b| a.entry.cmp(&b.entry).then(a.kind.name().cmp(b.kind.name())));
    specs
}

// ------------------------------------------------------------------- fluids

/// One fluid's visual spec (still/flowing renderer textures + tint + light).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FluidVisualSpec {
    pub fluid_id: String,
    pub entry: String,
    pub still_texture: Option<String>,
    pub flowing_texture: Option<String>,
    pub overlay_texture: Option<String>,
    /// ARGB tint (`#RRGGBB` gains opaque alpha; integers taken as-is).
    pub tint_color: Option<u32>,
    pub luminosity: Option<i32>,
}

fn parse_tint(value: &Value) -> Option<u32> {
    match value {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()).or_else(|| n.as_i64().map(|v| v as u32)),
        Value::String(s) => {
            let hex = s.trim().strip_prefix('#').or_else(|| s.trim().strip_prefix("0x")).or_else(|| s.trim().strip_prefix("0X"))?;
            let parsed = u32::from_str_radix(hex, 16).ok()?;
            Some(if hex.len() == 6 { 0xFF00_0000 | parsed } else { parsed })
        }
        _ => None,
    }
}

fn fluid_id_of_entry(entry: &str) -> String {
    let parts: Vec<&str> = entry.split('/').collect();
    if parts.len() >= 3 {
        let ns = parts[1];
        let name = entry.rsplit('/').next().unwrap_or(entry);
        let stem = name.strip_suffix(".json").unwrap_or(name);
        return format!("{ns}:{stem}");
    }
    entry.to_string()
}

/// Extracts fluid visual specs from jar JSON: any `data/<ns>/**` entry whose
/// path names a fluid and/or whose body carries still+flowing textures.
pub fn extract_fluid_specs(entries: &BTreeMap<String, String>) -> Vec<FluidVisualSpec> {
    let mut specs = Vec::new();
    for (entry, text) in entries {
        if !entry.starts_with("data/") || !entry.ends_with(".json") {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(text) else { continue };
        let textures = value.get("textures");
        let pick = |key: &str| -> Option<Value> {
            value.get(key).cloned().or_else(|| textures.and_then(|t| t.get(key)).cloned())
        };
        let still = pick("still_texture").or_else(|| pick("still"));
        let flowing = pick("flowing_texture").or_else(|| pick("flowing"));
        let overlay = pick("overlay_texture").or_else(|| pick("overlay"));
        let path_names_fluid = entry.split('/').any(|seg| seg.starts_with("fluid"));
        if still.is_none() && flowing.is_none() && overlay.is_none() && !path_names_fluid {
            continue;
        }
        if !path_names_fluid && !(still.is_some() && flowing.is_some()) {
            continue;
        }
        let tint = pick("tint_color").or_else(|| pick("tint")).or_else(|| pick("color")).and_then(|v| parse_tint(&v));
        let luminosity = pick("luminosity")
            .or_else(|| pick("luminance"))
            .and_then(|v| v.as_i64().map(|n| n as i32));
        specs.push(FluidVisualSpec {
            fluid_id: fluid_id_of_entry(entry),
            entry: entry.clone(),
            still_texture: still.as_ref().and_then(|v| v.as_str()).map(normalize_id),
            flowing_texture: flowing.as_ref().and_then(|v| v.as_str()).map(normalize_id),
            overlay_texture: overlay.as_ref().and_then(|v| v.as_str()).map(normalize_id),
            tint_color: tint,
            luminosity,
        });
    }
    specs.sort_by(|a, b| a.entry.cmp(&b.entry));
    specs
}

// -------------------------------------------------------------- jar extraction

/// Everything structurally extracted from one jar's dynamic models.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DynamicJarReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jar_path: Option<String>,
    pub multipart_bakes: Vec<MultipartBake>,
    pub loader_models: Vec<LoaderModelBake>,
    pub ctm_specs: Vec<CtmSpec>,
    pub fluids: Vec<FluidVisualSpec>,
}

impl DynamicJarReport {
    pub fn multipart_block_ids(&self) -> Vec<String> {
        let ids: BTreeSet<String> = self.multipart_bakes.iter().map(|b| b.block_id.clone()).collect();
        ids.into_iter().collect()
    }
    pub fn loader_kinds(&self) -> BTreeSet<String> {
        self.loader_models.iter().map(|l| l.kind.name()).collect()
    }
    pub fn parity_failures(&self) -> usize {
        self.multipart_bakes.iter().filter(|b| !b.parity_ok).count()
            + self.loader_models.iter().filter(|l| !l.parity_ok).count()
    }
}

/// Canonical vanilla parents synthesized when a jar references them without
/// shipping them (same structural set `per_jar` uses).
const VANILLA_PARENT_MODELS: &[(&str, &str)] = &[
    ("minecraft:block/block", "{}"),
    ("minecraft:block/cube_all", r##"{"textures":{"particle":"#all"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"down":{"uv":[0,0,16,16],"texture":"#all","cullface":"down"},"up":{"uv":[0,0,16,16],"texture":"#all","cullface":"up"},"north":{"uv":[0,0,16,16],"texture":"#all","cullface":"north"},"south":{"uv":[0,0,16,16],"texture":"#all","cullface":"south"},"west":{"uv":[0,0,16,16],"texture":"#all","cullface":"west"},"east":{"uv":[0,0,16,16],"texture":"#all","cullface":"east"}}}]}"##),
    ("minecraft:block/cube_column", r##"{"textures":{"particle":"#side"},"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"down":{"uv":[0,0,16,16],"texture":"#end","cullface":"down"},"up":{"uv":[0,0,16,16],"texture":"#end","cullface":"up"},"north":{"uv":[0,0,16,16],"texture":"#side","cullface":"north"},"south":{"uv":[0,0,16,16],"texture":"#side","cullface":"south"},"west":{"uv":[0,0,16,16],"texture":"#side","cullface":"west"},"east":{"uv":[0,0,16,16],"texture":"#side","cullface":"east"}}}]}"##),
];

fn is_text_entry(name: &str) -> bool {
    name.ends_with(".json")
        || name.ends_with(".obj")
        || name.ends_with(".mtl")
        || name.ends_with(".mcmeta")
        || name.ends_with(".properties")
}

/// Extracts dynamic models from an in-memory entry map (entry -> text).
/// Binary entries (`.png`) are not needed: specs reference textures by id.
pub fn extract_from_entries(entries: &BTreeMap<String, String>) -> Result<DynamicJarReport, String> {
    // --- model libraries: horizon-assets + local raw, from one entry scan ---
    let mut cuboid_models: BTreeMap<String, CuboidModel> = BTreeMap::new();
    let mut raw_models: BTreeMap<String, RawModelJson> = BTreeMap::new();
    let mut model_values: BTreeMap<String, Value> = BTreeMap::new();
    let mut blockstates: Vec<(String, String)> = Vec::new();
    for (entry, text) in entries {
        let parts: Vec<&str> = entry.split('/').collect();
        if parts.len() < 3 || parts[0] != "assets" {
            continue;
        }
        let ns = parts[1];
        if parts[2] == "blockstates" && entry.ends_with(".json") {
            let path = entry
                .strip_prefix(&format!("assets/{ns}/blockstates/"))
                .and_then(|r| r.strip_suffix(".json"))
                .unwrap_or_default();
            blockstates.push((format!("{ns}:{path}"), entry.clone()));
        } else if parts[2] == "models" && entry.ends_with(".json") {
            let rel = entry
                .strip_prefix(&format!("assets/{ns}/models/"))
                .and_then(|r| r.strip_suffix(".json"))
                .unwrap_or_default();
            let model_id = format!("{ns}:{rel}");
            if let Ok(model) = CuboidModel::from_json(text) {
                cuboid_models.insert(model_id.clone(), model);
            }
            if let Ok(mut raw) = serde_json::from_str::<RawModelJson>(text) {
                if let Some(parent) = &raw.parent {
                    raw.parent = Some(normalize_id(parent));
                }
                raw_models.insert(model_id.clone(), raw);
            }
            if let Ok(value) = serde_json::from_str::<Value>(text) {
                model_values.insert(model_id, value);
            }
        }
    }
    for (vanilla_id, json) in VANILLA_PARENT_MODELS {
        cuboid_models
            .entry((*vanilla_id).to_string())
            .or_insert_with(|| CuboidModel::from_json(json).expect("built-in vanilla parent parses"));
        raw_models.entry((*vanilla_id).to_string()).or_insert_with(|| {
            let mut raw: RawModelJson = serde_json::from_str(json).expect("built-in vanilla parent parses");
            if let Some(parent) = &raw.parent {
                raw.parent = Some(normalize_id(parent));
            }
            raw
        });
    }
    let library = ModelLibrary::with_item_generator(cuboid_models)
        .map_err(|e| format!("dynamic model library: {e}"))?
        .with_assets(Arc::new(EntryReader { entries: Arc::new(entries.clone()) }));

    // --- multipart: bake every representative state of every multipart block ---
    let mut multipart_bakes = Vec::new();
    for (block_id, entry) in &blockstates {
        let Some(text) = entries.get(entry) else { continue };
        let Ok(def) = BlockStateDefinition::from_json(text) else { continue };
        if def.multipart.is_none() {
            continue;
        }
        for properties in representative_states(&def) {
            multipart_bakes.push(bake_multipart_state(block_id, &properties, &def, &library, &raw_models));
        }
    }

    // --- loader models: any model JSON naming a loader (or item `type`) ---
    let mut loader_models = Vec::new();
    for (model_id, value) in &model_values {
        let loader_name = value.get("loader").and_then(Value::as_str).or_else(|| value.get("type").and_then(Value::as_str));
        let Some(loader_name) = loader_name else { continue };
        let kind = LoaderKind::parse(loader_name);
        // Bare element models with a neoforge:elements loader bake like plain models.
        let _ = &kind;
        loader_models.push(bake_loader_model(model_id, value, entries, &library, &raw_models));
    }

    Ok(DynamicJarReport {
        jar_path: None,
        multipart_bakes,
        loader_models,
        ctm_specs: extract_ctm_specs(entries),
        fluids: extract_fluid_specs(entries),
    })
}

/// Extracts dynamic models from one jar on disk.
pub fn extract_from_jar(path: &Path) -> Result<DynamicJarReport, String> {
    let zip = Zip::open(path).map_err(|e| format!("{}: zip open: {e}", path.display()))?;
    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    for name in zip.names() {
        if is_text_entry(name)
            && let Ok(bytes) = zip.read(name)
        {
            entries.insert(name.to_string(), String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    let mut report = extract_from_entries(&entries)?;
    report.jar_path = Some(path.display().to_string());
    Ok(report)
}
