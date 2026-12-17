//! Built-in Horizon mod (`horizon_mmt_host`) wiring `horizon-mmt`,
//! `horizon-mmt-assets`, `horizon-mmt-aot`, `horizon-mmt-net`,
//! `horizon-mmt-render`, and `horizon-mmt-runtime` into Horizon's typed mod API.

#![forbid(unsafe_code)]

pub mod cache;
pub mod session;

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use horizon_mmt_render::{FrameCameraState, GuiDrawCmd, RenderFramePlan};
use horizon_mmt_runtime::ClientHostAbi;
use mod_api::{
    ClientHost, ContainerMouseInput, ContainerMouseInputPreEvent, DrawContext, Flow, Hooks,
    KeyConflictContext, KeyRegistration, ModEntry, Registrar, RegistrationContext,
    RenderFramePreEvent, ScreenKeyPressedPostEvent, ScreenRenderForegroundEvent, SettingSpec, Side,
    Text,
};

pub use cache::{
    is_inside_or_equal, resolve_managed_cache_dir, resolve_managed_cache_dir_with, stable_path_hash,
};
pub use session::{
    ModpackSession, ModpackSessionConfig, SessionSummary, active_session, active_session_summary,
    discover_pack_content_mods, discover_pack_content_mods_with, install_session, map_mod_loader,
    map_server_version, prepare_modpack_session, scan_pack_jars,
};

/// Canonical built-in mod id for MC Client Hyper's MMT host.
pub const MOD_ID: &str = "horizon_mmt_host";
pub const KEY_MMT_ENABLED: &str = "mmt_enabled";
pub const KEY_MMT_AOT_ENABLED: &str = "mmt_aot_enabled";
pub const KEY_MMT_HUD_OVERLAY: &str = "mmt_hud_overlay";
pub const KEYBIND_OVERLAY_TOGGLE: &str = "mmt_overlay_toggle";

/// Embedded `horizon-mod.toml` manifest for `horizon_mmt_host`.
pub const MANIFEST_TOML: &str = include_str!("../horizon-mod.toml");

/// Static built-in identity descriptor for `horizon-mod-host`.
pub const BUILT: mod_api::__private::native::BuiltMod = mod_api::__private::native::BuiltMod {
    id: MOD_ID,
    version: "0.1.0",
    side: Side::Client,
};

/// Construct the `ModEntry` for `horizon_mmt_host`.
pub fn entry() -> ModEntry {
    ModEntry::new(MOD_ID, Box::new(HorizonMmtHost::from_active_session()))
}

/// Construct the `horizon_mod_host::BuiltinMod` descriptor registered via
/// `horizon_game::register_builtin_mod(horizon_mmt_host::builtin())`.
pub fn builtin() -> horizon_mod_host::BuiltinMod {
    horizon_mod_host::BuiltinMod {
        built: BUILT,
        manifest_toml: MANIFEST_TOML,
        entry,
        legacy_preferences: no_legacy_preferences,
    }
}

fn no_legacy_preferences(
    _text: &str,
    _setting: &mut dyn FnMut(&str, bool),
    _binding: &mut dyn FnMut(&str, String),
) {
}

thread_local! {
    /// Render-thread-local `ClientHostAbi` backing Cranelift AOT client mods.
    /// Kept thread-local because `mchyper_jvmrt_core::host_abi::RuntimeContext`
    /// holds a `!Send` `Box<dyn HostWorld>` while Horizon's `Hooks` requires `Send + Sync`.
    static CLIENT_ABI: RefCell<ClientHostAbi> = RefCell::new(ClientHostAbi::new());
}

struct HostState {
    session: Option<Arc<ModpackSession>>,
    frame_index: u64,
    overlay_visible: bool,
    last_frame_plan: RenderFramePlan,
}

impl Default for HostState {
    fn default() -> Self {
        Self {
            session: None,
            frame_index: 0,
            overlay_visible: true,
            last_frame_plan: RenderFramePlan::default(),
        }
    }
}

/// Built-in Horizon mod hosting MC Client Hyper's MMT runtime, per-jar content
/// mods, Cranelift AOT state, modded network handshake/remap, and render plan.
#[derive(Default)]
pub struct HorizonMmtHost {
    state: Mutex<HostState>,
}

impl HorizonMmtHost {
    /// Create a host bound to the currently installed [`ModpackSession`], if any.
    pub fn from_active_session() -> Self {
        Self {
            state: Mutex::new(HostState {
                session: active_session(),
                ..HostState::default()
            }),
        }
    }

    /// Create a host explicitly bound to a prepared [`ModpackSession`].
    pub fn with_session(session: Arc<ModpackSession>) -> Self {
        Self {
            state: Mutex::new(HostState {
                session: Some(session),
                ..HostState::default()
            }),
        }
    }

    /// Snapshot the most recent [`RenderFramePlan`] captured on `render_frame_pre`.
    pub fn latest_render_frame_plan(&self) -> RenderFramePlan {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_frame_plan.clone()
    }

    /// Run a closure with mutable access to the current thread's [`ClientHostAbi`]
    /// (for Wave 2 engine/AOT glue and tests).
    pub fn with_abi_mut<R>(&self, f: impl FnOnce(&mut ClientHostAbi) -> R) -> R {
        CLIENT_ABI.with(|cell| f(&mut cell.borrow_mut()))
    }

    /// Return the bound session summary, if a modpack session is attached.
    pub fn session_summary(&self) -> Option<SessionSummary> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.session.as_ref().map(|s| s.summary.clone())
    }
}

#[mod_api::horizon_mod]
impl Hooks for HorizonMmtHost {
    fn register(&self, reg: &mut dyn Registrar, _cx: &RegistrationContext) {
        let mut enabled = SettingSpec::toggle(KEY_MMT_ENABLED, "horizon.mmt.enabled", true);
        enabled.tooltip = Some("horizon.mmt.enabled.tooltip".into());
        let _ = reg.register_setting(enabled);

        let mut aot = SettingSpec::toggle(KEY_MMT_AOT_ENABLED, "horizon.mmt.aot_enabled", true);
        aot.tooltip = Some("horizon.mmt.aot_enabled.tooltip".into());
        let _ = reg.register_setting(aot);

        let mut overlay = SettingSpec::toggle(KEY_MMT_HUD_OVERLAY, "horizon.mmt.hud_overlay", true);
        overlay.tooltip = Some("horizon.mmt.hud_overlay.tooltip".into());
        let _ = reg.register_setting(overlay);

        let mut toggle_key =
            KeyRegistration::new(KEYBIND_OVERLAY_TOGGLE, "key.keyboard.unknown")
                .context(KeyConflictContext::Gui);
        toggle_key.label = "horizon.mmt.overlay_toggle".into();
        toggle_key.category = "horizon.mmt.category".into();
        reg.register_key_mapping(toggle_key);
    }

    fn render_frame_pre(&self, host: &mut dyn ClientHost, _event: &mut RenderFramePreEvent) {
        let enabled = read_bool_setting(host, KEY_MMT_ENABLED, true);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.session.is_none() {
            state.session = active_session();
        }
        if !enabled {
            return;
        }
        state.frame_index = state.frame_index.saturating_add(1);
        let frame_index = state.frame_index;
        let cam = FrameCameraState::default();
        // Snapshot the completed frame plan before beginning the next frame.
        let prev_plan = CLIENT_ABI.with(|cell| {
            let mut abi = cell.borrow_mut();
            let prev = abi.render_frame.clone();
            abi.render_frame.begin_frame(frame_index, cam, cam);
            prev
        });
        state.last_frame_plan = prev_plan;
    }

    fn screen_render_foreground(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenRenderForegroundEvent<'_>,
    ) {
        if !read_bool_setting(host, KEY_MMT_ENABLED, true)
            || !read_bool_setting(host, KEY_MMT_HUD_OVERLAY, true)
        {
            return;
        }
        let gui_cmds: Vec<GuiDrawCmd> = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.overlay_visible {
                return;
            }
            let live = CLIENT_ABI.with(|cell| cell.borrow().render_frame.gui_pass.clone());
            if !live.is_empty() {
                live
            } else {
                state.last_frame_plan.gui_pass.clone()
            }
        };
        replay_gui_commands(&gui_cmds, event.draw);
    }

    fn container_mouse_input_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ContainerMouseInputPreEvent,
    ) -> Flow {
        if !read_bool_setting(host, KEY_MMT_ENABLED, true) {
            return Flow::Continue;
        }
        let ContainerMouseInput::Button {
            button: 0,
            pressed: true,
        } = event.input
        else {
            return Flow::Continue;
        };

        let [mx, my] = host.cursor();
        CLIENT_ABI.with(|cell| {
            let mut abi = cell.borrow_mut();
            let Some(screen) = abi.active_screen.as_mut() else {
                return Flow::Continue;
            };

            for button in &mut screen.buttons {
                let x0 = button.x as f32;
                let y0 = button.y as f32;
                let x1 = x0 + button.width as f32;
                let y1 = y0 + button.height as f32;
                if mx >= x0 && mx <= x1 && my >= y0 && my <= y1 {
                    button.presses = button.presses.saturating_add(1);
                    return Flow::Cancel;
                }
            }
            for checkbox in &mut screen.checkboxes {
                let x0 = checkbox.x as f32;
                let y0 = checkbox.y as f32;
                if mx >= x0 && mx <= x0 + 20.0 && my >= y0 && my <= y0 + 20.0 {
                    checkbox.selected = !checkbox.selected;
                    return Flow::Cancel;
                }
            }
            Flow::Continue
        })
    }

    fn screen_key_pressed_post(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPostEvent<'_>,
    ) -> Flow {
        if !read_bool_setting(host, KEY_MMT_ENABLED, true) {
            return Flow::Continue;
        }
        let toggle_matched = host
            .mod_key(MOD_ID, KEYBIND_OVERLAY_TOGGLE)
            .is_some_and(|(bound_key, bound_mods)| {
                bound_key != "key.keyboard.unknown"
                    && bound_key == event.key
                    && (event.modifiers & 0b1111) == (bound_mods.bits & 0b1111)
            });

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if toggle_matched && !event.repeat {
            state.overlay_visible = !state.overlay_visible;
            return Flow::Cancel;
        }

        let consumed = CLIENT_ABI.with(|cell| {
            let mut abi = cell.borrow_mut();
            let mut hit = false;
            for km in &mut abi.key_mappings {
                if km.name == event.key {
                    km.is_down = true;
                    if !event.repeat {
                        km.click_count = km.click_count.saturating_add(1);
                    }
                    hit = true;
                }
            }
            hit
        });
        if consumed {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

fn read_bool_setting(host: &dyn ClientHost, key: &str, default: bool) -> bool {
    match host.setting(MOD_ID, key).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    }
}

/// Replay `horizon-mmt-render` GUI draw commands onto Horizon's `DrawContext`.
pub fn replay_gui_commands(cmds: &[GuiDrawCmd], draw: &mut dyn DrawContext) {
    for cmd in cmds {
        match cmd {
            GuiDrawCmd::Rect(r) => {
                let rect = [
                    r.x0 as f32,
                    r.y0 as f32,
                    (r.x1 - r.x0) as f32,
                    (r.y1 - r.y0) as f32,
                ];
                if let Some(bottom) = r.gradient_bottom_argb {
                    draw.fill_gradient(rect, r.color_argb, bottom);
                } else {
                    draw.fill(rect, r.color_argb);
                }
            }
            GuiDrawCmd::Sprite(s) => {
                let src = [0.0, 0.0, s.width as f32, s.height as f32];
                let dst = [s.x as f32, s.y as f32, s.width as f32, s.height as f32];
                let tint = (s.tint_argb != 0xFFFF_FFFF).then_some(s.tint_argb);
                let _ = draw.sprite(&s.sprite, src, dst, tint);
            }
            GuiDrawCmd::Text(t) => {
                draw.text(&t.text, [t.x as f32, t.y as f32], t.color_argb, t.shadow);
            }
            GuiDrawCmd::Tooltip {
                lines,
                mouse_x,
                mouse_y,
            } => {
                let text_lines: Vec<Text> = lines.iter().map(|l| Text::literal(l.clone())).collect();
                let _ = draw.gui_tooltip(&text_lines, [*mouse_x as f32, *mouse_y as f32]);
            }
            GuiDrawCmd::ItemStack { .. }
            | GuiDrawCmd::ScissorPush { .. }
            | GuiDrawCmd::ScissorPop => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn build_sample_class_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        let push_u16 = |buf: &mut Vec<u8>, v: u16| buf.extend_from_slice(&v.to_be_bytes());
        let push_u32 = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_be_bytes());
        let push_utf8 = |buf: &mut Vec<u8>, s: &str| {
            buf.push(1);
            buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
            buf.extend_from_slice(s.as_bytes());
        };

        push_u32(&mut out, 0xCAFE_BABE);
        push_u16(&mut out, 0);
        push_u16(&mut out, 61);
        push_u16(&mut out, 8);
        push_utf8(&mut out, "synth/MathHelper");
        out.push(7);
        push_u16(&mut out, 1);
        push_utf8(&mut out, "java/lang/Object");
        out.push(7);
        push_u16(&mut out, 3);
        push_utf8(&mut out, "compute");
        push_utf8(&mut out, "(II)I");
        push_utf8(&mut out, "Code");

        push_u16(&mut out, 0x0021);
        push_u16(&mut out, 2);
        push_u16(&mut out, 4);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 1);
        push_u16(&mut out, 0x0009);
        push_u16(&mut out, 5);
        push_u16(&mut out, 6);
        push_u16(&mut out, 1);

        let code: &[u8] = &[0x1a, 0x1b, 0x60, 0x06, 0x68, 0xac];
        push_u16(&mut out, 7);
        let attr_len = 2 + 2 + 4 + code.len() + 2 + 2;
        push_u32(&mut out, attr_len as u32);
        push_u16(&mut out, 4);
        push_u16(&mut out, 2);
        push_u32(&mut out, code.len() as u32);
        out.extend_from_slice(code);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn build_stored_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;
            let crc = crc32(data);
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = zip.len() as u32;
        let cd_size = central.len() as u32;
        zip.extend_from_slice(&central);
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_path_buf();
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        out
    }

    #[test]
    fn manifest_parses_through_horizon_mod_package() {
        let manifest = horizon_mod_package::Manifest::parse(MANIFEST_TOML)
            .expect("horizon-mmt-host manifest must parse via horizon-mod-package");
        assert_eq!(manifest.id, MOD_ID);
        assert_eq!(manifest.api, horizon_mod_package::manifest::API);
        assert_eq!(manifest.side, horizon_mod_package::manifest::Side::Client);
        assert!(manifest.builtin);
        assert!(manifest.default_enabled);
        assert!(
            manifest
                .capabilities
                .contains(&horizon_mod_package::manifest::Capability::Registries)
        );
    }

    #[test]
    fn builtin_registration_metadata_matches_manifest_and_entry() {
        let b = builtin();
        assert_eq!(b.built.id, MOD_ID);
        assert_eq!(b.built.version, "0.1.0");
        assert_eq!(b.built.side, Side::Client);
        assert_eq!(b.manifest_toml, MANIFEST_TOML);
        let mod_entry = (b.entry)();
        use mod_api::__private::game::Fields as _;
        assert_eq!(mod_entry.fields().id, MOD_ID);
    }

    #[test]
    fn managed_cache_dir_rejects_paths_inside_game_dir() {
        let game_dir = std::env::temp_dir().join("mmt-host-cache-guard-game");
        let inside = game_dir.join("sub");
        let outside = std::env::temp_dir().join("mmt-host-cache-guard-out");
        let resolved =
            resolve_managed_cache_dir_with(&game_dir, Some(&inside), Some(&outside));
        assert!(!is_inside_or_equal(&resolved, &game_dir));
        assert!(is_inside_or_equal(&resolved, &outside));
    }

    #[test]
    fn prepares_end_to_end_modpack_session_without_mutating_game_dir() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir()
            .join(format!("horizon-mmt-host-e2e-{}-{nonce}", std::process::id()));
        let game_dir = root.join("game");
        let cache_dir = root.join("managed-cache");
        let mods_dir = game_dir.join("mods");
        fs::create_dir_all(&mods_dir).unwrap();

        let class_bytes = build_sample_class_bytes();
        let jar_bytes = build_stored_jar(&[
            (
                "META-INF/neoforge.mods.toml",
                b"modLoader = \"javafml\"\nlicense = \"MIT\"\n[[mods]]\nmodId = \"synth\"\nversion = \"1.0\"\ndisplayName = \"Synth\"\n",
            ),
            (
                "assets/synth/blockstates/widget.json",
                br#"{"variants":{"":{"model":"synth:block/widget"}}}"#,
            ),
            (
                "assets/synth/models/block/widget.json",
                br#"{"parent":"block/cube_all","textures":{"all":"synth:block/widget"}}"#,
            ),
            (
                "assets/synth/models/item/widget.json",
                br#"{"parent":"synth:block/widget"}"#,
            ),
            (
                "assets/synth/models/item/gem.json",
                br#"{"parent":"item/generated","textures":{"layer0":"synth:item/gem"}}"#,
            ),
            (
                "data/synth/recipe/widget.json",
                br#"{"type":"minecraft:crafting_shaped","pattern":["I"],"key":{"I":{"item":"minecraft:iron_ingot"}},"result":{"id":"synth:widget"}}"#,
            ),
            ("synth/MathHelper.class", &class_bytes),
        ]);
        fs::write(mods_dir.join("synth-1.0.jar"), &jar_bytes).unwrap();
        fs::write(game_dir.join("options.txt"), "renderDistance:12\n").unwrap();

        let before = snapshot_tree(&game_dir);

        let discovered = discover_pack_content_mods(&game_dir).expect("discover content mods");
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].info.mod_id, "synth");
        assert_eq!(discovered[0].block_ids(), ["synth:widget"]);

        let cfg = ModpackSessionConfig {
            game_dir: game_dir.clone(),
            cache_dir: cache_dir.clone(),
            mc_version: "1.21.1".to_string(),
            loader: "neoforge".to_string(),
            mmt_root: None,
            compile_aot_objects: true,
        };
        let session = prepare_modpack_session(&cfg).expect("prepare modpack session");
        assert_eq!(session.summary.content_mod_count, 1);
        assert_eq!(session.summary.total_blocks, 1);
        assert_eq!(session.summary.total_items, 2);
        assert_eq!(session.summary.total_recipes, 1);
        assert_eq!(session.summary.aot_total_jars, 1);
        assert_eq!(session.summary.aot_compiled_objects, 1);
        assert_eq!(session.summary.remapped_blocks, 1);
        assert_eq!(session.summary.remapped_items, 2);
        assert!(session.aot_receipts[0].object_path.starts_with(&cache_dir));
        assert!(session.aot_receipts[0].object_path.is_file());

        // Verify read-only game_dir invariant: zero files added, removed, or modified.
        let after = snapshot_tree(&game_dir);
        assert_eq!(before, after, "game_dir must never be mutated");

        // Verify host attaches cleanly to the prepared session.
        let host = HorizonMmtHost::with_session(Arc::new(session));
        assert_eq!(
            host.session_summary().unwrap().target_mc_version,
            horizon_mmt::HORIZON_MC_VERSION
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_cache_dir_inside_game_dir() {
        let game_dir = std::env::temp_dir().join("mmt-host-refuse-inside");
        let cfg = ModpackSessionConfig {
            game_dir: game_dir.clone(),
            cache_dir: game_dir.join("cache"),
            mc_version: "1.21.1".to_string(),
            loader: "neoforge".to_string(),
            mmt_root: None,
            compile_aot_objects: false,
        };
        let err = prepare_modpack_session(&cfg)
            .err()
            .expect("must refuse cache inside game_dir");
        assert!(err.contains("game_dir"));
    }
}
