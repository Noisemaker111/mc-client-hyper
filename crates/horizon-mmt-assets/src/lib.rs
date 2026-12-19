//! Disk-backed baked asset pipeline: bakes block/item JSON models, texture atlas
//! rects, and recipe indexes ONCE per `(modpack_sha256, mmt_fingerprint)` so warm
//! client launches stream ready-to-upload binary assets straight to the GPU instead
//! of repeating NeoForge's 2-minute / 10+ GB RAM startup grind.

pub mod artwork;
pub mod atlas;
pub mod cache;
pub mod dynamic_models;
pub mod model;
pub mod per_jar;
pub mod recipes;
pub mod registrations;

pub use atlas::{AtlasEntry, AtlasPlan, SpriteSpec};
pub use cache::{BakeOutcome, BakedPackBundle, PackAssetCache, PackBakeStats};
pub use model::{BakedModel, BakedQuad, FaceDir, RawModelJson};
pub use per_jar::{
    BakedBlockModel, JarRef, MmtBridge, PerJarContentMod, QuadParity, RouteHop, mount_pack,
    write_oracle_outputs,
};
pub use recipes::{BakedRecipeEntry, RecipeIndex};
