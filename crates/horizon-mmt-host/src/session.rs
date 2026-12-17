//! Modpack session preparation: the clean glue surface Wave 2 plugs into
//! Horizon's engine hooks.
//!
//! [`prepare_modpack_session`] runs the whole read-only pipeline for one
//! player pack: load the live `MmtSnapshot`, bake pack assets into the
//! managed cache, plan cached AOT compilation per jar, mount one
//! `PerJarContentMod` per jar, extract each jar's wire surface into a
//! modded-handshake channel table, and seed the dynamic registry remap
//! from discovered content. Nothing is ever written inside `game_dir`;
//! every artifact lands under the caller-supplied managed `cache_root`
//! (which must also be outside `game_dir`).
//!
//! AOT *compilation* stays a separate explicit step
//! ([`ModpackSession::compile_aot`]) so a cold first launch never blocks
//! on Cranelift before the window opens; the session carries the plan.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use horizon_mmt::{
    HORIZON_MC_VERSION, HorizonMmtReport, MmtSnapshot, build_report, load_client_layer,
};
use horizon_mmt_aot::{
    AotPlan, ClientAotCompileReceipt, compile_jar_to_cached_object, plan_client_aot,
};
use horizon_mmt_assets::{BakeOutcome, JarRef, PackAssetCache, PerJarContentMod, mount_pack};
use horizon_mmt_net::{
    JarWireSurface, ModLoader, ModdedHandshake, ModdedRegistryRemap, RegistryEntry, RegistryKind,
    extract_wire_surface,
};
use horizon_protocol::adapter::ServerVersion;
use serde::Serialize;

use crate::launch::{extract_version_token, is_inside_or_equal};

/// Serializable digest of a prepared session, for overlays, logs, and the
/// `--inspect-launch` report. (The session itself holds non-`Serialize`
/// per-jar content mods, so this is the inspectable projection.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSummary {
    pub game_dir: PathBuf,
    pub cache_root: PathBuf,
    pub mc_version: String,
    pub loader: String,
    pub target_mc_version: String,
    pub mmt_route_hops: usize,
    pub mmt_fingerprint_short: String,
    pub bake_cache_hit: bool,
    pub bake_cache_key_short: String,
    pub baked_models: usize,
    pub recipe_count: usize,
    pub aot_total_jars: usize,
    pub aot_cache_hits: usize,
    pub aot_cache_misses: usize,
    pub content_jars: usize,
    pub total_blocks: usize,
    pub total_items: usize,
    pub wire_channels_registered: usize,
    pub remap_entries: usize,
}

/// Outcome of an explicit AOT compilation pass over a prepared session:
/// every planned unit either compiled (or hit the cache) or failed with a
/// named reason; one bad jar never hides the other receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AotCompileOutcome {
    pub receipts: Vec<ClientAotCompileReceipt>,
    pub failures: Vec<String>,
}

/// One prepared modpack session. See the module docs for the pipeline.
pub struct ModpackSession {
    pub snapshot: MmtSnapshot,
    pub report: HorizonMmtReport,
    pub game_dir: PathBuf,
    pub cache_root: PathBuf,
    pub mc_version: String,
    pub loader: String,
    pub bake: BakeOutcome,
    pub aot_plan: AotPlan,
    /// One per source jar, never merged (see `horizon-mmt-assets`).
    pub content_mods: Vec<PerJarContentMod>,
    pub wire_surfaces: Vec<JarWireSurface>,
    /// Handshake with every discovered wire channel pre-registered.
    pub handshake: ModdedHandshake,
    /// Registry remap seeded from discovered content. Server ids are
    /// sequential placeholders above the vanilla range until a real
    /// synced-registry announcement replaces them (Wave 2 glue); the
    /// local allocation order is already the deterministic server-id order.
    pub remap: ModdedRegistryRemap,
}

impl ModpackSession {
    pub fn summary(&self) -> SessionSummary {
        let (total_blocks, total_items) = self
            .content_mods
            .iter()
            .fold((0usize, 0usize), |(b, i), m| {
                (b + m.block_ids().len(), i + m.item_ids().len())
            });
        SessionSummary {
            game_dir: self.game_dir.clone(),
            cache_root: self.cache_root.clone(),
            mc_version: self.mc_version.clone(),
            loader: self.loader.clone(),
            target_mc_version: HORIZON_MC_VERSION.to_string(),
            mmt_route_hops: self
                .snapshot
                .changes
                .route(&self.mc_version, HORIZON_MC_VERSION)
                .map(|r| r.len())
                .unwrap_or(0),
            mmt_fingerprint_short: self.snapshot.fingerprint.sha256_hex[..16].to_string(),
            bake_cache_hit: self.bake.stats.cache_hit,
            bake_cache_key_short: self.bake.stats.cache_key_short.clone(),
            baked_models: self.bake.stats.baked_models,
            recipe_count: self.bake.stats.recipe_count,
            aot_total_jars: self.aot_plan.total_jars,
            aot_cache_hits: self.aot_plan.cache_hits,
            aot_cache_misses: self.aot_plan.cache_misses,
            content_jars: self.content_mods.len(),
            total_blocks,
            total_items,
            wire_channels_registered: self.handshake.channels().count(),
            remap_entries: self.remap.len(),
        }
    }

    /// Explicitly compile every planned jar to its cached native object
    /// (Cranelift, keyed by `(jar_sha256, mmt_fingerprint, mc, loader)`).
    /// Objects land under `<cache_root>/aot/`; `game_dir` is only read.
    pub fn compile_aot(&self, max_methods_per_jar: usize) -> AotCompileOutcome {
        let aot_dir = self.cache_root.join("aot");
        let mods_dir = self.game_dir.join("mods");
        let mut outcome = AotCompileOutcome {
            receipts: Vec::new(),
            failures: Vec::new(),
        };
        for unit in &self.aot_plan.units {
            let jar_path = mods_dir.join(&unit.jar_name);
            match compile_jar_to_cached_object(
                &self.snapshot,
                &jar_path,
                &aot_dir,
                &self.mc_version,
                &self.loader,
                max_methods_per_jar,
            ) {
                Ok(receipt) => outcome.receipts.push(receipt),
                Err(e) => outcome.failures.push(format!("{}: {e}", unit.jar_name)),
            }
        }
        outcome
    }
}

/// Prepare a modpack session, loading the live upstream MMT layer.
pub fn prepare_modpack_session(
    game_dir: &Path,
    cache_root: &Path,
    mc_version: &str,
    loader: &str,
) -> Result<ModpackSession, String> {
    let snapshot = load_client_layer(None).map_err(|e| format!("load live mmt-layer: {e}"))?;
    prepare_modpack_session_with_snapshot(&snapshot, game_dir, cache_root, mc_version, loader)
}

/// Prepare a modpack session against an already-loaded snapshot.
///
/// Fails (writing nothing) when `game_dir` is not a directory or when
/// `cache_root` is inside `game_dir` — the managed cache must stay
/// outside the player's pack.
pub fn prepare_modpack_session_with_snapshot(
    snapshot: &MmtSnapshot,
    game_dir: &Path,
    cache_root: &Path,
    mc_version: &str,
    loader: &str,
) -> Result<ModpackSession, String> {
    if !game_dir.is_dir() {
        return Err(format!(
            "game_dir does not exist or is not a directory: {}",
            game_dir.display()
        ));
    }
    if is_inside_or_equal(cache_root, game_dir) {
        return Err(format!(
            "cache_root {} is inside game_dir {}; managed cache must stay outside the pack",
            cache_root.display(),
            game_dir.display()
        ));
    }

    let bake = PackAssetCache::new(cache_root.join("assets"))
        .load_or_bake_pack(snapshot, game_dir, mc_version, loader)?;
    let aot_plan = plan_client_aot(
        snapshot,
        &game_dir.join("mods"),
        &cache_root.join("aot"),
        mc_version,
        loader,
    )?;
    let content_mods = discover_pack_content_mods_with_snapshot(snapshot, game_dir, mc_version)?;

    let mut handshake =
        ModdedHandshake::new(mod_loader_for(loader), server_version_for_mc(mc_version));
    let mut wire_surfaces = Vec::with_capacity(content_mods.len());
    for m in &content_mods {
        let surface = extract_wire_surface(&m.jar.path)
            .map_err(|e| format!("wire surface {}: {e}", m.jar.path.display()))?;
        handshake
            .register_from_surface(&surface)
            .map_err(|e| format!("handshake channels {}: {e}", m.jar.file_name))?;
        wire_surfaces.push(surface);
    }

    let remap = seed_remap_from_content(&content_mods, server_version_for_mc(mc_version))?;

    Ok(ModpackSession {
        snapshot: snapshot.clone(),
        report: build_report(snapshot),
        game_dir: game_dir.to_path_buf(),
        cache_root: cache_root.to_path_buf(),
        mc_version: mc_version.to_string(),
        loader: loader.to_string(),
        bake,
        aot_plan,
        content_mods,
        wire_surfaces,
        handshake,
        remap,
    })
}

/// Discover per-jar content mods for a pack directory: one
/// [`PerJarContentMod`] per `mods/*.jar`, mounted read-only against the
/// live MMT snapshot it loads itself. Each jar's source Minecraft version
/// is inferred from its file name (the stock launcher naming carries it),
/// falling back to `1.21.1`.
pub fn discover_pack_content_mods(pack_dir: &Path) -> Result<Vec<PerJarContentMod>, String> {
    let snapshot = load_client_layer(None).map_err(|e| format!("load live mmt-layer: {e}"))?;
    let jars = list_pack_jars(pack_dir)?;
    let mut mods = Vec::with_capacity(jars.len());
    for jar in jars {
        let source = extract_version_token(&jar.file_name).unwrap_or_else(|| "1.21.1".to_string());
        mods.push(PerJarContentMod::mount(jar, Some(&snapshot), &source)?);
    }
    Ok(mods)
}

/// [`discover_pack_content_mods`] against an already-loaded snapshot and an
/// explicit pack source version (the version the session was prepared for).
pub fn discover_pack_content_mods_with_snapshot(
    snapshot: &MmtSnapshot,
    pack_dir: &Path,
    source_version: &str,
) -> Result<Vec<PerJarContentMod>, String> {
    mount_pack(list_pack_jars(pack_dir)?, Some(snapshot), source_version)
}

fn list_pack_jars(pack_dir: &Path) -> Result<Vec<JarRef>, String> {
    let mods_dir = pack_dir.join("mods");
    if !mods_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let entries =
        fs::read_dir(&mods_dir).map_err(|e| format!("read_dir {}: {e}", mods_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("entry {}: {e}", mods_dir.display()))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jar") {
            paths.push(path);
        }
    }
    paths.sort();
    paths.iter().map(|p| JarRef::from_path(p)).collect()
}

/// Seed the dynamic registry remap from discovered content: block and item
/// ids (deduplicated, name-sorted) get sequential server ids above the
/// vanilla range, so local allocation is deterministic per kind.
fn seed_remap_from_content(
    content_mods: &[PerJarContentMod],
    server_version: ServerVersion,
) -> Result<ModdedRegistryRemap, String> {
    let mut blocks: BTreeSet<String> = BTreeSet::new();
    let mut items: BTreeSet<String> = BTreeSet::new();
    for m in content_mods {
        blocks.extend(m.block_ids());
        items.extend(m.item_ids());
    }
    // Placeholder server ids start well above any vanilla count; Wave 2
    // glue replaces these with the ids a real server announces.
    const SERVER_ID_BASE: i32 = 100_000;
    let mut entries: Vec<RegistryEntry> = Vec::new();
    for (kind, ids) in [(RegistryKind::Block, &blocks), (RegistryKind::Item, &items)] {
        for (idx, id) in ids.iter().enumerate() {
            entries.push(RegistryEntry {
                kind,
                name: id.clone(),
                server_id: SERVER_ID_BASE + idx as i32,
            });
        }
    }
    ModdedRegistryRemap::build(server_version, entries)
        .map_err(|e| format!("seed registry remap: {e}"))
}

fn mod_loader_for(loader: &str) -> ModLoader {
    let lower = loader.to_ascii_lowercase();
    if lower.contains("fabric") || lower.contains("quilt") {
        ModLoader::Fabric
    } else if lower.contains("forge") && !lower.contains("neoforge") {
        ModLoader::FmlLegacy
    } else {
        ModLoader::NeoForge121
    }
}

/// Map a pack Minecraft version onto the protocol version Horizon speaks
/// for it. Exact hits win; `1.21.x` packs share the 1.21.1 protocol where
/// no dedicated entry exists, and anything else rides `Current`.
fn server_version_for_mc(mc_version: &str) -> ServerVersion {
    if let Some(v) = ServerVersion::ALL
        .into_iter()
        .find(|v| v.name() == mc_version)
    {
        return v;
    }
    if mc_version.starts_with("1.21.") {
        ServerVersion::V1_21_1
    } else if mc_version == HORIZON_MC_VERSION {
        ServerVersion::Current
    } else {
        ServerVersion::Current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// Wraps entries in a valid stored (method=0) ZIP/JAR archive.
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
            zip.extend_from_slice(&0u16.to_le_bytes()); // method = store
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
            central.extend_from_slice(&size.to_le_bytes());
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

    fn synthetic_jar_bytes() -> Vec<u8> {
        build_stored_jar(&[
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
        ])
    }

    fn snapshot_tree(root: &Path) -> Vec<(String, Vec<u8>)> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    out.push((rel, fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn prepare_session_end_to_end_without_mutating_game_dir() {
        let base = std::env::temp_dir().join(format!(
            "horizon-mmt-host-session-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("instance");
        let cache_root = base.join("managed-cache");
        fs::create_dir_all(game_dir.join("mods")).unwrap();
        fs::create_dir_all(game_dir.join("config")).unwrap();
        fs::write(
            game_dir.join("mods/synth-neoforge-1.21.1-1.0.jar"),
            synthetic_jar_bytes(),
        )
        .unwrap();
        fs::write(game_dir.join("options.txt"), b"fov:90\n").unwrap();
        fs::write(game_dir.join("config/synth.toml"), b"enabled=true\n").unwrap();
        let before = snapshot_tree(&game_dir);

        // A cache root inside the pack must be refused before anything runs.
        assert!(
            prepare_modpack_session(&game_dir, &game_dir.join("sneaky"), "1.21.1", "neoforge")
                .is_err()
        );

        let session = prepare_modpack_session(&game_dir, &cache_root, "1.21.1", "neoforge")
            .expect("prepare session");
        let summary = session.summary();
        assert_eq!(summary.content_jars, 1);
        assert_eq!(summary.total_blocks, 1);
        assert_eq!(summary.total_items, 2, "{summary:?}");
        assert_eq!(summary.aot_total_jars, 1);
        assert_eq!(summary.aot_cache_misses, 1);
        assert!(!summary.bake_cache_hit);
        assert!(summary.mmt_route_hops > 0, "{summary:?}");
        assert_eq!(session.content_mods[0].info.mod_id, "synth");
        assert_eq!(session.content_mods[0].block_ids(), ["synth:widget"]);
        // Remap seeded from content: 1 block + 2 items, deterministically.
        assert_eq!(summary.remap_entries, 3);
        assert!(
            session
                .remap
                .local_id_of(RegistryKind::Block, "synth:widget")
                .is_ok()
        );
        assert!(
            session
                .remap
                .local_id_of(RegistryKind::Item, "synth:gem")
                .is_ok()
        );

        // Second prepare: asset bake is a warm hit, pack still untouched.
        let warm = prepare_modpack_session(&game_dir, &cache_root, "1.21.1", "neoforge").unwrap();
        assert!(warm.bake.stats.cache_hit, "warm bake expected");
        assert_eq!(
            snapshot_tree(&game_dir),
            before,
            "game_dir must be unmutated"
        );

        // Standalone discovery helper agrees.
        let discovered = discover_pack_content_mods(&game_dir).expect("discover");
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].block_ids(), ["synth:widget"]);

        let _ = fs::remove_dir_all(&base);
        let _ = std::io::stdout().flush();
    }

    #[test]
    fn server_version_mapping_matches_protocol_names() {
        assert_eq!(server_version_for_mc("1.21.1"), ServerVersion::V1_21_1);
        assert_eq!(
            server_version_for_mc(HORIZON_MC_VERSION),
            ServerVersion::Current
        );
        assert_eq!(mod_loader_for("neoforge-21.1.172"), ModLoader::NeoForge121);
        assert_eq!(mod_loader_for("fabric-loader"), ModLoader::Fabric);
        assert_eq!(mod_loader_for("forge-47"), ModLoader::FmlLegacy);
    }
}
