//! Direct ingestion of `modding-accelerator/crates/mmt-layer` inside Horizon (MC Client Hyper).
//!
//! Because `mc-hyper` (server) and `mc-client-hyper` (this Horizon fork) both depend directly
//! on `mmt-layer`, updating version maps, loader rules, port fixes, client render/HUD recipes,
//! or performance patterns in `modding-accelerator` immediately updates both runtimes.

use std::path::Path;

use serde::Serialize;

pub use mmt_layer::{
    LayerFingerprint, MmtError, MmtRoot, MmtSnapshot, MmtSummary, RuntimeSide, StepEdge,
    StructuralRecipe, hash_file_sha256, sha256,
};

/// Minecraft version natively implemented by this Horizon engine build.
pub const HORIZON_MC_VERSION: &str = "26.3";

#[derive(Debug, Clone, Serialize)]
pub struct HorizonMmtReport {
    pub mmt_root: String,
    pub horizon_mc_version: String,
    pub fingerprint_sha256: String,
    pub hashed_files: usize,
    pub indexed_versions: usize,
    pub change_steps: usize,
    pub loader_rules: usize,
    pub fix_rules: usize,
    pub active_renames: usize,
    pub client_structural_recipes: Vec<String>,
    pub perf_patterns: usize,
    pub pack_fixes: usize,
    pub route_hops_from_1_21_1: usize,
}

/// Load the live upstream `modding-accelerator` layer configured for client execution.
pub fn load_client_layer(explicit_mmt_root: Option<&Path>) -> Result<MmtSnapshot, MmtError> {
    let root = MmtRoot::discover(explicit_mmt_root)?;
    MmtSnapshot::load(root, RuntimeSide::Client)
}

pub fn build_report(snapshot: &MmtSnapshot) -> HorizonMmtReport {
    let summary = snapshot.summary();
    let client_recipes = snapshot
        .knowledge
        .client_structural_recipes()
        .into_iter()
        .map(|r| r.id.clone())
        .collect();
    let route_hops_from_1_21_1 = snapshot
        .changes
        .route("1.21.1", HORIZON_MC_VERSION)
        .map(|r| r.len())
        .unwrap_or(0);
    HorizonMmtReport {
        mmt_root: snapshot.root.path().display().to_string(),
        horizon_mc_version: HORIZON_MC_VERSION.to_string(),
        fingerprint_sha256: snapshot.fingerprint.sha256_hex.clone(),
        hashed_files: snapshot.fingerprint.hashed_files,
        indexed_versions: summary.indexed_versions,
        change_steps: summary.change_steps,
        loader_rules: summary.loader_rules,
        fix_rules: summary.fix_rules,
        active_renames: summary.active_renames,
        client_structural_recipes: client_recipes,
        perf_patterns: summary.perf_patterns,
        pack_fixes: summary.pack_fixes,
        route_hops_from_1_21_1,
    }
}

/// Derive a client cache key that automatically invalidates whenever upstream
/// `modding-accelerator` is updated.
pub fn client_cache_key(
    snapshot: &MmtSnapshot,
    pack_or_jar_sha256: &str,
    mc_version: &str,
    loader: &str,
) -> String {
    snapshot.derive_cache_key(pack_or_jar_sha256, mc_version, loader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizon_ingests_live_upstream_mmt_and_routes_to_26_3() {
        let snap = load_client_layer(None).expect("load live modding-accelerator layer");
        let report = build_report(&snap);
        assert!(report.indexed_versions >= 45);
        assert!(report.loader_rules >= 80);
        assert!(report.fix_rules >= 50);
        assert!(report.route_hops_from_1_21_1 >= 10);
        assert!(
            report
                .client_structural_recipes
                .iter()
                .any(|id| id == "entity-render-state")
        );
    }
}
