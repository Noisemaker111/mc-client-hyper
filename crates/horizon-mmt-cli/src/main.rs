//! MC Client Hyper CLI integrated directly inside Horizon (`horizon-rust/horizon`).
//!
//! Ingests live upstream `modding-accelerator` (`mmt-layer`), bakes modpack assets once
//! into a content-addressed cache, and validates every staged `horizon-mod.toml` through
//! Horizon's own `horizon_mod_package::Manifest::parse` parser.

mod launcher_shim;

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use horizon_mmt::{HORIZON_MC_VERSION, MmtSnapshot, build_report, load_client_layer};
use horizon_mmt_aot::{AotPlan, plan_client_aot};
use horizon_mmt_assets::{BakedPackBundle, PackAssetCache, PackBakeStats};
use horizon_mod_package::manifest::{API as HORIZON_API, MANIFEST as HORIZON_MANIFEST, Manifest};
use launcher_shim::{looks_like_launcher_invocation, parse_launcher_args};
use serde::Serialize;

const RESERVED_NAMESPACES: [&str; 3] = ["minecraft", "c", "horizon"];

#[derive(Serialize)]
struct PackBakeCliOutput {
    assets: PackBakeStats,
    aot_total_jars: usize,
    aot_cache_hits: usize,
    aot_cache_misses: usize,
    horizon_mc_version: String,
    mmt_route_hops_to_horizon: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StagedHmodReport {
    pub mod_id: String,
    pub stage_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub bridge_plan_path: PathBuf,
    pub horizon_api: String,
    pub parsed_by_horizon: bool,
    pub source_mc_version: String,
    pub horizon_target_mc: String,
    pub mmt_route_hops: usize,
    pub mmt_fingerprint_short: String,
    pub namespaces: Vec<String>,
    pub baked_models: usize,
    pub recipe_count: usize,
    pub aot_total_jars: usize,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || matches!(args[1].as_str(), "-h" | "--help" | "help") {
        print_help();
        return ExitCode::SUCCESS;
    }

    let json_mode = args.iter().any(|a| a == "--json");
    if looks_like_launcher_invocation(&args[1..]) {
        return run_dropin_launcher_shim(&args[1..], json_mode);
    }

    match args[1].as_str() {
        "mmt-info" => run_mmt_info(json_mode),
        "bake-pack" => run_bake_pack(&args[2..], json_mode),
        "emit-hmod" => run_emit_hmod(&args[2..], json_mode),
        "dropin-inspect" => run_dropin_launcher_shim(&args[2..], json_mode),
        other => {
            eprintln!("unknown subcommand '{other}'. Run `mcclient-hyper --help`.");
            ExitCode::from(2)
        }
    }
}

fn run_dropin_launcher_shim(args: &[String], json_mode: bool) -> ExitCode {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let inst = parse_launcher_args(args, &cwd);
    let snap = match load_client_layer(None) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load upstream mmt-layer: {e}");
            return ExitCode::from(1);
        }
    };
    let cache_root = inst.game_dir.join(".mc-client-hyper-cache");
    let asset_cache = PackAssetCache::new(cache_root.join("assets"));
    let baked = match asset_cache.load_or_bake_pack(
        &snap,
        &inst.game_dir,
        &inst.inferred_mc_version,
        &inst.inferred_loader,
    ) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("drop-in bake failed: {e}");
            return ExitCode::from(1);
        }
    };
    let aot = match plan_client_aot(
        &snap,
        &inst.game_dir.join("mods"),
        &cache_root.join("aot"),
        &inst.inferred_mc_version,
        &inst.inferred_loader,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("drop-in aot plan failed: {e}");
            return ExitCode::from(1);
        }
    };
    let pack_name = inst
        .game_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("dropin_pack");
    let staged = match stage_and_validate_hmod(
        &snap,
        pack_name,
        &baked.bundle,
        &aot,
        &cache_root.join("hmod"),
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("drop-in hmod stage failed: {e}");
            return ExitCode::from(1);
        }
    };

    #[derive(Serialize)]
    struct DropinOutput {
        instance: launcher_shim::DetectedInstance,
        assets: PackBakeStats,
        staged: StagedHmodReport,
    }
    let out = DropinOutput {
        instance: inst,
        assets: baked.stats,
        staged,
    };
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!(
            "dropin [{} / {} {}] -> Horizon {} ({} hops) | bake={} | jars={} | hmod={} (verified={})",
            out.instance.launcher_source,
            out.instance.inferred_loader,
            out.instance.inferred_mc_version,
            out.staged.horizon_target_mc,
            out.staged.mmt_route_hops,
            if out.assets.cache_hit { "WARM HIT" } else { "COLD BAKE" },
            out.staged.aot_total_jars,
            out.staged.mod_id,
            out.staged.parsed_by_horizon
        );
    }
    ExitCode::SUCCESS
}

fn print_help() {
    println!(
        "mcclient-hyper — Horizon (LGPL-3.0) + MMT integrated client mod layer\n\n\
         Subcommands:\n  \
           mmt-info [--json]                                                   Inspect live upstream modding-accelerator layer\n  \
           bake-pack --pack <dir> --cache <dir> --mc <v> --loader <l> [--json] Read-only pack asset bake + AOT plan\n  \
           emit-hmod --pack <dir> --cache <dir> --out <dir> --name <n> --mc <v> --loader <l> [--json]\n                                                                       Stage & validate Horizon api 0.2 .hmod via horizon-mod-package"
    );
}

fn run_mmt_info(json_mode: bool) -> ExitCode {
    let snap = match load_client_layer(None) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load upstream mmt-layer: {e}");
            return ExitCode::from(1);
        }
    };
    let report = build_report(&snap);
    if json_mode {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        println!(
            "MMT root: {} | fingerprint: {} ({} files) | Horizon {} ({} hops from 1.21.1)\n\
             Versions: {} indexed ({} steps) | Loader rules: {} | Fix rules: {} | Perf patterns: {} | Client render/HUD recipes: {}",
            report.mmt_root,
            &report.fingerprint_sha256[..16],
            report.hashed_files,
            report.horizon_mc_version,
            report.route_hops_from_1_21_1,
            report.indexed_versions,
            report.change_steps,
            report.loader_rules,
            report.fix_rules,
            report.perf_patterns,
            report.client_structural_recipes.join(", ")
        );
    }
    ExitCode::SUCCESS
}

fn run_bake_pack(args: &[String], json_mode: bool) -> ExitCode {
    let mut pack: Option<PathBuf> = None;
    let mut cache: Option<PathBuf> = None;
    let mut mc = String::from("1.21.1");
    let mut loader = String::from("neoforge");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pack" if i + 1 < args.len() => {
                pack = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--cache" if i + 1 < args.len() => {
                cache = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--mc" if i + 1 < args.len() => {
                mc = args[i + 1].clone();
                i += 2;
            }
            "--loader" if i + 1 < args.len() => {
                loader = args[i + 1].clone();
                i += 2;
            }
            "--json" => i += 1,
            other => {
                eprintln!("unknown flag '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let (Some(pack_dir), Some(cache_dir)) = (pack, cache) else {
        eprintln!("--pack <dir> and --cache <dir> are required");
        return ExitCode::from(2);
    };

    let snap = match load_client_layer(None) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load upstream mmt-layer: {e}");
            return ExitCode::from(1);
        }
    };

    let route_hops = match snap.changes.route(&mc, HORIZON_MC_VERSION) {
        Ok(r) => r.len(),
        Err(e) => {
            eprintln!("MMT route {mc} -> {HORIZON_MC_VERSION} failed: {e}");
            return ExitCode::from(1);
        }
    };

    let asset_cache = PackAssetCache::new(cache_dir.join("assets"));
    let outcome = match asset_cache.load_or_bake_pack(&snap, &pack_dir, &mc, &loader) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("asset bake failed: {e}");
            return ExitCode::from(1);
        }
    };

    let aot = match plan_client_aot(
        &snap,
        &pack_dir.join("mods"),
        &cache_dir.join("aot"),
        &mc,
        &loader,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("aot plan failed: {e}");
            return ExitCode::from(1);
        }
    };

    let out = PackBakeCliOutput {
        assets: outcome.stats,
        aot_total_jars: aot.total_jars,
        aot_cache_hits: aot.cache_hits,
        aot_cache_misses: aot.cache_misses,
        horizon_mc_version: HORIZON_MC_VERSION.to_string(),
        mmt_route_hops_to_horizon: route_hops,
    };

    if json_mode {
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!(
            "bake-pack [{}] key={} mmt={} route={mc}->{}({} hops) jars={} models={} quads={} atlas={}x{} recipes={} elapsed={}us",
            if out.assets.cache_hit { "WARM HIT" } else { "COLD BAKE" },
            out.assets.cache_key_short,
            out.assets.mmt_fingerprint_short,
            out.horizon_mc_version,
            out.mmt_route_hops_to_horizon,
            out.assets.mod_jar_count,
            out.assets.baked_models,
            out.assets.baked_quads,
            out.assets.atlas_width,
            out.assets.atlas_height,
            out.assets.recipe_count,
            out.assets.elapsed_us,
        );
    }
    ExitCode::SUCCESS
}

fn run_emit_hmod(args: &[String], json_mode: bool) -> ExitCode {
    let mut pack: Option<PathBuf> = None;
    let mut cache: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut name = String::from("mmt_modpack");
    let mut mc = String::from("1.21.1");
    let mut loader = String::from("neoforge");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pack" if i + 1 < args.len() => {
                pack = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--cache" if i + 1 < args.len() => {
                cache = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--out" if i + 1 < args.len() => {
                out_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--name" if i + 1 < args.len() => {
                name = args[i + 1].clone();
                i += 2;
            }
            "--mc" if i + 1 < args.len() => {
                mc = args[i + 1].clone();
                i += 2;
            }
            "--loader" if i + 1 < args.len() => {
                loader = args[i + 1].clone();
                i += 2;
            }
            "--json" => i += 1,
            other => {
                eprintln!("unknown flag '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let (Some(pack_dir), Some(cache_dir), Some(stage_root)) = (pack, cache, out_dir) else {
        eprintln!("--pack <dir>, --cache <dir>, and --out <dir> are required");
        return ExitCode::from(2);
    };

    let snap = match load_client_layer(None) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to load upstream mmt-layer: {e}");
            return ExitCode::from(1);
        }
    };

    let asset_cache = PackAssetCache::new(cache_dir.join("assets"));
    let baked = match asset_cache.load_or_bake_pack(&snap, &pack_dir, &mc, &loader) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("asset bake failed: {e}");
            return ExitCode::from(1);
        }
    };

    let aot = match plan_client_aot(
        &snap,
        &pack_dir.join("mods"),
        &cache_dir.join("aot"),
        &mc,
        &loader,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("aot plan failed: {e}");
            return ExitCode::from(1);
        }
    };

    let report = match stage_and_validate_hmod(&snap, &name, &baked.bundle, &aot, &stage_root) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("emit-hmod failed: {e}");
            return ExitCode::from(1);
        }
    };

    if json_mode {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        println!(
            "emit-hmod [HORIZON-VERIFIED] id={} api={} route={}->{}({} hops) models={} recipes={} jars={} manifest={}",
            report.mod_id,
            report.horizon_api,
            report.source_mc_version,
            report.horizon_target_mc,
            report.mmt_route_hops,
            report.baked_models,
            report.recipe_count,
            report.aot_total_jars,
            report.manifest_path.display()
        );
    }
    ExitCode::SUCCESS
}

pub fn sanitize_mod_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '_' {
            out.push(lower);
        } else if ch == '-' || ch == ' ' || ch == '.' {
            out.push('_');
        }
        if out.len() == 64 {
            break;
        }
    }
    while out.starts_with('_') {
        out.remove(0);
    }
    if out.is_empty() || RESERVED_NAMESPACES.contains(&out.as_str()) {
        out = format!("mmt_pack_{out}");
        out.truncate(64);
    }
    out
}

fn is_valid_ns(ns: &str) -> bool {
    !ns.is_empty()
        && ns.len() <= 64
        && !RESERVED_NAMESPACES.contains(&ns)
        && ns
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Emit `horizon-mod.toml` and immediately parse/verify it with Horizon's OWN
/// `horizon_mod_package::Manifest::parse` implementation.
pub fn stage_and_validate_hmod(
    snapshot: &MmtSnapshot,
    pack_name: &str,
    bundle: &BakedPackBundle,
    aot: &AotPlan,
    out_root: &Path,
) -> Result<StagedHmodReport, String> {
    let mod_id = sanitize_mod_id(pack_name);
    let mut ns_set: BTreeSet<String> = BTreeSet::new();
    for m in &bundle.models {
        if let Some((ns, _)) = m.id.split_once(':')
            && ns != mod_id
            && is_valid_ns(ns)
        {
            ns_set.insert(ns.to_string());
        }
    }
    let namespaces: Vec<String> = ns_set.into_iter().collect();

    let route = snapshot
        .changes
        .route(&bundle.mc_version, HORIZON_MC_VERSION)
        .map_err(|e| format!("MMT route {} -> {} failed: {e}", bundle.mc_version, HORIZON_MC_VERSION))?;

    let mut toml_text = String::new();
    toml_text.push_str(&format!("id = \"{}\"\n", mod_id));
    toml_text.push_str(&format!("name = \"{} (MMT)\"\n", pack_name.replace('"', "")));
    toml_text.push_str("version = \"0.1.0\"\n");
    toml_text.push_str(&format!(
        "description = \"Staged by MC Client Hyper from {} ({}) via MMT {}\"\n",
        bundle.mc_version,
        bundle.loader,
        &snapshot.fingerprint.sha256_hex[..16]
    ));
    toml_text.push_str("authors = [\"mc-client-hyper\"]\n");
    toml_text.push_str("license = \"LGPL-3.0-or-later\"\n");
    toml_text.push_str(&format!("api = \"{}\"\n", HORIZON_API));
    toml_text.push_str("capabilities = [\"registries\"]\n");
    if !namespaces.is_empty() {
        let quoted: Vec<String> = namespaces.iter().map(|n| format!("\"{n}\"")).collect();
        toml_text.push_str(&format!("namespaces = [{}]\n", quoted.join(", ")));
    }

    // Real Horizon validation: parse through upstream `horizon-mod-package` itself!
    let parsed = Manifest::parse(&toml_text)
        .map_err(|e| format!("horizon-mod-package rejected generated manifest: {e}"))?;
    if parsed.id != mod_id || parsed.api != HORIZON_API {
        return Err("horizon-mod-package parsed mismatched id or api".into());
    }

    let stage_dir = out_root.join(format!("{mod_id}-{}", &bundle.cache_key[..12]));
    fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("create_dir_all {}: {e}", stage_dir.display()))?;
    let manifest_path = stage_dir.join(HORIZON_MANIFEST);
    fs::write(&manifest_path, &toml_text)
        .map_err(|e| format!("write {}: {e}", manifest_path.display()))?;

    let report = StagedHmodReport {
        mod_id,
        stage_dir: stage_dir.clone(),
        manifest_path,
        bridge_plan_path: stage_dir.join("mmt-bridge-plan.json"),
        horizon_api: HORIZON_API.to_string(),
        parsed_by_horizon: true,
        source_mc_version: bundle.mc_version.clone(),
        horizon_target_mc: HORIZON_MC_VERSION.to_string(),
        mmt_route_hops: route.len(),
        mmt_fingerprint_short: snapshot.fingerprint.sha256_hex[..16].to_string(),
        namespaces,
        baked_models: bundle.models.len(),
        recipe_count: bundle.recipes.len(),
        aot_total_jars: aot.total_jars,
    };

    let plan_json = serde_json::to_string_pretty(&report)
        .map_err(|e| format!("serialize bridge plan: {e}"))?;
    fs::write(&report.bridge_plan_path, plan_json)
        .map_err(|e| format!("write {}: {e}", report.bridge_plan_path.display()))?;

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_horizon_manifest_parser_accepts_staged_hmod() {
        let base = std::env::temp_dir().join(format!("horizon-mmt-cli-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let pack = base.join("pack");
        let cache = base.join("cache");
        let staged = base.join("staged");
        fs::create_dir_all(pack.join("mods")).unwrap();
        fs::create_dir_all(pack.join("assets/minecraft/models/block")).unwrap();
        fs::create_dir_all(pack.join("assets/demo_mod/models/block")).unwrap();
        fs::write(pack.join("mods/demo_mod.jar"), b"demo-jar").unwrap();
        fs::write(
            pack.join("assets/minecraft/models/block/cube_all.json"),
            r##"{"elements":[{"from":[0,0,0],"to":[16,16,16],"faces":{"up":{"texture":"#all"}}}]}"##,
        )
        .unwrap();
        fs::write(
            pack.join("assets/demo_mod/models/block/pipe.json"),
            r#"{"parent":"minecraft:block/cube_all","textures":{"all":"demo_mod:block/pipe"}}"#,
        )
        .unwrap();

        let snap = load_client_layer(None).unwrap();
        let assets = PackAssetCache::new(cache.join("assets"));
        let baked = assets.load_or_bake_pack(&snap, &pack, "1.21.1", "neoforge").unwrap();
        let aot = plan_client_aot(&snap, &pack.join("mods"), &cache.join("aot"), "1.21.1", "neoforge").unwrap();

        let report = stage_and_validate_hmod(&snap, "ATM10-Demo", &baked.bundle, &aot, &staged).unwrap();
        assert!(report.parsed_by_horizon);
        assert_eq!(report.horizon_api, HORIZON_API);
        assert!(report.mmt_route_hops >= 10);

        // Also prove Horizon's `Manifest::read_file` parses the staged manifest on disk!
        let on_disk = Manifest::read_file(&report.manifest_path)
            .expect("Horizon Manifest::read_file on staged manifest");
        assert_eq!(on_disk.id, report.mod_id);
        assert_eq!(on_disk.namespaces, vec!["demo_mod".to_string()]);

        let _ = fs::remove_dir_all(&base);
    }
}
