//! Proof tests for Wave 3-3 lifecycle shims: `ClientEventBus`,
//! `DeferredRegister`/`DeferredRegistryHub`, read-only `ModConfigSpec`,
//! `SoundAndKeyRegistry`, `KubeJsClientLoader`, and `MixinInventory`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use horizon_mmt_runtime::lifecycle_shims::{
    ClientEventBus, ConfigValue, ConflictContext, DeferredRegister, DeferredRegistryHub,
    EventPriority, KeyModifier, KubeJsClientLoader, KubeJsKind, LifecycleEvent, LIFECYCLE_EVENTS,
    MixinInventory, MixinSupport, MixinVisibility, ModConfigSpec, ReadOnlyModConfig,
    REGISTRY_KINDS, RegistryKind, SoundAndKeyRegistry, SoundEventDescriptor, SoundEntry,
    is_valid_path, read_zip_entries, snapshot_tree, split_registry_id,
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "horizon-mmt-lifecycle-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write fixture file");
}

/// Builds a stored-only (method 0) zip; the reader under test must not rely
/// on CRC values.
fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<(String, u32, u32)> = Vec::new(); // name, size, local offset
    for (name, data) in entries {
        let local_offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc (ignored by reader)
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // compressed size
        out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncompressed size
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.push((name.to_string(), data.len() as u32, local_offset));
    }
    let cd_start = out.len() as u32;
    for (name, size, local_offset) in &central {
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&local_offset.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
    }
    let cd_size = out.len() as u32 - cd_start;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

// ---------------------------------------------------------------------------
// ClientEventBus
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_event_names_cover_all_wave3_events_in_order() {
    let names: Vec<&str> = LIFECYCLE_EVENTS.iter().map(|e| e.name()).collect();
    assert_eq!(
        names,
        vec![
            "FMLConstructMod",
            "FMLCommonSetupEvent",
            "FMLClientSetupEvent",
            "RegisterKeyMappingsEvent",
            "RegisterMenuScreensEvent",
            "EntityRenderersEvent$RegisterRenderers",
            "RegisterColorHandlersEvent",
            "ClientTickEvent$Pre",
            "ClientTickEvent$Post",
        ]
    );
    assert_eq!(
        LifecycleEvent::from_name("FMLClientSetupEvent"),
        Some(LifecycleEvent::FmlClientSetup)
    );
    assert_eq!(
        LifecycleEvent::from_name("net.neoforged.neoforge.client.event.ClientTickEvent$Pre"),
        Some(LifecycleEvent::ClientTickPre)
    );
    assert!(LIFECYCLE_EVENTS.iter().all(|e| e.is_cancellable()));
    assert_eq!(EventPriority::Highest.rank(), 0);
    assert_eq!(EventPriority::from_rank(4), Some(EventPriority::Lowest));
    assert_eq!(EventPriority::from_rank(9), None);
}

#[test]
fn bus_dispatches_by_priority_then_registration_order() {
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut bus = ClientEventBus::new();
    // Deliberately scrambled registration order.
    for (name, priority) in [
        ("normal-first", EventPriority::Normal),
        ("lowest", EventPriority::Lowest),
        ("highest", EventPriority::Highest),
        ("high", EventPriority::High),
        ("normal-second", EventPriority::Normal),
        ("low", EventPriority::Low),
    ] {
        let seen = Rc::clone(&seen);
        let label = name.to_string();
        bus.subscribe(
            LifecycleEvent::RegisterKeyMappings,
            priority,
            name,
            move |_ctx| seen.borrow_mut().push(label.clone()),
        );
    }
    let expected = vec![
        "highest",
        "high",
        "normal-first",
        "normal-second",
        "low",
        "lowest",
    ];
    assert_eq!(bus.listeners_for(LifecycleEvent::RegisterKeyMappings), expected);

    let report = bus.dispatch(LifecycleEvent::RegisterKeyMappings);
    assert_eq!(report.invoked, expected);
    assert!(report.skipped.is_empty());
    assert!(!report.cancelled);
    assert_eq!(report.cancelled_by, None);
    assert_eq!(*seen.borrow(), expected);

    // Re-dispatching is deterministic (closure state does not reorder).
    let again = bus.dispatch(LifecycleEvent::RegisterKeyMappings);
    assert_eq!(again.invoked, expected);
    assert_eq!(bus.history().len(), 2);
}

#[test]
fn bus_cancellation_skips_later_listeners_but_not_receive_cancelled_ones() {
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut bus = ClientEventBus::new();

    bus.add_listener(
        LifecycleEvent::FmlClientSetup,
        EventPriority::Highest,
        "early",
    );
    let seen_cancel = Rc::clone(&seen);
    bus.subscribe(
        LifecycleEvent::FmlClientSetup,
        EventPriority::High,
        "canceller",
        move |ctx| {
            seen_cancel.borrow_mut().push("canceller".to_string());
            ctx.cancel();
        },
    );
    bus.add_listener(
        LifecycleEvent::FmlClientSetup,
        EventPriority::Normal,
        "skipped-normal",
    );
    // receive_cancelled listener still runs after cancellation.
    let seen_rc = Rc::clone(&seen);
    bus.subscribe_with_options(
        LifecycleEvent::FmlClientSetup,
        EventPriority::Low,
        "still-runs",
        true,
        Some(Box::new(move |ctx| {
            assert!(ctx.is_cancelled());
            seen_rc.borrow_mut().push("still-runs".to_string());
        })),
    );
    bus.add_listener(
        LifecycleEvent::FmlClientSetup,
        EventPriority::Lowest,
        "skipped-lowest",
    );

    let report = bus.dispatch(LifecycleEvent::FmlClientSetup);
    assert_eq!(report.invoked, vec!["early", "canceller", "still-runs"]);
    assert_eq!(report.skipped, vec!["skipped-normal", "skipped-lowest"]);
    assert!(report.cancelled);
    assert_eq!(report.cancelled_by.as_deref(), Some("canceller"));
    assert_eq!(
        *seen.borrow(),
        vec!["canceller".to_string(), "still-runs".to_string()]
    );
    // Other events are unaffected.
    assert_eq!(bus.listener_count(LifecycleEvent::ClientTickPre), 0);
    let tick = bus.dispatch(LifecycleEvent::ClientTickPre);
    assert!(tick.invoked.is_empty() && !tick.cancelled);
}

#[test]
fn bus_dispatch_all_runs_full_client_startup_sequence_deterministically() {
    let mut bus = ClientEventBus::new();
    for event in LIFECYCLE_EVENTS.iter().copied() {
        bus.add_listener(event, EventPriority::Normal, format!("on-{}", event.name()));
    }
    assert_eq!(bus.total_listeners(), LIFECYCLE_EVENTS.len());
    let reports = bus.dispatch_all(LIFECYCLE_EVENTS);
    assert_eq!(reports.len(), LIFECYCLE_EVENTS.len());
    for (report, event) in reports.iter().zip(LIFECYCLE_EVENTS.iter()) {
        assert_eq!(report.event, *event);
        assert_eq!(report.invoked, vec![format!("on-{}", event.name())]);
    }
}

// ---------------------------------------------------------------------------
// DeferredRegister / hub
// ---------------------------------------------------------------------------

#[test]
fn deferred_register_validates_ids_rejects_duplicates_and_freezes() {
    let mut blocks: DeferredRegister<String> = DeferredRegister::new(RegistryKind::Block, "mymod");
    assert!(blocks.is_empty());
    assert_eq!(
        blocks.register("widgets/cog", "cog-block".to_string()),
        Ok("mymod:widgets/cog".to_string())
    );
    assert_eq!(
        blocks.register("mymod:widget", "widget-block".to_string()),
        Ok("mymod:widget".to_string())
    );
    assert!(blocks.register("widget", "dup".to_string()).is_err());
    assert!(blocks.register("Widget", "bad".to_string()).is_err());
    assert!(blocks.register("", "bad".to_string()).is_err());
    assert!(blocks.register("has space", "bad".to_string()).is_err());
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks.get("widget").map(String::as_str), Some("widget-block"));
    assert!(blocks.contains("widgets/cog"));
    assert_eq!(blocks.ids(), vec!["mymod:widget", "mymod:widgets/cog"]);
    assert_eq!(
        blocks.registration_order(),
        vec!["mymod:widgets/cog", "mymod:widget"]
    );

    blocks.freeze();
    assert!(blocks.is_frozen());
    assert!(blocks.register("late", "x".to_string()).is_err());

    assert!(DeferredRegister::<String>::try_new(RegistryKind::Item, "Bad NS").is_err());
    assert!(is_valid_path("a/b-c.d_e1"));
    assert!(!is_valid_path("Upper"));
    assert_eq!(split_registry_id("mymod:a/b"), Some(("mymod", "a/b")));
    assert_eq!(split_registry_id("nocolon"), None);
    assert_eq!(split_registry_id("mymod:"), None);
}

#[test]
fn registry_hub_snapshot_is_sorted_by_kind_then_id() {
    let mut hub = DeferredRegistryHub::new();
    let mut items: DeferredRegister<u32> =
        DeferredRegister::new(RegistryKind::Item, "mymod");
    items.register("zeta", 26).expect("register zeta");
    items.register("alpha", 1).expect("register alpha");
    assert_eq!(hub.import_register(&items), Ok(2));

    hub.register(RegistryKind::Block, "mymod:stone", "block-value".to_string())
        .expect("register block");
    hub.register(
        RegistryKind::SoundEvent,
        "mymod:click",
        SoundEventDescriptor {
            id: "mymod:click".to_string(),
            sounds: vec![SoundEntry::new("mymod:click.ogg")],
            subtitle: None,
        },
    )
    .expect("register sound");
    hub.register(RegistryKind::ParticleType, "mymod:spark", 7u8)
        .expect("register particle");

    // Duplicates and invalid ids are rejected; wrong typed access is None.
    assert!(hub.register(RegistryKind::Block, "mymod:stone", 1u8).is_err());
    assert!(hub.register(RegistryKind::Item, "no-namespace", 1u8).is_err());
    assert_eq!(hub.get::<u32>(RegistryKind::Item, "mymod:alpha"), Some(&1));
    assert_eq!(hub.get::<String>(RegistryKind::Item, "mymod:alpha"), None);
    assert_eq!(
        hub.get::<String>(RegistryKind::Block, "mymod:stone").map(String::as_str),
        Some("block-value")
    );

    let snapshot = hub.snapshot();
    let rendered: Vec<(RegistryKind, String)> =
        snapshot.iter().map(|d| (d.kind, d.id.clone())).collect();
    assert_eq!(
        rendered,
        vec![
            (RegistryKind::Block, "mymod:stone".to_string()),
            (RegistryKind::Item, "mymod:alpha".to_string()),
            (RegistryKind::Item, "mymod:zeta".to_string()),
            (RegistryKind::SoundEvent, "mymod:click".to_string()),
            (RegistryKind::ParticleType, "mymod:spark".to_string()),
        ]
    );
    assert_eq!(hub.ids_for(RegistryKind::Item), vec!["mymod:alpha", "mymod:zeta"]);
    assert_eq!(REGISTRY_KINDS.len(), 8);
    assert_eq!(RegistryKind::Block.registry_key(), "minecraft:block");
    assert_eq!(RegistryKind::MenuType.registry_key(), "minecraft:menu");

    hub.freeze_all();
    assert!(hub.register(RegistryKind::Item, "mymod:late", 0u32).is_err());
    assert_eq!(hub.len(), 5);
}

// ---------------------------------------------------------------------------
// ReadOnlyModConfig
// ---------------------------------------------------------------------------

#[test]
fn readonly_config_parses_typed_values_and_never_mutates_game_dir() {
    let tmp = TempDir::new("config");
    let game_dir = tmp.path().join("game");
    let client_toml = r#"
# mymod client config
[general]
enabled = true
token-bucket = 42
ratio = 0.75
label = "hello \"world\""
tags = [
  "alpha",
  "beta",
]
empty-list = []
speed = 3
"#;
    let common_toml = r"
[server]
retries = -2
legacy = 'literal # not comment'
";
    write(&game_dir.join("config/mymod-client.toml"), client_toml);
    write(&game_dir.join("config/mymod-common.toml"), common_toml);
    // Not a client/common config: must be ignored by the loader.
    write(&game_dir.join("config/unrelated.toml"), "general.enabled = false\n");
    write(&game_dir.join("config/notes.txt"), "enabled = false\n");

    let before = snapshot_tree(&game_dir).expect("snapshot before");
    let config = ReadOnlyModConfig::load_game_dir(&game_dir).expect("load config");
    let after = snapshot_tree(&game_dir).expect("snapshot after");
    assert_eq!(before, after, "config loading must be read-only");

    assert_eq!(config.files(), vec!["mymod-client", "mymod-common"]);
    assert_eq!(
        config.get_in_file("mymod-client", "general.enabled"),
        Some(&ConfigValue::Bool(true))
    );
    assert_eq!(
        config.get_in_file("mymod-client", "general.token-bucket"),
        Some(&ConfigValue::Int(42))
    );
    assert_eq!(
        config.get_in_file("mymod-client", "general.ratio"),
        Some(&ConfigValue::Float(0.75))
    );
    assert_eq!(
        config.get_in_file("mymod-client", "general.label"),
        Some(&ConfigValue::Str("hello \"world\"".to_string()))
    );
    assert_eq!(
        config.get_in_file("mymod-client", "general.tags"),
        Some(&ConfigValue::List(vec![
            ConfigValue::Str("alpha".to_string()),
            ConfigValue::Str("beta".to_string()),
        ]))
    );
    assert_eq!(
        config.get_in_file("mymod-client", "general.empty-list"),
        Some(&ConfigValue::List(Vec::new()))
    );
    assert_eq!(
        config.get_in_file("mymod-common", "server.retries"),
        Some(&ConfigValue::Int(-2))
    );
    assert_eq!(
        config.get_in_file("mymod-common", "server.legacy"),
        Some(&ConfigValue::Str("literal # not comment".to_string()))
    );
    assert_eq!(config.get("general.speed"), Some(&ConfigValue::Int(3)));
    // unrelated.toml was ignored.
    assert_eq!(config.get_in_file("unrelated", "general.enabled"), None);
    assert!(config.warnings().is_empty(), "warnings: {:?}", config.warnings());

    // Typed getters + defaults.
    assert!(config.get_bool("general.enabled", false));
    assert_eq!(config.get_i64("general.token-bucket", 0), 42);
    assert_eq!(config.get_f64("general.ratio", 1.0), 0.75);
    assert_eq!(config.get_string("general.label", "x"), "hello \"world\"");
    assert_eq!(config.get_i64("missing.key", 99), 99);
    assert!(config.get_bool("missing.key", true));
    assert_eq!(
        config.get_list("general.tags", &[]),
        vec![
            ConfigValue::Str("alpha".to_string()),
            ConfigValue::Str("beta".to_string()),
        ]
    );
}

#[test]
fn modconfig_spec_resolution_falls_back_on_missing_or_wrong_kind() {
    let config = ReadOnlyModConfig::from_toml_str(
        "mymod-client",
        "[general]\nenabled = true\nratio = 7\ncount = 5\n",
    );
    let mut spec = ModConfigSpec::new();
    spec.define_bool("general.enabled", false)
        .define_float("general.ratio", 1.5) // stored Int(7): wrong kind -> default
        .define_int("general.count", 1)
        .define_int("general.missing", 123)
        .define_str("general.title", "fallback")
        .define_list(
            "general.items",
            vec![ConfigValue::Str("d".to_string())],
        );
    let resolved = config.resolve(&spec);
    assert_eq!(resolved["general.enabled"], ConfigValue::Bool(true));
    assert_eq!(resolved["general.ratio"], ConfigValue::Float(1.5));
    assert_eq!(resolved["general.count"], ConfigValue::Int(5));
    assert_eq!(resolved["general.missing"], ConfigValue::Int(123));
    assert_eq!(
        resolved["general.title"],
        ConfigValue::Str("fallback".to_string())
    );
    assert_eq!(
        resolved["general.items"],
        ConfigValue::List(vec![ConfigValue::Str("d".to_string())])
    );
    assert_eq!(spec.len(), 6);
    assert!(spec.keys().contains(&"general.count".to_string()));
}

#[test]
fn readonly_config_reports_malformed_lines_as_warnings_not_errors() {
    let config = ReadOnlyModConfig::from_toml_str(
        "mymod-common",
        "not a kv line\n[general]\ngarbage = ???\nok = 1\n",
    );
    assert_eq!(config.warnings().len(), 2, "warnings: {:?}", config.warnings());
    assert_eq!(config.get("general.ok"), Some(&ConfigValue::Int(1)));

    let tmp = TempDir::new("config-missing");
    let loaded =
        ReadOnlyModConfig::load_game_dir(&tmp.path().join("no-game")).expect("missing config ok");
    assert!(loaded.files().is_empty());
    assert_eq!(loaded.warnings().len(), 1);
}

// ---------------------------------------------------------------------------
// SoundAndKeyRegistry
// ---------------------------------------------------------------------------

#[test]
fn sounds_json_parses_entries_with_defaults_and_subtitles() {
    let mut registry = SoundAndKeyRegistry::new();
    let registered = registry
        .parse_sounds_json(
            "mymod",
            r#"{
              "ui.click": {
                "sounds": [
                  {"name": "mymod:click.ogg", "volume": 0.5, "pitch": 1.25, "weight": 3, "stream": true, "attenuation_distance": 16},
                  "mymod:alt_click"
                ],
                "subtitle": "subtitles.ui.click"
              },
              "mymod:ambient.wind": {"sounds": ["mymod:wind"]}
            }"#,
        )
        .expect("parse sounds.json");
    assert_eq!(registered, 2);
    assert_eq!(registry.sound_count(), 2);
    assert_eq!(registry.sound_ids(), vec!["mymod:ambient.wind", "mymod:ui.click"]);
    assert_eq!(registry.total_sound_entries(), 3);

    let click = registry.get_sound("mymod:ui.click").expect("click event");
    assert_eq!(click.subtitle.as_deref(), Some("subtitles.ui.click"));
    assert_eq!(click.sounds.len(), 2);
    assert_eq!(click.sounds[0].name, "mymod:click.ogg");
    assert_eq!(click.sounds[0].volume, 0.5);
    assert_eq!(click.sounds[0].pitch, 1.25);
    assert_eq!(click.sounds[0].weight, 3);
    assert!(click.sounds[0].stream);
    assert_eq!(click.sounds[0].attenuation_distance, Some(16));
    // Bare string entries normalise to default volume/pitch/weight.
    assert_eq!(click.sounds[1].volume, 1.0);
    assert_eq!(click.sounds[1].pitch, 1.0);
    assert_eq!(click.sounds[1].weight, 1);
    assert!(!click.sounds[1].stream);

    // Malformed JSON and duplicates are errors.
    assert!(registry.parse_sounds_json("mymod", "{not json").is_err());
    assert!(registry
        .parse_sounds_json("mymod", r#"{"ui.click": {"sounds": []}}"#)
        .is_err());
    assert!(registry
        .register_sound_event(SoundEventDescriptor {
            id: "no-namespace".to_string(),
            sounds: Vec::new(),
            subtitle: None,
        })
        .is_err());
}

#[test]
fn key_mappings_detect_context_aware_conflicts_and_debounce() {
    let mut registry = SoundAndKeyRegistry::with_debounce(5);
    registry
        .register_key_mapping("key.mymod.alpha", "key.categories.mymod", 344, ConflictContext::InGame)
        .expect("register alpha");
    registry
        .register_key_mapping("key.mymod.beta", "key.categories.mymod", 344, ConflictContext::InGame)
        .expect("register beta");
    // Same chord but Gui context: does not conflict with InGame mappings.
    registry
        .register_key_mapping("key.mymod.gui", "key.categories.mymod", 344, ConflictContext::Gui)
        .expect("register gui");
    registry
        .register_key_mapping("key.mymod.anywhere", "key.categories.mymod", 66, ConflictContext::Universal)
        .expect("register anywhere");
    registry
        .register_key_mapping("key.mymod.bravo", "key.categories.mymod", 66, ConflictContext::InGame)
        .expect("register bravo");
    assert!(registry
        .register_key_mapping("key.mymod.alpha", "key.categories.mymod", 1, ConflictContext::Gui)
        .is_err());

    let conflicts = registry.conflicts();
    assert_eq!(conflicts.len(), 2);
    assert!(conflicts.iter().any(|c| c.key_code == 344
        && c.names == vec!["key.mymod.alpha", "key.mymod.beta"]));
    assert!(conflicts.iter().any(|c| c.key_code == 66
        && c.names == vec!["key.mymod.anywhere", "key.mymod.bravo"]));
    assert!(registry.is_conflicting("key.mymod.alpha"));
    assert!(!registry.is_conflicting("key.mymod.gui"));
    assert!(!registry.is_conflicting("key.mymod.missing"));

    // Rebinding beta away clears its conflict group (gui stays alone).
    assert!(registry.bind_key("key.mymod.beta", 345, KeyModifier::None));
    assert!(!registry.is_conflicting("key.mymod.alpha"));
    assert!(!registry.bind_key("key.mymod.missing", 1, KeyModifier::None));

    // Debounce + down/click state machine.
    assert!(registry.press_key("key.mymod.alpha", 10));
    assert!(registry.is_down("key.mymod.alpha"));
    assert!(!registry.press_key("key.mymod.alpha", 11), "already down rejected");
    assert!(registry.release_key("key.mymod.alpha"));
    assert!(!registry.release_key("key.mymod.alpha"), "second release is a no-op");
    assert!(!registry.press_key("key.mymod.alpha", 12), "inside debounce window");
    assert!(registry.press_key("key.mymod.alpha", 15), "debounce elapsed (15-10=5)");
    assert_eq!(registry.click_count("key.mymod.alpha"), 2);
    assert!(registry.consume_click("key.mymod.alpha"));
    assert!(registry.consume_click("key.mymod.alpha"));
    assert!(!registry.consume_click("key.mymod.alpha"));
    assert!(!registry.press_key("key.mymod.missing", 100));
}

// ---------------------------------------------------------------------------
// KubeJsClientLoader
// ---------------------------------------------------------------------------

const CLIENT_SCRIPT: &str = r"
ClientEvents.lang('en_us', {
  'item.mymod.widget': 'Widget'
})

ItemEvents.tooltip('mymod:widget', event => {
  event.add('Shiny widget')
})

JEIEvents.hideItems(event => {
  event.hide('mymod:deprecated')
})

StartupEvents.registry('item', event => {
  event.create('mymod:widget')
  event.create('mymod:gadget', 'drivez:item/basic')
})
";

#[test]
fn kubejs_structural_parser_extracts_all_client_registration_kinds() {
    let descriptors = KubeJsClientLoader::parse_script("main.js", CLIENT_SCRIPT);
    let summary: Vec<(KubeJsKind, &str)> = descriptors
        .iter()
        .map(|d| (d.kind, d.detail.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (KubeJsKind::ClientEventsLang, "en_us"),
            (KubeJsKind::ItemEventsTooltip, "mymod:widget"),
            (KubeJsKind::JeiEventsHideItems, "mymod:deprecated"),
            (KubeJsKind::StartupEventsRegistry, "mymod:widget"),
            (KubeJsKind::StartupEventsRegistry, "mymod:gadget"),
        ]
    );
    assert!(descriptors.iter().all(|d| d.event == d.kind.event_name()));
    assert!(descriptors.iter().all(|d| d.script == "main.js" && d.line >= 1));

    // A registry block with no create() still yields its registry-type event.
    let bare = KubeJsClientLoader::parse_script(
        "bare.js",
        "StartupEvents.registry('block', event => {\n})\n",
    );
    assert_eq!(bare.len(), 1);
    assert_eq!(bare[0].detail, "block");

    // parse_scripts is order-insensitive (deterministic re-sort by path).
    let a: Vec<(String, String)> = vec![
        ("b.js".to_string(), CLIENT_SCRIPT.to_string()),
        ("a.js".to_string(), "ItemEvents.tooltip('x', event => {})\n".to_string()),
    ];
    let mut reversed = a.clone();
    reversed.reverse();
    let (_, forward) = KubeJsClientLoader::parse_scripts(&a);
    let (_, backward) = KubeJsClientLoader::parse_scripts(&reversed);
    assert_eq!(forward, backward);
    assert_eq!(forward.first().map(|d| d.script.as_str()), Some("a.js"));
}

#[test]
fn kubejs_loader_scans_scripts_and_assets_read_only() {
    let tmp = TempDir::new("kubejs");
    let game_dir = tmp.path().join("game");
    write(
        &game_dir.join("kubejs/client_scripts/main.js"),
        CLIENT_SCRIPT,
    );
    write(
        &game_dir.join("kubejs/client_scripts/sub/extra.js"),
        "ClientEvents.lang('en_us', { 'x': 'X' })\n",
    );
    write(
        &game_dir.join("kubejs/assets/mymod/models/widget.json"),
        "{}",
    );
    write(&game_dir.join("kubejs/assets/mymod/lang/en_us.json"), "{}");

    let before = snapshot_tree(&game_dir).expect("snapshot before");
    let report = KubeJsClientLoader::load(&game_dir).expect("load kubejs");
    let after = snapshot_tree(&game_dir).expect("snapshot after");
    assert_eq!(before, after, "kubejs loading must be read-only");

    assert_eq!(report.scripts_scanned, 2);
    assert_eq!(report.count_for(KubeJsKind::ClientEventsLang), 2);
    assert_eq!(report.count_for(KubeJsKind::ItemEventsTooltip), 1);
    assert_eq!(report.count_for(KubeJsKind::JeiEventsHideItems), 1);
    assert_eq!(report.count_for(KubeJsKind::StartupEventsRegistry), 2);
    assert_eq!(report.descriptors.len(), 6);
    // Script order is deterministic: main.js < sub/extra.js.
    let scripts: Vec<&str> = report.descriptors.iter().map(|d| d.script.as_str()).collect();
    assert!(scripts.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(
        report.assets,
        vec![
            "mymod/lang/en_us.json".to_string(),
            "mymod/models/widget.json".to_string(),
        ]
    );
    assert!(report.warnings.is_empty(), "warnings: {:?}", report.warnings);

    // Missing kubejs dirs degrade to warnings + empty report.
    let empty = KubeJsClientLoader::load(&tmp.path().join("vanilla")).expect("missing ok");
    assert_eq!(empty.scripts_scanned, 0);
    assert_eq!(empty.warnings.len(), 1);
}

// ---------------------------------------------------------------------------
// MixinInventory
// ---------------------------------------------------------------------------

#[test]
fn mixin_inventory_reads_jar_configs_refmap_and_classifies_targets() {
    let mixins_json = r#"{
      "required": true,
      "package": "com.example.mixin",
      "refmap": "example.refmap.json",
      "minVersion": "0.8",
      "compatibilityLevel": "JAVA_21",
      "mixins": ["ScreenMixin", "accessors.WidgetAccessorMixin"],
      "client": ["KeyMappingMixin", "client.GuiGraphicsAccessorMixin"],
      "server": ["ServerLoopMixin"]
    }"#;
    let refmap_json = r#"{
      "com.example.mixin.KeyMappingMixin": {
        "consumeClick": "Lnet/minecraft/client/KeyMapping;consumeClick()Z"
      },
      "com.example.mixin.ScreenMixin": {
        "init": "Lnet/minecraft/client/gui/screens/Screen;init()V"
      }
    }"#;
    let jar = stored_zip(&[
        ("example.mixins.json", mixins_json.as_bytes()),
        ("example.refmap.json", refmap_json.as_bytes()),
        ("com/example/mixin/KeyMappingMixin.class", b"not a real class"),
    ]);

    let entries = read_zip_entries(&jar).expect("read zip entries");
    assert_eq!(entries.len(), 3);

    let mut inventory = MixinInventory::new();
    assert_eq!(inventory.scan_jar_bytes("example-1.0.jar", &jar), Ok(1));
    inventory.configs.sort_by(|a, b| a.jar.cmp(&b.jar));
    assert_eq!(inventory.config_count(), 1);
    assert_eq!(inventory.entry_count(), 5);
    assert_eq!(inventory.client_entry_count(), 2);
    assert_eq!(inventory.common_entry_count(), 2);

    let config = &inventory.configs[0];
    assert_eq!(config.config_path, "example.mixins.json");
    assert_eq!(config.package_name, "com.example.mixin");
    assert_eq!(config.refmap.as_deref(), Some("example.refmap.json"));
    assert_eq!(config.min_version.as_deref(), Some("0.8"));
    assert!(config.required);
    assert_eq!(config.compatibility_level.as_deref(), Some("JAVA_21"));
    assert_eq!(
        config.refmap_entries,
        vec![
            "com.example.mixin.KeyMappingMixin -> Lnet/minecraft/client/KeyMapping;consumeClick()Z".to_string(),
            "com.example.mixin.ScreenMixin -> Lnet/minecraft/client/gui/screens/Screen;init()V".to_string(),
        ]
    );
    assert_eq!(inventory.total_refmap_entries(), 2);

    let by_class: BTreeMap<&str, &horizon_mmt_runtime::lifecycle_shims::MixinEntry> = inventory
        .all_entries()
        .into_iter()
        .map(|e| (e.mixin_class.as_str(), e))
        .collect();
    let key_mapping = by_class["com.example.mixin.KeyMappingMixin"];
    assert_eq!(key_mapping.visibility, MixinVisibility::Client);
    assert_eq!(key_mapping.simple_name, "KeyMappingMixin");
    assert_eq!(
        key_mapping.target.as_deref(),
        Some("net/minecraft/client/KeyMapping")
    );
    assert_eq!(key_mapping.support, MixinSupport::Supported);
    assert!(key_mapping.reason.contains("no bytecode weaving performed"));

    let screen = by_class["com.example.mixin.ScreenMixin"];
    assert_eq!(screen.visibility, MixinVisibility::Common);
    assert_eq!(
        screen.target.as_deref(),
        Some("net/minecraft/client/gui/screens/Screen")
    );
    assert_eq!(screen.support, MixinSupport::Supported);

    let gui_accessor = by_class["com.example.mixin.client.GuiGraphicsAccessorMixin"];
    assert_eq!(gui_accessor.visibility, MixinVisibility::Client);
    assert_eq!(
        gui_accessor.target.as_deref(),
        Some("net/minecraft/client/gui/GuiGraphics")
    );

    // Naming-convention misses are honestly Unsupported with no target.
    for class in [
        "com.example.mixin.accessors.WidgetAccessorMixin",
        "com.example.mixin.ServerLoopMixin",
    ] {
        let entry = by_class[class];
        assert_eq!(entry.support, MixinSupport::Unsupported, "{class}");
        assert_eq!(entry.target, None, "{class}");
        assert!(entry.reason.contains("not implemented"), "{class}");
    }
    assert_eq!(inventory.supported_count(), 3);
    assert_eq!(inventory.unsupported_count(), 2);
    assert_eq!(
        inventory.entries_with_support(MixinSupport::Supported).len(),
        3
    );
    assert!(inventory.warnings.is_empty(), "warnings: {:?}", inventory.warnings);
}

#[test]
fn mixin_inventory_handles_bad_json_and_missing_refmap_as_warnings() {
    let bad_jar = stored_zip(&[("bad.mixins.json", b"{oops")]);
    let mut inventory = MixinInventory::new();
    assert_eq!(inventory.scan_jar_bytes("bad.jar", &bad_jar), Ok(0));
    assert_eq!(inventory.config_count(), 0);
    assert_eq!(inventory.warnings.len(), 1);
    assert!(inventory.warnings[0].contains("bad.mixins.json"));

    // Valid config whose refmap file is absent from the jar.
    let orphan = stored_zip(&[(
        "orphan.mixins.json",
        br#"{"package":"com.orphan","refmap":"missing.refmap.json","client":["ScreenMixin"]}"#,
    )]);
    let mut inventory = MixinInventory::new();
    inventory.scan_jar_bytes("orphan.jar", &orphan).expect("scan");
    assert_eq!(inventory.config_count(), 1);
    assert!(inventory.configs[0].refmap_entries.is_empty());
    assert_eq!(inventory.supported_count(), 1);

    // Non-zip bytes are a hard error, not a silent empty inventory.
    let mut inventory = MixinInventory::new();
    assert!(inventory.scan_jar_bytes("nope.jar", b"definitely not a zip").is_err());
}

#[test]
fn mixin_inventory_scans_jars_from_disk_sorted() {
    let tmp = TempDir::new("mixins");
    let jar_a = stored_zip(&[(
        "a.mixins.json",
        br#"{"package":"com.a","client":["KeyMappingMixin"]}"#,
    )]);
    let jar_b = stored_zip(&[(
        "b.mixins.json",
        br#"{"package":"com.b","mixins":["ScreenMixin"]}"#,
    )]);
    let path_a = tmp.path().join("aaa.jar");
    let path_b = tmp.path().join("bbb.jar");
    fs::write(&path_a, &jar_a).expect("write jar a");
    fs::write(&path_b, &jar_b).expect("write jar b");

    let inventory = MixinInventory::scan_jars(&[&path_b, &path_a]).expect("scan jars");
    assert_eq!(inventory.config_count(), 2);
    assert_eq!(inventory.configs[0].jar, "aaa.jar");
    assert_eq!(inventory.configs[1].jar, "bbb.jar");
    assert_eq!(inventory.supported_count(), 2);
}

#[test]
fn snapshot_tree_detects_mutation_so_invariance_checks_are_meaningful() {
    let tmp = TempDir::new("snapshot");
    write(&tmp.path().join("config/x.toml"), "a = 1\n");
    let before = snapshot_tree(tmp.path()).expect("before");
    write(&tmp.path().join("config/x.toml"), "a = 2\n");
    let after = snapshot_tree(tmp.path()).expect("after");
    assert_ne!(before, after);
    assert_eq!(before["config/x.toml"].0, after["config/x.toml"].0);
    assert_ne!(before["config/x.toml"].1, after["config/x.toml"].1);
}
