//! Client mod AOT cache planner integrated into Horizon: scans `mods/*.jar` read-only,
//! keys every compilation unit by `(jar_sha256, mmt_fingerprint, mc_version, loader)`,
//! and tracks warm cache hits vs cold misses.

use std::fs;
use std::path::{Path, PathBuf};

use horizon_mmt::{MmtSnapshot, client_cache_key, hash_file_sha256};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModCompileUnit {
    pub jar_name: String,
    pub jar_sha256: String,
    pub cache_key: String,
    pub object_path: PathBuf,
    pub cache_hit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AotPlan {
    pub mc_version: String,
    pub loader: String,
    pub mmt_fingerprint_short: String,
    pub total_jars: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub units: Vec<ModCompileUnit>,
}

pub fn plan_client_aot(
    snapshot: &MmtSnapshot,
    mods_dir: &Path,
    object_cache_dir: &Path,
    mc_version: &str,
    loader: &str,
) -> Result<AotPlan, String> {
    let mut jars = Vec::new();
    if mods_dir.is_dir() {
        let entries =
            fs::read_dir(mods_dir).map_err(|e| format!("read_dir {}: {e}", mods_dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("entry {}: {e}", mods_dir.display()))?;
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jar") {
                jars.push(path);
            }
        }
    }
    jars.sort();

    let mut units = Vec::with_capacity(jars.len());
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;

    for jar in jars {
        let jar_name = jar
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let jar_sha256 = hash_file_sha256(&jar).map_err(|e| e.to_string())?;
        let cache_key = client_cache_key(snapshot, &jar_sha256, mc_version, loader);
        let object_path = object_cache_dir.join(format!("{cache_key}.o"));
        let cache_hit = object_path.is_file();
        if cache_hit {
            cache_hits += 1;
        } else {
            cache_misses += 1;
        }
        units.push(ModCompileUnit {
            jar_name,
            jar_sha256,
            cache_key,
            object_path,
            cache_hit,
        });
    }

    Ok(AotPlan {
        mc_version: mc_version.to_string(),
        loader: loader.to_string(),
        mmt_fingerprint_short: snapshot.fingerprint.sha256_hex[..16].to_string(),
        total_jars: units.len(),
        cache_hits,
        cache_misses,
        units,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_mmt::load_client_layer;

    #[test]
    fn plans_cold_misses_then_warm_hits_without_touching_mods_dir() {
        let base = std::env::temp_dir().join(format!("horizon-mmt-aot-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods = base.join("mods");
        let cache = base.join("aot-cache");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(mods.join("pipez.jar"), b"pipez-jar-bytes").unwrap();

        let snap = load_client_layer(None).unwrap();
        let cold = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(cold.total_jars, 1);
        assert_eq!(cold.cache_misses, 1);
        assert_eq!(cold.cache_hits, 0);

        fs::write(&cold.units[0].object_path, b"elf-bytes").unwrap();
        let warm = plan_client_aot(&snap, &mods, &cache, "1.21.1", "neoforge").unwrap();
        assert_eq!(warm.cache_hits, 1);
        assert_eq!(warm.cache_misses, 0);

        let _ = fs::remove_dir_all(&base);
    }
}
