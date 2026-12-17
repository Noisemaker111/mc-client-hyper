//! Java stdlib pure-Rust C-ABI thunks (`String` + `HashSet`, hook
//! ids `501..=519`), disjoint from `host_abi` (`1..=203`),
//! `mc_thunks` (`301..=334`), and `opt_hooks` (`402..=411`).
//!
//! Every hook shares the uniform signature
//! `extern "C" fn(*mut (), i32, i32) -> i32` over a live
//! [`McRuntime`](crate::mc_thunks::McRuntime); a null context or a null/invalid handle fails
//! closed with `-1` and never panics across the boundary.
//!
//! Strings are interned in the runtime-owned [`StringPool`] by
//! 1-based handles (`>= 1`); there is no intern hook in this range,
//! so host code interns with [`StringPool::intern`] and compiled
//! mod code drives every other operation through the hooks.
//! `HOOK_STR_LEN` returns the UTF-8 byte length, and
//! `HOOK_STR_HASH` is the exact Java `String.hashCode()` over
//! UTF-16 code units (identical to the char formula for BMP text).

use crate::FastBuildHasher;
use crate::host_abi::HostHookFn;
use crate::mc_thunks::rt_mut;
use std::collections::{HashMap, HashSet};

/// `String.length()` hook id (`arg0 = str_handle` -> byte len, `-1`).
pub const HOOK_STR_LEN: u32 = 501;
/// `String.equals()` hook id (`arg0 = h1`, `arg1 = h2` -> 1/0/`-1`).
pub const HOOK_STR_EQUALS: u32 = 502;
/// `String.hashCode()` hook id (`arg0 = str_handle` -> Java hash).
pub const HOOK_STR_HASH: u32 = 503;
/// `String.concat()` hook id (`arg0 = h1`, `arg1 = h2` -> new handle).
pub const HOOK_STR_CONCAT: u32 = 504;
/// `String.contains()` hook id (`arg0 = haystack`, `arg1 = needle`).
pub const HOOK_STR_CONTAINS: u32 = 505;
/// `HashSet` creation hook id (`-> handle`).
pub const HOOK_HASHSET_NEW: u32 = 510;
/// `HashSet.add` hook id (`arg0 = handle`, `arg1 = key` -> 1/0/`-1`).
pub const HOOK_HASHSET_ADD: u32 = 511;
/// `HashSet.contains` hook id (`arg0 = handle`, `arg1 = key`).
pub const HOOK_HASHSET_CONTAINS: u32 = 512;
/// `HashSet.remove` hook id (`arg0 = handle`, `arg1 = key`).
pub const HOOK_HASHSET_REMOVE: u32 = 513;
/// `HashSet.size` hook id (`arg0 = handle` -> count, `-1` invalid).
pub const HOOK_HASHSET_LEN: u32 = 514;
/// `HashSet.clear` hook id (`arg0 = handle` -> `0`, `-1` invalid).
pub const HOOK_HASHSET_CLEAR: u32 = 515;

/// Exact Java `String.hashCode()`: `h = 31 * h + unit` over UTF-16
/// code units in wrapping `i32` arithmetic (0 for the empty string).
pub fn java_string_hash_code(text: &str) -> i32 {
    let mut hash: i32 = 0;
    for unit in text.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    hash
}

/// Interned UTF-8 strings by 1-based handle (`>= 1`); interning an
/// already-present string returns its existing handle.
#[derive(Debug, Default)]
pub struct StringPool {
    strings: Vec<String>,
    index: HashMap<String, i32, FastBuildHasher>,
}

impl StringPool {
    /// Creates an empty pool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Interns `text`, returning its handle (`>= 1`); re-interning the
    /// same text returns the same handle without growing the pool.
    pub fn intern(&mut self, text: &str) -> i32 {
        if let Some(&handle) = self.index.get(text) {
            return handle;
        }
        self.strings.push(text.to_owned());
        let handle = i32::try_from(self.strings.len()).unwrap_or(-1);
        self.index.insert(text.to_owned(), handle);
        handle
    }

    /// The string behind `handle`, or `None` when invalid.
    pub fn get(&self, handle: i32) -> Option<&str> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.strings.get(index).map(String::as_str)
    }

    /// Number of interned strings.
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// Whether no string has been interned yet.
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

/// `HashSet<i32>` instances by 1-based handle (`>= 1`), hashed with
/// [`FastBuildHasher`].
#[derive(Debug, Default)]
pub struct HashSetTable {
    sets: Vec<HashSet<i32, FastBuildHasher>>,
}

impl HashSetTable {
    /// Creates an empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty set; returns its handle (`>= 1`).
    pub fn new_set(&mut self) -> i32 {
        self.sets.push(HashSet::with_hasher(FastBuildHasher));
        i32::try_from(self.sets.len()).unwrap_or(-1)
    }

    fn slot_mut(&mut self, handle: i32) -> Option<&mut HashSet<i32, FastBuildHasher>> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.sets.get_mut(index)
    }

    fn slot(&self, handle: i32) -> Option<&HashSet<i32, FastBuildHasher>> {
        if handle < 1 {
            return None;
        }
        let index = usize::try_from(handle - 1).ok()?;
        self.sets.get(index)
    }

    /// Inserts `key`; `Some(true)` when newly inserted, `Some(false)`
    /// when already present, `None` on an invalid handle.
    pub fn add(&mut self, handle: i32, key: i32) -> Option<bool> {
        self.slot_mut(handle).map(|set| set.insert(key))
    }

    /// Whether `key` is present; `None` on an invalid handle.
    pub fn contains(&self, handle: i32, key: i32) -> Option<bool> {
        self.slot(handle).map(|set| set.contains(&key))
    }

    /// Removes `key`; `Some(true)` when present and removed,
    /// `Some(false)` when absent, `None` on an invalid handle.
    pub fn remove(&mut self, handle: i32, key: i32) -> Option<bool> {
        self.slot_mut(handle).map(|set| set.remove(&key))
    }

    /// Entry count; `None` on an invalid handle.
    pub fn len(&self, handle: i32) -> Option<usize> {
        self.slot(handle).map(HashSet::len)
    }

    /// Empties the set; `None` on an invalid handle.
    pub fn clear(&mut self, handle: i32) -> Option<()> {
        self.slot_mut(handle).map(HashSet::clear)
    }
}

/// Byte length of string `arg0`, or `-1` on null/invalid input.
pub extern "C" fn mchyper_str_len(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.string_pool.get(arg0) {
        Some(text) => i32::try_from(text.len()).unwrap_or(-1),
        None => -1,
    }
}

/// 1 when strings `arg0`/`arg1` are equal, 0 when not, `-1` invalid.
pub extern "C" fn mchyper_str_equals(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match (runtime.string_pool.get(arg0), runtime.string_pool.get(arg1)) {
        (Some(left), Some(right)) => i32::from(left == right),
        _ => -1,
    }
}

/// Exact Java `String.hashCode()` of string `arg0`, or `-1` invalid.
pub extern "C" fn mchyper_str_hash(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.string_pool.get(arg0) {
        Some(text) => java_string_hash_code(text),
        None => -1,
    }
}

/// Interned handle of `arg0 + arg1` concatenated, or `-1` invalid.
pub extern "C" fn mchyper_str_concat(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    let left = runtime.string_pool.get(arg0).map(str::to_owned);
    let right = runtime.string_pool.get(arg1).map(str::to_owned);
    match (left, right) {
        (Some(left), Some(right)) => {
            let joined = format!("{left}{right}");
            runtime.string_pool.intern(&joined)
        }
        _ => -1,
    }
}

/// 1 when string `arg0` contains string `arg1`, 0 when not, `-1`.
pub extern "C" fn mchyper_str_contains(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match (runtime.string_pool.get(arg0), runtime.string_pool.get(arg1)) {
        (Some(haystack), Some(needle)) => i32::from(haystack.contains(needle)),
        _ => -1,
    }
}

/// Creates an empty `HashSet`; returns its handle, or `-1`.
pub extern "C" fn mchyper_hashset_new(ctx: *mut (), _arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    runtime.hash_set_table.new_set()
}

/// Inserts `arg1` into set `arg0`: 1 newly inserted, 0 present, `-1`.
pub extern "C" fn mchyper_hashset_add(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.hash_set_table.add(arg0, arg1) {
        Some(inserted) => i32::from(inserted),
        None => -1,
    }
}

/// 1 when `arg1` is in set `arg0`, 0 when absent, `-1` invalid.
pub extern "C" fn mchyper_hashset_contains(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.hash_set_table.contains(arg0, arg1) {
        Some(present) => i32::from(present),
        None => -1,
    }
}

/// Removes `arg1` from set `arg0`: 1 removed, 0 absent, `-1` invalid.
pub extern "C" fn mchyper_hashset_remove(ctx: *mut (), arg0: i32, arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.hash_set_table.remove(arg0, arg1) {
        Some(removed) => i32::from(removed),
        None => -1,
    }
}

/// Entry count of set `arg0`, or `-1` on null/invalid input.
pub extern "C" fn mchyper_hashset_len(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.hash_set_table.len(arg0) {
        Some(count) => i32::try_from(count).unwrap_or(-1),
        None => -1,
    }
}

/// Clears set `arg0`; returns 0, or `-1` on null/invalid input.
pub extern "C" fn mchyper_hashset_clear(ctx: *mut (), arg0: i32, _arg1: i32) -> i32 {
    let Some(runtime) = rt_mut(ctx) else { return -1 };
    match runtime.hash_set_table.clear(arg0) {
        Some(()) => 0,
        None => -1,
    }
}

/// All 11 `(hook_id, function-pointer)` pairs (501–505, 510–515).
pub fn register_stdlib_hooks() -> Vec<(u32, HostHookFn)> {
    vec![
        (HOOK_STR_LEN, mchyper_str_len),
        (HOOK_STR_EQUALS, mchyper_str_equals),
        (HOOK_STR_HASH, mchyper_str_hash),
        (HOOK_STR_CONCAT, mchyper_str_concat),
        (HOOK_STR_CONTAINS, mchyper_str_contains),
        (HOOK_HASHSET_NEW, mchyper_hashset_new),
        (HOOK_HASHSET_ADD, mchyper_hashset_add),
        (HOOK_HASHSET_CONTAINS, mchyper_hashset_contains),
        (HOOK_HASHSET_REMOVE, mchyper_hashset_remove),
        (HOOK_HASHSET_LEN, mchyper_hashset_len),
        (HOOK_HASHSET_CLEAR, mchyper_hashset_clear),
    ]
}

/// Looks up one stdlib hook function by canonical hook ID.
pub fn stdlib_hook(hook_id: u32) -> Option<HostHookFn> {
    Some(match hook_id {
        HOOK_STR_LEN => mchyper_str_len,
        HOOK_STR_EQUALS => mchyper_str_equals,
        HOOK_STR_HASH => mchyper_str_hash,
        HOOK_STR_CONCAT => mchyper_str_concat,
        HOOK_STR_CONTAINS => mchyper_str_contains,
        HOOK_HASHSET_NEW => mchyper_hashset_new,
        HOOK_HASHSET_ADD => mchyper_hashset_add,
        HOOK_HASHSET_CONTAINS => mchyper_hashset_contains,
        HOOK_HASHSET_REMOVE => mchyper_hashset_remove,
        HOOK_HASHSET_LEN => mchyper_hashset_len,
        HOOK_HASHSET_CLEAR => mchyper_hashset_clear,
        _ => return None,
    })
}

/// All 21 extended `(hook_id, function-pointer)` pairs: stdlib
/// (501–519) plus capability (520–549); see
/// [`register_capability_hooks`](crate::capability_thunks::register_capability_hooks).
pub fn register_all_extended_hooks() -> Vec<(u32, HostHookFn)> {
    crate::capability_thunks::register_all_extended_hooks()
}

/// Looks up one extended hook function by canonical hook ID.
pub fn extended_hook(hook_id: u32) -> Option<HostHookFn> {
    crate::capability_thunks::extended_hook(hook_id).or_else(|| stdlib_hook(hook_id))
}
