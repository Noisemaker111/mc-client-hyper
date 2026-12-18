//! Pure-Rust client render command bridge targeting Horizon's `horizon-mod-render`
//! `WorldDrawn` and `HandDrawn` native render passes (plus HUD/Screen GUI overlays).
//!
//! Intentionally depends on zero GPU/windowing crates (`wgpu`, `winit`) so local
//! builds stay sub-second; Wave 2 binds `RenderFramePlan` into Horizon's GPU sink.

pub mod ber_entity;

use serde::{Deserialize, Serialize};

/// Mirrors `horizon_mod_render::render::RenderNeeds`: declares what optional
/// frame buffers/metadata modded render passes require from Horizon this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderNeedsPlan {
    /// Request `Frame::entity_spans` for entity/block-entity pass attribution.
    pub entity_spans: bool,
    /// Keep reversed `Depth32Float` world depth buffer for `WorldDrawn`.
    pub world_depth: bool,
}

/// Camera and target geometry aligned 1:1 with `horizon_mod_render::render::WorldDrawn`
/// and `HandDrawn` (`size`, `depth_size`, `view_proj`, `jittered`, `camera`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FrameCameraState {
    /// Color attachment dimensions `[width, height]` in pixels.
    pub size: [u32; 2],
    /// Depth attachment dimensions `[width, height]` in pixels (`WorldDrawn::depth_size`).
    pub depth_size: [u32; 2],
    /// Column-major camera-relative world-to-clip matrix without TAA jitter.
    pub view_proj: [[f32; 4]; 4],
    /// Column-major camera-relative world-to-clip matrix with TAA jitter.
    pub jittered: [[f32; 4]; 4],
    /// Camera world position `[x, y, z]`.
    pub camera: [f64; 3],
    /// Sub-tick interpolation factor in `[0.0, 1.0]`.
    pub partial_tick: f32,
}

impl Default for FrameCameraState {
    fn default() -> Self {
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        Self {
            size: [1280, 720],
            depth_size: [1280, 720],
            view_proj: identity,
            jittered: identity,
            camera: [0.0, 64.0, 0.0],
            partial_tick: 0.0,
        }
    }
}

/// Minecraft `RenderType` classification mapped onto Horizon pipeline states.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RenderTypeKind {
    #[default]
    Solid,
    Cutout,
    CutoutMipped,
    Translucent,
    EntitySolid,
    EntityCutout,
    EntityTranslucent,
    Lines,
    Gui,
    Custom(String),
}

impl RenderTypeKind {
    /// Parses a canonical Minecraft/NeoForge `RenderType` name or numeric selector.
    pub fn from_selector(id: i32) -> Self {
        match id {
            0 => Self::Solid,
            1 => Self::Cutout,
            2 => Self::CutoutMipped,
            3 => Self::Translucent,
            4 => Self::EntitySolid,
            5 => Self::EntityCutout,
            6 => Self::EntityTranslucent,
            7 => Self::Lines,
            8 => Self::Gui,
            other => Self::Custom(format!("render_type_{other}")),
        }
    }
}

/// One vertex of a 4-vertex Minecraft quad (aligned with `horizon_mod_render::render::Vertex`
/// quad geometry: 4 vertices indexed as `0, 1, 2, 0, 2, 3`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct QuadVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color_argb: u32,
    pub lightmap_uv: u32,
    pub overlay_uv: u32,
}

impl Default for QuadVertex {
    fn default() -> Self {
        Self {
            pos: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0, 0.0],
            color_argb: 0xFFFF_FFFF,
            lightmap_uv: 0x00F0_00F0,
            overlay_uv: 0,
        }
    }
}

/// A baked block/entity quad emitted by `BakedModel::getQuads` or a `BlockEntityRenderer`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BakedQuadCmd {
    pub model_id: String,
    pub render_type: RenderTypeKind,
    pub block_pos: [i32; 3],
    pub tint_index: i32,
    pub shade: bool,
    pub vertices: [QuadVertex; 4],
}

impl BakedQuadCmd {
    /// Constructs a unit axis-aligned quad at `block_pos` for lightweight command emission.
    pub fn unit_quad(
        model_id: impl Into<String>,
        render_type: RenderTypeKind,
        block_pos: [i32; 3],
        tint_index: i32,
    ) -> Self {
        let [bx, by, bz] = [block_pos[0] as f32, block_pos[1] as f32, block_pos[2] as f32];
        let v = |dx: f32, dy: f32, dz: f32, u: f32, v: f32| QuadVertex {
            pos: [bx + dx, by + dy, bz + dz],
            normal: [0.0, 1.0, 0.0],
            uv: [u, v],
            ..QuadVertex::default()
        };
        Self {
            model_id: model_id.into(),
            render_type,
            block_pos,
            tint_index,
            shade: true,
            vertices: [
                v(0.0, 1.0, 0.0, 0.0, 0.0),
                v(0.0, 1.0, 1.0, 0.0, 1.0),
                v(1.0, 1.0, 1.0, 1.0, 1.0),
                v(1.0, 1.0, 0.0, 1.0, 0.0),
            ],
        }
    }
}

/// Command executed inside Horizon's `WorldDrawn` pass (after world terrain/entities,
/// before `HandDrawn` and GUI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WorldPassCmd {
    BakedQuad(BakedQuadCmd),
    BlockEntityDraw {
        block_entity_type: String,
        block_pos: [i32; 3],
        render_type: RenderTypeKind,
        pose: [[f32; 4]; 4],
        packed_light: u32,
        packed_overlay: u32,
        quads: Vec<BakedQuadCmd>,
    },
    EntityDraw {
        entity_type: String,
        entity_id: u64,
        render_type: RenderTypeKind,
        pose: [[f32; 4]; 4],
        packed_light: u32,
        quads: Vec<BakedQuadCmd>,
    },
}

impl WorldPassCmd {
    pub fn quad_count(&self) -> usize {
        match self {
            Self::BakedQuad(_) => 1,
            Self::BlockEntityDraw { quads, .. } | Self::EntityDraw { quads, .. } => quads.len(),
        }
    }
}

/// Command executed inside Horizon's `HandDrawn` pass (first-person held item / arm pass).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HandPassCmd {
    HeldItemModel {
        item_id: String,
        main_hand: bool,
        pose: [[f32; 4]; 4],
        packed_light: u32,
        packed_overlay: u32,
        quads: Vec<BakedQuadCmd>,
    },
    CustomHandQuads {
        render_type: RenderTypeKind,
        quads: Vec<BakedQuadCmd>,
    },
}

impl HandPassCmd {
    pub fn quad_count(&self) -> usize {
        match self {
            Self::HeldItemModel { quads, .. } | Self::CustomHandQuads { quads, .. } => quads.len(),
        }
    }
}

/// Textured sprite blit emitted by `GuiGraphics::blit` / `blitSprite`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpriteCmd {
    pub atlas: String,
    pub sprite: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub tint_argb: u32,
}

/// Text draw emitted by `GuiGraphics::drawString` / `Font`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextCmd {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub color_argb: u32,
    pub shadow: bool,
}

/// Solid or vertical-gradient rectangle emitted by `GuiGraphics::fill` / `fillGradient`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectCmd {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub color_argb: u32,
    pub gradient_bottom_argb: Option<u32>,
}

/// Command executed during the 2D HUD / `Screen` GUI overlay pass after `HandDrawn`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GuiDrawCmd {
    Sprite(SpriteCmd),
    Text(TextCmd),
    Rect(RectCmd),
    Tooltip {
        lines: Vec<String>,
        mouse_x: i32,
        mouse_y: i32,
    },
    ItemStack {
        item_id: String,
        count: i32,
        x: i32,
        y: i32,
    },
    ScissorPush {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    ScissorPop,
}

/// Complete per-frame modded render command plan aligned 1:1 with Horizon's
/// `WorldDrawn`, `HandDrawn`, and GUI overlay pass contracts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RenderFramePlan {
    pub frame_index: u64,
    pub world_camera: FrameCameraState,
    pub hand_camera: FrameCameraState,
    pub needs: RenderNeedsPlan,
    pub world_pass: Vec<WorldPassCmd>,
    pub hand_pass: Vec<HandPassCmd>,
    pub gui_pass: Vec<GuiDrawCmd>,
}

impl RenderFramePlan {
    pub fn new(frame_index: u64) -> Self {
        Self {
            frame_index,
            ..Self::default()
        }
    }

    /// Starts a new frame, clearing previous pass queues while updating camera contracts.
    pub fn begin_frame(
        &mut self,
        frame_index: u64,
        world_camera: FrameCameraState,
        hand_camera: FrameCameraState,
    ) {
        self.frame_index = frame_index;
        self.world_camera = world_camera;
        self.hand_camera = hand_camera;
        self.needs = RenderNeedsPlan::default();
        self.world_pass.clear();
        self.hand_pass.clear();
        self.gui_pass.clear();
    }

    pub fn push_world(&mut self, cmd: WorldPassCmd) {
        match &cmd {
            WorldPassCmd::BakedQuad(_) => {
                self.needs.world_depth = true;
            }
            WorldPassCmd::BlockEntityDraw { .. } | WorldPassCmd::EntityDraw { .. } => {
                self.needs.world_depth = true;
                self.needs.entity_spans = true;
            }
        }
        self.world_pass.push(cmd);
    }

    pub fn push_hand(&mut self, cmd: HandPassCmd) {
        self.hand_pass.push(cmd);
    }

    pub fn push_gui(&mut self, cmd: GuiDrawCmd) {
        self.gui_pass.push(cmd);
    }

    pub fn total_commands(&self) -> usize {
        self.world_pass.len() + self.hand_pass.len() + self.gui_pass.len()
    }

    pub fn total_quads(&self) -> usize {
        let world_quads: usize = self.world_pass.iter().map(WorldPassCmd::quad_count).sum();
        let hand_quads: usize = self.hand_pass.iter().map(HandPassCmd::quad_count).sum();
        world_quads + hand_quads
    }
}

/// Identity 4x4 column-major pose matrix.
pub const IDENTITY_POSE: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_world_hand_and_gui_passes_aligned_with_horizon_contracts() {
        let mut plan = RenderFramePlan::new(1);
        let cam = FrameCameraState {
            size: [1920, 1080],
            depth_size: [1920, 1080],
            camera: [12.5, 65.0, -4.25],
            partial_tick: 0.5,
            ..FrameCameraState::default()
        };
        plan.begin_frame(42, cam, cam);

        let quad = BakedQuadCmd::unit_quad(
            "mod:block/demo_camo",
            RenderTypeKind::Cutout,
            [10, 64, -5],
            -1,
        );
        plan.push_world(WorldPassCmd::BakedQuad(quad.clone()));
        plan.push_world(WorldPassCmd::BlockEntityDraw {
            block_entity_type: "mod:demo_pipe".to_string(),
            block_pos: [11, 64, -5],
            render_type: RenderTypeKind::EntityCutout,
            pose: IDENTITY_POSE,
            packed_light: 0x00F0_00F0,
            packed_overlay: 0,
            quads: vec![quad.clone()],
        });
        plan.push_hand(HandPassCmd::HeldItemModel {
            item_id: "mod:demo_wrench".to_string(),
            main_hand: true,
            pose: IDENTITY_POSE,
            packed_light: 0x00F0_00F0,
            packed_overlay: 0,
            quads: vec![quad],
        });
        plan.push_gui(GuiDrawCmd::Rect(RectCmd {
            x0: 10,
            y0: 10,
            x1: 186,
            y1: 176,
            color_argb: 0xC010_1010,
            gradient_bottom_argb: None,
        }));
        plan.push_gui(GuiDrawCmd::Sprite(SpriteCmd {
            atlas: "minecraft:textures/atlas/gui.png".to_string(),
            sprite: "mod:gui/panel".to_string(),
            x: 10,
            y: 10,
            width: 176,
            height: 166,
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            tint_argb: 0xFFFF_FFFF,
        }));
        plan.push_gui(GuiDrawCmd::Text(TextCmd {
            text: "Settings".to_string(),
            x: 18,
            y: 16,
            color_argb: 0xFF40_4040,
            shadow: false,
        }));

        assert_eq!(plan.frame_index, 42);
        assert!(plan.needs.world_depth);
        assert!(plan.needs.entity_spans);
        assert_eq!(plan.total_commands(), 6);
        assert_eq!(plan.total_quads(), 3);

        let json = serde_json::to_string(&plan).expect("serialize RenderFramePlan");
        let roundtrip: RenderFramePlan =
            serde_json::from_str(&json).expect("deserialize RenderFramePlan");
        assert_eq!(roundtrip, plan);
    }
}
