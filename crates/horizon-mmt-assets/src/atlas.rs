//! Deterministic shelf-packing texture atlas planner producing tight GPU-ready UV rects.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpriteSpec {
    pub id: String,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasEntry {
    pub id: String,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasPlan {
    pub atlas_width: u16,
    pub atlas_height: u16,
    pub entries: Vec<AtlasEntry>,
}

impl AtlasPlan {
    /// Shelf-pack sprites deterministically (sorted tallest-first, then by id) into a
    /// power-of-two atlas sheet up to `max_dim` wide.
    pub fn pack(mut sprites: Vec<SpriteSpec>, max_dim: u16) -> Result<Self, String> {
        let max_dim = max_dim.max(16);
        sprites.sort_by(|a, b| b.height.cmp(&a.height).then_with(|| a.id.cmp(&b.id)));

        let mut cursor_x: u16 = 0;
        let mut cursor_y: u16 = 0;
        let mut shelf_h: u16 = 0;
        let mut used_w: u16 = 0;
        let mut entries = Vec::with_capacity(sprites.len());

        for s in sprites {
            if s.width == 0 || s.height == 0 {
                return Err(format!("sprite {} has zero dimension", s.id));
            }
            if s.width > max_dim || s.height > max_dim {
                return Err(format!("sprite {} exceeds atlas max_dim {max_dim}", s.id));
            }
            if cursor_x.saturating_add(s.width) > max_dim {
                cursor_x = 0;
                cursor_y = cursor_y.saturating_add(shelf_h);
                shelf_h = 0;
            }
            if cursor_y.saturating_add(s.height) > max_dim {
                return Err(format!("atlas overflowed {max_dim}x{max_dim} at sprite {}", s.id));
            }
            entries.push(AtlasEntry {
                id: s.id,
                x: cursor_x,
                y: cursor_y,
                width: s.width,
                height: s.height,
            });
            cursor_x = cursor_x.saturating_add(s.width);
            used_w = used_w.max(cursor_x);
            shelf_h = shelf_h.max(s.height);
        }

        let used_h = cursor_y.saturating_add(shelf_h);
        Ok(Self {
            atlas_width: next_pow2(used_w.max(16)),
            atlas_height: next_pow2(used_h.max(16)),
            entries,
        })
    }
}

fn next_pow2(v: u16) -> u16 {
    v.checked_next_power_of_two().unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_packs_non_overlapping_rects() {
        let sprites = vec![
            SpriteSpec { id: "minecraft:block/stone".into(), width: 16, height: 16 },
            SpriteSpec { id: "mekanism:block/cable".into(), width: 16, height: 32 },
            SpriteSpec { id: "create:block/cog".into(), width: 32, height: 32 },
        ];
        let plan = AtlasPlan::pack(sprites, 256).expect("pack atlas");
        assert_eq!(plan.entries.len(), 3);
        assert!(plan.atlas_width.is_power_of_two());
        assert!(plan.atlas_height.is_power_of_two());

        for i in 0..plan.entries.len() {
            for j in (i + 1)..plan.entries.len() {
                let a = &plan.entries[i];
                let b = &plan.entries[j];
                let overlap_x = a.x < b.x + b.width && b.x < a.x + a.width;
                let overlap_y = a.y < b.y + b.height && b.y < a.y + a.height;
                assert!(!(overlap_x && overlap_y), "overlapping atlas entries {a:?} and {b:?}");
            }
        }
    }
}
