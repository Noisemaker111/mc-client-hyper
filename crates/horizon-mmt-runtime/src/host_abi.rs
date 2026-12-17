//! `ClientHostAbi`: pure-Rust `extern "C"` host ABI built on top of
//! `mchyper-jvmrt-core`'s world-free host hook table.
//!
//! Covers client `Level` (block state get/set), `KeyMapping`, `Screen` /
//! `AbstractContainerScreen` / `MenuScreens` / `GuiGraphics` / `Button` /
//! `Checkbox` / `Font` / tooltips, `CustomPacketPayload` client send & dispatch,
//! and `BakedModel` / `BlockEntityRenderer` / `RenderType` emitting real
//! `horizon-mmt-render` frame commands.

use std::collections::HashMap;

use horizon_mmt_render::{
    BakedQuadCmd, GuiDrawCmd, HandPassCmd, IDENTITY_POSE, RectCmd, RenderFramePlan, RenderTypeKind,
    SpriteCmd, TextCmd, WorldPassCmd,
};
use mchyper_core::BlockPos;
use mchyper_jvmrt_core::host_abi::{
    HOOK_INDEXED_LIST_CONTAINS, HOOK_INDEXED_LIST_INDEX_OF, HOOK_INDEXED_LIST_LEN,
    HOOK_INDEXED_LIST_NEW, HOOK_INDEXED_LIST_PUSH, HOOK_LIST_CONTAINS, HOOK_LIST_INDEX_OF,
    HOOK_LIST_LEN, HOOK_LIST_NEW, HOOK_LIST_PUSH, HOOK_TICK_COUNT, HOOK_WORLD_GET_BLOCK,
    HOOK_WORLD_SET_BLOCK, HostHookFn, HostWorld, MemoryHostWorld, RuntimeContext,
    mchyper_indexed_list_contains, mchyper_indexed_list_index_of, mchyper_indexed_list_len,
    mchyper_indexed_list_new, mchyper_indexed_list_push, mchyper_list_contains,
    mchyper_list_index_of, mchyper_list_len, mchyper_list_new, mchyper_list_push,
    mchyper_tick_count, mchyper_world_get_block, mchyper_world_set_block,
};
use serde::{Deserialize, Serialize};

// ---- Client Host Hook IDs (1000+ range; disjoint from mchyper-jvmrt-core 1..=599) ----

/// Set client Level cursor Y coordinate (`arg0` = y -> returns y).
pub const HOOK_CLIENT_LEVEL_SET_CURSOR_Y: u32 = 1001;
/// Set client Level cursor Z coordinate (`arg0` = z -> returns z).
pub const HOOK_CLIENT_LEVEL_SET_CURSOR_Z: u32 = 1002;
/// Client Level block state read at `(arg0, cursor_y, arg1)` -> state id.
pub const HOOK_CLIENT_LEVEL_GET_BLOCK: u32 = 1003;
/// Client Level block state write at `(arg0, cursor_y, cursor_z)` with `arg1` -> previous state id.
pub const HOOK_CLIENT_LEVEL_SET_BLOCK: u32 = 1004;

/// Register a `KeyMapping` (`arg0` = key_code, `arg1` = name string handle -> 1-based key handle).
pub const HOOK_CLIENT_KEY_REGISTER: u32 = 1010;
/// Query `KeyMapping.isDown()` (`arg0` = key handle -> 1/0).
pub const HOOK_CLIENT_KEY_IS_DOWN: u32 = 1011;
/// Query & consume `KeyMapping.consumeClick()` (`arg0` = key handle -> 1/0).
pub const HOOK_CLIENT_KEY_CONSUME_CLICK: u32 = 1012;

/// Register `MenuScreens` binding (`arg0` = menu_type string handle, `arg1` = screen_class string handle -> binding id).
pub const HOOK_CLIENT_MENU_SCREEN_REGISTER: u32 = 1020;
/// Open a `Screen` / `AbstractContainerScreen` (`arg0` = screen title string handle, `arg1` = container menu id -> screen handle).
pub const HOOK_CLIENT_SCREEN_OPEN: u32 = 1021;
/// Close the active `Screen` (`-> 1` if a screen was closed, `0` if none).
pub const HOOK_CLIENT_SCREEN_CLOSE: u32 = 1022;
/// Add a `Button` widget to the active screen (`arg0` = x, `arg1` = y -> 1-based button handle).
pub const HOOK_CLIENT_BUTTON_ADD: u32 = 1023;
/// Trigger `Button.OnPress` (`arg0` = button handle -> total press count).
pub const HOOK_CLIENT_BUTTON_PRESS: u32 = 1024;
/// Add a `Checkbox` widget to the active screen (`arg0` = x, `arg1` = y -> 1-based checkbox handle).
pub const HOOK_CLIENT_CHECKBOX_ADD: u32 = 1025;
/// Toggle a `Checkbox` (`arg0` = checkbox handle -> new checked state 0/1).
pub const HOOK_CLIENT_CHECKBOX_TOGGLE: u32 = 1026;

/// `GuiGraphics.fill` rectangle (`arg0` = packed `(x0 << 16) | y0`, `arg1` = packed `(x1 << 16) | y1` -> gui cmd count).
pub const HOOK_CLIENT_GUI_FILL_RECT: u32 = 1030;
/// `GuiGraphics.drawString` (`arg0` = text string handle, `arg1` = packed `(x << 16) | y` -> text pixel width).
pub const HOOK_CLIENT_GUI_DRAW_STRING: u32 = 1031;
/// `GuiGraphics.blitSprite` (`arg0` = sprite string handle, `arg1` = packed `(x << 16) | y` -> gui cmd count).
pub const HOOK_CLIENT_GUI_BLIT_SPRITE: u32 = 1032;
/// `GuiGraphics.renderTooltip` (`arg0` = tooltip string handle, `arg1` = packed `(mouse_x << 16) | mouse_y` -> gui cmd count).
pub const HOOK_CLIENT_GUI_RENDER_TOOLTIP: u32 = 1033;
/// `Font.width(String)` (`arg0` = text string handle -> pixel width).
pub const HOOK_CLIENT_FONT_WIDTH: u32 = 1034;

/// Register a `CustomPacketPayload` channel (`arg0` = channel id string handle -> 1-based channel handle).
pub const HOOK_CLIENT_PACKET_REGISTER: u32 = 1040;
/// Send a `CustomPacketPayload` client-to-server (`arg0` = channel handle, `arg1` = payload value -> outbound queue len).
pub const HOOK_CLIENT_PACKET_SEND: u32 = 1041;
/// Dispatch an inbound server-to-client `CustomPacketPayload` (`arg0` = channel handle, `arg1` = payload value -> dispatched count).
pub const HOOK_CLIENT_PACKET_DISPATCH: u32 = 1042;

/// Select active `RenderType` for subsequent world/BER draw hooks (`arg0` = selector id -> selector id).
pub const HOOK_CLIENT_RENDER_TYPE_SELECT: u32 = 1050;
/// Emit a `BakedModel` quad into `RenderFramePlan::world_pass` (`arg0` = model string handle, `arg1` = tint_index -> world cmd count).
pub const HOOK_CLIENT_RENDER_BAKED_QUAD: u32 = 1051;
/// Emit a `BlockEntityRenderer` draw into `RenderFramePlan::world_pass` (`arg0` = be_type string handle, `arg1` = packed_light -> world cmd count).
pub const HOOK_CLIENT_RENDER_BLOCK_ENTITY: u32 = 1052;
/// Emit a held item draw into `RenderFramePlan::hand_pass` (`arg0` = item string handle, `arg1` = main_hand 1/0 -> hand cmd count).
pub const HOOK_CLIENT_RENDER_HAND_ITEM: u32 = 1053;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyMappingState {
    pub handle: i32,
    pub name: String,
    pub key_code: i32,
    pub is_down: bool,
    pub click_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuScreenRegistration {
    pub menu_type: String,
    pub screen_class: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonWidget {
    pub handle: i32,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub presses: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckboxWidget {
    pub handle: i32,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenState {
    pub handle: i32,
    pub title: String,
    pub container_menu_id: i32,
    pub buttons: Vec<ButtonWidget>,
    pub checkboxes: Vec<CheckboxWidget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomPacketEnvelope {
    pub channel: String,
    pub payload_word: i32,
    pub payload_bytes: Vec<u8>,
}

/// Client host ABI state backing Cranelift-compiled Java mods.
///
/// Embeds `mchyper_jvmrt_core::host_abi::RuntimeContext` so all 13 core hooks
/// (`HOOK_LIST_*`, `HOOK_INDEXED_LIST_*`, `HOOK_WORLD_*`, `HOOK_TICK_COUNT`)
/// operate seamlessly alongside client GUI, KeyMapping, CustomPacketPayload,
/// and `horizon-mmt-render` hooks.
pub struct ClientHostAbi {
    pub core: RuntimeContext,
    pub strings: Vec<String>,
    pub key_mappings: Vec<KeyMappingState>,
    pub menu_screens: Vec<MenuScreenRegistration>,
    pub active_screen: Option<ScreenState>,
    pub next_screen_handle: i32,
    pub next_widget_handle: i32,
    pub packet_channels: Vec<String>,
    pub outbound_packets: Vec<CustomPacketEnvelope>,
    pub dispatched_inbound_packets: Vec<CustomPacketEnvelope>,
    pub active_render_type: RenderTypeKind,
    pub active_gui_color_argb: u32,
    pub render_frame: RenderFramePlan,
    pub hook_invocations: HashMap<u32, u64>,
}

impl Default for ClientHostAbi {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientHostAbi {
    /// Creates a client runtime with an in-memory client `Level` (`MemoryHostWorld`).
    pub fn new() -> Self {
        let mut core = RuntimeContext::new();
        core.world = Some(Box::new(MemoryHostWorld::new()));
        Self {
            core,
            strings: Vec::new(),
            key_mappings: Vec::new(),
            menu_screens: Vec::new(),
            active_screen: None,
            next_screen_handle: 1,
            next_widget_handle: 1,
            packet_channels: Vec::new(),
            outbound_packets: Vec::new(),
            dispatched_inbound_packets: Vec::new(),
            active_render_type: RenderTypeKind::Solid,
            active_gui_color_argb: 0xFFFF_FFFF,
            render_frame: RenderFramePlan::new(1),
            hook_invocations: HashMap::new(),
        }
    }

    /// Creates a client runtime attached to a custom [`HostWorld`] implementation.
    pub fn with_world(world: Box<dyn HostWorld>) -> Self {
        let mut abi = Self::new();
        abi.core.world = Some(world);
        abi
    }

    /// Returns a raw `*mut ()` pointer for passing to Cranelift `call_ctx_*`.
    pub fn as_ctx_ptr(&mut self) -> *mut () {
        (self as *mut Self).cast::<()>()
    }

    /// Interns a string into the 1-based client string table for C-ABI hooks.
    pub fn intern_string(&mut self, value: impl Into<String>) -> i32 {
        let s = value.into();
        if let Some(pos) = self.strings.iter().position(|existing| existing == &s) {
            return (pos + 1) as i32;
        }
        self.strings.push(s);
        self.strings.len() as i32
    }

    /// Resolves a 1-based string handle from the intern table.
    pub fn get_string(&self, handle: i32) -> Option<&str> {
        let idx = usize::try_from(handle.checked_sub(1)?).ok()?;
        self.strings.get(idx).map(String::as_str)
    }

    pub fn set_block(&mut self, pos: BlockPos, state_id: i32) -> i32 {
        self.core
            .world
            .as_deref_mut()
            .map_or(-1, |w| w.set_block(pos, state_id))
    }

    pub fn get_block(&self, pos: BlockPos) -> i32 {
        self.core.world.as_deref().map_or(-1, |w| w.get_block(pos))
    }

    pub fn register_key(&mut self, name: impl Into<String>, key_code: i32) -> i32 {
        let handle = (self.key_mappings.len() + 1) as i32;
        self.key_mappings.push(KeyMappingState {
            handle,
            name: name.into(),
            key_code,
            is_down: false,
            click_count: 0,
        });
        handle
    }

    pub fn set_key_down(&mut self, handle: i32, down: bool) -> bool {
        let Some(idx) = handle.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
            return false;
        };
        if let Some(km) = self.key_mappings.get_mut(idx) {
            km.is_down = down;
            if down {
                km.click_count = km.click_count.saturating_add(1);
            }
            true
        } else {
            false
        }
    }

    /// Measures ASCII/UTF-8 string width using Minecraft's 6px default glyph advance.
    pub fn font_width(text: &str) -> i32 {
        (text.chars().count() * 6) as i32
    }

    fn record_call(&mut self, hook_id: u32) {
        *self.hook_invocations.entry(hook_id).or_insert(0) += 1;
    }
}

fn client_mut<'a>(ctx: *mut ()) -> Option<&'a mut ClientHostAbi> {
    if ctx.is_null() {
        None
    } else {
        // SAFETY: callers pass `&mut ClientHostAbi` via `ClientHostAbi::as_ctx_ptr()`.
        Some(unsafe { &mut *ctx.cast::<ClientHostAbi>() })
    }
}

fn core_ptr(ctx: *mut ()) -> *mut () {
    match client_mut(ctx) {
        Some(abi) => (&mut abi.core as *mut RuntimeContext).cast::<()>(),
        None => std::ptr::null_mut(),
    }
}

fn unpack_xy(packed: i32) -> (i32, i32) {
    let x = (packed >> 16) as i16 as i32;
    let y = (packed & 0xFFFF) as i16 as i32;
    (x, y)
}

/// Packs two signed 16-bit screen coordinates into one `i32` hook word.
pub const fn pack_xy(x: i32, y: i32) -> i32 {
    ((x & 0xFFFF) << 16) | (y & 0xFFFF)
}

// ---- Forwarders to mchyper-jvmrt-core's 13 canonical hooks ----

macro_rules! forward_core_hook {
    ($name:ident, $hook_id:expr, $target:ident) => {
        pub extern "C" fn $name(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
            if let Some(abi) = client_mut(ctx) {
                abi.record_call($hook_id);
            }
            $target(core_ptr(ctx), arg0, arg1)
        }
    };
}

forward_core_hook!(client_list_new, HOOK_LIST_NEW, mchyper_list_new);
forward_core_hook!(client_list_push, HOOK_LIST_PUSH, mchyper_list_push);
forward_core_hook!(client_list_contains, HOOK_LIST_CONTAINS, mchyper_list_contains);
forward_core_hook!(client_list_index_of, HOOK_LIST_INDEX_OF, mchyper_list_index_of);
forward_core_hook!(client_list_len, HOOK_LIST_LEN, mchyper_list_len);
forward_core_hook!(
    client_indexed_list_new,
    HOOK_INDEXED_LIST_NEW,
    mchyper_indexed_list_new
);
forward_core_hook!(
    client_indexed_list_push,
    HOOK_INDEXED_LIST_PUSH,
    mchyper_indexed_list_push
);
forward_core_hook!(
    client_indexed_list_contains,
    HOOK_INDEXED_LIST_CONTAINS,
    mchyper_indexed_list_contains
);
forward_core_hook!(
    client_indexed_list_index_of,
    HOOK_INDEXED_LIST_INDEX_OF,
    mchyper_indexed_list_index_of
);
forward_core_hook!(
    client_indexed_list_len,
    HOOK_INDEXED_LIST_LEN,
    mchyper_indexed_list_len
);
forward_core_hook!(
    client_world_get_block,
    HOOK_WORLD_GET_BLOCK,
    mchyper_world_get_block
);
forward_core_hook!(
    client_world_set_block,
    HOOK_WORLD_SET_BLOCK,
    mchyper_world_set_block
);
forward_core_hook!(client_tick_count, HOOK_TICK_COUNT, mchyper_tick_count);

// ---- Client-specific C-ABI hook implementations ----

pub extern "C" fn hook_level_set_cursor_y(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_LEVEL_SET_CURSOR_Y);
    let pos = abi.core.selected_pos;
    abi.core.selected_pos = BlockPos::new(pos.x, arg0, pos.z);
    arg0
}

pub extern "C" fn hook_level_set_cursor_z(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_LEVEL_SET_CURSOR_Z);
    let pos = abi.core.selected_pos;
    abi.core.selected_pos = BlockPos::new(pos.x, pos.y, arg0);
    arg0
}

pub extern "C" fn hook_level_get_block(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_LEVEL_GET_BLOCK);
    mchyper_world_get_block((&mut abi.core as *mut RuntimeContext).cast(), arg0, arg1)
}

pub extern "C" fn hook_level_set_block(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_LEVEL_SET_BLOCK);
    mchyper_world_set_block((&mut abi.core as *mut RuntimeContext).cast(), arg0, arg1)
}

pub extern "C" fn hook_key_register(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_KEY_REGISTER);
    let name = abi
        .get_string(arg1)
        .map(str::to_string)
        .unwrap_or_else(|| format!("key_{arg0}"));
    abi.register_key(name, arg0)
}

pub extern "C" fn hook_key_is_down(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_KEY_IS_DOWN);
    let Some(idx) = arg0.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
        return -1;
    };
    abi.key_mappings
        .get(idx)
        .map_or(-1, |km| i32::from(km.is_down))
}

pub extern "C" fn hook_key_consume_click(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_KEY_CONSUME_CLICK);
    let Some(idx) = arg0.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
        return -1;
    };
    let Some(km) = abi.key_mappings.get_mut(idx) else {
        return -1;
    };
    if km.click_count > 0 {
        km.click_count -= 1;
        1
    } else {
        0
    }
}

pub extern "C" fn hook_menu_screen_register(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_MENU_SCREEN_REGISTER);
    let menu_type = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("menu_{arg0}"));
    let screen_class = abi
        .get_string(arg1)
        .map(str::to_string)
        .unwrap_or_else(|| format!("screen_{arg1}"));
    abi.menu_screens.push(MenuScreenRegistration {
        menu_type,
        screen_class,
    });
    abi.menu_screens.len() as i32
}

pub extern "C" fn hook_screen_open(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_SCREEN_OPEN);
    let handle = abi.next_screen_handle;
    abi.next_screen_handle += 1;
    let title = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("Screen#{handle}"));
    abi.active_screen = Some(ScreenState {
        handle,
        title,
        container_menu_id: arg1,
        buttons: Vec::new(),
        checkboxes: Vec::new(),
    });
    handle
}

pub extern "C" fn hook_screen_close(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_SCREEN_CLOSE);
    i32::from(abi.active_screen.take().is_some())
}

pub extern "C" fn hook_button_add(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_BUTTON_ADD);
    let handle = abi.next_widget_handle;
    abi.next_widget_handle += 1;
    let Some(screen) = abi.active_screen.as_mut() else {
        return -1;
    };
    screen.buttons.push(ButtonWidget {
        handle,
        label: format!("button_{handle}"),
        x: arg0,
        y: arg1,
        width: 80,
        height: 20,
        presses: 0,
    });
    handle
}

pub extern "C" fn hook_button_press(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_BUTTON_PRESS);
    let Some(screen) = abi.active_screen.as_mut() else {
        return -1;
    };
    let Some(btn) = screen.buttons.iter_mut().find(|b| b.handle == arg0) else {
        return -1;
    };
    btn.presses = btn.presses.saturating_add(1);
    btn.presses as i32
}

pub extern "C" fn hook_checkbox_add(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_CHECKBOX_ADD);
    let handle = abi.next_widget_handle;
    abi.next_widget_handle += 1;
    let Some(screen) = abi.active_screen.as_mut() else {
        return -1;
    };
    screen.checkboxes.push(CheckboxWidget {
        handle,
        label: format!("checkbox_{handle}"),
        x: arg0,
        y: arg1,
        selected: false,
    });
    handle
}

pub extern "C" fn hook_checkbox_toggle(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_CHECKBOX_TOGGLE);
    let Some(screen) = abi.active_screen.as_mut() else {
        return -1;
    };
    let Some(cb) = screen.checkboxes.iter_mut().find(|c| c.handle == arg0) else {
        return -1;
    };
    cb.selected = !cb.selected;
    i32::from(cb.selected)
}

pub extern "C" fn hook_gui_fill_rect(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_GUI_FILL_RECT);
    let (x0, y0) = unpack_xy(arg0);
    let (x1, y1) = unpack_xy(arg1);
    let color = abi.active_gui_color_argb;
    abi.render_frame.push_gui(GuiDrawCmd::Rect(RectCmd {
        x0,
        y0,
        x1,
        y1,
        color_argb: color,
        gradient_bottom_argb: None,
    }));
    abi.render_frame.gui_pass.len() as i32
}

pub extern "C" fn hook_gui_draw_string(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_GUI_DRAW_STRING);
    let text = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("str#{arg0}"));
    let (x, y) = unpack_xy(arg1);
    let width = ClientHostAbi::font_width(&text);
    let color = abi.active_gui_color_argb;
    abi.render_frame.push_gui(GuiDrawCmd::Text(TextCmd {
        text,
        x,
        y,
        color_argb: color,
        shadow: true,
    }));
    width
}

pub extern "C" fn hook_gui_blit_sprite(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_GUI_BLIT_SPRITE);
    let sprite = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("sprite#{arg0}"));
    let (x, y) = unpack_xy(arg1);
    abi.render_frame.push_gui(GuiDrawCmd::Sprite(SpriteCmd {
        atlas: "minecraft:textures/atlas/gui.png".to_string(),
        sprite,
        x,
        y,
        width: 16,
        height: 16,
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        tint_argb: 0xFFFF_FFFF,
    }));
    abi.render_frame.gui_pass.len() as i32
}

pub extern "C" fn hook_gui_render_tooltip(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_GUI_RENDER_TOOLTIP);
    let line = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("tooltip#{arg0}"));
    let (mouse_x, mouse_y) = unpack_xy(arg1);
    abi.render_frame.push_gui(GuiDrawCmd::Tooltip {
        lines: vec![line],
        mouse_x,
        mouse_y,
    });
    abi.render_frame.gui_pass.len() as i32
}

pub extern "C" fn hook_font_width(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_FONT_WIDTH);
    let Some(text) = abi.get_string(arg0) else {
        return -1;
    };
    ClientHostAbi::font_width(text)
}

pub extern "C" fn hook_packet_register(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_PACKET_REGISTER);
    let channel = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("channel_{arg0}"));
    abi.packet_channels.push(channel);
    abi.packet_channels.len() as i32
}

pub extern "C" fn hook_packet_send(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_PACKET_SEND);
    let Some(idx) = arg0.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
        return -1;
    };
    let Some(channel) = abi.packet_channels.get(idx).cloned() else {
        return -1;
    };
    abi.outbound_packets.push(CustomPacketEnvelope {
        channel,
        payload_word: arg1,
        payload_bytes: arg1.to_be_bytes().to_vec(),
    });
    abi.outbound_packets.len() as i32
}

pub extern "C" fn hook_packet_dispatch(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_PACKET_DISPATCH);
    let Some(idx) = arg0.checked_sub(1).and_then(|i| usize::try_from(i).ok()) else {
        return -1;
    };
    let Some(channel) = abi.packet_channels.get(idx).cloned() else {
        return -1;
    };
    abi.dispatched_inbound_packets.push(CustomPacketEnvelope {
        channel,
        payload_word: arg1,
        payload_bytes: arg1.to_be_bytes().to_vec(),
    });
    abi.dispatched_inbound_packets.len() as i32
}

pub extern "C" fn hook_render_type_select(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_RENDER_TYPE_SELECT);
    abi.active_render_type = RenderTypeKind::from_selector(arg0);
    arg0
}

pub extern "C" fn hook_render_baked_quad(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_RENDER_BAKED_QUAD);
    let model_id = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("model#{arg0}"));
    let pos = abi.core.selected_pos;
    let quad = BakedQuadCmd::unit_quad(
        model_id,
        abi.active_render_type.clone(),
        [pos.x, pos.y, pos.z],
        arg1,
    );
    abi.render_frame.push_world(WorldPassCmd::BakedQuad(quad));
    abi.render_frame.world_pass.len() as i32
}

pub extern "C" fn hook_render_block_entity(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_RENDER_BLOCK_ENTITY);
    let be_type = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("block_entity#{arg0}"));
    let pos = abi.core.selected_pos;
    let block_pos = [pos.x, pos.y, pos.z];
    let quad = BakedQuadCmd::unit_quad(
        format!("{be_type}:ber"),
        abi.active_render_type.clone(),
        block_pos,
        -1,
    );
    abi.render_frame.push_world(WorldPassCmd::BlockEntityDraw {
        block_entity_type: be_type,
        block_pos,
        render_type: abi.active_render_type.clone(),
        pose: IDENTITY_POSE,
        packed_light: arg1 as u32,
        packed_overlay: 0,
        quads: vec![quad],
    });
    abi.render_frame.world_pass.len() as i32
}

pub extern "C" fn hook_render_hand_item(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(abi) = client_mut(ctx) else {
        return -1;
    };
    abi.record_call(HOOK_CLIENT_RENDER_HAND_ITEM);
    let item_id = abi
        .get_string(arg0)
        .map(str::to_string)
        .unwrap_or_else(|| format!("item#{arg0}"));
    let quad = BakedQuadCmd::unit_quad(
        format!("{item_id}:hand"),
        abi.active_render_type.clone(),
        [0, 0, 0],
        -1,
    );
    abi.render_frame.push_hand(HandPassCmd::HeldItemModel {
        item_id,
        main_hand: arg1 != 0,
        pose: IDENTITY_POSE,
        packed_light: 0x00F0_00F0,
        packed_overlay: 0,
        quads: vec![quad],
    });
    abi.render_frame.hand_pass.len() as i32
}

/// Complete `(hook_id, fn_ptr)` table combining all 13 `mchyper-jvmrt-core` base
/// hooks (bound to `ClientHostAbi::core`) plus all client subsystem hooks.
pub fn client_host_hooks() -> Vec<(u32, *const u8)> {
    let hooks: &[(u32, HostHookFn)] = &[
        // 13 mchyper-jvmrt-core base hooks
        (HOOK_LIST_NEW, client_list_new),
        (HOOK_LIST_PUSH, client_list_push),
        (HOOK_LIST_CONTAINS, client_list_contains),
        (HOOK_LIST_INDEX_OF, client_list_index_of),
        (HOOK_LIST_LEN, client_list_len),
        (HOOK_INDEXED_LIST_NEW, client_indexed_list_new),
        (HOOK_INDEXED_LIST_PUSH, client_indexed_list_push),
        (HOOK_INDEXED_LIST_CONTAINS, client_indexed_list_contains),
        (HOOK_INDEXED_LIST_INDEX_OF, client_indexed_list_index_of),
        (HOOK_INDEXED_LIST_LEN, client_indexed_list_len),
        (HOOK_WORLD_GET_BLOCK, client_world_get_block),
        (HOOK_WORLD_SET_BLOCK, client_world_set_block),
        (HOOK_TICK_COUNT, client_tick_count),
        // Client Level
        (HOOK_CLIENT_LEVEL_SET_CURSOR_Y, hook_level_set_cursor_y),
        (HOOK_CLIENT_LEVEL_SET_CURSOR_Z, hook_level_set_cursor_z),
        (HOOK_CLIENT_LEVEL_GET_BLOCK, hook_level_get_block),
        (HOOK_CLIENT_LEVEL_SET_BLOCK, hook_level_set_block),
        // KeyMapping
        (HOOK_CLIENT_KEY_REGISTER, hook_key_register),
        (HOOK_CLIENT_KEY_IS_DOWN, hook_key_is_down),
        (HOOK_CLIENT_KEY_CONSUME_CLICK, hook_key_consume_click),
        // Screen / AbstractContainerScreen / MenuScreens / Button / Checkbox / GuiGraphics / Font
        (HOOK_CLIENT_MENU_SCREEN_REGISTER, hook_menu_screen_register),
        (HOOK_CLIENT_SCREEN_OPEN, hook_screen_open),
        (HOOK_CLIENT_SCREEN_CLOSE, hook_screen_close),
        (HOOK_CLIENT_BUTTON_ADD, hook_button_add),
        (HOOK_CLIENT_BUTTON_PRESS, hook_button_press),
        (HOOK_CLIENT_CHECKBOX_ADD, hook_checkbox_add),
        (HOOK_CLIENT_CHECKBOX_TOGGLE, hook_checkbox_toggle),
        (HOOK_CLIENT_GUI_FILL_RECT, hook_gui_fill_rect),
        (HOOK_CLIENT_GUI_DRAW_STRING, hook_gui_draw_string),
        (HOOK_CLIENT_GUI_BLIT_SPRITE, hook_gui_blit_sprite),
        (HOOK_CLIENT_GUI_RENDER_TOOLTIP, hook_gui_render_tooltip),
        (HOOK_CLIENT_FONT_WIDTH, hook_font_width),
        // CustomPacketPayload
        (HOOK_CLIENT_PACKET_REGISTER, hook_packet_register),
        (HOOK_CLIENT_PACKET_SEND, hook_packet_send),
        (HOOK_CLIENT_PACKET_DISPATCH, hook_packet_dispatch),
        // BakedModel / BlockEntityRenderer / RenderType / Hand
        (HOOK_CLIENT_RENDER_TYPE_SELECT, hook_render_type_select),
        (HOOK_CLIENT_RENDER_BAKED_QUAD, hook_render_baked_quad),
        (HOOK_CLIENT_RENDER_BLOCK_ENTITY, hook_render_block_entity),
        (HOOK_CLIENT_RENDER_HAND_ITEM, hook_render_hand_item),
    ];
    hooks
        .iter()
        .map(|&(id, f)| (id, f as usize as *const u8))
        .collect()
}
