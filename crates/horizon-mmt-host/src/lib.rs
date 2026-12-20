//! Built-in Horizon mod wiring `horizon-mmt-{assets,net,aot,render,runtime}`
//! into Horizon, modelled directly after `extras/mods/inventory`
//! (`horizon-mod.toml`, `MANIFEST_TOML`, `BUILT`, `builtin()`, `#[horizon_mod]`).
//!
//! The mod itself is deliberately thin: session *preparation* (live
//! `MmtSnapshot`, per-jar content discovery, cached asset bake + AOT plan,
//! handshake channel registration, registry-remap seeding) happens in
//! [`prepare_modpack_session`] and is installed into the shared host state
//! by [`install_session`] / [`prepare_and_install_session`]. The lifecycle
//! hooks then drive the prepared session per frame:
//!
//! * `register` — settings toggles + the overlay keybind.
//! * `render_frame_pre` — starts a fresh `RenderFramePlan` on the
//!   `ClientHostAbi` for this frame (Wave 2 binds the plan to the GPU sink).
//! * `screen_render_foreground` — emits the session overlay (rect + text)
//!   into the frame plan while the overlay is visible.
//! * `container_mouse_input_pre` — a left press collapses the overlay.
//! * `screen_key_pressed_post` — the registered keybind toggles the overlay.

#![forbid(unsafe_code)]

pub mod launch;
mod registered_content;
pub mod seams;
pub mod session;

pub use seams::install_engine_seams;

use std::cell::RefCell;
use std::sync::{Arc, Mutex, OnceLock};

use horizon_mmt_render::{FrameCameraState, GuiDrawCmd, RectCmd, TextCmd};
use horizon_mmt_runtime::ClientHostAbi;
use horizon_mmt_runtime::dispatch::ClientMethods;
use mod_api::{
    ClientHost, ContainerMouseInput, Flow, Hooks, KeyConflictContext, KeyRegistration, ModEntry,
    Registrar, RegistrationContext, RenderFramePreEvent, ScreenKeyPressedPostEvent,
    ScreenRenderForegroundEvent, SettingSpec, Side,
};
use session::{ModpackSession, SessionSummary};

pub use session::{AotCompileOutcome, discover_pack_content_mods, prepare_modpack_session};

pub const MOD_ID: &str = "horizon_mmt_host";
pub const VERSION: &str = "0.1.0";

/// Setting key: master switch for the MMT host hooks.
pub const SETTING_ENABLED: &str = "enabled";
/// Setting key: prepare/compile AOT eagerly when a session is installed.
pub const SETTING_AUTO_COMPILE_AOT: &str = "auto_compile_aot";
/// Keybind id: toggles the session overlay.
pub const KEYBIND_TOGGLE_OVERLAY: &str = "toggle_overlay";

/// Embedded manifest for `horizon_mmt_host`.
pub const MANIFEST_TOML: &str = include_str!("../horizon-mod.toml");

/// Static built-in identity descriptor for `horizon-mod-host`.
pub const BUILT: mod_api::__private::native::BuiltMod = mod_api::__private::native::BuiltMod {
    id: MOD_ID,
    version: VERSION,
    side: Side::Client,
};

/// Construct the `ModEntry` for `horizon_mmt_host`.
pub fn entry() -> ModEntry {
    ModEntry::new(MOD_ID, Box::new(HorizonMmtHost::default()))
}

/// The built-in mod registration value a game executable hands to
/// `horizon_game::register_builtin_mod`.
pub fn builtin() -> horizon_mod_host::BuiltinMod {
    horizon_mod_host::BuiltinMod {
        built: BUILT,
        manifest_toml: MANIFEST_TOML,
        entry,
        legacy_preferences,
    }
}

/// Register this built-in mod with `horizon-mod-host`. (Game executables
/// may equally call `horizon_game::register_builtin_mod(builtin())`.)
pub fn register() {
    horizon_mod_host::register_builtin(builtin());
}

/// Legacy opt-in carry-over: this builtin is `default_enabled`, so there
/// is no legacy file to migrate; the callback stays a correct no-op that
/// still honours an explicit legacy `mmtEnabled:` preference if one appears.
pub fn legacy_preferences(
    text: &str,
    setting: &mut dyn FnMut(&str, bool),
    _binding: &mut dyn FnMut(&str, String),
) {
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':')
            && key.trim() == "mmtEnabled"
            && let Ok(enabled) = value.trim().parse::<bool>()
        {
            setting(SETTING_ENABLED, enabled);
        }
    }
}

struct HostState {
    session: Option<ModpackSession>,
    methods: Option<ClientMethods>,
    overlay_visible: bool,
}

thread_local! {
    /// The `ClientHostAbi` AOT-compiled mods execute against. Thread-local
    /// because `ClientHostAbi` is `!Send` (its `HostWorld` is not
    /// thread-safe) while `Hooks` requires `Send + Sync`; lifecycle hooks
    /// run on the client thread, which is exactly where AOT code belongs.
    static CLIENT_ABI: RefCell<ClientHostAbi> = RefCell::new(ClientHostAbi::new());
}

/// Run `f` against this thread's `ClientHostAbi` (see [`CLIENT_ABI`]).
pub fn with_client_abi<R>(f: impl FnOnce(&mut ClientHostAbi) -> R) -> R {
    CLIENT_ABI.with(|abi| f(&mut abi.borrow_mut()))
}

struct HostShared {
    state: Mutex<HostState>,
}

impl HostShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, HostState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn shared() -> &'static Arc<HostShared> {
    static SHARED: OnceLock<Arc<HostShared>> = OnceLock::new();
    SHARED.get_or_init(|| {
        Arc::new(HostShared {
            state: Mutex::new(HostState {
                session: None,
                methods: None,
                overlay_visible: true,
            }),
        })
    })
}

/// Install a prepared session into the shared host state the hooks read.
/// Run initializers outside the host lock. A failure keeps the previous
/// session and its heap intact and the launcher aborts before opening a world.
pub fn install_session(session: ModpackSession) -> Result<(), String> {
    activate(session).map(|_| ())
}

fn activate(mut session: ModpackSession) -> Result<SessionSummary, String> {
    let mut methods = ClientMethods::start_profile(
        &session.loader,
        &session.mc_version,
        &session.game_dir,
        session.content_mods.iter().zip(&session.wire_surfaces).map(|(m, surface)| {
            (m.jar.path.as_path(), surface.fabric_descriptor.as_deref())
        }),
    )?;
    let managed = methods.managed_namespaces().clone();
    let writes = methods.registry_writes().to_vec();
    horizon_mmt_assets::registrations::apply_with_runtime(
        &mut session.content_mods,
        &managed,
        &writes,
        |blocks, items| {
            session.registered_content = registered_content::RuntimeContent::read(&mut methods, blocks, items)?;
            Ok(())
        },
    )?;
    let summary = session.summary();
    let mut state = shared().lock();
    state.session = Some(session);
    state.methods = Some(methods);
    state.overlay_visible = true;
    Ok(summary)
}

/// Access the same heap and dispatch cache used by initializers. The closure
/// must not re-enter the host while it holds the session lock.
pub fn with_installed_methods<R>(f: impl FnOnce(&mut ClientMethods) -> R) -> Option<R> {
    shared().lock().methods.as_mut().map(f)
}

/// Prepare a modpack session from `game_dir` (read-only; artifacts under
/// `cache_root`, which must be outside `game_dir`) and install it for the
/// hooks. Returns the session summary.
pub fn prepare_and_install_session(
    game_dir: &std::path::Path,
    cache_root: &std::path::Path,
    mc_version: &str,
    loader: &str,
) -> Result<SessionSummary, String> {
    let session = prepare_modpack_session(game_dir, cache_root, mc_version, loader)?;
    activate(session)
}

/// The installed session's summary, if a session is installed.
pub fn session_summary() -> Option<SessionSummary> {
    shared().lock().session.as_ref().map(|s| s.summary())
}

/// Explicitly compile the installed session's AOT plan (see
/// [`ModpackSession::compile_aot`]). Errors when no session is installed.
pub fn compile_installed_aot(max_methods_per_jar: usize) -> Result<AotCompileOutcome, String> {
    let state = shared().lock();
    let session = state
        .session
        .as_ref()
        .ok_or_else(|| "no modpack session installed".to_string())?;
    Ok(session.compile_aot(max_methods_per_jar))
}

/// The MMT host mod. All instances share one process-wide state (see
/// [`shared`]) so [`install_session`] reaches the hook instance the
/// engine constructed via [`entry`].
#[derive(Clone)]
pub struct HorizonMmtHost {
    shared: Arc<HostShared>,
}

impl Default for HorizonMmtHost {
    fn default() -> Self {
        Self {
            shared: shared().clone(),
        }
    }
}

fn setting_enabled(host: &dyn ClientHost) -> bool {
    host.setting(MOD_ID, SETTING_ENABLED).as_deref() != Some("false")
}

#[mod_api::horizon_mod]
impl Hooks for HorizonMmtHost {
    fn register(&self, reg: &mut dyn Registrar, _cx: &RegistrationContext) {
        let mut enabled = SettingSpec::toggle(SETTING_ENABLED, "horizon_mmt.enabled", true);
        enabled.tooltip = Some("horizon_mmt.enabled.tooltip".into());
        let _ = reg.register_setting(enabled);

        let mut compile = SettingSpec::toggle(
            SETTING_AUTO_COMPILE_AOT,
            "horizon_mmt.auto_compile_aot",
            false,
        );
        compile.tooltip = Some("horizon_mmt.auto_compile_aot.tooltip".into());
        let _ = reg.register_setting(compile);

        let mut toggle = KeyRegistration::new(KEYBIND_TOGGLE_OVERLAY, "key.keyboard.unknown")
            .context(KeyConflictContext::Gui);
        toggle.label = "horizon_mmt.toggle_overlay".into();
        toggle.category = "horizon_mmt.header".into();
        reg.register_key_mapping(toggle);
    }

    fn render_frame_pre(&self, host: &mut dyn ClientHost, _event: &mut RenderFramePreEvent) {
        if !setting_enabled(host) {
            return;
        }
        if self.shared.lock().session.is_none() {
            return;
        }
        // Start this frame's plan on the ClientHostAbi; cameras are the
        // neutral default until Wave 2 glue feeds the real frame camera in.
        with_client_abi(|abi| {
            let next = abi.render_frame.frame_index.saturating_add(1);
            let camera = FrameCameraState::default();
            abi.render_frame.begin_frame(next, camera, camera);
        });
    }

    fn screen_render_foreground(
        &self,
        host: &dyn ClientHost,
        _event: &mut ScreenRenderForegroundEvent<'_>,
    ) {
        if !setting_enabled(host) {
            return;
        }
        let label = {
            let state = self.shared.lock();
            if !state.overlay_visible {
                return;
            }
            let Some(session) = state.session.as_ref() else {
                return;
            };
            let summary = session.summary();
            format!(
                "MC Client Hyper: {} jars | bake {} | AOT {}/{} cached | {} blocks, {} items",
                summary.content_jars,
                if summary.bake_cache_hit {
                    "warm"
                } else {
                    "cold"
                },
                summary.aot_cache_hits,
                summary.aot_total_jars,
                summary.total_blocks,
                summary.total_items,
            )
        };
        with_client_abi(|abi| {
            abi.render_frame.push_gui(GuiDrawCmd::Rect(RectCmd {
                x0: 8,
                y0: 8,
                x1: 8 + 420,
                y1: 8 + 22,
                color_argb: 0xC010_1010,
                gradient_bottom_argb: None,
            }));
            abi.render_frame.push_gui(GuiDrawCmd::Text(TextCmd {
                text: label,
                x: 14,
                y: 13,
                color_argb: 0xFFFF_FFFF,
                shadow: true,
            }));
        });
    }

    fn container_mouse_input_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut mod_api::ContainerMouseInputPreEvent,
    ) -> Flow {
        if !setting_enabled(host) {
            return Flow::Continue;
        }
        let mut state = self.shared.lock();
        // A left press collapses the overlay so it never eats gameplay
        // clicks for long; the keybind brings it back.
        if let ContainerMouseInput::Button {
            button: 0,
            pressed: true,
        } = event.input
            && state.overlay_visible
            && state.session.is_some()
        {
            state.overlay_visible = false;
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn screen_key_pressed_post(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPostEvent<'_>,
    ) -> Flow {
        if !setting_enabled(host) || event.repeat {
            return Flow::Continue;
        }
        let Some((bound_key, bound_mods)) = host.mod_key(MOD_ID, KEYBIND_TOGGLE_OVERLAY) else {
            return Flow::Continue;
        };
        if bound_key != "key.keyboard.unknown"
            && bound_key == event.key
            && (event.modifiers & 0b1111) == (bound_mods.bits & 0b1111)
        {
            let mut state = self.shared.lock();
            state.overlay_visible = !state.overlay_visible;
            return Flow::Cancel;
        }
        Flow::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::__private::game::Fields;

    #[test]
    fn manifest_parses_through_horizon_mod_package() {
        let manifest = horizon_mod_package::Manifest::parse(MANIFEST_TOML)
            .expect("horizon-mod-package must parse the MMT host manifest");
        assert_eq!(manifest.id, MOD_ID);
        assert_eq!(manifest.version, VERSION);
        assert_eq!(manifest.api, "0.2");
        assert!(manifest.builtin);
        assert!(manifest.default_enabled);
        assert_eq!(
            manifest.capabilities,
            [horizon_mod_package::manifest::Capability::Registries]
        );
    }

    #[test]
    fn builtin_registration_metadata_matches_manifest() {
        let builtin = builtin();
        assert_eq!(builtin.built.id, MOD_ID);
        assert_eq!(builtin.built.version, VERSION);
        assert_eq!(builtin.manifest_toml, MANIFEST_TOML);
        let entry = (builtin.entry)();
        assert_eq!(entry.fields().id, MOD_ID);
        let manifest = horizon_mod_package::Manifest::parse(builtin.manifest_toml).unwrap();
        assert_eq!(manifest.id, builtin.built.id);
    }

    #[test]
    fn no_session_installed_yet_reports_none() {
        // Other tests in this crate never install a session (session tests
        // use the free functions), so the shared slot starts empty here.
        assert!(session_summary().is_none());
        assert!(compile_installed_aot(64).is_err());
    }
}
