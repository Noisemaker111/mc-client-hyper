//! Modpack session discovery and preparation for `horizon-mmt-host`.
//!
//! Exposes clean helpers (`discover_pack_content_mods`, `prepare_modpack_session`)
//! that Wave 2 glue plugs into Horizon's engine hooks while strictly respecting
//! the read-only `game_dir` invariant.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use horizon_mmt::{HORIZON_MC_VERSION, HorizonMmtReport, MmtSnapshot, build_report, load_client_layer};
use horizon_mmt_aot::{
    AotPlan, ClientAotCompileReceipt, compile_jar_to_cached_object, plan_client_aot,
};
use horizon_mmt_assets::{
    BakeOutcome, JarRef, PackAssetCache, PackBakeStats, PerJarContentMod, mount_pack,
};
use horizon_mmt_net::{
    JarWireSurface, ModLoader, ModdedHandshake, ModdedRegistryRemap, RegistryEntry, RegistryKind,
    extract_wire_surface,
};
use horizon_mmt_runtime::{ShimResolutionReport, resolve_shims_from_jars};
use horizon_protocol::adapter::ServerVersion;
use horizon_protocol::payload_negotiation::{Flow as NetFlow, Phase as NetPhase};
use serde::Serialize;

use crate::cache::is_inside_or_equal;

/// Configuration for preparing a read-only modpack session.
#[derive(Debug, Clone)]
pub struct ModpackSessionConfig {
    /// Player's existing modpack directory (`mods/`, `saves/`, `config/`). Never mutated.
    pub game_dir: PathBuf,
    /// Managed cache directory strictly outside `game_dir`.
    pub cache_dir: PathBuf,
    /// Source Minecraft version of the modpack (e.g. `"1.21.1"`).
    pub mc_version: String,
    /// Source loader name (`"neoforge"`, `"fabric"`, `"forge"`, `"vanilla"`).
    pub loader: String,
    /// Optional explicit `modding-accelerator` root (defaults to live discovery).
    pub mmt_root: Option<PathBuf>,
    /// When true, compile cache-miss mod jars into content-addressed `.o` objects in `cache_dir`.
    pub compile_aot_objects: bool,
}

/// Serializable summary of a prepared modpack session for CLI/UI diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSummary {
    pub game_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub source_mc_version: String,
    pub target_mc_version: String,
    pub loader: String,
    pub mmt_fingerprint_short: String,
    pub content_mod_count: usize,
    pub total_blocks: usize,
    pub total_items: usize,
    pub total_recipes: usize,
    pub total_baked_blocks: usize,
    pub asset_cache_hit: bool,
    pub aot_total_jars: usize,
    pub aot_cache_hits: usize,
    pub aot_cache_misses: usize,
    pub aot_compiled_objects: usize,
    pub wire_surface_jars: usize,
    pub registered_channels: usize,
    pub remapped_blocks: usize,
    pub remapped_items: usize,
    pub resolved_shims: usize,
}

/// Prepared in-memory state for a running MC Client Hyper modpack session.
pub struct ModpackSession {
    pub config: ModpackSessionConfig,
    pub snapshot: MmtSnapshot,
    pub mmt_report: HorizonMmtReport,
    pub content_mods: Vec<PerJarContentMod>,
    pub asset_bake: BakeOutcome,
    pub aot_plan: AotPlan,
    pub aot_receipts: Vec<ClientAotCompileReceipt>,
    pub wire_surfaces: Vec<JarWireSurface>,
    pub handshake: ModdedHandshake,
    pub registry_remap: ModdedRegistryRemap,
    pub shim_report: ShimResolutionReport,
    pub summary: SessionSummary,
}

impl ModpackSession {
    pub fn asset_stats(&self) -> &PackBakeStats {
        &self.asset_bake.stats
    }
}

static ACTIVE_SESSION: OnceLock<Mutex<Option<Arc<ModpackSession>>>> = OnceLock::new();

fn active_slot() -> &'static Mutex<Option<Arc<ModpackSession>>> {
    ACTIVE_SESSION.get_or_init(|| Mutex::new(None))
}

/// Install a prepared modpack session so `HorizonMmtHost` attaches to it at runtime.
pub fn install_session(session: ModpackSession) -> Arc<ModpackSession> {
    let arc = Arc::new(session);
    let mut guard = active_slot().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Arc::clone(&arc));
    arc
}

/// Read the currently installed modpack session, if any.
pub fn active_session() -> Option<Arc<ModpackSession>> {
    active_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Return the serializable summary of the active modpack session, if installed.
pub fn active_session_summary() -> Option<SessionSummary> {
    active_session().map(|s| s.summary.clone())
}

/// Scan `pack_dir/mods/*.jar` read-only and return sorted `JarRef`s.
pub fn scan_pack_jars(pack_dir: &Path) -> Result<Vec<JarRef>, String> {
    let mods_dir = pack_dir.join("mods");
    if !mods_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut jar_paths = Vec::new();
    let entries =
        fs::read_dir(&mods_dir).map_err(|e| format!("read_dir {}: {e}", mods_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("entry {}: {e}", mods_dir.display()))?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        {
            jar_paths.push(path);
        }
    }
    jar_paths.sort();
    jar_paths.iter().map(|p| JarRef::from_path(p)).collect()
}

/// Discover and mount every jar under `pack_dir/mods/*.jar` as an independent
/// [`PerJarContentMod`] using the live `mmt-layer` snapshot (if available).
pub fn discover_pack_content_mods(pack_dir: &Path) -> Result<Vec<PerJarContentMod>, String> {
    let snapshot = load_client_layer(None).ok();
    discover_pack_content_mods_with(pack_dir, snapshot.as_ref(), "1.21.1")
}

/// Discover and mount every jar under `pack_dir/mods/*.jar` with an explicit
/// `MmtSnapshot` and `source_version`.
pub fn discover_pack_content_mods_with(
    pack_dir: &Path,
    snapshot: Option<&MmtSnapshot>,
    source_version: &str,
) -> Result<Vec<PerJarContentMod>, String> {
    let jars = scan_pack_jars(pack_dir)?;
    mount_pack(jars, snapshot, source_version)
}

/// Map a Minecraft version string onto `horizon-protocol`'s `ServerVersion`.
pub fn map_server_version(mc_version: &str) -> ServerVersion {
    match mc_version.trim() {
        "26.3" => ServerVersion::Current,
        "26.2" => ServerVersion::V26_2,
        "26.1" | "26.1.1" | "26.1.2" => ServerVersion::V26_1,
        "1.21.11" => ServerVersion::V1_21_11,
        "1.21.9" | "1.21.10" => ServerVersion::V1_21_10,
        "1.21.7" | "1.21.8" => ServerVersion::V1_21_8,
        "1.21.6" => ServerVersion::V1_21_6,
        "1.21.5" => ServerVersion::V1_21_5,
        "1.21.4" => ServerVersion::V1_21_4,
        "1.21.2" | "1.21.3" => ServerVersion::V1_21_3,
        "1.21" | "1.21.1" => ServerVersion::V1_21_1,
        "1.20.5" | "1.20.6" => ServerVersion::V1_20_6,
        "1.20.3" | "1.20.4" => ServerVersion::V1_20_3,
        "1.20.2" => ServerVersion::V1_20_2,
        _ => ServerVersion::V1_21_1,
    }
}

/// Map a loader name string onto `horizon-mmt-net`'s `ModLoader`.
pub fn map_mod_loader(loader: &str) -> ModLoader {
    let lower = loader.to_ascii_lowercase();
    if lower.contains("fabric") || lower.contains("quilt") {
        ModLoader::Fabric
    } else if lower.contains("neoforge") {
        ModLoader::NeoForge121
    } else {
        ModLoader::FmlLegacy
    }
}

/// Prepare a complete MC Client Hyper modpack session without ever writing
/// inside `config.game_dir`.
///
/// Wires:
/// 1. Live `MmtSnapshot` (`horizon-mmt`)
/// 2. Per-jar `PerJarContentMod` discovery (`horizon-mmt-assets`)
/// 3. Disk-backed asset bake cache (`horizon-mmt-assets::PackAssetCache`)
/// 4. Cached Cranelift AOT plan + optional `.o` compilation (`horizon-mmt-aot`)
/// 5. Modded wire-surface extraction, `ModdedHandshake`, and `ModdedRegistryRemap` (`horizon-mmt-net`)
/// 6. Structural jar shim resolution (`horizon-mmt-runtime`)
pub fn prepare_modpack_session(config: &ModpackSessionConfig) -> Result<ModpackSession, String> {
    if is_inside_or_equal(&config.cache_dir, &config.game_dir) {
        return Err(format!(
            "refusing to write managed cache inside game_dir: cache={} game_dir={}",
            config.cache_dir.display(),
            config.game_dir.display()
        ));
    }

    let snapshot = load_client_layer(config.mmt_root.as_deref())
        .map_err(|e| format!("load mmt-layer: {e}"))?;
    let mmt_report = build_report(&snapshot);

    // 1. Per-jar content mod discovery (strictly read-only on game_dir/mods).
    let jars = scan_pack_jars(&config.game_dir)?;
    let jar_paths: Vec<PathBuf> = jars.iter().map(|j| j.path.clone()).collect();
    let content_mods = mount_pack(jars, Some(&snapshot), &config.mc_version)?;

    // 2. Content-addressed asset bake cache under cache_dir/assets.
    let asset_cache_dir = config.cache_dir.join("assets");
    fs::create_dir_all(&asset_cache_dir)
        .map_err(|e| format!("create {}: {e}", asset_cache_dir.display()))?;
    let asset_cache = PackAssetCache::new(asset_cache_dir);
    let asset_bake = asset_cache.load_or_bake_pack(
        &snapshot,
        &config.game_dir,
        &config.mc_version,
        &config.loader,
    )?;

    // 3. Cached Cranelift AOT plan (+ optional object emission) under cache_dir/aot.
    let aot_cache_dir = config.cache_dir.join("aot");
    fs::create_dir_all(&aot_cache_dir)
        .map_err(|e| format!("create {}: {e}", aot_cache_dir.display()))?;
    let mods_dir = config.game_dir.join("mods");
    let aot_plan = plan_client_aot(
        &snapshot,
        &mods_dir,
        &aot_cache_dir,
        &config.mc_version,
        &config.loader,
    )?;
    let mut aot_receipts = Vec::new();
    if config.compile_aot_objects {
        for jar_path in &jar_paths {
            if let Ok(receipt) = compile_jar_to_cached_object(
                &snapshot,
                jar_path,
                &aot_cache_dir,
                &config.mc_version,
                &config.loader,
                64,
            ) {
                aot_receipts.push(receipt);
            }
        }
    }

    // 4. Modded network wire surface, handshake, and dynamic registry remap.
    let server_version = map_server_version(&config.mc_version);
    let mod_loader = map_mod_loader(&config.loader);
    let mut handshake = ModdedHandshake::new(mod_loader, server_version);
    let mut wire_surfaces = Vec::with_capacity(jar_paths.len());
    let mut registered_channels = 0usize;
    let mut seen_channels = BTreeSet::new();

    for jar_path in &jar_paths {
        if let Ok(surface) = extract_wire_surface(jar_path) {
            let candidate = format!("{}:sync", surface.namespace);
            if seen_channels.insert(candidate.clone())
                && handshake
                    .register_channel(
                        &candidate,
                        NetPhase::Play,
                        NetFlow::Bidirectional,
                        "1",
                        true,
                    )
                    .is_ok()
            {
                registered_channels += 1;
            }
            wire_surfaces.push(surface);
        }
    }

    let mut block_names = BTreeSet::new();
    let mut item_names = BTreeSet::new();
    let mut total_recipes = 0usize;
    let mut total_baked_blocks = 0usize;
    for content in &content_mods {
        block_names.extend(content.block_ids());
        item_names.extend(content.item_ids());
        total_recipes += content.recipes.len();
        total_baked_blocks += content.baked_blocks.len();
    }

    let base_remap = ModdedRegistryRemap::build(server_version, Vec::new())
        .map_err(|e| format!("init registry remap: {e}"))?;
    let block_base = base_remap.vanilla_count(RegistryKind::Block);
    let item_base = base_remap.vanilla_count(RegistryKind::Item);

    let mut entries = Vec::with_capacity(block_names.len() + item_names.len());
    for (idx, name) in block_names.iter().enumerate() {
        entries.push(RegistryEntry {
            kind: RegistryKind::Block,
            name: name.clone(),
            server_id: block_base + idx as i32,
        });
    }
    for (idx, name) in item_names.iter().enumerate() {
        entries.push(RegistryEntry {
            kind: RegistryKind::Item,
            name: name.clone(),
            server_id: item_base + idx as i32,
        });
    }
    let registry_remap = ModdedRegistryRemap::build(server_version, entries)
        .map_err(|e| format!("build registry remap: {e}"))?;

    // 5. Structural jar shim resolution for ClientHostAbi.
    let jar_path_refs: Vec<&Path> = jar_paths.iter().map(PathBuf::as_path).collect();
    let shim_report = resolve_shims_from_jars(&jar_path_refs)
        .map_err(|e| format!("resolve client shims: {e}"))?;

    let mmt_fingerprint_short = snapshot
        .fingerprint
        .sha256_hex
        .get(..16)
        .unwrap_or(&snapshot.fingerprint.sha256_hex)
        .to_string();

    let summary = SessionSummary {
        game_dir: config.game_dir.clone(),
        cache_dir: config.cache_dir.clone(),
        source_mc_version: config.mc_version.clone(),
        target_mc_version: HORIZON_MC_VERSION.to_string(),
        loader: config.loader.clone(),
        mmt_fingerprint_short,
        content_mod_count: content_mods.len(),
        total_blocks: block_names.len(),
        total_items: item_names.len(),
        total_recipes,
        total_baked_blocks,
        asset_cache_hit: asset_bake.stats.cache_hit,
        aot_total_jars: aot_plan.total_jars,
        aot_cache_hits: aot_plan.cache_hits,
        aot_cache_misses: aot_plan.cache_misses,
        aot_compiled_objects: aot_receipts.len(),
        wire_surface_jars: wire_surfaces.len(),
        registered_channels,
        remapped_blocks: block_names.len(),
        remapped_items: item_names.len(),
        resolved_shims: shim_report.resolved.len(),
    };

    Ok(ModpackSession {
        config: config.clone(),
        snapshot,
        mmt_report,
        content_mods,
        asset_bake,
        aot_plan,
        aot_receipts,
        wire_surfaces,
        handshake,
        registry_remap,
        shim_report,
        summary,
    })
}
