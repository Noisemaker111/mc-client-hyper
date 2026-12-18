//! BlockEntityRenderer / EntityRenderer command bridge (Wave 3-2).
//!
//! Mirrors Minecraft's `PoseStack`, `VertexConsumer` and
//! `MultiBufferSource` contracts: renderers push/pop poses, emit vertices
//! through a per-`RenderType` buffer, and the buffers flush straight into
//! Horizon's [`RenderFramePlan`] (`WorldPassCmd::BlockEntityDraw` /
//! `EntityDraw` / `BakedQuad`, `HandPassCmd::CustomHandQuads`).
//!
//! Matrices are 4x4 *column-major* affine transforms, matching
//! [`crate::FrameCameraState::view_proj`]: `m[col][row]`, translation in
//! `m[3][0..3]`. A transform applied to the stack top post-multiplies it
//! (`top = top * new`), so `translate` then `scale` moves in the translated
//! local frame, exactly like `PoseStack.translate(...); PoseStack.scale(...)`.
//!
//! Coordinates handed to renderers are camera-relative (world position minus
//! camera position, interpolated by partial tick), because Horizon's world
//! pass renders camera-relative geometry.

use std::collections::{BTreeMap, HashMap};

use crate::{HandPassCmd, RenderFramePlan, RenderTypeKind, WorldPassCmd, BakedQuadCmd, QuadVertex, IDENTITY_POSE};

/// `RenderType` glint sheet: `lib`'s [`RenderTypeKind`] has no dedicated
/// variant, so glint is the structural custom kind `"glint"` (enchant glint
/// renderers use `RenderType.entityCutoutNoCull` + glint buffer in 1.21).
pub fn glint_kind() -> RenderTypeKind {
    RenderTypeKind::Custom("glint".to_string())
}

impl RenderTypeKind {
    /// The enchant-glint render type (see [`glint_kind`]).
    pub fn glint() -> Self {
        glint_kind()
    }
    /// Whether this kind is the glint sheet.
    pub fn is_glint(&self) -> bool {
        matches!(self, RenderTypeKind::Custom(name) if name == "glint")
    }
}

// ---------------------------------------------------------------- matrices

/// Column-major multiplication: `a * b` (apply `b` first, then `a`).
pub fn mul_mat(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            out[col][row] = a[0][row] * b[col][0]
                + a[1][row] * b[col][1]
                + a[2][row] * b[col][2]
                + a[3][row] * b[col][3];
        }
    }
    out
}

fn translation_mat(x: f32, y: f32, z: f32) -> [[f32; 4]; 4] {
    let mut m = IDENTITY_POSE;
    m[3] = [x, y, z, 1.0];
    m
}

fn scale_mat(x: f32, y: f32, z: f32) -> [[f32; 4]; 4] {
    let mut m = IDENTITY_POSE;
    m[0][0] = x;
    m[1][1] = y;
    m[2][2] = z;
    m
}

/// Column-major rotation matrix for a quaternion `[x, y, z, w]`
/// (normalized internally; a zero-length quaternion is the identity).
pub fn quat_mat(q: [f32; 4]) -> [[f32; 4]; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len <= 0.0 || !len.is_finite() {
        return IDENTITY_POSE;
    }
    let [x, y, z, w] = [q[0] / len, q[1] / len, q[2] / len, q[3] / len];
    let mut m = IDENTITY_POSE;
    m[0] = [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y), 0.0];
    m[1] = [2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x), 0.0];
    m[2] = [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y), 0.0];
    m
}

/// Applies a column-major affine matrix to a point (w-divide by projective w).
pub fn transform_point(m: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    let x = m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0];
    let y = m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1];
    let z = m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2];
    let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
    if w != 0.0 && w != 1.0 {
        [x / w, y / w, z / w]
    } else {
        [x, y, z]
    }
}

/// Applies only the linear (upper 3x3) part, for normals/directions.
pub fn transform_direction(m: [[f32; 4]; 4], d: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * d[0] + m[1][0] * d[1] + m[2][0] * d[2],
        m[0][1] * d[0] + m[1][1] * d[1] + m[2][1] * d[2],
        m[0][2] * d[0] + m[1][2] * d[1] + m[2][2] * d[2],
    ]
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 0.0 && len.is_finite() {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        v
    }
}

// ---------------------------------------------------------------- PoseStack

/// Minecraft `PoseStack`: a stack of 4x4 affine poses. The bottom element is
/// never popped (`pop_pose` on a single-element stack is a no-op returning
/// `false`), matching JOML `PoseStack` guarding underflow in the bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct PoseStack {
    stack: Vec<[[f32; 4]; 4]>,
}

impl Default for PoseStack {
    fn default() -> Self {
        Self::new()
    }
}

impl PoseStack {
    pub fn new() -> Self {
        Self { stack: vec![IDENTITY_POSE] }
    }

    /// Pose stack whose base pose is `base` (e.g. a camera-relative translate).
    pub fn with_base(base: [[f32; 4]; 4]) -> Self {
        Self { stack: vec![base] }
    }

    /// Number of poses, always >= 1.
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// The current (top) pose, column-major.
    pub fn last(&self) -> [[f32; 4]; 4] {
        *self.stack.last().unwrap_or(&IDENTITY_POSE)
    }

    /// Alias for [`Self::last`], Minecraft `poseStack.last().pose()`.
    pub fn pose(&self) -> [[f32; 4]; 4] {
        self.last()
    }

    /// Duplicates the top pose (`pushPose`).
    pub fn push_pose(&mut self) {
        let top = self.last();
        self.stack.push(top);
    }

    /// Discards the top pose (`popPose`). Returns `false` (no-op) at depth 1.
    pub fn pop_pose(&mut self) -> bool {
        if self.stack.len() > 1 {
            self.stack.pop();
            true
        } else {
            false
        }
    }

    /// Post-multiplies an arbitrary affine pose onto the top.
    pub fn mul_pose(&mut self, m: [[f32; 4]; 4]) {
        let top = self.last();
        *self.stack.last_mut().unwrap() = mul_mat(top, m);
    }

    /// `translate(x, y, z)` in local space.
    pub fn translate(&mut self, x: f32, y: f32, z: f32) {
        self.mul_pose(translation_mat(x, y, z));
    }

    /// `scale(x, y, z)` in local space.
    pub fn scale(&mut self, x: f32, y: f32, z: f32) {
        self.mul_pose(scale_mat(x, y, z));
    }

    /// `mulPose(Quaternion)` — post-multiplies a `[x, y, z, w]` quaternion rotation.
    pub fn mul_pose_quat(&mut self, quat: [f32; 4]) {
        self.mul_pose(quat_mat(quat));
    }

    /// Transforms a point by the top pose.
    pub fn transform_position(&self, p: [f32; 3]) -> [f32; 3] {
        transform_point(self.last(), p)
    }

    /// Transforms and normalizes a direction/normal by the top pose's linear part.
    pub fn transform_normal(&self, n: [f32; 3]) -> [f32; 3] {
        normalize3(transform_direction(self.last(), n))
    }

    /// Translation column of the top pose.
    pub fn translation(&self) -> [f32; 3] {
        let m = self.last();
        [m[3][0], m[3][1], m[3][2]]
    }
}

// ------------------------------------------------------------- interpolation

/// Linear interpolation clamped to `partial_tick in [0, 1]`.
pub fn interpolate(prev: f64, cur: f64, partial_tick: f32) -> f64 {
    let t = partial_tick.clamp(0.0, 1.0) as f64;
    prev + (cur - prev) * t
}

/// Per-component [`interpolate`].
pub fn interpolate_vec3(prev: [f64; 3], cur: [f64; 3], partial_tick: f32) -> [f64; 3] {
    [
        interpolate(prev[0], cur[0], partial_tick),
        interpolate(prev[1], cur[1], partial_tick),
        interpolate(prev[2], cur[2], partial_tick),
    ]
}

/// Shortest-arc yaw interpolation in degrees (wraps through +/-180).
pub fn interpolate_yaw_deg(prev_deg: f32, cur_deg: f32, partial_tick: f32) -> f32 {
    let mut delta = (cur_deg - prev_deg) % 360.0;
    if delta > 180.0 {
        delta -= 360.0;
    } else if delta < -180.0 {
        delta += 360.0;
    }
    prev_deg + delta * partial_tick.clamp(0.0, 1.0)
}

/// Camera-relative position: `world - camera`, in `f32` block units.
pub fn camera_relative(world: [f64; 3], camera: [f64; 3]) -> [f32; 3] {
    [
        (world[0] - camera[0]) as f32,
        (world[1] - camera[1]) as f32,
        (world[2] - camera[2]) as f32,
    ]
}

// ------------------------------------------------------------ VertexConsumer

/// One vertex emission, before the pose transform is applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VertexSpec {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub color_argb: u32,
    pub normal: [f32; 3],
    /// Packed light (`0x00F0_00F0` = full bright sky+block, Minecraft default).
    pub packed_light: u32,
    pub overlay_uv: u32,
}

impl VertexSpec {
    pub fn new(pos: [f32; 3], uv: [f32; 2]) -> Self {
        Self {
            pos,
            uv,
            color_argb: 0xFFFF_FFFF,
            normal: [0.0, 1.0, 0.0],
            packed_light: 0x00F0_00F0,
            overlay_uv: 0,
        }
    }
    pub fn with_color(mut self, color_argb: u32) -> Self { self.color_argb = color_argb; self }
    pub fn with_normal(mut self, normal: [f32; 3]) -> Self { self.normal = normal; self }
    pub fn with_light(mut self, packed_light: u32) -> Self { self.packed_light = packed_light; self }
    pub fn with_overlay(mut self, overlay_uv: u32) -> Self { self.overlay_uv = overlay_uv; self }
}

impl From<[f32; 3]> for VertexSpec {
    fn from(pos: [f32; 3]) -> Self {
        Self::new(pos, [0.0, 0.0])
    }
}

/// Minecraft `VertexConsumer`: accumulates vertices (transformed by a pose
/// snapshot) into 4-vertex quads. Every 4th vertex completes a quad; a
/// triangle repeats its last vertex (OBJ convention); leftovers at
/// [`Self::finish`] are discarded and counted.
#[derive(Debug, Clone, PartialEq)]
pub struct VertexConsumer {
    pose: [[f32; 4]; 4],
    pub render_type: RenderTypeKind,
    pub model_id: String,
    pub block_pos: [i32; 3],
    pub tint_index: i32,
    pending: Vec<QuadVertex>,
    completed: Vec<BakedQuadCmd>,
}

impl VertexConsumer {
    pub fn new(pose: &PoseStack, render_type: RenderTypeKind, model_id: impl Into<String>, block_pos: [i32; 3]) -> Self {
        Self {
            pose: pose.last(),
            render_type,
            model_id: model_id.into(),
            block_pos,
            tint_index: -1,
            pending: Vec::new(),
            completed: Vec::new(),
        }
    }

    /// Consumer with an explicit pose matrix (pose stack already resolved).
    pub fn with_pose(pose: [[f32; 4]; 4], render_type: RenderTypeKind, model_id: impl Into<String>, block_pos: [i32; 3]) -> Self {
        Self {
            pose,
            render_type,
            model_id: model_id.into(),
            block_pos,
            tint_index: -1,
            pending: Vec::new(),
            completed: Vec::new(),
        }
    }

    /// Re-snapshots the pose (used when a buffer is re-fetched mid-render).
    pub fn set_pose(&mut self, pose: &PoseStack) {
        self.pose = pose.last();
    }

    pub fn pose(&self) -> [[f32; 4]; 4] {
        self.pose
    }

    /// Emits one vertex, transforming position and normal by the pose snapshot.
    pub fn vertex_spec(&mut self, spec: VertexSpec) -> &mut Self {
        self.pending.push(QuadVertex {
            pos: transform_point(self.pose, spec.pos),
            normal: normalize3(transform_direction(self.pose, spec.normal)),
            uv: spec.uv,
            color_argb: spec.color_argb,
            lightmap_uv: spec.packed_light,
            overlay_uv: spec.overlay_uv,
        });
        if self.pending.len() == 4 {
            self.emit_pending();
        }
        self
    }

    /// Minecraft-style `vertex(x, y, z, u, v, color, normal, light)` shorthand.
    pub fn vertex(&mut self, pos: [f32; 3], uv: [f32; 2], color_argb: u32, normal: [f32; 3], packed_light: u32) -> &mut Self {
        self.vertex_spec(VertexSpec { pos, uv, color_argb, normal, packed_light, overlay_uv: 0 })
    }

    /// Emits a ready-made quad from four specs (already-pose-space positions
    /// must still be local to this consumer's pose).
    pub fn quad(&mut self, a: VertexSpec, b: VertexSpec, c: VertexSpec, d: VertexSpec) -> &mut Self {
        for spec in [a, b, c, d] {
            self.vertex_spec(spec);
        }
        self
    }

    /// Emits a triangle as a quad repeating the last vertex.
    pub fn triangle(&mut self, a: VertexSpec, b: VertexSpec, c: VertexSpec) -> &mut Self {
        self.quad(a, b, c, c)
    }

    fn emit_pending(&mut self) {
        let mut vertices = [QuadVertex::default(); 4];
        for (dst, src) in vertices.iter_mut().zip(self.pending.drain(..)) {
            *dst = src;
        }
        self.completed.push(BakedQuadCmd {
            model_id: self.model_id.clone(),
            render_type: self.render_type.clone(),
            block_pos: self.block_pos,
            tint_index: self.tint_index,
            shade: true,
            vertices,
        });
    }

    /// Vertices not yet forming a quad.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn quad_count(&self) -> usize {
        self.completed.len()
    }

    pub fn quads(&self) -> &[BakedQuadCmd] {
        &self.completed
    }

    /// Drops the incomplete pending vertices, returning how many were dropped.
    pub fn finish(&mut self) -> usize {
        let dropped = self.pending.len();
        self.pending.clear();
        dropped
    }

    /// Drains completed quads.
    pub fn take_quads(&mut self) -> Vec<BakedQuadCmd> {
        self.finish();
        std::mem::take(&mut self.completed)
    }
}

// ---------------------------------------------------------- MultiBufferSource

/// Minecraft `MultiBufferSource`: one [`VertexConsumer`] per `RenderType`,
/// flushing directly into a [`RenderFramePlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct MultiBufferSource {
    buffers: HashMap<RenderTypeKind, VertexConsumer>,
}

impl Default for MultiBufferSource {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiBufferSource {
    pub fn new() -> Self {
        Self { buffers: HashMap::new() }
    }

    /// The buffer for `render_type` (created on first use, pose re-snapshotted).
    pub fn get_buffer(&mut self, render_type: RenderTypeKind, pose: &PoseStack, model_id: impl Into<String>, block_pos: [i32; 3]) -> &mut VertexConsumer {
        let model_id = model_id.into();
        let entry = self.buffers.entry(render_type.clone()).or_insert_with(|| {
            VertexConsumer::new(pose, render_type.clone(), model_id.clone(), block_pos)
        });
        entry.set_pose(pose);
        entry.model_id = model_id;
        entry.block_pos = block_pos;
        entry
    }

    /// Buffer pre-created for the entity/block-entity render types.
    pub fn buffer(&mut self, render_type: RenderTypeKind) -> Option<&mut VertexConsumer> {
        self.buffers.get_mut(&render_type)
    }

    fn sorted_keys(&self) -> Vec<RenderTypeKind> {
        // RenderTypeKind is Hash+Eq but not Ord; sort by debug name so flush
        // order is deterministic.
        let mut keys: Vec<RenderTypeKind> = self.buffers.keys().cloned().collect();
        keys.sort_by_key(|k| format!("{k:?}"));
        keys
    }

    pub fn render_types(&self) -> Vec<RenderTypeKind> {
        self.sorted_keys()
    }

    pub fn quad_count(&self) -> usize {
        self.buffers.values().map(|b| b.completed.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.quad_count() == 0
    }

    pub fn clear(&mut self) {
        self.buffers.clear();
    }

    /// Drains one render type's quads (incomplete vertices dropped).
    pub fn take_quads(&mut self, render_type: &RenderTypeKind) -> Vec<BakedQuadCmd> {
        self.buffers.get_mut(render_type).map(|b| b.take_quads()).unwrap_or_default()
    }

    /// Flushes every quad as its own `WorldPassCmd::BakedQuad`.
    pub fn flush_world(&mut self, plan: &mut RenderFramePlan) -> usize {
        let mut flushed = 0;
        let keys = self.sorted_keys();
        for key in keys {
            for quad in self.take_quads(&key) {
                plan.push_world(WorldPassCmd::BakedQuad(quad));
                flushed += 1;
            }
        }
        flushed
    }

    /// Flushes grouped per render type into the hand pass (`CustomHandQuads`).
    pub fn flush_hand(&mut self, plan: &mut RenderFramePlan) -> usize {
        let mut flushed = 0;
        let keys = self.sorted_keys();
        for key in keys {
            let quads = self.take_quads(&key);
            flushed += quads.len();
            if !quads.is_empty() {
                plan.push_hand(HandPassCmd::CustomHandQuads { render_type: key, quads });
            }
        }
        flushed
    }

    /// Flushes grouped per render type as `WorldPassCmd::BlockEntityDraw`.
    pub fn flush_block_entity(&mut self, plan: &mut RenderFramePlan, block_entity_type: &str, block_pos: [i32; 3], pose: [[f32; 4]; 4], packed_light: u32, packed_overlay: u32) -> usize {
        self.flush_grouped(plan, |key, quads| WorldPassCmd::BlockEntityDraw {
            block_entity_type: block_entity_type.to_string(),
            block_pos,
            render_type: key,
            pose,
            packed_light,
            packed_overlay,
            quads,
        })
    }

    /// Flushes grouped per render type as `WorldPassCmd::EntityDraw`.
    pub fn flush_entity(&mut self, plan: &mut RenderFramePlan, entity_type: &str, entity_id: u64, pose: [[f32; 4]; 4], packed_light: u32) -> usize {
        self.flush_grouped(plan, |key, quads| WorldPassCmd::EntityDraw {
            entity_type: entity_type.to_string(),
            entity_id,
            render_type: key,
            pose,
            packed_light,
            quads,
        })
    }

    fn flush_grouped(&mut self, plan: &mut RenderFramePlan, mut make: impl FnMut(RenderTypeKind, Vec<BakedQuadCmd>) -> WorldPassCmd) -> usize {
        let mut flushed = 0;
        let keys = self.sorted_keys();
        for key in keys {
            let quads = self.take_quads(&key);
            flushed += quads.len();
            if !quads.is_empty() {
                plan.push_world(make(key, quads));
            }
        }
        flushed
    }
}

// ------------------------------------------------------------------ contexts

/// Render context handed to a block-entity renderer: camera-relative world
/// position plus interpolation inputs (Minecraft BERs are block-anchored, so
/// interpolation applies to the camera-relative offset only).
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntityRenderContext {
    pub block_entity_type: String,
    pub block_pos: [i32; 3],
    pub camera_pos: [f64; 3],
    pub partial_tick: f32,
    pub packed_light: u32,
    pub packed_overlay: u32,
}

impl BlockEntityRenderContext {
    /// Camera-relative block position (the pose origin for this renderer).
    pub fn camera_relative_pos(&self) -> [f32; 3] {
        let world = [self.block_pos[0] as f64, self.block_pos[1] as f64, self.block_pos[2] as f64];
        camera_relative(world, self.camera_pos)
    }
}

/// One block entity instance to dispatch this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntityInstance {
    pub block_entity_type: String,
    pub block_pos: [i32; 3],
    pub packed_light: u32,
    pub packed_overlay: u32,
}

/// Render context handed to an entity renderer.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityRenderContext {
    pub entity_type: String,
    pub entity_id: u64,
    /// Position at previous tick `[x, y, z]` (world).
    pub prev_pos: [f64; 3],
    /// Position at current tick `[x, y, z]` (world).
    pub pos: [f64; 3],
    pub prev_yaw_deg: f32,
    pub yaw_deg: f32,
    pub camera_pos: [f64; 3],
    pub partial_tick: f32,
    pub packed_light: u32,
}

impl EntityRenderContext {
    /// Partial-tick interpolated world position.
    pub fn interpolated_pos(&self) -> [f64; 3] {
        interpolate_vec3(self.prev_pos, self.pos, self.partial_tick)
    }

    /// Camera-relative interpolated position (the pose origin).
    pub fn camera_relative_pos(&self) -> [f32; 3] {
        camera_relative(self.interpolated_pos(), self.camera_pos)
    }

    /// Partial-tick interpolated yaw, shortest arc.
    pub fn interpolated_yaw_deg(&self) -> f32 {
        interpolate_yaw_deg(self.prev_yaw_deg, self.yaw_deg, self.partial_tick)
    }
}

/// One entity instance to dispatch this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityInstance {
    pub entity_type: String,
    pub entity_id: u64,
    pub prev_pos: [f64; 3],
    pub pos: [f64; 3],
    pub prev_yaw_deg: f32,
    pub yaw_deg: f32,
    pub packed_light: u32,
}

// ------------------------------------------------------------------ renderers

/// Minecraft `BlockEntityRenderer<T>`.
pub trait BlockEntityRenderer: Send {
    fn render(&self, ctx: &BlockEntityRenderContext, pose_stack: &mut PoseStack, buffers: &mut MultiBufferSource);
}

/// Minecraft `EntityRenderer<T>`.
pub trait EntityRenderer: Send {
    fn render(&self, ctx: &EntityRenderContext, pose_stack: &mut PoseStack, buffers: &mut MultiBufferSource);
}

/// Closure-backed block-entity renderer (registration convenience).
pub struct BlockEntityRendererFn<F: Fn(&BlockEntityRenderContext, &mut PoseStack, &mut MultiBufferSource) + Send>(pub F);
impl<F: Fn(&BlockEntityRenderContext, &mut PoseStack, &mut MultiBufferSource) + Send> BlockEntityRenderer for BlockEntityRendererFn<F> {
    fn render(&self, ctx: &BlockEntityRenderContext, pose_stack: &mut PoseStack, buffers: &mut MultiBufferSource) {
        (self.0)(ctx, pose_stack, buffers);
    }
}

/// Closure-backed entity renderer (registration convenience).
pub struct EntityRendererFn<F: Fn(&EntityRenderContext, &mut PoseStack, &mut MultiBufferSource) + Send>(pub F);
impl<F: Fn(&EntityRenderContext, &mut PoseStack, &mut MultiBufferSource) + Send> EntityRenderer for EntityRendererFn<F> {
    fn render(&self, ctx: &EntityRenderContext, pose_stack: &mut PoseStack, buffers: &mut MultiBufferSource) {
        (self.0)(ctx, pose_stack, buffers);
    }
}

/// Registry dispatching block-entity renderers by type id.
#[derive(Default)]
pub struct BlockEntityRenderRegistry {
    renderers: BTreeMap<String, Box<dyn BlockEntityRenderer>>,
}

impl BlockEntityRenderRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&mut self, block_entity_type: impl Into<String>, renderer: Box<dyn BlockEntityRenderer>) {
        self.renderers.insert(block_entity_type.into(), renderer);
    }
    pub fn register_fn<F: Fn(&BlockEntityRenderContext, &mut PoseStack, &mut MultiBufferSource) + Send + 'static>(&mut self, block_entity_type: impl Into<String>, f: F) {
        self.register(block_entity_type, Box::new(BlockEntityRendererFn(f)));
    }
    pub fn contains(&self, block_entity_type: &str) -> bool {
        self.renderers.contains_key(block_entity_type)
    }
    pub fn types(&self) -> Vec<String> {
        self.renderers.keys().cloned().collect()
    }
    pub fn len(&self) -> usize {
        self.renderers.len()
    }
    pub fn is_empty(&self) -> bool {
        self.renderers.is_empty()
    }

    /// Renders every instance with a registered renderer into `plan`, in
    /// instance order. Unregistered types are skipped. Returns quads flushed.
    pub fn render_all(&self, instances: &[BlockEntityInstance], camera_pos: [f64; 3], partial_tick: f32, plan: &mut RenderFramePlan) -> usize {
        let mut flushed = 0;
        for instance in instances {
            let Some(renderer) = self.renderers.get(&instance.block_entity_type) else { continue };
            let ctx = BlockEntityRenderContext {
                block_entity_type: instance.block_entity_type.clone(),
                block_pos: instance.block_pos,
                camera_pos,
                partial_tick,
                packed_light: instance.packed_light,
                packed_overlay: instance.packed_overlay,
            };
            let rel = ctx.camera_relative_pos();
            let mut pose_stack = PoseStack::with_base(translation_mat(rel[0], rel[1], rel[2]));
            let mut buffers = MultiBufferSource::new();
            renderer.render(&ctx, &mut pose_stack, &mut buffers);
            flushed += buffers.flush_block_entity(plan, &instance.block_entity_type, instance.block_pos, pose_stack.last(), instance.packed_light, instance.packed_overlay);
        }
        flushed
    }
}

/// Registry dispatching entity renderers by type id.
#[derive(Default)]
pub struct EntityRenderRegistry {
    renderers: BTreeMap<String, Box<dyn EntityRenderer>>,
}

impl EntityRenderRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&mut self, entity_type: impl Into<String>, renderer: Box<dyn EntityRenderer>) {
        self.renderers.insert(entity_type.into(), renderer);
    }
    pub fn register_fn<F: Fn(&EntityRenderContext, &mut PoseStack, &mut MultiBufferSource) + Send + 'static>(&mut self, entity_type: impl Into<String>, f: F) {
        self.register(entity_type, Box::new(EntityRendererFn(f)));
    }
    pub fn contains(&self, entity_type: &str) -> bool {
        self.renderers.contains_key(entity_type)
    }
    pub fn types(&self) -> Vec<String> {
        self.renderers.keys().cloned().collect()
    }
    pub fn len(&self) -> usize {
        self.renderers.len()
    }
    pub fn is_empty(&self) -> bool {
        self.renderers.is_empty()
    }

    /// Renders every instance with a registered renderer into `plan`, in
    /// instance order, poses anchored at the camera-relative interpolated
    /// position. Unregistered types are skipped. Returns quads flushed.
    pub fn render_all(&self, instances: &[EntityInstance], camera_pos: [f64; 3], partial_tick: f32, plan: &mut RenderFramePlan) -> usize {
        let mut flushed = 0;
        for instance in instances {
            let Some(renderer) = self.renderers.get(&instance.entity_type) else { continue };
            let ctx = EntityRenderContext {
                entity_type: instance.entity_type.clone(),
                entity_id: instance.entity_id,
                prev_pos: instance.prev_pos,
                pos: instance.pos,
                prev_yaw_deg: instance.prev_yaw_deg,
                yaw_deg: instance.yaw_deg,
                camera_pos,
                partial_tick,
                packed_light: instance.packed_light,
            };
            let rel = ctx.camera_relative_pos();
            let mut pose_stack = PoseStack::with_base(translation_mat(rel[0], rel[1], rel[2]));
            let mut buffers = MultiBufferSource::new();
            renderer.render(&ctx, &mut pose_stack, &mut buffers);
            flushed += buffers.flush_entity(plan, &instance.entity_type, instance.entity_id, pose_stack.last(), instance.packed_light);
        }
        flushed
    }
}
