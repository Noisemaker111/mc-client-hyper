//! Minecraft JSON block/item model baker turning nested JSON trees and texture
//! references (`#all`, `#side`) into flat GPU-ready `BakedQuad` arrays.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FaceDir {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl FaceDir {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "down" => Some(Self::Down),
            "up" => Some(Self::Up),
            "north" => Some(Self::North),
            "south" => Some(Self::South),
            "west" => Some(Self::West),
            "east" => Some(Self::East),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawModelJson {
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub textures: BTreeMap<String, String>,
    #[serde(default)]
    pub elements: Vec<RawElement>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawElement {
    pub from: [f32; 3],
    pub to: [f32; 3],
    #[serde(default)]
    pub faces: BTreeMap<String, RawFace>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawFace {
    pub texture: String,
    #[serde(default)]
    pub uv: Option<[f32; 4]>,
    #[serde(default)]
    pub cullface: Option<String>,
    #[serde(default)]
    pub tintindex: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BakedQuad {
    pub dir: FaceDir,
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub uv: [f32; 4],
    pub texture_id: String,
    pub cull_face: Option<FaceDir>,
    pub tint_index: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BakedModel {
    pub id: String,
    pub quads: Vec<BakedQuad>,
}

/// Resolve Minecraft `#texture` chains up to 16 hops (cycle-safe).
pub fn resolve_texture_ref<'a>(textures: &'a BTreeMap<String, String>, raw: &'a str) -> String {
    let mut cur = raw;
    for _ in 0..16 {
        let Some(var) = cur.strip_prefix('#') else {
            return cur.to_string();
        };
        let Some(next) = textures.get(var) else {
            return cur.to_string();
        };
        cur = next.as_str();
    }
    cur.to_string()
}

/// Bake a model and its parent chain into flat `BakedQuad` geometry.
pub fn bake_model(
    id: &str,
    models: &BTreeMap<String, RawModelJson>,
) -> Result<BakedModel, String> {
    let mut chain = Vec::new();
    let mut cur_id = id.to_string();
    for _ in 0..16 {
        let Some(m) = models.get(&cur_id) else {
            return Err(format!("missing model '{cur_id}' while baking '{id}'"));
        };
        chain.push(m);
        match &m.parent {
            Some(parent) if !parent.starts_with("builtin/") => cur_id = parent.clone(),
            _ => break,
        }
    }

    // Merge textures root-parent first so child overrides win.
    let mut merged_textures: BTreeMap<String, String> = BTreeMap::new();
    for m in chain.iter().rev() {
        for (k, v) in &m.textures {
            merged_textures.insert(k.clone(), v.clone());
        }
    }

    // First model in chain (child-most) with explicit elements owns geometry.
    let elements = chain
        .iter()
        .find(|m| !m.elements.is_empty())
        .map(|m| m.elements.as_slice())
        .unwrap_or(&[]);

    let mut quads = Vec::new();
    for elem in elements {
        for (face_name, face) in &elem.faces {
            let Some(dir) = FaceDir::parse(face_name) else {
                continue;
            };
            let tex = resolve_texture_ref(&merged_textures, &face.texture);
            let uv = face.uv.unwrap_or([0.0, 0.0, 16.0, 16.0]);
            let cull_face = face.cullface.as_deref().and_then(FaceDir::parse);
            quads.push(BakedQuad {
                dir,
                from: elem.from,
                to: elem.to,
                uv,
                texture_id: tex,
                cull_face,
                tint_index: face.tintindex.unwrap_or(-1),
            });
        }
    }

    Ok(BakedModel {
        id: id.to_string(),
        quads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bakes_child_model_inheriting_parent_elements_and_resolving_textures() {
        let cube_all: RawModelJson = serde_json::from_str(
            r##"{
                "elements": [{
                    "from": [0, 0, 0],
                    "to": [16, 16, 16],
                    "faces": {
                        "up": { "texture": "#all", "cullface": "up" },
                        "north": { "texture": "#all", "cullface": "north" }
                    }
                }]
            }"##,
        )
        .unwrap();
        let stone: RawModelJson = serde_json::from_str(
            r#"{
                "parent": "minecraft:block/cube_all",
                "textures": { "all": "minecraft:block/stone" }
            }"#,
        )
        .unwrap();

        let mut map = BTreeMap::new();
        map.insert("minecraft:block/cube_all".into(), cube_all);
        map.insert("minecraft:block/stone".into(), stone);

        let baked = bake_model("minecraft:block/stone", &map).expect("bake stone");
        assert_eq!(baked.quads.len(), 2);
        assert!(baked.quads.iter().all(|q| q.texture_id == "minecraft:block/stone"));
    }
}
