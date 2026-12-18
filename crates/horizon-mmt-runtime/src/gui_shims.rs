//! GUI, Container, Screen, Widget, and JEI/EMI client shims (Wave 3-1).
//!
//! Headless, dependency-light model of the client GUI slice that ATM10 mods
//! touch most: `AbstractContainerMenu` slot grids with a carried cursor stack,
//! `AbstractContainerScreen` rendering/input dispatch, `GuiGraphics` draw
//! recording into `horizon_mmt_render::GuiDrawCmd`, classic widgets
//! (`Button`, `EditBox`, `Checkbox`), and a structural JEI/EMI
//! (`IModPlugin` / `IRecipeCategory` / `IGuiContainerHandler`) registry.
//!
//! Everything is exercised from Cranelift-compiled mod code through the
//! [`gui_host_hooks`] table (hook ids 1100+, disjoint from the 1000-range
//! `ClientHostAbi` table in [`crate::host_abi`] and the 1..=599
//! `mchyper-jvmrt-core` range), which shares the uniform
//! `mchyper_jvmrt_core::host_abi::HostHookFn` signature.

use std::collections::HashMap;

use horizon_mmt_render::{GuiDrawCmd, RectCmd, RenderFramePlan, SpriteCmd, TextCmd};
use mchyper_jvmrt_core::host_abi::HostHookFn;
use serde::{Deserialize, Serialize};

// ---- GLFW-ish key / modifier constants (matches vanilla input codes) ----

pub const KEY_BACKSPACE: i32 = 259;
pub const KEY_DELETE: i32 = 261;
pub const KEY_RIGHT: i32 = 262;
pub const KEY_LEFT: i32 = 263;
pub const KEY_END: i32 = 268;
pub const KEY_HOME: i32 = 269;
pub const KEY_ENTER: i32 = 257;
pub const KEY_ESCAPE: i32 = 256;

pub const MOD_SHIFT: i32 = 0x1;
pub const MOD_CONTROL: i32 = 0x2;
pub const MOD_ALT: i32 = 0x4;

/// Default GUI atlas used by `blitSprite` when a mod only names a sprite.
pub const DEFAULT_GUI_ATLAS: &str = "minecraft:textures/atlas/gui.png";

/// Minecraft's default font advance: 6px per character.
pub const FONT_CHAR_WIDTH: i32 = 6;

// ---- Geometry ----

/// Axis-aligned 2D rectangle in GUI pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect2 {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect2 {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Exclusive right edge (`x + width`), matching vanilla bounds checks.
    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    /// Exclusive bottom edge (`y + height`).
    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    /// Half-open hit test: `x <= px < right && y <= py < bottom`.
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }

    pub const fn intersects(&self, other: Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

// ---- Pose stack + GuiGraphics recorder ----

/// 2D GUI pose: translation plus per-axis scale (vanilla `PoseStack` subset).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GuiPose {
    pub tx: f32,
    pub ty: f32,
    pub sx: f32,
    pub sy: f32,
}

impl Default for GuiPose {
    fn default() -> Self {
        Self {
            tx: 0.0,
            ty: 0.0,
            sx: 1.0,
            sy: 1.0,
        }
    }
}

/// `GuiGraphics.pose()` stack: `pushPose` / `popPose` / `translate` / `scale`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PoseStack {
    current: GuiPose,
    stack: Vec<GuiPose>,
}

impl PoseStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> GuiPose {
        self.current
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Saves the current pose (`pose().pushPose()`); returns the new depth.
    pub fn push_pose(&mut self) -> i32 {
        self.stack.push(self.current);
        self.stack.len() as i32
    }

    /// Restores the pose saved by the matching [`Self::push_pose`].
    /// Returns `false` (no-op) when the stack is empty, mirroring vanilla's
    /// lenient pop. `pop_pose` returns the remaining depth.
    pub fn pop_pose(&mut self) -> bool {
        match self.stack.pop() {
            Some(prev) => {
                self.current = prev;
                true
            }
            None => false,
        }
    }

    /// `pose().translate(dx, dy)` in current-scale space.
    pub fn translate(&mut self, dx: f32, dy: f32) -> GuiPose {
        self.current.tx += dx * self.current.sx;
        self.current.ty += dy * self.current.sy;
        self.current
    }

    /// `pose().scale(sx, sy)` — multiplies the current scale.
    pub fn scale(&mut self, sx: f32, sy: f32) -> GuiPose {
        self.current.sx *= sx;
        self.current.sy *= sy;
        self.current
    }

    fn map_x(&self, x: i32) -> i32 {
        (self.current.tx + x as f32 * self.current.sx).round() as i32
    }

    fn map_y(&self, y: i32) -> i32 {
        (self.current.ty + y as f32 * self.current.sy).round() as i32
    }

    fn map_w(&self, w: i32) -> i32 {
        (w as f32 * self.current.sx).round() as i32
    }

    fn map_h(&self, h: i32) -> i32 {
        (h as f32 * self.current.sy).round() as i32
    }
}

/// Headless `GuiGraphics`: every draw call is recorded as a
/// [`horizon_mmt_render::GuiDrawCmd`] with the active pose applied, ready to
/// land in a [`RenderFramePlan`] GUI pass.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuiGraphicsRecorder {
    pub commands: Vec<GuiDrawCmd>,
    pose_stack: PoseStack,
}

impl GuiGraphicsRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// `guiGraphics.pose()` — mutate translation/scale between draw calls.
    pub fn pose(&mut self) -> &mut PoseStack {
        &mut self.pose_stack
    }

    /// Direct `pose().pushPose()` shortcut.
    pub fn push_pose(&mut self) -> i32 {
        self.pose_stack.push_pose()
    }

    /// Direct `pose().popPose()` shortcut.
    pub fn pop_pose(&mut self) -> bool {
        self.pose_stack.pop_pose()
    }

    /// `GuiGraphics.blit(atlas, x, y, w, h, u0, v0, u1, v1, tint)`.
    #[allow(clippy::too_many_arguments)]
    pub fn blit(
        &mut self,
        atlas: impl Into<String>,
        sprite: impl Into<String>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        tint_argb: u32,
    ) {
        let p = &self.pose_stack;
        self.commands.push(GuiDrawCmd::Sprite(SpriteCmd {
            atlas: atlas.into(),
            sprite: sprite.into(),
            x: p.map_x(x),
            y: p.map_y(y),
            width: p.map_w(width),
            height: p.map_h(height),
            u0,
            v0,
            u1,
            v1,
            tint_argb,
        }));
    }

    /// `GuiGraphics.blitSprite(sprite, x, y)` — 16x16 sprite from the GUI atlas.
    pub fn blit_sprite(&mut self, sprite: impl Into<String>, x: i32, y: i32) {
        self.blit(
            DEFAULT_GUI_ATLAS,
            sprite,
            x,
            y,
            16,
            16,
            0.0,
            0.0,
            1.0,
            1.0,
            0xFFFF_FFFF,
        );
    }

    /// `GuiGraphics.blitSprite(sprite, w, h, x, y)` sized variant.
    pub fn blit_sprite_sized(&mut self, sprite: impl Into<String>, x: i32, y: i32, w: i32, h: i32) {
        self.blit(
            DEFAULT_GUI_ATLAS,
            sprite,
            x,
            y,
            w,
            h,
            0.0,
            0.0,
            1.0,
            1.0,
            0xFFFF_FFFF,
        );
    }

    /// `Font.drawInBatch` / `GuiGraphics.drawString` — returns pixel width at
    /// the active pose scale.
    pub fn draw_string(
        &mut self,
        text: impl Into<String>,
        x: i32,
        y: i32,
        color_argb: u32,
        shadow: bool,
    ) -> i32 {
        let text = text.into();
        let width = font_width(&text);
        let p = &self.pose_stack;
        self.commands.push(GuiDrawCmd::Text(TextCmd {
            x: p.map_x(x),
            y: p.map_y(y),
            text,
            color_argb,
            shadow,
        }));
        (width as f32 * p.current.sx).round() as i32
    }

    /// `GuiGraphics.fill(x0, y0, x1, y1, color)`.
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color_argb: u32) {
        let p = &self.pose_stack;
        self.commands.push(GuiDrawCmd::Rect(RectCmd {
            x0: p.map_x(x0),
            y0: p.map_y(y0),
            x1: p.map_x(x1),
            y1: p.map_y(y1),
            color_argb,
            gradient_bottom_argb: None,
        }));
    }

    /// `GuiGraphics.fillGradient(x0, y0, x1, y1, top, bottom)`.
    pub fn fill_gradient(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        top_argb: u32,
        bottom_argb: u32,
    ) {
        let p = &self.pose_stack;
        self.commands.push(GuiDrawCmd::Rect(RectCmd {
            x0: p.map_x(x0),
            y0: p.map_y(y0),
            x1: p.map_x(x1),
            y1: p.map_y(y1),
            color_argb: top_argb,
            gradient_bottom_argb: Some(bottom_argb),
        }));
    }

    /// `GuiGraphics.renderTooltip(font, lines, mouseX, mouseY)`.
    pub fn render_tooltip(
        &mut self,
        lines: impl IntoIterator<Item = impl Into<String>>,
        mouse_x: i32,
        mouse_y: i32,
    ) {
        let p = &self.pose_stack;
        let (mx, my) = (p.map_x(mouse_x), p.map_y(mouse_y));
        self.commands.push(GuiDrawCmd::Tooltip {
            lines: lines.into_iter().map(Into::into).collect(),
            mouse_x: mx,
            mouse_y: my,
        });
    }

    /// `GuiGraphics.renderItem(stack, x, y)` / `renderFakeItem`.
    pub fn render_item(&mut self, item_id: impl Into<String>, count: u32, x: i32, y: i32) {
        let p = &self.pose_stack;
        self.commands.push(GuiDrawCmd::ItemStack {
            item_id: item_id.into(),
            count: count as i32,
            x: p.map_x(x),
            y: p.map_y(y),
        });
    }

    /// `sparkle`/`apply elapsed` safe wrapper: appends this recording onto a
    /// frame plan's GUI pass.
    pub fn apply_to(&self, plan: &mut RenderFramePlan) {
        plan.gui_pass.extend(self.commands.iter().cloned());
    }

    /// Wraps the recording as a standalone GUI-only [`RenderFramePlan`].
    pub fn to_frame_plan(&self, frame_index: u64) -> RenderFramePlan {
        let mut plan = RenderFramePlan::new(frame_index);
        self.apply_to(&mut plan);
        plan
    }
}

/// Default-font pixel width: 6px per `char` (matches `ClientHostAbi::font_width`).
pub fn font_width(text: &str) -> i32 {
    text.chars().count() as i32 * FONT_CHAR_WIDTH
}

// ---- Item stacks, slots, and the container menu state machine ----

/// Minimal `ItemStack`: item id, count, and vanilla `maxStackSize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    pub item_id: String,
    pub count: u32,
    pub max_stack: u32,
}

impl ItemStack {
    pub fn new(item_id: impl Into<String>, count: u32) -> Self {
        Self {
            item_id: item_id.into(),
            count,
            max_stack: 64,
        }
    }

    pub fn with_max(item_id: impl Into<String>, count: u32, max_stack: u32) -> Self {
        Self {
            item_id: item_id.into(),
            count,
            max_stack: max_stack.max(1),
        }
    }

    /// Vanilla emptiness: no item id or a zero count is an empty stack.
    pub fn is_empty(&self) -> bool {
        self.count == 0 || self.item_id.is_empty()
    }

    pub fn same_item(&self, other: &Self) -> bool {
        !self.is_empty() && !other.is_empty() && self.item_id == other.item_id
    }
}

/// One `Slot` of an `AbstractContainerMenu`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub stack: Option<ItemStack>,
    /// Slot-level cap (`Slot.getMaxStackSize`), default 64.
    pub max_limit: u32,
    /// Inventory region: 0 = container/machine, 1 = player. Shift-click
    /// moves stacks between regions, like vanilla `quickMoveStack`.
    pub region: u32,
    /// `Slot.mayPlace` forbids manual placement (result/output slots).
    pub read_only: bool,
    /// Output/result slots may be shift-clicked *out of* but never into.
    pub output_only: bool,
    /// Optional `mayPlace` allowlist of item ids (empty = any item).
    pub allowlist: Vec<String>,
}

impl Slot {
    pub fn new(region: u32) -> Self {
        Self {
            stack: None,
            max_limit: 64,
            region,
            read_only: false,
            output_only: false,
            allowlist: Vec::new(),
        }
    }

    pub fn with_stack(region: u32, stack: ItemStack) -> Self {
        let mut slot = Self::new(region);
        if !stack.is_empty() {
            slot.stack = Some(stack);
        }
        slot
    }

    /// Effective capacity for `stack` in this slot:
    /// `min(slot.max_limit, stack.max_stack)`.
    pub fn limit_for(&self, stack: &ItemStack) -> u32 {
        self.max_limit.min(stack.max_stack)
    }

    /// `Slot.mayPlace(stack)`: read-only/output slots refuse placement, and
    /// an allowlist restricts which items may enter.
    pub fn may_place(&self, stack: &ItemStack) -> bool {
        if stack.is_empty() || self.read_only || self.output_only {
            return false;
        }
        self.allowlist.is_empty() || self.allowlist.iter().any(|id| id == &stack.item_id)
    }

    /// Free room for more of `stack`'s item (0 when the slot holds another item).
    pub fn room_for(&self, stack: &ItemStack) -> u32 {
        match &self.stack {
            None => {
                if self.may_place(stack) {
                    self.limit_for(stack)
                } else {
                    0
                }
            }
            Some(existing) if existing.same_item(stack) => {
                self.limit_for(stack).saturating_sub(existing.count)
            }
            Some(_) => 0,
        }
    }
}

/// Errors from slot/menu operations (never panics across the host boundary).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuiError {
    InvalidSlot(i32),
}

impl std::fmt::Display for GuiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSlot(idx) => write!(f, "invalid slot index {idx}"),
        }
    }
}

impl std::error::Error for GuiError {}

/// Headless `AbstractContainerMenu`: slot grid plus the carried cursor stack,
/// with vanilla left/right/shift-click (`clicked(PICKUP/QUICK_MOVE)`)
/// semantics. Every click conserves items:
/// `total_items()` before an operation equals it after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbstractContainerMenu {
    pub slots: Vec<Slot>,
    /// Stack on the cursor (`menu.getCarried()`), empty = `None`.
    pub carried: Option<ItemStack>,
    pub container_id: i32,
}

impl AbstractContainerMenu {
    pub fn new(container_id: i32, slots: Vec<Slot>) -> Self {
        Self {
            slots,
            carried: None,
            container_id,
        }
    }

    /// Chest-shaped menu: `cols x rows` container slots (region 0) followed by
    /// the 36 player slots (region 1: 27 main + 9 hotbar).
    pub fn chest(container_id: i32, cols: usize, rows: usize) -> Self {
        let mut slots: Vec<Slot> = (0..cols * rows).map(|_| Slot::new(0)).collect();
        slots.extend((0..36).map(|_| Slot::new(1)));
        Self::new(container_id, slots)
    }

    /// Plain menu with `slot_count` slots in a single region.
    pub fn flat(container_id: i32, slot_count: usize) -> Self {
        Self::new(
            container_id,
            (0..slot_count).map(|_| Slot::new(0)).collect(),
        )
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn get_slot(&self, index: usize) -> Option<&Slot> {
        self.slots.get(index)
    }

    /// Seeds a slot directly (host setup / save restore), normalizing empty
    /// stacks to `None`.
    pub fn set_slot(&mut self, index: usize, stack: Option<ItemStack>) -> Result<(), GuiError> {
        let slot = self
            .slots
            .get_mut(index)
            .ok_or(GuiError::InvalidSlot(index as i32))?;
        slot.stack = stack.filter(|s| !s.is_empty());
        Ok(())
    }

    pub fn set_carried(&mut self, stack: Option<ItemStack>) {
        self.carried = stack.filter(|s| !s.is_empty());
    }

    /// Total item count across all slots **and** the carried cursor stack.
    pub fn total_items(&self) -> u32 {
        let in_slots: u32 = self
            .slots
            .iter()
            .filter_map(|s| s.stack.as_ref())
            .map(|s| s.count)
            .sum();
        in_slots + self.carried.as_ref().map_or(0, |s| s.count)
    }

    /// Total count of one item id (slots + carried).
    pub fn total_of(&self, item_id: &str) -> u32 {
        let in_slots: u32 = self
            .slots
            .iter()
            .filter_map(|s| s.stack.as_ref())
            .filter(|s| s.item_id == item_id)
            .map(|s| s.count)
            .sum();
        in_slots
            + self
                .carried
                .as_ref()
                .filter(|s| s.item_id == item_id)
                .map_or(0, |s| s.count)
    }

    /// Conservation oracle: `true` iff the menu still holds `before` items.
    pub fn verify_conservation(&self, before: u32) -> bool {
        self.total_items() == before
    }

    fn slot_mut(&mut self, index: usize) -> Result<&mut Slot, GuiError> {
        self.slots
            .get_mut(index)
            .ok_or(GuiError::InvalidSlot(index as i32))
    }

    /// Left-click (`PICKUP`, button 0). Returns items moved.
    ///
    /// * carried empty, slot filled -> pick up the whole stack
    /// * carried filled, slot empty  -> place up to the slot limit
    /// * same item                    -> merge up to the slot limit
    /// * different items              -> swap the two stacks
    pub fn click_left(&mut self, index: usize) -> Result<u32, GuiError> {
        if index >= self.slots.len() {
            return Err(GuiError::InvalidSlot(index as i32));
        }
        let carried = self.carried.take();
        let existing = self.slots[index].stack.take();
        let moved = match (carried, existing) {
            (None, None) => 0,
            (None, Some(stack)) => {
                let moved = stack.count;
                self.carried = Some(stack);
                moved
            }
            (Some(mut stack), None) => {
                if self.slots[index].may_place(&stack) {
                    let limit = self.slots[index].limit_for(&stack);
                    let placed = stack.count.min(limit);
                    stack.count -= placed;
                    self.slots[index].stack = Some(ItemStack {
                        count: placed,
                        ..stack.clone()
                    });
                    if stack.count > 0 {
                        self.carried = Some(stack);
                    }
                    placed
                } else {
                    self.carried = Some(stack);
                    0
                }
            }
            (Some(carried_stack), Some(mut existing)) => {
                if existing.same_item(&carried_stack) && self.slots[index].may_place(&carried_stack)
                {
                    let room = self.slots[index]
                        .limit_for(&carried_stack)
                        .saturating_sub(existing.count);
                    let moved = room.min(carried_stack.count);
                    existing.count += moved;
                    let mut rest = carried_stack;
                    rest.count -= moved;
                    self.slots[index].stack = Some(existing);
                    if rest.count > 0 {
                        self.carried = Some(rest);
                    }
                    moved
                } else {
                    // Vanilla left-click on a different item swaps the stacks.
                    self.carried = Some(existing);
                    let moved = carried_stack.count;
                    self.slots[index].stack = Some(carried_stack);
                    moved
                }
            }
        };
        Ok(moved)
    }

    /// Right-click (`PICKUP`, button 1). Returns items moved.
    ///
    /// * carried empty, slot filled     -> pick up half, rounded up
    /// * carried filled, slot empty/same -> place exactly one item
    /// * different items                 -> no-op (vanilla does not swap here)
    pub fn click_right(&mut self, index: usize) -> Result<u32, GuiError> {
        if index >= self.slots.len() {
            return Err(GuiError::InvalidSlot(index as i32));
        }
        let existing = self.slots[index].stack.take();
        let moved = match existing {
            None => match self.carried.take() {
                None => 0,
                Some(mut stack) => {
                    if self.slots[index].may_place(&stack) {
                        stack.count -= 1;
                        self.slots[index].stack = Some(ItemStack {
                            count: 1,
                            ..stack.clone()
                        });
                        if stack.count > 0 {
                            self.carried = Some(stack);
                        }
                        1
                    } else {
                        self.carried = Some(stack);
                        0
                    }
                }
            },
            Some(mut existing) => match self.carried.take() {
                None => {
                    let taken = existing.count.div_ceil(2);
                    existing.count -= taken;
                    self.carried = Some(ItemStack {
                        count: taken,
                        ..existing.clone()
                    });
                    if existing.count > 0 {
                        self.slots[index].stack = Some(existing);
                    }
                    taken
                }
                Some(mut carried_stack) => {
                    if existing.same_item(&carried_stack)
                        && self.slots[index].may_place(&carried_stack)
                        && existing.count < self.slots[index].limit_for(&carried_stack)
                    {
                        existing.count += 1;
                        carried_stack.count -= 1;
                        self.slots[index].stack = Some(existing);
                        if carried_stack.count > 0 {
                            self.carried = Some(carried_stack);
                        }
                        1
                    } else {
                        self.slots[index].stack = Some(existing);
                        self.carried = Some(carried_stack);
                        0
                    }
                }
            },
        };
        Ok(moved)
    }

    /// Shift-click (`quickMoveStack`): move as much of the slot's stack as
    /// possible into the *other* region — merging into same-item stacks first
    /// (respecting each slot's limit), then empty slots. Output slots may be
    /// shifted out of but refuse placement. Returns items moved.
    pub fn shift_click(&mut self, index: usize) -> Result<u32, GuiError> {
        let source_region = self.slot_mut(index)?.region;
        if let Some(stack) = &self.slots[index].stack {
            if stack.is_empty() {
                return Ok(0);
            }
        } else {
            return Ok(0);
        }
        if self.carried.is_some() {
            return Ok(0);
        }
        let Some(mut moving) = self.slots[index].stack.take() else {
            return Ok(0);
        };
        let mut moved = 0u32;
        // Pass 1: merge into existing stacks of the same item in other regions.
        // Pass 2: place into empty slots. (Vanilla `moveItemStackTo` order.)
        for pass in 0..2 {
            for slot in self
                .slots
                .iter_mut()
                .enumerate()
                .filter_map(|(i, s)| (i != index && s.region != source_region).then_some(s))
            {
                if moving.count == 0 {
                    break;
                }
                let is_empty = slot.stack.is_none();
                if (pass == 0) == is_empty {
                    continue;
                }
                let room = slot.room_for(&moving);
                if room == 0 {
                    continue;
                }
                let take = room.min(moving.count);
                if let Some(existing) = slot.stack.as_mut() {
                    existing.count += take;
                } else {
                    slot.stack = Some(ItemStack {
                        count: take,
                        ..moving.clone()
                    });
                }
                moving.count -= take;
                moved += take;
            }
            if moving.count == 0 {
                break;
            }
        }
        if moving.count > 0 {
            self.slots[index].stack = Some(moving);
        }
        Ok(moved)
    }
}

// ---- Widgets ----

/// Shared `AbstractWidget` state: bounds, visibility, activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetBase {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub visible: bool,
    pub active: bool,
}

impl WidgetBase {
    pub fn new(id: u32, x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            id,
            x,
            y,
            width,
            height,
            visible: true,
            active: true,
        }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn bounds(&self) -> Rect2 {
        Rect2::new(self.x, self.y, self.width, self.height)
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        self.bounds().contains(px, py)
    }
}

/// Client `Button` widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuiButton {
    pub base: WidgetBase,
    pub label: String,
    pub presses: u32,
}

impl GuiButton {
    pub fn new(id: u32, label: impl Into<String>, x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            base: WidgetBase::new(id, x, y, width, height),
            label: label.into(),
            presses: 0,
        }
    }

    /// `Button.onPress()` — increments the press counter.
    pub fn press(&mut self) -> u32 {
        self.presses = self.presses.saturating_add(1);
        self.presses
    }
}

/// Client `Checkbox` widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuiCheckbox {
    pub base: WidgetBase,
    pub label: String,
    pub selected: bool,
}

impl GuiCheckbox {
    pub fn new(id: u32, label: impl Into<String>, x: i32, y: i32) -> Self {
        let label = label.into();
        // Vanilla checkbox hit box is 20px tall, width follows the label.
        let width = 20 + 4 + font_width(&label);
        Self {
            base: WidgetBase::new(id, x, y, width, 20),
            label,
            selected: false,
        }
    }

    /// `Checkbox.onPress()` — flips and returns the new state.
    pub fn toggle(&mut self) -> bool {
        self.selected = !self.selected;
        self.selected
    }
}

/// Client `EditBox` widget: text buffer with a char-index cursor, selection
/// range, internal clipboard, and vanilla key/char handling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditBox {
    pub base: WidgetBase,
    pub text: String,
    pub cursor: usize,
    /// Selection anchor (char index); selection is `min(anchor,cursor)..=max(..)`.
    pub selection_anchor: usize,
    pub max_length: usize,
    pub clipboard: String,
    /// `setEditable` flag: read-only boxes reject edits but keep focus.
    pub editable: bool,
}

impl EditBox {
    pub fn new(id: u32, x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            base: WidgetBase::new(id, x, y, width, height),
            text: String::new(),
            cursor: 0,
            selection_anchor: 0,
            max_length: 32,
            clipboard: String::new(),
            editable: true,
        }
    }

    fn chars(&self) -> Vec<char> {
        self.text.chars().collect()
    }

    fn rebuild(&mut self, chars: &[char]) {
        self.text = chars.iter().collect();
    }

    /// Value as the mod sees it (`editBox.getValue()`).
    pub fn value(&self) -> &str {
        &self.text
    }

    pub fn cursor_pos(&self) -> usize {
        self.cursor
    }

    /// Selected range `(start, end)` in char indices (empty when collapsed).
    pub fn selection(&self) -> (usize, usize) {
        (
            self.selection_anchor.min(self.cursor),
            self.selection_anchor.max(self.cursor),
        )
    }

    pub fn has_selection(&self) -> bool {
        let (a, b) = self.selection();
        a != b
    }

    pub fn selected_text(&self) -> String {
        let (a, b) = self.selection();
        self.chars()[a..b].iter().collect()
    }

    /// `setValue`: replaces text (clamped to `max_length`), cursor to end.
    pub fn set_text(&mut self, text: &str) {
        let taken: String = text.chars().take(self.max_length).collect();
        self.cursor = taken.chars().count();
        self.selection_anchor = self.cursor;
        self.text = taken;
    }

    pub fn move_cursor_to(&mut self, pos: usize) {
        self.cursor = pos.min(self.text.chars().count());
        self.selection_anchor = self.cursor;
    }

    /// Extends the selection to `pos` (shift+arrow style).
    pub fn extend_selection_to(&mut self, pos: usize) {
        self.cursor = pos.min(self.text.chars().count());
    }

    pub fn select_all(&mut self) {
        self.selection_anchor = 0;
        self.cursor = self.text.chars().count();
    }

    fn delete_selection(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (a, b) = self.selection();
        let mut chars = self.chars();
        chars.drain(a..b);
        self.rebuild(&chars);
        self.cursor = a;
        self.selection_anchor = a;
        true
    }

    /// Copies the selection into the internal clipboard (Ctrl+C).
    pub fn copy_selection(&mut self) -> String {
        self.clipboard = self.selected_text();
        self.clipboard.clone()
    }

    /// Cuts the selection into the clipboard (Ctrl+X).
    pub fn cut_selection(&mut self) -> String {
        let copied = self.copy_selection();
        if self.editable {
            self.delete_selection();
        }
        copied
    }

    /// Pastes the clipboard at the cursor (Ctrl+V), replacing any selection.
    pub fn paste_clipboard(&mut self) -> bool {
        let clip = self.clipboard.clone();
        self.insert_text(&clip)
    }

    /// Inserts text at the cursor, replacing the selection and respecting
    /// `max_length`. Control characters are rejected. Returns success.
    pub fn insert_text(&mut self, text: &str) -> bool {
        if !self.editable {
            return false;
        }
        let incoming: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
        if incoming.is_empty() {
            return false;
        }
        if self.has_selection() {
            self.delete_selection();
        }
        let mut chars = self.chars();
        let room = self.max_length.saturating_sub(chars.len());
        if room == 0 {
            return false;
        }
        let take = room.min(incoming.len());
        for (i, ch) in incoming[..take].iter().enumerate() {
            chars.insert(self.cursor + i, *ch);
        }
        self.rebuild(&chars);
        self.cursor += take;
        self.selection_anchor = self.cursor;
        true
    }

    /// `EditBox.charTyped`: a single typed character at the cursor.
    pub fn char_typed(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        let mut buf = [0u8; 4];
        self.insert_text(ch.encode_utf8(&mut buf))
    }

    /// `EditBox.keyPressed`: navigation + editing keys. `modifiers` uses the
    /// [`MOD_CONTROL`]/[`MOD_SHIFT`] bits. Returns whether the key was handled.
    pub fn key_pressed(&mut self, key: i32, modifiers: i32) -> bool {
        let len = self.text.chars().count();
        let ctrl = modifiers & MOD_CONTROL != 0;
        let shift = modifiers & MOD_SHIFT != 0;
        match key {
            KEY_BACKSPACE => {
                if !self.editable {
                    return true;
                }
                if self.delete_selection() {
                    return true;
                }
                if self.cursor > 0 {
                    let mut chars = self.chars();
                    chars.remove(self.cursor - 1);
                    self.rebuild(&chars);
                    self.cursor -= 1;
                    self.selection_anchor = self.cursor;
                }
                true
            }
            KEY_DELETE => {
                if !self.editable {
                    return true;
                }
                if self.delete_selection() {
                    return true;
                }
                if self.cursor < len {
                    let mut chars = self.chars();
                    chars.remove(self.cursor);
                    self.rebuild(&chars);
                    self.selection_anchor = self.cursor;
                }
                true
            }
            KEY_LEFT => {
                let target = if ctrl {
                    self.prev_word_start()
                } else {
                    self.cursor.saturating_sub(1)
                };
                if shift {
                    self.extend_selection_to(target);
                } else {
                    self.move_cursor_to(target);
                }
                true
            }
            KEY_RIGHT => {
                let target = if ctrl {
                    self.next_word_end(len)
                } else {
                    (self.cursor + 1).min(len)
                };
                if shift {
                    self.extend_selection_to(target);
                } else {
                    self.move_cursor_to(target);
                }
                true
            }
            KEY_HOME => {
                if shift {
                    self.extend_selection_to(0);
                } else {
                    self.move_cursor_to(0);
                }
                true
            }
            KEY_END => {
                if shift {
                    self.extend_selection_to(len);
                } else {
                    self.move_cursor_to(len);
                }
                true
            }
            65 if ctrl => {
                // Ctrl+A: select all
                self.select_all();
                true
            }
            67 if ctrl => {
                self.copy_selection();
                true
            }
            86 if ctrl => {
                self.paste_clipboard();
                true
            }
            88 if ctrl => {
                self.cut_selection();
                true
            }
            _ => false,
        }
    }

    fn prev_word_start(&self) -> usize {
        let chars = self.chars();
        let mut i = self.cursor.min(chars.len());
        while i > 0 && chars[i - 1] == ' ' {
            i -= 1;
        }
        while i > 0 && chars[i - 1] != ' ' {
            i -= 1;
        }
        i
    }

    fn next_word_end(&self, len: usize) -> usize {
        let chars = self.chars();
        let mut i = self.cursor.min(len);
        while i < len && chars[i] == ' ' {
            i += 1;
        }
        while i < len && chars[i] != ' ' {
            i += 1;
        }
        i
    }

    /// Cursor column from a click x inside the box (6px glyph advance).
    pub fn cursor_from_x(&self, px: i32) -> usize {
        let offset = (px - self.base.x).max(0) / FONT_CHAR_WIDTH;
        (offset as usize).min(self.text.chars().count())
    }
}

/// Any widget hosted by a [`ContainerScreenRuntime`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Widget {
    Button(GuiButton),
    EditBox(EditBox),
    Checkbox(GuiCheckbox),
}

impl Widget {
    pub fn id(&self) -> u32 {
        match self {
            Self::Button(b) => b.base.id,
            Self::EditBox(e) => e.base.id,
            Self::Checkbox(c) => c.base.id,
        }
    }

    pub fn base(&self) -> &WidgetBase {
        match self {
            Self::Button(b) => &b.base,
            Self::EditBox(e) => &e.base,
            Self::Checkbox(c) => &c.base,
        }
    }

    pub fn base_mut(&mut self) -> &mut WidgetBase {
        match self {
            Self::Button(b) => &mut b.base,
            Self::EditBox(e) => &mut e.base,
            Self::Checkbox(c) => &mut c.base,
        }
    }

    pub fn bounds(&self) -> Rect2 {
        self.base().bounds()
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        self.base().visible && self.base().active && self.base().contains(px, py)
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Button(_) => "button",
            Self::EditBox(_) => "edit_box",
            Self::Checkbox(_) => "checkbox",
        }
    }

    fn render(&self, recorder: &mut GuiGraphicsRecorder, focused: bool) {
        let b = self.base();
        match self {
            Self::Button(btn) => {
                let border = if focused { 0xFFFF_FF55 } else { 0xFFA0_A0A0 };
                recorder.fill(b.x, b.y, b.right(), b.bottom(), 0xFF404040);
                recorder.fill(b.x, b.y, b.right(), b.y + 1, border);
                recorder.fill(b.x, b.bottom() - 1, b.right(), b.bottom(), border);
                recorder.draw_string(&btn.label, b.x + 4, b.y + 6, 0xFFFF_FFFF, true);
            }
            Self::Checkbox(cb) => {
                let mark = if cb.selected { "x" } else { " " };
                recorder.fill(b.x, b.y, b.x + 20, b.bottom(), 0xFF202020);
                recorder.draw_string(mark, b.x + 7, b.y + 7, 0xFFFF_FFFF, false);
                recorder.draw_string(&cb.label, b.x + 24, b.y + 7, 0xFFFF_FFFF, false);
            }
            Self::EditBox(edit) => {
                let border = if focused { 0xFFFF_FFFF } else { 0xFF808080 };
                recorder.fill(b.x, b.y, b.right(), b.bottom(), 0xFF000000);
                recorder.fill(b.x, b.y, b.right(), b.y + 1, border);
                recorder.draw_string(&edit.text, b.x + 3, b.y + 5, 0xFFFF_FFFF, false);
                if focused {
                    let cx = b.x + 3 + edit.cursor as i32 * FONT_CHAR_WIDTH;
                    recorder.fill(cx, b.y + 4, cx + 1, b.bottom() - 3, 0xFFFF_FFFF);
                }
            }
        }
    }
}

// ---- Screen events + container screen runtime ----

/// Input/lifecycle events dispatched into a [`ContainerScreenRuntime`]
/// (`Screen.init`, `Screen.render`, `mouseClicked`, `keyPressed`, ...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ScreenEvent {
    Init {
        width: i32,
        height: i32,
    },
    Render {
        mouse_x: i32,
        mouse_y: i32,
        partial_tick: f32,
    },
    MouseButtonPressed {
        x: i32,
        y: i32,
        button: i32,
        modifiers: i32,
    },
    MouseButtonReleased {
        x: i32,
        y: i32,
        button: i32,
    },
    MouseMoved {
        x: i32,
        y: i32,
    },
    KeyPressed {
        key: i32,
        scancode: i32,
        modifiers: i32,
    },
    CharTyped {
        ch: char,
    },
    MouseScrolled {
        x: i32,
        y: i32,
        delta: f64,
    },
}

/// Slot-grid screen origin: slots render as 18px cells from here.
pub const SLOT_GRID_X: i32 = 8;
pub const SLOT_GRID_Y: i32 = 8;
pub const SLOT_CELL: i32 = 18;
pub const SLOT_GRID_COLS: i32 = 9;

/// Headless `AbstractContainerScreen`: owns a menu, a widget list, focus and
/// mouse state, and routes [`ScreenEvent`]s to widgets (top-most first) or
/// slot clicks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContainerScreenRuntime {
    pub menu: AbstractContainerMenu,
    pub widgets: Vec<Widget>,
    pub focused_widget: Option<u32>,
    pub mouse_x: i32,
    pub mouse_y: i32,
    pub width: i32,
    pub height: i32,
    pub initialized: bool,
    pub events: Vec<ScreenEvent>,
    next_widget_id: u32,
}

impl ContainerScreenRuntime {
    pub fn new(menu: AbstractContainerMenu) -> Self {
        Self {
            menu,
            widgets: Vec::new(),
            focused_widget: None,
            mouse_x: 0,
            mouse_y: 0,
            width: 0,
            height: 0,
            initialized: false,
            events: Vec::new(),
            next_widget_id: 1,
        }
    }

    fn alloc_widget_id(&mut self) -> u32 {
        let id = self.next_widget_id;
        self.next_widget_id = self.next_widget_id.saturating_add(1);
        id
    }

    pub fn add_button(
        &mut self,
        label: impl Into<String>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> u32 {
        let id = self.alloc_widget_id();
        self.widgets.push(Widget::Button(GuiButton::new(
            id, label, x, y, width, height,
        )));
        id
    }

    pub fn add_edit_box(&mut self, x: i32, y: i32, width: i32, height: i32) -> u32 {
        let id = self.alloc_widget_id();
        self.widgets
            .push(Widget::EditBox(EditBox::new(id, x, y, width, height)));
        id
    }

    pub fn add_checkbox(&mut self, label: impl Into<String>, x: i32, y: i32) -> u32 {
        let id = self.alloc_widget_id();
        self.widgets
            .push(Widget::Checkbox(GuiCheckbox::new(id, label, x, y)));
        id
    }

    pub fn widget(&self, id: u32) -> Option<&Widget> {
        self.widgets.iter().find(|w| w.id() == id)
    }

    pub fn widget_mut(&mut self, id: u32) -> Option<&mut Widget> {
        self.widgets.iter_mut().find(|w| w.id() == id)
    }

    pub fn edit_box(&self, id: u32) -> Option<&EditBox> {
        match self.widget(id) {
            Some(Widget::EditBox(e)) => Some(e),
            _ => None,
        }
    }

    pub fn edit_box_mut(&mut self, id: u32) -> Option<&mut EditBox> {
        match self.widget_mut(id) {
            Some(Widget::EditBox(e)) => Some(e),
            _ => None,
        }
    }

    pub fn button(&self, id: u32) -> Option<&GuiButton> {
        match self.widget(id) {
            Some(Widget::Button(b)) => Some(b),
            _ => None,
        }
    }

    pub fn checkbox(&self, id: u32) -> Option<&GuiCheckbox> {
        match self.widget(id) {
            Some(Widget::Checkbox(c)) => Some(c),
            _ => None,
        }
    }

    /// Screen position of slot `index` in the 9-column grid.
    pub fn slot_screen_pos(&self, index: usize) -> (i32, i32) {
        let col = (index % SLOT_GRID_COLS as usize) as i32;
        let row = (index / SLOT_GRID_COLS as usize) as i32;
        (SLOT_GRID_X + col * SLOT_CELL, SLOT_GRID_Y + row * SLOT_CELL)
    }

    /// Reverse lookup: which slot (if any) contains pixel `(x, y)`.
    pub fn slot_at(&self, x: i32, y: i32) -> Option<usize> {
        if x < SLOT_GRID_X || y < SLOT_GRID_Y {
            return None;
        }
        let col = (x - SLOT_GRID_X) / SLOT_CELL;
        let row = (y - SLOT_GRID_Y) / SLOT_CELL;
        if col >= SLOT_GRID_COLS {
            return None;
        }
        let idx = (row * SLOT_GRID_COLS + col) as usize;
        (idx < self.menu.slot_count()).then_some(idx)
    }

    /// Routes one event; returns whether it was handled. Every dispatched
    /// event is appended to [`Self::events`] for transcript-style proofs.
    pub fn dispatch(&mut self, event: ScreenEvent) -> bool {
        let handled = self.handle(&event);
        self.events.push(event);
        handled
    }

    fn handle(&mut self, event: &ScreenEvent) -> bool {
        match *event {
            ScreenEvent::Init { width, height } => {
                self.width = width;
                self.height = height;
                self.initialized = true;
                true
            }
            ScreenEvent::Render {
                mouse_x, mouse_y, ..
            } => {
                self.mouse_x = mouse_x;
                self.mouse_y = mouse_y;
                true
            }
            ScreenEvent::MouseButtonPressed {
                x,
                y,
                button,
                modifiers,
            } => {
                self.mouse_x = x;
                self.mouse_y = y;
                // Top-most (last-added) widget wins, like vanilla hit-testing
                // over the render-ordered child list in reverse.
                for widget in self.widgets.iter_mut().rev() {
                    if !widget.contains(x, y) {
                        continue;
                    }
                    let id = widget.id();
                    self.focused_widget = Some(id);
                    match widget {
                        Widget::Button(b) => {
                            if button == 0 {
                                b.press();
                            }
                        }
                        Widget::Checkbox(c) => {
                            if button == 0 {
                                c.toggle();
                            }
                        }
                        Widget::EditBox(e) => {
                            if button == 0 {
                                e.move_cursor_to(e.cursor_from_x(x));
                            }
                        }
                    }
                    return true;
                }
                self.focused_widget = None;
                // Fall through to slot clicks (PICKUP / QUICK_MOVE).
                if let Some(index) = self.slot_at(x, y) {
                    let result = if modifiers & MOD_SHIFT != 0 {
                        self.menu.shift_click(index)
                    } else if button == 1 {
                        self.menu.click_right(index)
                    } else if button == 0 {
                        self.menu.click_left(index)
                    } else {
                        return false;
                    };
                    return result.is_ok();
                }
                false
            }
            ScreenEvent::MouseButtonReleased { x, y, .. } => {
                self.mouse_x = x;
                self.mouse_y = y;
                true
            }
            ScreenEvent::MouseMoved { x, y } => {
                self.mouse_x = x;
                self.mouse_y = y;
                true
            }
            ScreenEvent::KeyPressed { key, modifiers, .. } => {
                match self.focused_widget.and_then(|id| self.edit_box_mut(id)) {
                    Some(edit) => edit.key_pressed(key, modifiers),
                    None => false,
                }
            }
            ScreenEvent::CharTyped { ch } => {
                match self.focused_widget.and_then(|id| self.edit_box_mut(id)) {
                    Some(edit) => edit.char_typed(ch),
                    None => false,
                }
            }
            ScreenEvent::MouseScrolled { x, y, .. } => {
                self.mouse_x = x;
                self.mouse_y = y;
                false
            }
        }
    }

    /// `AbstractContainerScreen.render`: background, slot items (with count
    /// labels), widgets, and the carried stack under the cursor.
    pub fn render_into(&self, recorder: &mut GuiGraphicsRecorder) {
        if self.width > 0 && self.height > 0 {
            recorder.fill(0, 0, self.width, self.height, 0xC010_1010);
        }
        for (index, slot) in self.menu.slots.iter().enumerate() {
            let Some(stack) = &slot.stack else { continue };
            if stack.is_empty() {
                continue;
            }
            let (sx, sy) = self.slot_screen_pos(index);
            recorder.render_item(&stack.item_id, stack.count, sx + 1, sy + 1);
            if stack.count > 1 {
                let label = stack.count.to_string();
                recorder.draw_string(
                    &label,
                    sx + SLOT_CELL - font_width(&label) - 1,
                    sy + SLOT_CELL - 10,
                    0xFFFF_FFFF,
                    true,
                );
            }
        }
        for widget in &self.widgets {
            if widget.base().visible {
                widget.render(recorder, self.focused_widget == Some(widget.id()));
            }
        }
        if let Some(carried) = &self.menu.carried
            && !carried.is_empty()
        {
            recorder.render_item(&carried.item_id, carried.count, self.mouse_x, self.mouse_y);
        }
    }

    /// Renders into a fresh [`RenderFramePlan`] GUI pass.
    pub fn render_frame_plan(&self, frame_index: u64) -> RenderFramePlan {
        let mut recorder = GuiGraphicsRecorder::new();
        self.render_into(&mut recorder);
        recorder.to_frame_plan(frame_index)
    }
}

// ---- JEI / EMI recipe-viewer registry ----

/// Which recipe viewer a registry models: JEI or EMI (structurally identical).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecipeViewerKind {
    #[default]
    Jei,
    Emi,
}

/// `IRecipeCategory` registration: unique id, title, and background size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeCategory {
    pub uid: String,
    pub title: String,
    pub width: i32,
    pub height: i32,
}

impl RecipeCategory {
    pub fn new(uid: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            uid: uid.into(),
            title: title.into(),
            width: 176,
            height: 166,
        }
    }

    pub fn with_size(mut self, width: i32, height: i32) -> Self {
        self.width = width;
        self.height = height;
        self
    }
}

/// One recipe visible in the viewer: id, category, ingredient item ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeEntry {
    pub id: String,
    pub category_uid: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

impl RecipeEntry {
    pub fn new(
        id: impl Into<String>,
        category_uid: impl Into<String>,
        inputs: Vec<String>,
        outputs: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            category_uid: category_uid.into(),
            inputs,
            outputs,
        }
    }
}

/// `IGuiContainerHandler`: exclusion zones JEI/EMI must not draw over,
/// keyed by screen class (`"*"` applies to every screen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuiExclusionHandler {
    pub screen_class: String,
    pub exclusion_zones: Vec<Rect2>,
}

/// Structural `IModPlugin`: a mod registers categories, recipes, and
/// container handlers against the shared registry.
pub trait IModPlugin {
    fn mod_id(&self) -> &str;
    fn register(&self, registry: &mut RecipeViewerRegistry);
}

/// JEI/EMI plugin registry (`RecipeViewerRegistry`): categories, recipes,
/// ingredient/recipe lookup, and GUI exclusion zones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeViewerRegistry {
    pub kind: RecipeViewerKind,
    pub categories: Vec<RecipeCategory>,
    pub recipes: Vec<RecipeEntry>,
    pub handlers: Vec<GuiExclusionHandler>,
    pub plugins: Vec<String>,
}

impl Default for RecipeViewerRegistry {
    fn default() -> Self {
        Self::new(RecipeViewerKind::Jei)
    }
}

impl RecipeViewerRegistry {
    pub fn new(kind: RecipeViewerKind) -> Self {
        Self {
            kind,
            categories: Vec::new(),
            recipes: Vec::new(),
            handlers: Vec::new(),
            plugins: Vec::new(),
        }
    }

    pub fn jei() -> Self {
        Self::new(RecipeViewerKind::Jei)
    }

    pub fn emi() -> Self {
        Self::new(RecipeViewerKind::Emi)
    }

    /// Runs a plugin's `register*` calls against this registry and records
    /// its mod id. Returns the 1-based plugin count.
    pub fn register_plugin(&mut self, plugin: &dyn IModPlugin) -> usize {
        plugin.register(self);
        self.plugins.push(plugin.mod_id().to_string());
        self.plugins.len()
    }

    /// `registerRecipeCategory`: returns the 1-based category index.
    pub fn register_category(&mut self, category: RecipeCategory) -> usize {
        self.categories.push(category);
        self.categories.len()
    }

    pub fn category(&self, uid: &str) -> Option<&RecipeCategory> {
        self.categories.iter().find(|c| c.uid == uid)
    }

    /// Registers a recipe; returns the total recipe count.
    pub fn register_recipe(&mut self, recipe: RecipeEntry) -> usize {
        self.recipes.push(recipe);
        self.recipes.len()
    }

    pub fn recipe(&self, id: &str) -> Option<&RecipeEntry> {
        self.recipes.iter().find(|r| r.id == id)
    }

    /// `IGuiAreaOverlay`/`getGuiContainerExclusionAreas` registration: adds a
    /// zone to the handler for `screen_class`, creating it on first use.
    pub fn add_exclusion_zone(&mut self, screen_class: impl Into<String>, zone: Rect2) -> usize {
        let screen_class = screen_class.into();
        let handler = match self
            .handlers
            .iter_mut()
            .find(|h| h.screen_class == screen_class)
        {
            Some(h) => h,
            None => {
                self.handlers.push(GuiExclusionHandler {
                    screen_class,
                    exclusion_zones: Vec::new(),
                });
                self.handlers.last_mut().expect("just pushed handler")
            }
        };
        handler.exclusion_zones.push(zone);
        handler.exclusion_zones.len()
    }

    /// All exclusion zones applying to `screen_class` (its own handler plus
    /// the `"*"` wildcard handler).
    pub fn exclusion_zones_for(&self, screen_class: &str) -> Vec<Rect2> {
        self.handlers
            .iter()
            .filter(|h| h.screen_class == screen_class || h.screen_class == "*")
            .flat_map(|h| h.exclusion_zones.iter().copied())
            .collect()
    }

    /// `true` when `(x, y)` falls inside any exclusion zone for the screen —
    /// JEI/EMI overlays must not draw there.
    pub fn is_excluded(&self, screen_class: &str, x: i32, y: i32) -> bool {
        self.exclusion_zones_for(screen_class)
            .iter()
            .any(|z| z.contains(x, y))
    }

    /// Recipes in one category (`getRecipes` per category).
    pub fn recipes_for_category(&self, category_uid: &str) -> Vec<&RecipeEntry> {
        self.recipes
            .iter()
            .filter(|r| r.category_uid == category_uid)
            .collect()
    }

    /// Ingredient lookup: recipes that consume `item_id`.
    pub fn recipes_using_ingredient(&self, item_id: &str) -> Vec<&RecipeEntry> {
        self.recipes
            .iter()
            .filter(|r| r.inputs.iter().any(|i| i == item_id))
            .collect()
    }

    /// Uses lookup: recipes that produce `item_id`.
    pub fn recipes_producing(&self, item_id: &str) -> Vec<&RecipeEntry> {
        self.recipes
            .iter()
            .filter(|r| r.outputs.iter().any(|o| o == item_id))
            .collect()
    }

    /// Combined lookup count (uses + recipes) as a host hook would report.
    pub fn lookup_count(&self, item_id: &str) -> usize {
        self.recipes_using_ingredient(item_id).len() + self.recipes_producing(item_id).len()
    }
}

/// EMI shares JEI's registry shape; the alias keeps mod code symmetric.
pub type EmiRegistry = RecipeViewerRegistry;

// ---- Host-hook dispatch (1100 range) ----

/// `slot_set`: `arg0` = slot index, `arg1` = packed `(item_handle << 16) | count`.
pub const HOOK_GUI_SLOT_SET: u32 = 1100;
/// `slot_click_left`: `arg0` = slot index -> items moved.
pub const HOOK_GUI_SLOT_CLICK_LEFT: u32 = 1101;
/// `slot_click_right`: `arg0` = slot index -> items moved.
pub const HOOK_GUI_SLOT_CLICK_RIGHT: u32 = 1102;
/// `slot_shift_click`: `arg0` = slot index -> items moved.
pub const HOOK_GUI_SLOT_SHIFT_CLICK: u32 = 1103;
/// `carried_set`: `arg0` unused, `arg1` = packed `(item_handle << 16) | count` -> carried count.
pub const HOOK_GUI_CARRIED_SET: u32 = 1104;
/// `total_items` -> slots + carried count.
pub const HOOK_GUI_TOTAL_ITEMS: u32 = 1105;
/// `button_add`: `arg0` = packed `(x, y)`, `arg1` = packed `(w, h)` -> widget id.
pub const HOOK_GUI_BUTTON_ADD: u32 = 1110;
/// `edit_box_add`: `arg0` = packed `(x, y)`, `arg1` = packed `(w, h)` -> widget id.
pub const HOOK_GUI_EDITBOX_ADD: u32 = 1111;
/// `checkbox_add`: `arg0` = packed `(x, y)`, `arg1` unused -> widget id.
pub const HOOK_GUI_CHECKBOX_ADD: u32 = 1112;
/// `mouse_pressed`: `arg0` = packed `(x, y)`, `arg1` = button -> focused/hit widget id (0 = none).
pub const HOOK_GUI_MOUSE_PRESSED: u32 = 1113;
/// `key_pressed`: `arg0` = key code, `arg1` = modifiers -> 1 if the focused widget handled it.
pub const HOOK_GUI_KEY_PRESSED: u32 = 1114;
/// `char_typed`: `arg0` = edit-box widget id, `arg1` = codepoint -> new text char length (`-1` on failure).
pub const HOOK_GUI_CHAR_TYPED: u32 = 1115;
/// `screen_render` -> GUI command count after rendering the runtime screen.
pub const HOOK_GUI_SCREEN_RENDER: u32 = 1116;
/// `screen_init`: `arg0` = packed `(width, height)` -> 1.
pub const HOOK_GUI_SCREEN_INIT: u32 = 1117;
/// `slot_at`: `arg0` = packed `(x, y)` -> slot index or `-1`.
pub const HOOK_GUI_SLOT_AT: u32 = 1118;
/// `blit_sprite`: `arg0` = sprite string handle, `arg1` = packed `(x, y)` -> gui cmd count.
pub const HOOK_GUI_BLIT_SPRITE: u32 = 1120;
/// `fill_gradient`: `arg0` = packed `(x0, y0)`, `arg1` = packed `(x1, y1)` -> gui cmd count.
pub const HOOK_GUI_FILL_GRADIENT: u32 = 1121;
/// `pose_push` -> pose stack depth.
pub const HOOK_GUI_POSE_PUSH: u32 = 1122;
/// `pose_pop` -> remaining pose stack depth.
pub const HOOK_GUI_POSE_POP: u32 = 1123;
/// `pose_translate`: `arg0` = packed `(dx, dy)` -> gui cmd count (unchanged).
pub const HOOK_GUI_POSE_TRANSLATE: u32 = 1124;
/// `pose_scale`: `arg0` = scale-x milli, `arg1` = scale-y milli -> gui cmd count.
pub const HOOK_GUI_POSE_SCALE: u32 = 1125;
/// `render_item`: `arg0` = item string handle, `arg1` = packed `(x, y)` -> gui cmd count.
pub const HOOK_GUI_RENDER_ITEM: u32 = 1126;
/// `render_tooltip`: `arg0` = tooltip string handle, `arg1` = packed `(mx, my)` -> gui cmd count.
pub const HOOK_GUI_RENDER_TOOLTIP: u32 = 1127;
/// `draw_string`: `arg0` = text string handle, `arg1` = packed `(x, y)` -> pixel width.
pub const HOOK_GUI_DRAW_STRING: u32 = 1128;
/// `fill_rect`: `arg0` = packed `(x0, y0)`, `arg1` = packed `(x1, y1)` -> gui cmd count.
pub const HOOK_GUI_FILL_RECT: u32 = 1129;
/// `jei_register_category`: `arg0` = category uid string handle -> 1-based category index.
pub const HOOK_GUI_JEI_CATEGORY: u32 = 1130;
/// `jei_add_recipe`: `arg0` = 1-based category index, `arg1` = recipe id string handle -> recipe count.
pub const HOOK_GUI_JEI_RECIPE: u32 = 1131;
/// `jei_lookup_count`: `arg0` = item string handle -> uses+recipes count.
pub const HOOK_GUI_JEI_LOOKUP: u32 = 1132;
/// `jei_exclusion_add`: `arg0` = packed `(x, y)`, `arg1` = packed `(w, h)` -> zone count (wildcard handler).
pub const HOOK_GUI_JEI_EXCLUSION_ADD: u32 = 1133;
/// `jei_is_excluded`: `arg0` = packed `(x, y)` -> 1/0.
pub const HOOK_GUI_JEI_IS_EXCLUDED: u32 = 1134;

/// Runtime context passed to Cranelift-compiled GUI hook calls: a seeded
/// container screen, a draw recorder, the JEI/EMI registry, and the 1-based
/// string table the hooks resolve handles against (same convention as
/// `ClientHostAbi`).
pub struct GuiHostState {
    pub strings: Vec<String>,
    pub screen: ContainerScreenRuntime,
    pub recorder: GuiGraphicsRecorder,
    pub registry: RecipeViewerRegistry,
    pub hook_invocations: HashMap<u32, u64>,
    pub gui_color_argb: u32,
    pub gradient_top_argb: u32,
    pub gradient_bottom_argb: u32,
}

impl Default for GuiHostState {
    fn default() -> Self {
        Self::new()
    }
}

impl GuiHostState {
    pub fn new() -> Self {
        Self {
            strings: Vec::new(),
            screen: ContainerScreenRuntime::new(AbstractContainerMenu::chest(0, 9, 3)),
            recorder: GuiGraphicsRecorder::new(),
            registry: RecipeViewerRegistry::jei(),
            hook_invocations: HashMap::new(),
            gui_color_argb: 0xFFFF_FFFF,
            gradient_top_argb: 0xFFF0_F0F0,
            gradient_bottom_argb: 0xFF40_4040,
        }
    }

    /// State with a `cols x rows` container region plus the 36 player slots.
    pub fn with_chest(container_id: i32, cols: usize, rows: usize) -> Self {
        let mut state = Self::new();
        state.screen =
            ContainerScreenRuntime::new(AbstractContainerMenu::chest(container_id, cols, rows));
        state
    }

    pub fn as_ctx_ptr(&mut self) -> *mut () {
        (self as *mut Self).cast::<()>()
    }

    pub fn intern_string(&mut self, value: impl Into<String>) -> i32 {
        let s = value.into();
        if let Some(pos) = self.strings.iter().position(|existing| existing == &s) {
            return (pos + 1) as i32;
        }
        self.strings.push(s);
        self.strings.len() as i32
    }

    pub fn get_string(&self, handle: i32) -> Option<&str> {
        let idx = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.strings.get(idx).map(String::as_str)
    }

    fn record(&mut self, hook_id: u32) {
        *self.hook_invocations.entry(hook_id).or_insert(0) += 1;
    }
}

fn gui_mut<'a>(ctx: *mut ()) -> Option<&'a mut GuiHostState> {
    if ctx.is_null() {
        None
    } else {
        // SAFETY: callers pass `&mut GuiHostState` via `GuiHostState::as_ctx_ptr()`.
        Some(unsafe { &mut *ctx.cast::<GuiHostState>() })
    }
}

fn unpack_xy(packed: i32) -> (i32, i32) {
    (
        (packed >> 16) as i16 as i32,
        (packed & 0xFFFF) as i16 as i32,
    )
}

/// Packs `(item_string_handle: i16, count: u16)` into one hook word.
pub const fn pack_item(handle: i32, count: i32) -> i32 {
    ((handle & 0xFFFF) << 16) | (count & 0xFFFF)
}

fn stack_from_packed(state: &GuiHostState, packed: i32) -> Option<ItemStack> {
    let handle = (packed >> 16) as i16 as i32;
    let count = (packed & 0xFFFF) as u32;
    let item_id = state.get_string(handle)?.to_string();
    if count == 0 || item_id.is_empty() {
        return None;
    }
    Some(ItemStack::new(item_id, count))
}

fn string_or(state: &GuiHostState, handle: i32, fallback: String) -> String {
    state
        .get_string(handle)
        .map(str::to_string)
        .unwrap_or(fallback)
}

pub extern "C" fn hook_gui_slot_set(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SLOT_SET);
    let stack = stack_from_packed(state, arg1);
    let idx = arg0;
    if idx < 0 {
        return -1;
    }
    match state.screen.menu.set_slot(idx as usize, stack) {
        Ok(()) => state.screen.menu.total_items() as i32,
        Err(_) => -1,
    }
}

pub extern "C" fn hook_gui_slot_click_left(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SLOT_CLICK_LEFT);
    if arg0 < 0 {
        return -1;
    }
    state
        .screen
        .menu
        .click_left(arg0 as usize)
        .map_or(-1, |moved| moved as i32)
}

pub extern "C" fn hook_gui_slot_click_right(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SLOT_CLICK_RIGHT);
    if arg0 < 0 {
        return -1;
    }
    state
        .screen
        .menu
        .click_right(arg0 as usize)
        .map_or(-1, |moved| moved as i32)
}

pub extern "C" fn hook_gui_slot_shift_click(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SLOT_SHIFT_CLICK);
    if arg0 < 0 {
        return -1;
    }
    state
        .screen
        .menu
        .shift_click(arg0 as usize)
        .map_or(-1, |moved| moved as i32)
}

pub extern "C" fn hook_gui_carried_set(ctx: *mut (), _arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_CARRIED_SET);
    let stack = stack_from_packed(state, arg1);
    let count = stack.as_ref().map_or(0, |s| s.count);
    state.screen.menu.set_carried(stack);
    count as i32
}

pub extern "C" fn hook_gui_total_items(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_TOTAL_ITEMS);
    state.screen.menu.total_items() as i32
}

pub extern "C" fn hook_gui_button_add(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_BUTTON_ADD);
    let (x, y) = unpack_xy(arg0);
    let (w, h) = unpack_xy(arg1);
    let id = state.screen.add_button(
        "button".to_string(),
        x,
        y,
        if w <= 0 { 80 } else { w },
        if h <= 0 { 20 } else { h },
    );
    id as i32
}

pub extern "C" fn hook_gui_editbox_add(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_EDITBOX_ADD);
    let (x, y) = unpack_xy(arg0);
    let (w, h) = unpack_xy(arg1);
    let id = state.screen.add_edit_box(
        x,
        y,
        if w <= 0 { 120 } else { w },
        if h <= 0 { 20 } else { h },
    );
    id as i32
}

pub extern "C" fn hook_gui_checkbox_add(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_CHECKBOX_ADD);
    let (x, y) = unpack_xy(arg0);
    state.screen.add_checkbox("checkbox", x, y) as i32
}

pub extern "C" fn hook_gui_mouse_pressed(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_MOUSE_PRESSED);
    let (x, y) = unpack_xy(arg0);
    let handled = state.screen.dispatch(ScreenEvent::MouseButtonPressed {
        x,
        y,
        button: arg1,
        modifiers: 0,
    });
    if handled {
        // Report the focused widget id when a widget took the click; a pure
        // slot click reports 0.
        let focused = state.screen.focused_widget.unwrap_or(0) as i32;
        if focused != 0 {
            return focused;
        }
    }
    0
}

pub extern "C" fn hook_gui_key_pressed(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_KEY_PRESSED);
    i32::from(state.screen.dispatch(ScreenEvent::KeyPressed {
        key: arg0,
        scancode: 0,
        modifiers: arg1,
    }))
}

pub extern "C" fn hook_gui_char_typed(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_CHAR_TYPED);
    let Some(ch) = u32::try_from(arg1).ok().and_then(char::from_u32) else {
        return -1;
    };
    let id = u32::try_from(arg0).unwrap_or(0);
    state.screen.focused_widget = Some(id);
    match state.screen.edit_box_mut(id) {
        Some(edit) => {
            edit.char_typed(ch);
            edit.value().chars().count() as i32
        }
        None => -1,
    }
}

pub extern "C" fn hook_gui_screen_init(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SCREEN_INIT);
    let (w, h) = unpack_xy(arg0);
    state.screen.dispatch(ScreenEvent::Init {
        width: w,
        height: h,
    });
    1
}

pub extern "C" fn hook_gui_screen_render(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SCREEN_RENDER);
    state.recorder.clear();
    let screen = &state.screen;
    screen.render_into(&mut state.recorder);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_slot_at(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_SLOT_AT);
    let (x, y) = unpack_xy(arg0);
    state.screen.slot_at(x, y).map_or(-1, |i| i as i32)
}

pub extern "C" fn hook_gui_blit_sprite(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_BLIT_SPRITE);
    let sprite = string_or(state, arg0, format!("sprite#{arg0}"));
    let (x, y) = unpack_xy(arg1);
    state.recorder.blit_sprite(sprite, x, y);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_fill_gradient(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_FILL_GRADIENT);
    let (x0, y0) = unpack_xy(arg0);
    let (x1, y1) = unpack_xy(arg1);
    let (top, bottom) = (state.gradient_top_argb, state.gradient_bottom_argb);
    state.recorder.fill_gradient(x0, y0, x1, y1, top, bottom);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_pose_push(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_POSE_PUSH);
    state.recorder.push_pose()
}

pub extern "C" fn hook_gui_pose_pop(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_POSE_POP);
    state.recorder.pop_pose();
    state.recorder.pose().depth() as i32
}

pub extern "C" fn hook_gui_pose_translate(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_POSE_TRANSLATE);
    let (dx, dy) = unpack_xy(arg0);
    state.recorder.pose().translate(dx as f32, dy as f32);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_pose_scale(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_POSE_SCALE);
    state
        .recorder
        .pose()
        .scale(arg0 as f32 / 1000.0, arg1 as f32 / 1000.0);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_render_item(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_RENDER_ITEM);
    let item = string_or(state, arg0, format!("item#{arg0}"));
    let (x, y) = unpack_xy(arg1);
    state.recorder.render_item(item, 1, x, y);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_render_tooltip(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_RENDER_TOOLTIP);
    let line = string_or(state, arg0, format!("tooltip#{arg0}"));
    let (mx, my) = unpack_xy(arg1);
    state.recorder.render_tooltip([line], mx, my);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_draw_string(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_DRAW_STRING);
    let text = string_or(state, arg0, format!("str#{arg0}"));
    let (x, y) = unpack_xy(arg1);
    let color = state.gui_color_argb;
    state.recorder.draw_string(text, x, y, color, true)
}

pub extern "C" fn hook_gui_fill_rect(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_FILL_RECT);
    let (x0, y0) = unpack_xy(arg0);
    let (x1, y1) = unpack_xy(arg1);
    let color = state.gui_color_argb;
    state.recorder.fill(x0, y0, x1, y1, color);
    state.recorder.len() as i32
}

pub extern "C" fn hook_gui_jei_category(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_JEI_CATEGORY);
    let uid = string_or(state, arg0, format!("category#{arg0}"));
    state
        .registry
        .register_category(RecipeCategory::new(uid.clone(), uid)) as i32
}

pub extern "C" fn hook_gui_jei_recipe(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_JEI_RECIPE);
    let category_uid = state
        .registry
        .categories
        .get((arg0.max(1) - 1) as usize)
        .map_or_else(|| "*".to_string(), |c| c.uid.clone());
    let id = string_or(state, arg1, format!("recipe#{arg1}"));
    state
        .registry
        .register_recipe(RecipeEntry::new(id, category_uid, Vec::new(), Vec::new())) as i32
}

pub extern "C" fn hook_gui_jei_lookup(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_JEI_LOOKUP);
    let item = string_or(state, arg0, format!("item#{arg0}"));
    state.registry.lookup_count(&item) as i32
}

pub extern "C" fn hook_gui_jei_exclusion_add(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_JEI_EXCLUSION_ADD);
    let (x, y) = unpack_xy(arg0);
    let (w, h) = unpack_xy(arg1);
    state
        .registry
        .add_exclusion_zone("*", Rect2::new(x, y, w, h)) as i32
}

pub extern "C" fn hook_gui_jei_is_excluded(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(state) = gui_mut(ctx) else { return -1 };
    state.record(HOOK_GUI_JEI_IS_EXCLUDED);
    let (x, y) = unpack_xy(arg0);
    i32::from(state.registry.is_excluded("*", x, y))
}

/// Typed host-hook dispatch table for the GUI family, sharing
/// `mchyper_jvmrt_core::host_abi::HostHookFn` with every other hook family so
/// Cranelift-compiled mod code calls these cleanly.
pub fn gui_host_hooks() -> Vec<(u32, HostHookFn)> {
    let hooks: &[(u32, HostHookFn)] = &[
        (HOOK_GUI_SLOT_SET, hook_gui_slot_set),
        (HOOK_GUI_SLOT_CLICK_LEFT, hook_gui_slot_click_left),
        (HOOK_GUI_SLOT_CLICK_RIGHT, hook_gui_slot_click_right),
        (HOOK_GUI_SLOT_SHIFT_CLICK, hook_gui_slot_shift_click),
        (HOOK_GUI_CARRIED_SET, hook_gui_carried_set),
        (HOOK_GUI_TOTAL_ITEMS, hook_gui_total_items),
        (HOOK_GUI_BUTTON_ADD, hook_gui_button_add),
        (HOOK_GUI_EDITBOX_ADD, hook_gui_editbox_add),
        (HOOK_GUI_CHECKBOX_ADD, hook_gui_checkbox_add),
        (HOOK_GUI_MOUSE_PRESSED, hook_gui_mouse_pressed),
        (HOOK_GUI_KEY_PRESSED, hook_gui_key_pressed),
        (HOOK_GUI_CHAR_TYPED, hook_gui_char_typed),
        (HOOK_GUI_SCREEN_INIT, hook_gui_screen_init),
        (HOOK_GUI_SCREEN_RENDER, hook_gui_screen_render),
        (HOOK_GUI_SLOT_AT, hook_gui_slot_at),
        (HOOK_GUI_BLIT_SPRITE, hook_gui_blit_sprite),
        (HOOK_GUI_FILL_GRADIENT, hook_gui_fill_gradient),
        (HOOK_GUI_POSE_PUSH, hook_gui_pose_push),
        (HOOK_GUI_POSE_POP, hook_gui_pose_pop),
        (HOOK_GUI_POSE_TRANSLATE, hook_gui_pose_translate),
        (HOOK_GUI_POSE_SCALE, hook_gui_pose_scale),
        (HOOK_GUI_RENDER_ITEM, hook_gui_render_item),
        (HOOK_GUI_RENDER_TOOLTIP, hook_gui_render_tooltip),
        (HOOK_GUI_DRAW_STRING, hook_gui_draw_string),
        (HOOK_GUI_FILL_RECT, hook_gui_fill_rect),
        (HOOK_GUI_JEI_CATEGORY, hook_gui_jei_category),
        (HOOK_GUI_JEI_RECIPE, hook_gui_jei_recipe),
        (HOOK_GUI_JEI_LOOKUP, hook_gui_jei_lookup),
        (HOOK_GUI_JEI_EXCLUSION_ADD, hook_gui_jei_exclusion_add),
        (HOOK_GUI_JEI_IS_EXCLUDED, hook_gui_jei_is_excluded),
    ];
    hooks.to_vec()
}

/// Pointer table form accepted by `horizon_mmt_aot::compile_ir_jit_with_hooks`.
pub fn gui_host_hook_ptrs() -> Vec<(u32, *const u8)> {
    gui_host_hooks()
        .into_iter()
        .map(|(id, f)| (id, f as usize as *const u8))
        .collect()
}
