//! Client lifecycle events, `DeferredRegister`, read-only `ModConfig`,
//! `KeyMapping` / `SoundEvent`, KubeJS client scripts, and Mixin inventory
//! shims (Wave 3-3).
//!
//! Everything here is structural and read-only with respect to the player's
//! game directory: configs under `config/` and KubeJS scripts/assets under
//! `kubejs/` are only read, never written. Mixin *inventory* classification
//! records which targets are structurally recognised by the client shim
//! families; it never claims bytecode weaving is performed.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;
use mchyper_ir::classfile::{CpEntry, parse_class};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Shared filesystem helper (read-only snapshot)
// ---------------------------------------------------------------------------

/// Snapshot of a directory tree: relative path -> `(byte_len, fnv1a64 hash)`.
/// Walking is deterministic (entries sorted). Used to prove read-only
/// invariance (`before == after`) for config/KubeJS directories.
pub fn snapshot_tree(root: &Path) -> Result<BTreeMap<String, (u64, u64)>, String> {
    let mut out = BTreeMap::new();
    if !root.exists() {
        return Ok(out);
    }
    snapshot_into(root, root, &mut out)?;
    Ok(out)
}

fn snapshot_into(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, (u64, u64)>,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("read dir {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("read entry in {}: {e}", dir.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    for path in entries {
        if path.is_dir() {
            snapshot_into(root, &path, out)?;
        } else {
            let bytes =
                fs::read(&path).map_err(|e| format!("snapshot read {}: {e}", path.display()))?;
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, (bytes.len() as u64, fnv1a64(&bytes)));
        }
    }
    Ok(())
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn collect_files_sorted(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_into(dir, &mut out);
    out.sort();
    out
}

fn collect_into(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_into(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn relative_slash(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

// ---------------------------------------------------------------------------
// 1. ClientEventBus — deterministic lifecycle dispatch
// ---------------------------------------------------------------------------

/// NeoForge client lifecycle events dispatched by [`ClientEventBus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LifecycleEvent {
    FmlConstructMod,
    FmlCommonSetup,
    FmlClientSetup,
    RegisterKeyMappings,
    RegisterMenuScreens,
    RegisterEntityRenderers,
    RegisterColorHandlers,
    ClientTickPre,
    ClientTickPost,
}

/// All lifecycle events in canonical lifecycle order.
pub const LIFECYCLE_EVENTS: &[LifecycleEvent] = &[
    LifecycleEvent::FmlConstructMod,
    LifecycleEvent::FmlCommonSetup,
    LifecycleEvent::FmlClientSetup,
    LifecycleEvent::RegisterKeyMappings,
    LifecycleEvent::RegisterMenuScreens,
    LifecycleEvent::RegisterEntityRenderers,
    LifecycleEvent::RegisterColorHandlers,
    LifecycleEvent::ClientTickPre,
    LifecycleEvent::ClientTickPost,
];

impl LifecycleEvent {
    /// Short/simple event name as used in mod code (e.g. `FMLClientSetupEvent`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::FmlConstructMod => "FMLConstructMod",
            Self::FmlCommonSetup => "FMLCommonSetupEvent",
            Self::FmlClientSetup => "FMLClientSetupEvent",
            Self::RegisterKeyMappings => "RegisterKeyMappingsEvent",
            Self::RegisterMenuScreens => "RegisterMenuScreensEvent",
            Self::RegisterEntityRenderers => "EntityRenderersEvent$RegisterRenderers",
            Self::RegisterColorHandlers => "RegisterColorHandlersEvent",
            Self::ClientTickPre => "ClientTickEvent$Pre",
            Self::ClientTickPost => "ClientTickEvent$Post",
        }
    }

    /// Fully-qualified NeoForge event class name.
    pub const fn class_name(self) -> &'static str {
        match self {
            Self::FmlConstructMod => "net.neoforged.fml.common.Mod$FMLConstructModEvent",
            Self::FmlCommonSetup => "net.neoforged.fml.event.lifecycle.FMLCommonSetupEvent",
            Self::FmlClientSetup => "net.neoforged.fml.event.lifecycle.FMLClientSetupEvent",
            Self::RegisterKeyMappings => {
                "net.neoforged.neoforge.client.event.RegisterKeyMappingsEvent"
            }
            Self::RegisterMenuScreens => {
                "net.neoforged.neoforge.client.event.RegisterMenuScreensEvent"
            }
            Self::RegisterEntityRenderers => {
                "net.neoforged.neoforge.client.event.EntityRenderersEvent$RegisterRenderers"
            }
            Self::RegisterColorHandlers => {
                "net.neoforged.neoforge.client.event.RegisterColorHandlersEvent"
            }
            Self::ClientTickPre => "net.neoforged.neoforge.client.event.ClientTickEvent$Pre",
            Self::ClientTickPost => "net.neoforged.neoforge.client.event.ClientTickEvent$Post",
        }
    }

    /// Parses an event from its short name, class name, or enum variant name.
    pub fn from_name(name: &str) -> Option<Self> {
        LIFECYCLE_EVENTS
            .iter()
            .copied()
            .find(|e| e.name() == name || e.class_name() == name || format!("{e:?}") == name)
    }

    /// Whether listeners may cancel this event (all Wave 3-3 lifecycle events may).
    pub const fn is_cancellable(self) -> bool {
        true
    }
}

impl std::fmt::Display for LifecycleEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// NeoForge-style listener priority. `Highest` runs first.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum EventPriority {
    Highest,
    High,
    #[default]
    Normal,
    Low,
    Lowest,
}

impl EventPriority {
    /// Sort rank: lower runs earlier (0 = `Highest`).
    pub const fn rank(self) -> u8 {
        match self {
            Self::Highest => 0,
            Self::High => 1,
            Self::Normal => 2,
            Self::Low => 3,
            Self::Lowest => 4,
        }
    }

    pub fn from_rank(rank: u8) -> Option<Self> {
        Some(match rank {
            0 => Self::Highest,
            1 => Self::High,
            2 => Self::Normal,
            3 => Self::Low,
            4 => Self::Lowest,
            _ => return None,
        })
    }
}

/// Mutable dispatch context handed to every listener of one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventContext {
    event: LifecycleEvent,
    cancelled: bool,
}

impl EventContext {
    pub fn new(event: LifecycleEvent) -> Self {
        Self {
            event,
            cancelled: false,
        }
    }

    pub const fn event(&self) -> LifecycleEvent {
        self.event
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Cancels the event (no-op semantics for non-cancellable events, of
    /// which there are currently none). Later listeners are skipped unless
    /// they subscribed with `receive_cancelled`.
    pub fn set_cancelled(&mut self, cancelled: bool) {
        if self.event.is_cancellable() {
            self.cancelled = cancelled;
        }
    }

    pub fn cancel(&mut self) {
        self.set_cancelled(true);
    }
}

/// Result of one [`ClientEventBus::dispatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchReport {
    pub event: LifecycleEvent,
    /// Listener names actually invoked, in invocation order.
    pub invoked: Vec<String>,
    /// Listener names skipped because the event was already cancelled.
    pub skipped: Vec<String>,
    pub cancelled: bool,
    pub cancelled_by: Option<String>,
}

struct Listener {
    seq: u64,
    event: LifecycleEvent,
    priority: EventPriority,
    name: String,
    receive_cancelled: bool,
    handler: Option<Box<dyn FnMut(&mut EventContext)>>,
}

/// Deterministic client lifecycle event bus.
///
/// Dispatch order is fully deterministic: priority (`Highest` first), then
/// registration sequence. A listener that cancels the event stops later
/// listeners unless they registered with `receive_cancelled = true`.
pub struct ClientEventBus {
    listeners: Vec<Listener>,
    next_seq: u64,
    history: Vec<DispatchReport>,
}

impl Default for ClientEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientEventBus {
    pub fn new() -> Self {
        Self {
            listeners: Vec::new(),
            next_seq: 1,
            history: Vec::new(),
        }
    }

    /// Registers a closure listener; returns its 1-based subscription id.
    pub fn subscribe(
        &mut self,
        event: LifecycleEvent,
        priority: EventPriority,
        name: impl Into<String>,
        handler: impl FnMut(&mut EventContext) + 'static,
    ) -> u64 {
        self.subscribe_with_options(event, priority, name, false, Some(Box::new(handler)))
    }

    /// Registers a named listener that only records its invocation in the
    /// dispatch report (structural/AOT listeners without a Rust closure).
    pub fn add_listener(
        &mut self,
        event: LifecycleEvent,
        priority: EventPriority,
        name: impl Into<String>,
    ) -> u64 {
        self.subscribe_with_options(event, priority, name, false, None)
    }

    /// Full subscription form with `receiveCancelled` handling.
    pub fn subscribe_with_options(
        &mut self,
        event: LifecycleEvent,
        priority: EventPriority,
        name: impl Into<String>,
        receive_cancelled: bool,
        handler: Option<Box<dyn FnMut(&mut EventContext)>>,
    ) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.listeners.push(Listener {
            seq,
            event,
            priority,
            name: name.into(),
            receive_cancelled,
            handler,
        });
        seq
    }

    pub fn listener_count(&self, event: LifecycleEvent) -> usize {
        self.listeners.iter().filter(|l| l.event == event).count()
    }

    pub fn total_listeners(&self) -> usize {
        self.listeners.len()
    }

    /// Listener names for `event` in deterministic dispatch order.
    pub fn listeners_for(&self, event: LifecycleEvent) -> Vec<String> {
        let mut matched: Vec<&Listener> =
            self.listeners.iter().filter(|l| l.event == event).collect();
        matched.sort_by_key(|l| (l.priority.rank(), l.seq));
        matched.iter().map(|l| l.name.clone()).collect()
    }

    /// Dispatches `event` once, invoking listeners in deterministic order.
    pub fn dispatch(&mut self, event: LifecycleEvent) -> DispatchReport {
        let mut order: Vec<usize> = (0..self.listeners.len())
            .filter(|&i| self.listeners[i].event == event)
            .collect();
        order.sort_by_key(|&i| (self.listeners[i].priority.rank(), self.listeners[i].seq));

        let mut ctx = EventContext::new(event);
        let mut report = DispatchReport {
            event,
            invoked: Vec::new(),
            skipped: Vec::new(),
            cancelled: false,
            cancelled_by: None,
        };
        for idx in order {
            let listener = &mut self.listeners[idx];
            if ctx.is_cancelled() && !listener.receive_cancelled {
                report.skipped.push(listener.name.clone());
                continue;
            }
            let was_cancelled = ctx.is_cancelled();
            if let Some(handler) = listener.handler.as_deref_mut() {
                handler(&mut ctx);
            }
            report.invoked.push(listener.name.clone());
            if ctx.is_cancelled() && !was_cancelled && report.cancelled_by.is_none() {
                report.cancelled_by = Some(listener.name.clone());
            }
        }
        report.cancelled = ctx.is_cancelled();
        self.history.push(report.clone());
        report
    }

    /// Dispatches a lifecycle sequence (e.g. the full client startup order).
    pub fn dispatch_all(&mut self, events: &[LifecycleEvent]) -> Vec<DispatchReport> {
        events.iter().map(|&e| self.dispatch(e)).collect()
    }

    pub fn history(&self) -> &[DispatchReport] {
        &self.history
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
    }
}

// ---------------------------------------------------------------------------
// 2. DeferredRegister / DeferredRegistryHub
// ---------------------------------------------------------------------------

/// Registries backed by `DeferredRegister<T>` storage in the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RegistryKind {
    Block,
    Item,
    BlockEntityType,
    MenuType,
    EntityType,
    CreativeModeTab,
    SoundEvent,
    ParticleType,
}

/// All registry kinds in canonical (declared) order.
pub const REGISTRY_KINDS: &[RegistryKind] = &[
    RegistryKind::Block,
    RegistryKind::Item,
    RegistryKind::BlockEntityType,
    RegistryKind::MenuType,
    RegistryKind::EntityType,
    RegistryKind::CreativeModeTab,
    RegistryKind::SoundEvent,
    RegistryKind::ParticleType,
];

impl RegistryKind {
    /// Vanilla registry key, e.g. `minecraft:block`.
    pub const fn registry_key(self) -> &'static str {
        match self {
            Self::Block => "minecraft:block",
            Self::Item => "minecraft:item",
            Self::BlockEntityType => "minecraft:block_entity_type",
            Self::MenuType => "minecraft:menu",
            Self::EntityType => "minecraft:entity_type",
            Self::CreativeModeTab => "minecraft:creative_mode_tab",
            Self::SoundEvent => "minecraft:sound_event",
            Self::ParticleType => "minecraft:particle_type",
        }
    }

    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Item => "item",
            Self::BlockEntityType => "block_entity_type",
            Self::MenuType => "menu_type",
            Self::EntityType => "entity_type",
            Self::CreativeModeTab => "creative_mode_tab",
            Self::SoundEvent => "sound_event",
            Self::ParticleType => "particle_type",
        }
    }
}

/// Validates a registry namespace (`[a-z0-9_.-]+`).
pub fn is_valid_namespace(namespace: &str) -> bool {
    !namespace.is_empty()
        && namespace
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
}

/// Validates a registry path (`[a-z0-9_./-]+`).
pub fn is_valid_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '/' | '-'))
}

/// Validates/splits a full `namespace:path` id.
pub fn split_registry_id(id: &str) -> Option<(&str, &str)> {
    let (ns, path) = id.split_once(':')?;
    (is_valid_namespace(ns) && is_valid_path(path)).then_some((ns, path))
}

/// Generic Forge-style `DeferredRegister<T>`.
///
/// Registration order is preserved in [`DeferredRegister::registration_order`];
/// [`DeferredRegister::ids`] is sorted, hence deterministic.
#[derive(Debug, Clone)]
pub struct DeferredRegister<T> {
    kind: RegistryKind,
    mod_id: String,
    entries: BTreeMap<String, T>,
    order: Vec<String>,
    frozen: bool,
}

impl<T> DeferredRegister<T> {
    pub fn new(kind: RegistryKind, mod_id: impl Into<String>) -> Self {
        Self {
            kind,
            mod_id: mod_id.into(),
            entries: BTreeMap::new(),
            order: Vec::new(),
            frozen: false,
        }
    }

    pub fn try_new(kind: RegistryKind, mod_id: impl Into<String>) -> Result<Self, String> {
        let mod_id = mod_id.into();
        if !is_valid_namespace(&mod_id) {
            return Err(format!("invalid mod id / namespace: {mod_id:?}"));
        }
        Ok(Self::new(kind, mod_id))
    }

    pub const fn kind(&self) -> RegistryKind {
        self.kind
    }

    pub fn mod_id(&self) -> &str {
        &self.mod_id
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Freezes the register (the "bake" step); later registrations fail.
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    /// Registers `value` under `mod_id:path`; returns the full id.
    pub fn register(&mut self, path: &str, value: T) -> Result<String, String> {
        if self.frozen {
            return Err(format!(
                "DeferredRegister<{}> for {} is frozen",
                self.kind.short_name(),
                self.mod_id
            ));
        }
        let path = path.strip_prefix(&format!("{}:", self.mod_id)).unwrap_or(path);
        if !is_valid_path(path) {
            return Err(format!("invalid registry path: {path:?}"));
        }
        if self.entries.contains_key(path) {
            return Err(format!("duplicate {} registration: {}:{path}", self.kind.short_name(), self.mod_id));
        }
        self.order.push(path.to_string());
        self.entries.insert(path.to_string(), value);
        Ok(format!("{}:{path}", self.mod_id))
    }

    pub fn get(&self, path: &str) -> Option<&T> {
        self.entries.get(path)
    }

    pub fn contains(&self, path: &str) -> bool {
        self.entries.contains_key(path)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Full `namespace:path` ids in sorted (deterministic) order.
    pub fn ids(&self) -> Vec<String> {
        self.entries
            .keys()
            .map(|p| format!("{}:{p}", self.mod_id))
            .collect()
    }

    /// Full ids in original registration order.
    pub fn registration_order(&self) -> Vec<String> {
        self.order
            .iter()
            .map(|p| format!("{}:{p}", self.mod_id))
            .collect()
    }

    /// `(full_id, &value)` pairs in sorted order.
    pub fn entries_sorted(&self) -> Vec<(String, &T)> {
        self.entries
            .iter()
            .map(|(p, v)| (format!("{}:{p}", self.mod_id), v))
            .collect()
    }
}

/// One hub entry in a deterministic snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntryDescriptor {
    pub kind: RegistryKind,
    pub id: String,
}

/// Type-erased hub aggregating many `DeferredRegister<T>`s across registry
/// kinds. Snapshots sort by (kind declaration order, `namespace:path`).
#[derive(Default)]
pub struct DeferredRegistryHub {
    entries: BTreeMap<(RegistryKind, String), Box<dyn Any>>,
    frozen: bool,
}

impl DeferredRegistryHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn freeze_all(&mut self) {
        self.frozen = true;
    }

    /// Registers a typed value under a full `namespace:path` id.
    pub fn register<T: 'static>(
        &mut self,
        kind: RegistryKind,
        id: &str,
        value: T,
    ) -> Result<String, String> {
        if self.frozen {
            return Err("DeferredRegistryHub is frozen".to_string());
        }
        if split_registry_id(id).is_none() {
            return Err(format!("invalid registry id: {id:?}"));
        }
        let key = (kind, id.to_string());
        if self.entries.contains_key(&key) {
            return Err(format!("duplicate {} registration: {id}", kind.short_name()));
        }
        self.entries.insert(key, Box::new(value));
        Ok(id.to_string())
    }

    /// Imports every entry of a typed [`DeferredRegister`] (values cloned).
    pub fn import_register<T: Clone + 'static>(
        &mut self,
        register: &DeferredRegister<T>,
    ) -> Result<usize, String> {
        let mut imported = 0;
        for (id, value) in register.entries_sorted() {
            self.register(register.kind(), &id, value.clone())?;
            imported += 1;
        }
        Ok(imported)
    }

    pub fn get<T: 'static>(&self, kind: RegistryKind, id: &str) -> Option<&T> {
        self.entries
            .get(&(kind, id.to_string()))
            .and_then(|v| v.downcast_ref::<T>())
    }

    pub fn contains(&self, kind: RegistryKind, id: &str) -> bool {
        self.entries.contains_key(&(kind, id.to_string()))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn ids_for(&self, kind: RegistryKind) -> Vec<String> {
        self.entries
            .keys()
            .filter(|(k, _)| *k == kind)
            .map(|(_, id)| id.clone())
            .collect()
    }

    /// Deterministic snapshot sorted by (kind order, `namespace:path`).
    pub fn snapshot(&self) -> Vec<RegistryEntryDescriptor> {
        self.entries
            .keys()
            .map(|(kind, id)| RegistryEntryDescriptor {
                kind: *kind,
                id: id.clone(),
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// 3. ReadOnlyModConfig / ModConfigSpec
// ---------------------------------------------------------------------------

/// Typed mod-config value. `Float` is `f64`; TOML integers land in `Int`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConfigValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<ConfigValue>),
}

impl ConfigValue {
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Str(_) => "string",
            Self::List(_) => "list",
        }
    }

    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub const fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub const fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(v) => Some(*v),
            Self::Int(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[ConfigValue]> {
        match self {
            Self::List(v) => Some(v),
            _ => None,
        }
    }

    /// Same-kind check used for spec default fallback (Int/Fload widening
    /// is not applied: a stored `Int` does not satisfy a `Float` default).
    pub fn same_kind(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Bool(_), Self::Bool(_))
                | (Self::Int(_), Self::Int(_))
                | (Self::Float(_), Self::Float(_))
                | (Self::Str(_), Self::Str(_))
                | (Self::List(_), Self::List(_))
        )
    }
}

/// Declared defaults for one mod's config keys. Resolution rule: a stored
/// value wins only when its kind matches the declared default's kind;
/// otherwise the default is returned (the file is never rewritten).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModConfigSpec {
    defaults: BTreeMap<String, ConfigValue>,
}

impl ModConfigSpec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn define(&mut self, key: impl Into<String>, default: ConfigValue) -> &mut Self {
        self.defaults.insert(key.into(), default);
        self
    }

    pub fn define_bool(&mut self, key: impl Into<String>, default: bool) -> &mut Self {
        self.define(key, ConfigValue::Bool(default))
    }

    pub fn define_int(&mut self, key: impl Into<String>, default: i64) -> &mut Self {
        self.define(key, ConfigValue::Int(default))
    }

    pub fn define_float(&mut self, key: impl Into<String>, default: f64) -> &mut Self {
        self.define(key, ConfigValue::Float(default))
    }

    pub fn define_str(&mut self, key: impl Into<String>, default: impl Into<String>) -> &mut Self {
        self.define(key, ConfigValue::Str(default.into()))
    }

    pub fn define_list(
        &mut self,
        key: impl Into<String>,
        default: Vec<ConfigValue>,
    ) -> &mut Self {
        self.define(key, ConfigValue::List(default))
    }

    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.defaults.get(key)
    }

    pub fn keys(&self) -> Vec<String> {
        self.defaults.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.defaults.len()
    }

    pub fn is_empty(&self) -> bool {
        self.defaults.is_empty()
    }
}

/// Which player config files a [`ReadOnlyModConfig`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigFileKind {
    Client,
    Common,
    Other,
}

impl ConfigFileKind {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Client => "-client",
            Self::Common => "-common",
            Self::Other => "",
        }
    }

    /// Classifies a `config/` file stem such as `mymod-client`.
    pub fn from_stem(stem: &str) -> Self {
        if stem.ends_with("-client") {
            Self::Client
        } else if stem.ends_with("-common") {
            Self::Common
        } else {
            Self::Other
        }
    }
}

/// Read-only view over a player's `config/*-client.toml` and
/// `config/*-common.toml` files. Loading **never** writes to `game_dir`.
#[derive(Debug, Clone, Default)]
pub struct ReadOnlyModConfig {
    files: BTreeMap<String, BTreeMap<String, ConfigValue>>,
    sources: Vec<PathBuf>,
    warnings: Vec<String>,
}

impl ReadOnlyModConfig {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads every `*-client.toml` / `*-common.toml` directly under
    /// `<game_dir>/config/` (sorted), read-only. A missing `config/`
    /// directory yields an empty config with a warning, not an error.
    pub fn load_game_dir(game_dir: &Path) -> Result<Self, String> {
        Self::load_dir(&game_dir.join("config"))
    }

    pub fn load_dir(config_dir: &Path) -> Result<Self, String> {
        let mut config = Self::new();
        if !config_dir.is_dir() {
            config
                .warnings
                .push(format!("config dir missing: {}", config_dir.display()));
            return Ok(config);
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        let rd = fs::read_dir(config_dir)
            .map_err(|e| format!("read config dir {}: {e}", config_dir.display()))?;
        for entry in rd {
            let entry = entry.map_err(|e| format!("read config entry: {e}"))?;
            let path = entry.path();
            let is_toml = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
            let stem_ok = path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| !ConfigFileKind::from_stem(stem).suffix().is_empty()
                    || stem.ends_with("-client")
                    || stem.ends_with("-common"));
            if path.is_file() && is_toml && stem_ok {
                paths.push(path);
            }
        }
        paths.sort();
        // Files whose stem is not *-client/*-common are deliberately skipped:
        // this loader only promises client/common configs.
        for path in paths {
            config.load_file(&path)?;
        }
        Ok(config)
    }

    /// Loads one TOML file (any name) read-only into this config.
    pub fn load_file(&mut self, path: &Path) -> Result<(), String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("read config {}: {e}", path.display()))?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("config")
            .to_string();
        let (map, warnings) = parse_toml_config(&text);
        self.warnings.extend(warnings);
        self.files.insert(stem, map);
        self.sources.push(path.to_path_buf());
        Ok(())
    }

    /// Parses TOML text under a synthetic file stem (no filesystem access).
    pub fn from_toml_str(stem: impl Into<String>, text: &str) -> Self {
        let (map, warnings) = parse_toml_config(text);
        let mut config = Self::new();
        config.files.insert(stem.into(), map);
        config.warnings = warnings;
        config
    }

    pub fn merge(&mut self, other: Self) {
        self.files.extend(other.files);
        self.sources.extend(other.sources);
        self.warnings.extend(other.warnings);
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn sources(&self) -> &[PathBuf] {
        &self.sources
    }

    /// Loaded file stems, sorted.
    pub fn files(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
    }

    pub fn file_kind(&self, stem: &str) -> Option<ConfigFileKind> {
        self.files.contains_key(stem).then(|| ConfigFileKind::from_stem(stem))
    }

    pub fn keys(&self, stem: &str) -> Vec<String> {
        self.files
            .get(stem)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Value from one named file (by stem), e.g. `"mymod-client"`.
    pub fn get_in_file(&self, stem: &str, key: &str) -> Option<&ConfigValue> {
        self.files.get(stem)?.get(key)
    }

    /// First value for `key` searching files in sorted-stem order.
    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.files.values().find_map(|m| m.get(key))
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(ConfigValue::as_bool).unwrap_or(default)
    }

    pub fn get_i64(&self, key: &str, default: i64) -> i64 {
        self.get(key).and_then(ConfigValue::as_i64).unwrap_or(default)
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.get(key).and_then(ConfigValue::as_f64).unwrap_or(default)
    }

    pub fn get_string(&self, key: &str, default: &str) -> String {
        self.get(key)
            .and_then(ConfigValue::as_str)
            .unwrap_or(default)
            .to_string()
    }

    pub fn get_list(&self, key: &str, default: &[ConfigValue]) -> Vec<ConfigValue> {
        self.get(key)
            .and_then(ConfigValue::as_list)
            .map(<[ConfigValue]>::to_vec)
            .unwrap_or_else(|| default.to_vec())
    }

    /// Resolves a spec: stored file values win when the kind matches the
    /// declared default; otherwise the default is used.
    pub fn resolve(&self, spec: &ModConfigSpec) -> BTreeMap<String, ConfigValue> {
        let mut out = BTreeMap::new();
        for (key, default) in &spec.defaults {
            let value = match self.get(key) {
                Some(stored) if stored.same_kind(default) => stored.clone(),
                _ => default.clone(),
            };
            out.insert(key.clone(), value);
        }
        out
    }
}

/// Parses the TOML subset used by Forge/NeoForge mod configs: `[section]`
/// headers (dotted allowed), `key = bool|int|float|string|[list]` scalars,
/// `#` comments. Malformed lines become warnings; parsing never fails hard.
pub fn parse_toml_config(text: &str) -> (BTreeMap<String, ConfigValue>, Vec<String>) {
    let mut map = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut section = String::new();

    // Join logical lines so multi-line arrays parse as one value.
    let mut logical: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    for raw in text.lines() {
        match &mut pending {
            Some(buf) => {
                buf.push(' ');
                buf.push_str(raw.trim());
                if bracket_depth(buf) <= 0 {
                    logical.push(std::mem::take(buf));
                    pending = None;
                }
            }
            None => {
                if bracket_depth(raw) > 0 && raw.contains('=') {
                    pending = Some(raw.trim().to_string());
                } else {
                    logical.push(raw.to_string());
                }
            }
        }
    }
    if let Some(buf) = pending {
        logical.push(buf);
    }

    for (idx, raw_line) in logical.iter().enumerate() {
        let line_no = idx + 1;
        let line = strip_toml_comment(raw_line).trim().to_string();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("[[") {
            // Array-of-tables: not a scalar config section; skip its header
            // (following scalar keys stay under the previous section).
            let _ = rest;
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().trim_matches('"').to_string();
            continue;
        }
        let Some((key, value_text)) = line.split_once('=') else {
            warnings.push(format!("line {line_no}: not a key=value line: {line:?}"));
            continue;
        };
        let key = key.trim().trim_matches('"').trim_matches('\'');
        let full_key = if section.is_empty() {
            key.to_string()
        } else {
            format!("{section}.{key}")
        };
        match parse_toml_value(value_text.trim()) {
            Some(value) => {
                map.insert(full_key, value);
            }
            None => warnings.push(format!(
                "line {line_no}: unparsable value for {full_key:?}: {:?}",
                value_text.trim()
            )),
        }
    }
    (map, warnings)
}

fn bracket_depth(text: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_str: Option<char> = None;
    let mut prev = '\0';
    for ch in text.chars() {
        match in_str {
            Some(q) => {
                if ch == q && prev != '\\' {
                    in_str = None;
                }
            }
            None => match ch {
                '"' | '\'' => in_str = Some(ch),
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            },
        }
        prev = ch;
    }
    depth
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_str: Option<char> = None;
    let mut prev = '\0';
    for (i, ch) in line.char_indices() {
        match in_str {
            Some(q) => {
                if ch == q && prev != '\\' {
                    in_str = None;
                }
            }
            None => match ch {
                '"' | '\'' => in_str = Some(ch),
                '#' => return &line[..i],
                _ => {}
            },
        }
        prev = ch;
    }
    line
}

fn parse_toml_value(text: &str) -> Option<ConfigValue> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match text {
        "true" => return Some(ConfigValue::Bool(true)),
        "false" => return Some(ConfigValue::Bool(false)),
        _ => {}
    }
    if let Some(inner) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        let mut items = Vec::new();
        for part in split_top_level_commas(inner) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            items.push(parse_toml_value(part)?);
        }
        return Some(ConfigValue::List(items));
    }
    if let Some(stripped) = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
    {
        return Some(ConfigValue::Str(unescape_basic(stripped)));
    }
    if let Some(stripped) = text
        .strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
    {
        return Some(ConfigValue::Str(stripped.to_string()));
    }
    let cleaned = text.replace('_', "");
    if let Ok(v) = cleaned.parse::<i64>() {
        return Some(ConfigValue::Int(v));
    }
    if cleaned.parse::<f64>().is_ok()
        && (cleaned.contains('.') || cleaned.contains('e') || cleaned.contains('E'))
    {
        return cleaned
            .parse::<f64>()
            .ok()
            .map(ConfigValue::Float);
    }
    None
}

fn split_top_level_commas(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_str: Option<char> = None;
    let mut prev = '\0';
    let mut current = String::new();
    for ch in text.chars() {
        match in_str {
            Some(q) => {
                current.push(ch);
                if ch == q && prev != '\\' {
                    in_str = None;
                }
            }
            None => match ch {
                '"' | '\'' => {
                    in_str = Some(ch);
                    current.push(ch);
                }
                '[' | '(' | '{' => {
                    depth += 1;
                    current.push(ch);
                }
                ']' | ')' | '}' => {
                    depth -= 1;
                    current.push(ch);
                }
                ',' if depth == 0 => {
                    parts.push(std::mem::take(&mut current));
                }
                _ => current.push(ch),
            },
        }
        prev = ch;
    }
    if !current.trim().is_empty() || !parts.is_empty() {
        parts.push(current);
    }
    parts
}

fn unescape_basic(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 4. SoundAndKeyRegistry — SoundEvent index + KeyMapping state
// ---------------------------------------------------------------------------

/// One entry of a `sounds.json` event (`{"name": ..., "volume": ...}` or a
/// bare `"namespace:path"` string, normalised to defaults).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundEntry {
    pub name: String,
    pub volume: f64,
    pub pitch: f64,
    pub weight: u32,
    pub stream: bool,
    pub attenuation_distance: Option<i64>,
}

impl SoundEntry {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            volume: 1.0,
            pitch: 1.0,
            weight: 1,
            stream: false,
            attenuation_distance: None,
        }
    }
}

/// A registered `SoundEvent`: id (`namespace:path`), sound entries, subtitle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundEventDescriptor {
    pub id: String,
    pub sounds: Vec<SoundEntry>,
    pub subtitle: Option<String>,
}

/// Key modifier for a `KeyMapping` chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum KeyModifier {
    None,
    Shift,
    Control,
    Alt,
}

/// NeoForge conflict contexts. `Universal` conflicts with every context;
/// `InGame` and `Gui` do not conflict with each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConflictContext {
    Unknown,
    Universal,
    InGame,
    Gui,
}

impl ConflictContext {
    pub fn overlaps(self, other: Self) -> bool {
        self == other
            || matches!(self, Self::Universal)
            || matches!(other, Self::Universal)
    }
}

/// One registered key mapping plus its live press/click state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyMapping {
    pub name: String,
    pub category: String,
    pub default_key_code: i32,
    pub key_code: i32,
    pub modifier: KeyModifier,
    pub conflict_context: ConflictContext,
    pub is_down: bool,
    pub click_count: u32,
    #[serde(default)]
    pub last_press_tick: Option<u64>,
    #[serde(default)]
    pub last_accepted_tick: Option<u64>,
}

impl KeyMapping {
    pub fn new(
        name: impl Into<String>,
        category: impl Into<String>,
        default_key_code: i32,
        conflict_context: ConflictContext,
    ) -> Self {
        Self {
            name: name.into(),
            category: category.into(),
            default_key_code,
            key_code: default_key_code,
            modifier: KeyModifier::None,
            conflict_context,
            is_down: false,
            click_count: 0,
            last_press_tick: None,
            last_accepted_tick: None,
        }
    }
}

/// A set of key mappings sharing one `(key_code, modifier)` chord with
/// overlapping conflict contexts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyConflict {
    pub key_code: i32,
    pub modifier: KeyModifier,
    pub names: Vec<String>,
}

/// `SoundEvent` index (from `sounds.json`) plus `KeyMapping` binding state
/// with conflict detection and press debounce.
#[derive(Debug, Clone, Default)]
pub struct SoundAndKeyRegistry {
    sounds: BTreeMap<String, SoundEventDescriptor>,
    keys: BTreeMap<String, KeyMapping>,
    debounce_ticks: u64,
}

impl SoundAndKeyRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_debounce(debounce_ticks: u64) -> Self {
        Self {
            debounce_ticks,
            ..Self::default()
        }
    }

    pub const fn debounce_ticks(&self) -> u64 {
        self.debounce_ticks
    }

    // ---- sounds ----

    pub fn register_sound_event(
        &mut self,
        descriptor: SoundEventDescriptor,
    ) -> Result<String, String> {
        if split_registry_id(&descriptor.id).is_none() {
            return Err(format!("invalid sound event id: {:?}", descriptor.id));
        }
        if self.sounds.contains_key(&descriptor.id) {
            return Err(format!("duplicate sound event: {}", descriptor.id));
        }
        let id = descriptor.id.clone();
        self.sounds.insert(id.clone(), descriptor);
        Ok(id)
    }

    /// Parses a resource-pack `sounds.json` (keys are event names, values
    /// hold `sounds`/`subtitle`) and registers each event under
    /// `namespace` when the key has no explicit namespace.
    pub fn parse_sounds_json(&mut self, namespace: &str, text: &str) -> Result<usize, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("parse sounds.json: {e}"))?;
        let obj = value
            .as_object()
            .ok_or_else(|| "sounds.json root is not an object".to_string())?;
        let mut registered = 0;
        for (event_name, def) in obj {
            let id = if event_name.contains(':') {
                event_name.clone()
            } else {
                format!("{namespace}:{event_name}")
            };
            let subtitle = def
                .get("subtitle")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let mut sounds = Vec::new();
            if let Some(arr) = def.get("sounds").and_then(serde_json::Value::as_array) {
                for entry in arr {
                    match entry {
                        serde_json::Value::String(name) => sounds.push(SoundEntry::new(name.clone())),
                        serde_json::Value::Object(_) => {
                            let Some(name) = entry
                                .get("name")
                                .and_then(serde_json::Value::as_str)
                            else {
                                continue;
                            };
                            sounds.push(SoundEntry {
                                name: name.to_string(),
                                volume: entry.get("volume").and_then(serde_json::Value::as_f64).unwrap_or(1.0),
                                pitch: entry.get("pitch").and_then(serde_json::Value::as_f64).unwrap_or(1.0),
                                weight: entry.get("weight").and_then(serde_json::Value::as_u64).unwrap_or(1) as u32,
                                stream: entry.get("stream").and_then(serde_json::Value::as_bool).unwrap_or(false),
                                attenuation_distance: entry
                                    .get("attenuation_distance")
                                    .and_then(serde_json::Value::as_i64),
                            });
                        }
                        _ => {}
                    }
                }
            }
            self.register_sound_event(SoundEventDescriptor {
                id,
                sounds,
                subtitle,
            })?;
            registered += 1;
        }
        Ok(registered)
    }

    pub fn get_sound(&self, id: &str) -> Option<&SoundEventDescriptor> {
        self.sounds.get(id)
    }

    pub fn sound_ids(&self) -> Vec<String> {
        self.sounds.keys().cloned().collect()
    }

    pub fn sound_count(&self) -> usize {
        self.sounds.len()
    }

    pub fn total_sound_entries(&self) -> usize {
        self.sounds.values().map(|d| d.sounds.len()).sum()
    }

    // ---- keys ----

    pub fn register_key(&mut self, mapping: KeyMapping) -> Result<String, String> {
        if self.keys.contains_key(&mapping.name) {
            return Err(format!("duplicate key mapping: {}", mapping.name));
        }
        let name = mapping.name.clone();
        self.keys.insert(name.clone(), mapping);
        Ok(name)
    }

    pub fn register_key_mapping(
        &mut self,
        name: impl Into<String>,
        category: impl Into<String>,
        default_key_code: i32,
        conflict_context: ConflictContext,
    ) -> Result<String, String> {
        self.register_key(KeyMapping::new(
            name,
            category,
            default_key_code,
            conflict_context,
        ))
    }

    pub fn get_key(&self, name: &str) -> Option<&KeyMapping> {
        self.keys.get(name)
    }

    pub fn key_names(&self) -> Vec<String> {
        self.keys.keys().cloned().collect()
    }

    /// Rebinds a mapping to `(key_code, modifier)`; false if unknown.
    pub fn bind_key(&mut self, name: &str, key_code: i32, modifier: KeyModifier) -> bool {
        let Some(mapping) = self.keys.get_mut(name) else {
            return false;
        };
        mapping.key_code = key_code;
        mapping.modifier = modifier;
        true
    }

    /// Presses a mapping at `tick`. Rejected (returns false) when already
    /// down or inside the debounce window since the last accepted press.
    pub fn press_key(&mut self, name: &str, tick: u64) -> bool {
        let Some(mapping) = self.keys.get_mut(name) else {
            return false;
        };
        mapping.last_press_tick = Some(tick);
        if mapping.is_down {
            return false;
        }
        if let Some(last) = mapping.last_accepted_tick
            && tick.saturating_sub(last) < self.debounce_ticks
        {
            return false;
        }
        mapping.is_down = true;
        mapping.click_count = mapping.click_count.saturating_add(1);
        mapping.last_accepted_tick = Some(tick);
        true
    }

    pub fn release_key(&mut self, name: &str) -> bool {
        let Some(mapping) = self.keys.get_mut(name) else {
            return false;
        };
        let was_down = mapping.is_down;
        mapping.is_down = false;
        was_down
    }

    pub fn is_down(&self, name: &str) -> bool {
        self.keys.get(name).is_some_and(|m| m.is_down)
    }

    pub fn click_count(&self, name: &str) -> u32 {
        self.keys.get(name).map_or(0, |m| m.click_count)
    }

    /// `KeyMapping.consumeClick()` semantics.
    pub fn consume_click(&mut self, name: &str) -> bool {
        let Some(mapping) = self.keys.get_mut(name) else {
            return false;
        };
        if mapping.click_count > 0 {
            mapping.click_count -= 1;
            true
        } else {
            false
        }
    }

    /// All `(key_code, modifier)` chords bound by >= 2 mappings whose
    /// conflict contexts overlap.
    pub fn conflicts(&self) -> Vec<KeyConflict> {
        let mut groups: BTreeMap<(i32, KeyModifier), Vec<&KeyMapping>> = BTreeMap::new();
        for mapping in self.keys.values() {
            groups
                .entry((mapping.key_code, mapping.modifier))
                .or_default()
                .push(mapping);
        }
        let mut out = Vec::new();
        for ((key_code, modifier), members) in groups {
            if members.len() < 2 {
                continue;
            }
            // A member conflicts if any other member's context overlaps its own.
            let conflicting: Vec<String> = members
                .iter()
                .filter(|m| {
                    members.iter().any(|other| {
                        other.name != m.name
                            && other.conflict_context.overlaps(m.conflict_context)
                    })
                })
                .map(|m| m.name.clone())
                .collect();
            if conflicting.len() >= 2 {
                out.push(KeyConflict {
                    key_code,
                    modifier,
                    names: conflicting,
                });
            }
        }
        out
    }

    pub fn is_conflicting(&self, name: &str) -> bool {
        let Some(target) = self.keys.get(name) else {
            return false;
        };
        self.keys.values().any(|other| {
            other.name != target.name
                && other.key_code == target.key_code
                && other.modifier == target.modifier
                && other.conflict_context.overlaps(target.conflict_context)
        })
    }
}

// ---------------------------------------------------------------------------
// 5. KubeJsClientLoader — structural client script parsing (no JS engine)
// ---------------------------------------------------------------------------

/// Structural KubeJS client registration kinds we extract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KubeJsKind {
    ClientEventsLang,
    ItemEventsTooltip,
    JeiEventsHideItems,
    StartupEventsRegistry,
}

impl KubeJsKind {
    pub const fn event_name(self) -> &'static str {
        match self {
            Self::ClientEventsLang => "ClientEvents.lang",
            Self::ItemEventsTooltip => "ItemEvents.tooltip",
            Self::JeiEventsHideItems => "JEIEvents.hideItems",
            Self::StartupEventsRegistry => "StartupEvents.registry",
        }
    }
}

/// One structurally extracted KubeJS client registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubeJsDescriptor {
    /// Script path relative to `kubejs/client_scripts/` (forward slashes).
    pub script: String,
    /// 1-based line inside the script.
    pub line: usize,
    pub kind: KubeJsKind,
    pub event: String,
    /// First string literal of the call (or the created id for registry
    /// `create(...)` calls).
    pub detail: String,
}

/// Result of a KubeJS client scan. Assets are only inventoried (relative
/// paths), scripts are only parsed structurally.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubeJsClientReport {
    pub scripts_scanned: usize,
    pub assets: Vec<String>,
    pub descriptors: Vec<KubeJsDescriptor>,
    pub warnings: Vec<String>,
}

impl KubeJsClientReport {
    pub fn descriptors_for(&self, kind: KubeJsKind) -> Vec<&KubeJsDescriptor> {
        self.descriptors.iter().filter(|d| d.kind == kind).collect()
    }

    pub fn count_for(&self, kind: KubeJsKind) -> usize {
        self.descriptors.iter().filter(|d| d.kind == kind).count()
    }
}

/// Read-only structural KubeJS client loader. No JS is executed.
#[derive(Debug, Clone, Default)]
pub struct KubeJsClientLoader;

const KUBEJS_PATTERNS: &[(&str, KubeJsKind)] = &[
    ("ClientEvents.lang", KubeJsKind::ClientEventsLang),
    ("ItemEvents.tooltip", KubeJsKind::ItemEventsTooltip),
    ("JEIEvents.hideItems", KubeJsKind::JeiEventsHideItems),
    ("StartupEvents.registry", KubeJsKind::StartupEventsRegistry),
];

impl KubeJsClientLoader {
    pub fn new() -> Self {
        Self
    }

    /// Scans `<game_dir>/kubejs/client_scripts/*.js` and
    /// `<game_dir>/kubejs/assets/**` read-only.
    pub fn load(game_dir: &Path) -> Result<KubeJsClientReport, String> {
        Self::load_paths(
            &game_dir.join("kubejs").join("client_scripts"),
            &game_dir.join("kubejs").join("assets"),
        )
    }

    pub fn load_paths(
        scripts_dir: &Path,
        assets_dir: &Path,
    ) -> Result<KubeJsClientReport, String> {
        let mut report = KubeJsClientReport::default();
        if scripts_dir.is_dir() {
            let mut scripts: Vec<(String, String)> = Vec::new();
            for path in collect_files_sorted(scripts_dir) {
                let is_js = path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("js"));
                if !is_js {
                    continue;
                }
                match fs::read_to_string(&path) {
                    Ok(text) => scripts.push((relative_slash(scripts_dir, &path), text)),
                    Err(e) => report
                        .warnings
                        .push(format!("read kubejs script {}: {e}", path.display())),
                }
            }
            let parsed = Self::parse_scripts(&scripts);
            report.scripts_scanned = parsed.0;
            report.descriptors = parsed.1;
        } else {
            report
                .warnings
                .push(format!("kubejs client_scripts missing: {}", scripts_dir.display()));
        }
        if assets_dir.is_dir() {
            report.assets = collect_files_sorted(assets_dir)
                .iter()
                .map(|p| relative_slash(assets_dir, p))
                .collect();
        }
        Ok(report)
    }

    /// Parses `(relative_script, text)` pairs; input is re-sorted by script
    /// path so output order is deterministic regardless of caller order.
    pub fn parse_scripts(scripts: &[(String, String)]) -> (usize, Vec<KubeJsDescriptor>) {
        let mut sorted: Vec<&(String, String)> = scripts.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let mut descriptors = Vec::new();
        for (rel, text) in &sorted {
            descriptors.extend(Self::parse_script(rel, text));
        }
        (sorted.len(), descriptors)
    }

    /// Structurally extracts client registrations from one script.
    pub fn parse_script(script: &str, text: &str) -> Vec<KubeJsDescriptor> {
        let lines: Vec<&str> = text.lines().collect();
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < lines.len() {
            let line = lines[i];
            for &(pattern, kind) in KUBEJS_PATTERNS {
                let Some(pos) = line.find(pattern) else {
                    continue;
                };
                if kind == KubeJsKind::StartupEventsRegistry {
                    let registry_type =
                        first_string_literal(&line[pos + pattern.len()..]).unwrap_or_default();
                    // Walk the callback body collecting `create('id')` calls.
                    let mut depth = brace_delta(line);
                    let start_depth = depth;
                    let mut j = i + 1;
                    let mut created: Vec<(usize, String)> = Vec::new();
                    while j < lines.len() {
                        let body_line = lines[j];
                        if let Some(create_pos) = find_create_call(body_line)
                            && let Some(id) =
                                first_string_literal(&body_line[create_pos..])
                        {
                            created.push((j + 1, id));
                        }
                        depth += brace_delta(body_line);
                        if j > i && depth < start_depth && start_depth > 0 {
                            break;
                        }
                        if start_depth <= 0 {
                            break;
                        }
                        j += 1;
                    }
                    if created.is_empty() {
                        out.push(KubeJsDescriptor {
                            script: script.to_string(),
                            line: i + 1,
                            kind,
                            event: pattern.to_string(),
                            detail: registry_type,
                        });
                    } else {
                        for (line_no, id) in created {
                            out.push(KubeJsDescriptor {
                                script: script.to_string(),
                                line: line_no,
                                kind,
                                event: pattern.to_string(),
                                detail: id,
                            });
                        }
                    }
                } else {
                    let mut detail =
                        first_string_literal(&line[pos + pattern.len()..]).unwrap_or_default();
                    if detail.is_empty() {
                        // Callbacks often put the payload on following lines
                        // (e.g. JEIEvents.hideItems(event => { event.hide('x') })).
                        let start_depth = brace_delta(line);
                        let mut depth = start_depth;
                        let mut j = i + 1;
                        while j < lines.len() {
                            if let Some(found) = first_string_literal(lines[j]) {
                                detail = found;
                                break;
                            }
                            depth += brace_delta(lines[j]);
                            if start_depth > 0 && depth < start_depth {
                                break;
                            }
                            if start_depth <= 0 {
                                break;
                            }
                            j += 1;
                        }
                    }
                    out.push(KubeJsDescriptor {
                        script: script.to_string(),
                        line: i + 1,
                        kind,
                        event: pattern.to_string(),
                        detail,
                    });
                }
            }
            i += 1;
        }
        out
    }
}

fn brace_delta(line: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_str: Option<char> = None;
    let mut prev = '\0';
    for ch in line.chars() {
        match in_str {
            Some(q) => {
                if ch == q && prev != '\\' {
                    in_str = None;
                }
            }
            None => match ch {
                '"' | '\'' | '`' => in_str = Some(ch),
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            },
        }
        prev = ch;
    }
    depth
}

/// First single/double-quoted string literal in `text` (escapes kept minimal:
/// JS `\x` inside a string yields `x`).
fn first_string_literal(text: &str) -> Option<String> {
    let mut chars = text[..].chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\'' || ch == '"' {
            let quote = ch;
            let mut out = String::new();
            while let Some(next) = chars.next() {
                if next == '\\' {
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                } else if next == quote {
                    return Some(out);
                } else {
                    out.push(next);
                }
            }
            return None;
        }
    }
    None
}

fn find_create_call(line: &str) -> Option<usize> {
    line.find(".create(").map(|p| p + ".create(".len())
}

// ---------------------------------------------------------------------------
// 6. MixinInventory — structural *.mixins.json inventory from mod jars
// ---------------------------------------------------------------------------

/// Which mixin section a mixin class was listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MixinVisibility {
    /// `mixins` (common / always applied).
    Common,
    /// `client` (client-only).
    Client,
    /// `server` (server-only).
    Server,
}

impl MixinVisibility {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Common => "mixins",
            Self::Client => "client",
            Self::Server => "server",
        }
    }
}

/// Honest inventory classification. `Supported` means the target class is
/// structurally recognised by the client shim families — it does **not**
/// mean bytecode weaving is implemented or performed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MixinSupport {
    Supported,
    Unsupported,
}

impl MixinSupport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Unsupported => "unsupported",
        }
    }

    pub const fn is_supported(self) -> bool {
        matches!(self, Self::Supported)
    }
}

/// One mixin class entry with its structurally derived target (if any).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixinEntry {
    pub jar: String,
    pub config: String,
    pub visibility: MixinVisibility,
    /// Fully-qualified mixin class (package + entry).
    pub mixin_class: String,
    pub simple_name: String,
    /// Structurally derived target internal class name, when determinable.
    pub target: Option<String>,
    pub support: MixinSupport,
    pub reason: String,
}

/// One parsed `*.mixins.json` config plus its refmap entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixinConfigDescriptor {
    pub jar: String,
    pub config_path: String,
    pub package_name: String,
    pub refmap: Option<String>,
    pub min_version: Option<String>,
    pub required: bool,
    pub compatibility_level: Option<String>,
    pub entries: Vec<MixinEntry>,
    /// `mixinClass -> targetRef` strings from the refmap JSON, sorted.
    pub refmap_entries: Vec<String>,
}

/// Structural inventory of every `*.mixins.json` found in scanned mod jars.
#[derive(Debug, Clone, Default)]
pub struct MixinInventory {
    pub configs: Vec<MixinConfigDescriptor>,
    pub warnings: Vec<String>,
}

/// Simple-name -> known vanilla internal class table used as one structural
/// target signal (mixin classes are conventionally `<Target>Mixin`).
const KNOWN_TARGET_SIMPLE_NAMES: &[(&str, &str)] = &[
    ("Screen", "net/minecraft/client/gui/screens/Screen"),
    (
        "AbstractContainerScreen",
        "net/minecraft/client/gui/screens/inventory/AbstractContainerScreen",
    ),
    ("GuiGraphics", "net/minecraft/client/gui/GuiGraphics"),
    ("Gui", "net/minecraft/client/gui/Gui"),
    ("KeyMapping", "net/minecraft/client/KeyMapping"),
    ("MenuScreens", "net/minecraft/client/gui/screens/MenuScreens"),
    (
        "MinecraftClient",
        "net/minecraft/client/Minecraft",
    ),
    ("Minecraft", "net/minecraft/client/Minecraft"),
    (
        "LevelRenderer",
        "net/minecraft/client/renderer/LevelRenderer",
    ),
    (
        "EntityRenderer",
        "net/minecraft/client/renderer/entity/EntityRenderer",
    ),
    (
        "BlockEntityRenderer",
        "net/minecraft/client/renderer/blockentity/BlockEntityRenderer",
    ),
    (
        "ItemRenderer",
        "net/minecraft/client/renderer/item/ItemRenderer",
    ),
    ("GameRenderer", "net/minecraft/client/renderer/GameRenderer"),
    ("Font", "net/minecraft/client/gui/Font"),
    ("ChatComponent", "net/minecraft/client/gui/components/ChatComponent"),
    (
        "MultiPlayerGameMode",
        "net/minecraft/client/multiplayer/MultiPlayerGameMode",
    ),
    (
        "LocalPlayer",
        "net/minecraft/client/player/LocalPlayer",
    ),
];

fn known_target_for_simple_name(simple_name: &str) -> Option<&'static str> {
    let base = simple_name.strip_suffix("Mixin").unwrap_or(simple_name);
    // Accessor mixins are conventionally `<Target>AccessorMixin`.
    let accessor_base = base.strip_suffix("Accessor").unwrap_or(base);
    KNOWN_TARGET_SIMPLE_NAMES
        .iter()
        .find(|(name, _)| *name == base || *name == accessor_base)
        .map(|(_, target)| *target)
}

fn is_supported_target(target: &str) -> bool {
    target.starts_with("net/minecraft/client/")
        || target.contains("GuiGraphics")
        || target.contains("KeyMapping")
        || target.contains("MenuScreens")
        || target.contains("client/gui/")
        || target.contains("client/renderer/")
}

impl MixinInventory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans jars from paths (files read read-only, never modified).
    pub fn scan_jars(jar_paths: &[&Path]) -> Result<Self, String> {
        let mut inventory = Self::new();
        for jar_path in jar_paths {
            let bytes = fs::read(jar_path)
                .map_err(|e| format!("read jar {}: {e}", jar_path.display()))?;
            let jar_name = jar_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown.jar")
                .to_string();
            inventory.scan_jar_bytes(&jar_name, &bytes)?;
        }
        inventory.sort_deterministic();
        Ok(inventory)
    }

    /// Scans jar bytes already in memory; returns configs added.
    pub fn scan_jar_bytes(&mut self, jar_name: &str, jar_bytes: &[u8]) -> Result<usize, String> {
        let entries = read_zip_entries(jar_bytes)
            .map_err(|e| format!("read zip entries of {jar_name}: {e}"))?;
        let by_name: BTreeMap<&str, &[u8]> =
            entries.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();

        let mut added = 0;
        for (entry_name, entry_bytes) in &entries {
            if !entry_name.ends_with(".mixins.json") {
                continue;
            }
            let Ok(text) = std::str::from_utf8(entry_bytes) else {
                self.warnings
                    .push(format!("{jar_name}:{entry_name}: not UTF-8, skipped"));
                continue;
            };
            match parse_mixin_config(jar_name, entry_name, text, &by_name) {
                Ok(descriptor) => {
                    self.configs.push(descriptor);
                    added += 1;
                }
                Err(e) => self
                    .warnings
                    .push(format!("{jar_name}:{entry_name}: {e}")),
            }
        }
        Ok(added)
    }

    fn sort_deterministic(&mut self) {
        self.configs
            .sort_by(|a, b| (&a.jar, &a.config_path).cmp(&(&b.jar, &b.config_path)));
        for config in &mut self.configs {
            config
                .entries
                .sort_by(|a, b| (&a.visibility, &a.mixin_class).cmp(&(&b.visibility, &b.mixin_class)));
            config.refmap_entries.sort();
            config.refmap_entries.dedup();
        }
    }

    pub fn config_count(&self) -> usize {
        self.configs.len()
    }

    pub fn entry_count(&self) -> usize {
        self.configs.iter().map(|c| c.entries.len()).sum()
    }

    pub fn supported_count(&self) -> usize {
        self.all_entries()
            .iter()
            .filter(|e| e.support.is_supported())
            .count()
    }

    pub fn unsupported_count(&self) -> usize {
        self.entry_count() - self.supported_count()
    }

    pub fn all_entries(&self) -> Vec<&MixinEntry> {
        self.configs.iter().flat_map(|c| c.entries.iter()).collect()
    }

    pub fn entries_with_support(&self, support: MixinSupport) -> Vec<&MixinEntry> {
        self.all_entries()
            .into_iter()
            .filter(|e| e.support == support)
            .collect()
    }

    pub fn client_entry_count(&self) -> usize {
        self.all_entries()
            .iter()
            .filter(|e| e.visibility == MixinVisibility::Client)
            .count()
    }

    pub fn common_entry_count(&self) -> usize {
        self.all_entries()
            .iter()
            .filter(|e| e.visibility == MixinVisibility::Common)
            .count()
    }

    pub fn total_refmap_entries(&self) -> usize {
        self.configs.iter().map(|c| c.refmap_entries.len()).sum()
    }
}

fn parse_mixin_config(
    jar_name: &str,
    config_path: &str,
    text: &str,
    jar_entries: &BTreeMap<&str, &[u8]>,
) -> Result<MixinConfigDescriptor, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("parse mixins json: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "mixins json root is not an object".to_string())?;

    let package_name = obj
        .get("package")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let refmap = obj
        .get("refmap")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let min_version = obj
        .get("minVersion")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let required = obj
        .get("required")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let compatibility_level = obj
        .get("compatibilityLevel")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);

    let mut entries = Vec::new();
    for (section, visibility) in [
        ("mixins", MixinVisibility::Common),
        ("client", MixinVisibility::Client),
        ("server", MixinVisibility::Server),
    ] {
        let Some(arr) = obj.get(section).and_then(serde_json::Value::as_array) else {
            continue;
        };
        for item in arr {
            let Some(raw) = item.as_str() else {
                continue;
            };
            let mixin_class = qualify_mixin_class(&package_name, raw);
            let simple_name = mixin_class.rsplit('.').next().unwrap_or(&mixin_class).to_string();
            let (target, support, reason) =
                classify_mixin_target(&mixin_class, &simple_name, jar_entries);
            entries.push(MixinEntry {
                jar: jar_name.to_string(),
                config: config_path.to_string(),
                visibility,
                mixin_class,
                simple_name,
                target,
                support,
                reason,
            });
        }
    }

    let refmap_entries = match &refmap {
        Some(refmap_name) => parse_refmap(refmap_name, jar_entries),
        None => Vec::new(),
    };

    Ok(MixinConfigDescriptor {
        jar: jar_name.to_string(),
        config_path: config_path.to_string(),
        package_name,
        refmap,
        min_version,
        required,
        compatibility_level,
        entries,
        refmap_entries,
    })
}

fn qualify_mixin_class(package_name: &str, raw: &str) -> String {
    if package_name.is_empty() {
        return raw.to_string();
    }
    let prefix = format!("{package_name}.");
    if raw.starts_with(&prefix) || raw == package_name {
        raw.to_string()
    } else {
        format!("{package_name}.{raw}")
    }
}

/// Derives a target class structurally and classifies support honestly:
/// 1. A mixin `.class` whose constant pool names exactly one
///    `net/minecraft/...` class is taken as the `@Mixin` target signal.
/// 2. Otherwise the conventional `<Target>Mixin` simple name is matched
///    against the known client-class table.
/// 3. Otherwise the target is indeterminable from structure alone and the
///    entry is honestly `Unsupported`.
fn classify_mixin_target(
    mixin_class: &str,
    simple_name: &str,
    jar_entries: &BTreeMap<&str, &[u8]>,
) -> (Option<String>, MixinSupport, String) {
    let class_path = format!("{}.class", mixin_class.replace('.', "/"));
    if let Some(class_bytes) = jar_entries.get(class_path.as_str())
        && let Ok(parsed) = parse_class(class_bytes)
    {
        let mut candidates: BTreeSet<String> = BTreeSet::new();
        for cp in &parsed.cp {
            if let CpEntry::Utf8(text) = cp
                && is_minecraft_candidate(text, mixin_class)
            {
                candidates.insert(text.clone());
            }
        }
        if candidates.len() == 1 {
            let target = candidates.into_iter().next().unwrap_or_default();
            return if is_supported_target(&target) {
                (
                    Some(target.clone()),
                    MixinSupport::Supported,
                    format!("target {target} recognised by client shim families (inventory only; no bytecode weaving performed)"),
                )
            } else {
                (
                    Some(target.clone()),
                    MixinSupport::Unsupported,
                    format!("target {target} is outside the supported client shim families"),
                )
            };
        }
    }
    if let Some(target) = known_target_for_simple_name(simple_name) {
        return (
            Some(target.to_string()),
            MixinSupport::Supported,
            format!(
                "target {target} recognised by client shim families via <Target>Mixin naming (inventory only; no bytecode weaving performed)"
            ),
        );
    }
    (
        None,
        MixinSupport::Unsupported,
        "no structurally determinable target class (no unambiguous @Mixin constant-pool signal, name not in known client class table); bytecode weaving is not implemented".to_string(),
    )
}

fn is_minecraft_candidate(text: &str, mixin_class: &str) -> bool {
    if !text.starts_with("net/minecraft/") {
        return false;
    }
    if text.contains('(') || text.contains(';') || text.contains('[') {
        return false;
    }
    let own_internal = mixin_class.replace('.', "/");
    text != own_internal
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '/' | '$' | '.'))
}

fn parse_refmap(
    refmap_name: &str,
    jar_entries: &BTreeMap<&str, &[u8]>,
) -> Vec<String> {
    let bytes = jar_entries
        .get(refmap_name)
        .copied()
        .or_else(|| {
            jar_entries
                .iter()
                .find(|(name, _)| name.ends_with(refmap_name))
                .map(|(_, bytes)| *bytes)
        });
    let Some(bytes) = bytes else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    flatten_refmap(&value, None, &mut out);
    out.sort();
    out.dedup();
    out
}

/// Flattens refmap JSON as `parentKey -> targetRef` strings. Nested objects
/// (mixin class -> method -> ref) keep the enclosing key as the label.
fn flatten_refmap(value: &serde_json::Value, parent: Option<&str>, out: &mut Vec<String>) {
    let Some(obj) = value.as_object() else {
        return;
    };
    for (key, val) in obj {
        match val {
            serde_json::Value::String(target) => {
                out.push(format!("{} -> {target}", parent.unwrap_or(key)));
            }
            serde_json::Value::Object(_) => flatten_refmap(val, Some(key), out),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal zip reader (stored + deflated), mirroring shim_resolver.rs
// ---------------------------------------------------------------------------

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn find_eocd(buf: &[u8]) -> Option<usize> {
    if buf.len() < 22 {
        return None;
    }
    let start = buf.len().saturating_sub(65_557);
    (start..=buf.len() - 22)
        .rev()
        .find(|&pos| read_u32_le(buf, pos) == Some(0x0605_4b50))
}

fn inflate_zip_entry(
    buf: &[u8],
    method: u16,
    comp_size: usize,
    local_offset: usize,
) -> Option<Vec<u8>> {
    if read_u32_le(buf, local_offset) != Some(0x0403_4b50) {
        return None;
    }
    let name_len = usize::from(read_u16_le(buf, local_offset + 26)?);
    let extra_len = usize::from(read_u16_le(buf, local_offset + 28)?);
    let data_off = local_offset
        .checked_add(30)?
        .checked_add(name_len)?
        .checked_add(extra_len)?;
    let comp = buf.get(data_off..data_off.checked_add(comp_size)?)?;
    match method {
        0 => Some(comp.to_vec()),
        8 => {
            let mut decoder = DeflateDecoder::new(comp);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out).ok()?;
            Some(out)
        }
        _ => None,
    }
}

/// Reads all entries of a zip/jar byte slice as `(name, bytes)` in central
/// directory order.
pub fn read_zip_entries(buf: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let eocd = find_eocd(buf).ok_or_else(|| "zip end-of-central-directory not found".to_string())?;
    let total = usize::from(
        read_u16_le(buf, eocd + 10).ok_or_else(|| "truncated zip EOCD".to_string())?,
    );
    let cd_off = usize::try_from(
        read_u32_le(buf, eocd + 16).ok_or_else(|| "truncated zip EOCD".to_string())?,
    )
    .map_err(|_| "zip central directory offset overflow".to_string())?;

    let mut out = Vec::new();
    let mut off = cd_off;
    for _ in 0..total {
        if read_u32_le(buf, off) != Some(0x0201_4b50) {
            break;
        }
        let method = read_u16_le(buf, off + 10).ok_or_else(|| "truncated zip entry".to_string())?;
        let comp_size = usize::try_from(
            read_u32_le(buf, off + 20).ok_or_else(|| "truncated zip entry".to_string())?,
        )
        .map_err(|_| "zip entry size overflow".to_string())?;
        let name_len = usize::from(
            read_u16_le(buf, off + 28).ok_or_else(|| "truncated zip entry".to_string())?,
        );
        let extra_len = usize::from(
            read_u16_le(buf, off + 30).ok_or_else(|| "truncated zip entry".to_string())?,
        );
        let comment_len = usize::from(
            read_u16_le(buf, off + 32).ok_or_else(|| "truncated zip entry".to_string())?,
        );
        let local_off = usize::try_from(
            read_u32_le(buf, off + 42).ok_or_else(|| "truncated zip entry".to_string())?,
        )
        .map_err(|_| "zip entry offset overflow".to_string())?;
        let name_bytes = buf
            .get(off + 46..off + 46 + name_len)
            .ok_or_else(|| "truncated zip entry name".to_string())?;
        let name = String::from_utf8_lossy(name_bytes).to_string();
        if let Some(bytes) = inflate_zip_entry(buf, method, comp_size, local_off) {
            out.push((name, bytes));
        }
        off += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}
