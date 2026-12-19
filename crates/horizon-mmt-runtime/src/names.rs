//! Resolve the exact MMT VersionMap.Table v1 snapshot. Never use a stale
//! table chosen by directory order or by a matching version prefix alone.
use mchyper_jvmrt_core::classloader::intermediary::Intermediary;
use std::path::{Path, PathBuf};
use std::{env, fs, time::UNIX_EPOCH};

fn snapshot(home: &Path, version: &str) -> Option<PathBuf> {
    if version.is_empty()
        || !version
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || matches!(x, b'.' | b'_' | b'-'))
    {
        return None;
    }
    let cache = home.join(".mmt").join("mappings");
    let jar = cache.join(format!("intermediary-{version}-v2.jar"));
    let meta = fs::metadata(&jar).ok()?;
    let millis = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    let mut bytes = format!("mojmap-v1\0{version}\0{}\0", cache.display()).into_bytes();
    bytes.extend(fs::read(cache.join(format!("version-{version}.json"))).ok()?);
    bytes.extend(format!("\0{}:{}:{millis}", jar.display(), meta.len()).as_bytes());
    let digest = horizon_mmt::sha256::sha256_hex(&bytes);
    let root = env::var_os("MMT_EXPOSURE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".mmt").join("exposure"));
    Some(
        root.join("snaps")
            .join(format!("mojmap-{version}-{}.bin", &digest[..24])),
    )
}

pub(crate) fn load(version: &str) -> Result<Option<Intermediary>, String> {
    let Some(path) = env::home_dir().and_then(|home| snapshot(&home, version)) else {
        return Ok(None);
    };
    match fs::read(&path) {
        Ok(bytes) => Intermediary::decode(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
