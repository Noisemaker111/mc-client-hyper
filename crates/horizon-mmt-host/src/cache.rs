//! Managed cache-root resolution strictly outside a player's `game_dir`.
//!
//! All baked assets, Cranelift AOT `.o` objects, and Horizon home/logs for a
//! drop-in modpack session live under `$HORIZON_HYPER_CACHE` or the OS local
//! application cache keyed by a stable 64-bit FNV-1a hash of `game_dir`.

use std::env;
use std::path::{Component, Path, PathBuf};

/// Stable FNV-1a 64-bit hex digest of lexically normalized `path`.
pub fn stable_path_hash(path: &Path) -> String {
    let mut buf = absolute_lexical(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        buf.make_ascii_lowercase();
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in buf.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= buf.len() as u64;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    format!("{hash:016x}")
}

/// Lexically absolutize and normalize `.` / `..` without touching the filesystem.
fn absolute_lexical(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn path_str_key(p: &Path) -> String {
    let s = absolute_lexical(p).to_string_lossy().into_owned();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// Returns true if `child` is equal to or lexically inside `parent`.
pub fn is_inside_or_equal(child: &Path, parent: &Path) -> bool {
    let (c, p) = (path_str_key(child), path_str_key(parent));
    let p = p.trim_end_matches(['/', '\\']);
    c == p || c.starts_with(&format!("{p}/")) || c.starts_with(&format!("{p}\\"))
}

/// Pure cache-root resolver (testable without process env mutation).
///
/// Priority: `explicit` (`$HORIZON_HYPER_CACHE`) -> `os_cache_root` -> OS temp dir.
/// Any candidate landing inside `game_dir` is rejected so `game_dir` is never mutated.
pub fn resolve_managed_cache_dir_with(
    game_dir: &Path,
    explicit: Option<&Path>,
    os_cache_root: Option<&Path>,
) -> PathBuf {
    let key = stable_path_hash(game_dir);
    for base in [explicit, os_cache_root] {
        if let Some(base) = base.filter(|b| !b.as_os_str().is_empty()) {
            let candidate = base.join("mc-client-hyper").join("cache").join(&key);
            if !is_inside_or_equal(&candidate, game_dir) {
                return candidate;
            }
        }
    }
    let fallback = env::temp_dir()
        .join("mc-client-hyper")
        .join("cache")
        .join(&key);
    debug_assert!(!is_inside_or_equal(&fallback, game_dir));
    fallback
}

/// Resolve the managed cache directory for `game_dir` using `$HORIZON_HYPER_CACHE`
/// (or an explicit override) and the OS local application cache directory.
pub fn resolve_managed_cache_dir(game_dir: &Path, explicit: Option<&Path>) -> PathBuf {
    let env_override = env::var_os("HORIZON_HYPER_CACHE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let explicit_ref = explicit.or(env_override.as_deref());
    let os_root = os_local_cache_root();
    resolve_managed_cache_dir_with(game_dir, explicit_ref, os_root.as_deref())
}

fn os_local_cache_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        env::var_os("LOCALAPPDATA")
            .or_else(|| env::var_os("APPDATA"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("Library").join("Caches"))
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".cache"))
            })
    }
}
