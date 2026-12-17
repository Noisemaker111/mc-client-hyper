//! Runtime data structures for MC Hyper's JVM-facing side, in pure Rust.
//! The headline type is [`IndexedVec`]: an insertion-ordered list with a
//! lazily built hash index, so the hot path (append during a tick batch)
//! stays allocation-light and lookups by value return every position —
//! duplicates included — in insertion order.

pub mod capability_thunks;
pub mod classloader;
pub mod energy_fluid_thunks;
pub mod gameplay_thunks;
pub mod heap;
pub mod host_abi;
pub mod mc_thunks;
pub mod mod_shims;
pub mod opt_hooks;
pub mod platform_loader;
pub mod stdlib_thunks;

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{BuildHasher, Hash, Hasher};

/// Zero-dependency Fx-style multiply-xor hasher for [`IndexedVec`]'s
/// internal index. Deterministic (no random seed) and ~3-5x cheaper
/// than SipHash on the small integer / `BlockPos` keys this crate
/// indexes; the map is internal-only, so hash-flooding resistance is
/// not required.
#[derive(Default, Clone)]
pub struct FastBuildHasher;

impl FastBuildHasher {
    const SEED: u64 = 0x517c_c1b7_2722_0a95;
}

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    fn build_hasher(&self) -> FastHasher {
        FastHasher(0)
    }
}

/// Fx-style hasher state: rotate, xor, multiply by [`FastBuildHasher::SEED`].
#[derive(Default)]
pub struct FastHasher(u64);

impl Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(byte)).wrapping_mul(FastBuildHasher::SEED);
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(value)).wrapping_mul(FastBuildHasher::SEED);
    }

    fn write_u32(&mut self, value: u32) {
        self.0 =
            (self.0.rotate_left(5) ^ u64::from(value)).wrapping_mul(FastBuildHasher::SEED);
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(FastBuildHasher::SEED);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn write_i8(&mut self, value: i8) {
        self.write_u8(value as u8);
    }

    fn write_i32(&mut self, value: i32) {
        self.write_u32(value as u32);
    }

    fn write_i64(&mut self, value: i64) {
        self.write_u64(value as u64);
    }

    fn write_isize(&mut self, value: isize) {
        self.write_u64(value as u64);
    }
}

/// Positions of one key in [`IndexedVec`]'s index: a single position
/// stored inline (the overwhelmingly common case for unique keys, so
/// indexing a unique key costs zero heap allocations), or a sorted
/// `Vec` once a key repeats. An emptied `Many` is only ever a
/// transient state inside a removal helper — callers drop the map
/// entry as soon as `len() == 0`, so no empty `Positions` persists.
#[derive(Debug, Clone)]
enum Positions {
    Single(usize),
    Many(Vec<usize>),
}

impl Positions {
    fn as_slice(&self) -> &[usize] {
        match self {
            Self::Single(p) => std::slice::from_ref(p),
            Self::Many(v) => v.as_slice(),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Single(_) => 1,
            Self::Many(v) => v.len(),
        }
    }

    fn first(&self) -> Option<usize> {
        match self {
            Self::Single(p) => Some(*p),
            Self::Many(v) => v.first().copied(),
        }
    }

    fn last(&self) -> Option<usize> {
        match self {
            Self::Single(p) => Some(*p),
            Self::Many(v) => v.last().copied(),
        }
    }

    /// Appends `pos`. Callers only append positions past every
    /// existing one (rebuild in order, warm push at the tail), so the
    /// ascending-order invariant is preserved.
    fn push(&mut self, pos: usize) {
        match self {
            Self::Single(first) => *self = Self::Many(vec![*first, pos]),
            Self::Many(v) => v.push(pos),
        }
    }

    /// Pops the last (largest) position, demoting `Many` back to
    /// `Single` when one element remains.
    fn pop(&mut self) -> Option<usize> {
        match self {
            Self::Single(p) => {
                let p = *p;
                *self = Self::Many(Vec::new());
                Some(p)
            }
            Self::Many(v) => {
                let popped = v.pop();
                let demote = (v.len() == 1).then(|| v[0]);
                if let Some(only) = demote {
                    *self = Self::Single(only);
                }
                popped
            }
        }
    }

    /// Inserts `pos` keeping strictly ascending order (used by
    /// `swap_remove`, which can move a larger position onto a
    /// smaller slot). No-op when `pos` is already present.
    fn insert_position(&mut self, pos: usize) {
        match self {
            Self::Single(first) => {
                if pos < *first {
                    *self = Self::Many(vec![pos, *first]);
                } else if pos > *first {
                    *self = Self::Many(vec![*first, pos]);
                }
            }
            Self::Many(v) => match v.binary_search(&pos) {
                Ok(_) => {}
                Err(slot) => v.insert(slot, pos),
            },
        }
    }

    /// Removes `pos`, demoting `Many` to `Single` at one element.
    /// Returns whether no positions remain (caller drops the entry).
    fn remove_position(&mut self, pos: usize) -> bool {
        match self {
            Self::Single(p) => {
                if *p == pos {
                    *self = Self::Many(Vec::new());
                    true
                } else {
                    false
                }
            }
            Self::Many(v) => match v.binary_search(&pos) {
                Ok(slot) => {
                    v.remove(slot);
                    if v.len() == 1 {
                        let only = v[0];
                        *self = Self::Single(only);
                        false
                    } else {
                        v.is_empty()
                    }
                }
                Err(_) => false,
            },
        }
    }
}

/// Removes `position` from `index[value]`, dropping the key when its
/// last position goes. No-op when the key or position is absent.
fn index_remove_position<T: Clone + Eq + Hash>(
    index: &mut HashMap<T, Positions, FastBuildHasher>,
    value: &T,
    position: usize,
) {
    let became_empty = match index.get_mut(value) {
        Some(positions) => positions.remove_position(position),
        None => false,
    };
    if became_empty {
        index.remove(value);
    }
}

/// Inserts `position` into `index[value]`, keeping positions in
/// strictly ascending order.
fn index_insert_position<T: Clone + Eq + Hash>(
    index: &mut HashMap<T, Positions, FastBuildHasher>,
    value: T,
    position: usize,
) {
    match index.entry(value) {
        Entry::Vacant(entry) => {
            entry.insert(Positions::Single(position));
        }
        Entry::Occupied(mut entry) => entry.get_mut().insert_position(position),
    }
}

/// A list that preserves insertion order and duplicates, with a lazily
/// built hash index from value to positions.
///
/// `push` appends; if the index is warm it is maintained incrementally
/// in O(1), otherwise it stays dirty and is rebuilt on the first lookup
/// after a batch of pushes. Iteration always sees strict insertion
/// order, whether or not the index has been built.
#[derive(Debug, Clone, Default)]
pub struct IndexedVec<T> {
    items: Vec<T>,
    index: HashMap<T, Positions, FastBuildHasher>,
    /// Whether the index has ever been built. Until the first lookup,
    /// pushes pay zero hash/clone cost and never touch the index.
    index_built: bool,
    /// Whether the (built) index is stale w.r.t. `items`. Only
    /// consulted together with `index_built`: mutations that cannot
    /// maintain the index incrementally set this and the next lookup
    /// rebuilds, restoring strictly ascending positions.
    dirty: bool,
}

impl<T> IndexedVec<T> {
    /// Creates an empty list. The index is built on first lookup.
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            index: HashMap::with_hasher(FastBuildHasher),
            index_built: false,
            dirty: true,
        }
    }

    /// Number of items, duplicates included.
    pub const fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the list is empty.
    pub const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The item at a position, in insertion order.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }

    /// All items in insertion order.
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Iterator over all items in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }
}

impl<T: Clone + Eq + Hash> IndexedVec<T> {
    /// Appends a value. When the index is warm the new position is
    /// indexed incrementally (O(1), so alternating `contains`/`push`
    /// visited-list loops stay O(1) per step instead of rebuilding the
    /// whole index after every push); when the index is stale it stays
    /// dirty and is rebuilt lazily on the next lookup.
    pub fn push(&mut self, value: T) {
        let warm = self.index_built && !self.dirty;
        let position = self.items.len();
        if warm {
            // Clone only on the warm path, where the index needs a key.
            // A fresh unique key lands inline as `Single` — zero malloc.
            match self.index.entry(value.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(Positions::Single(position));
                }
                Entry::Occupied(mut entry) => entry.get_mut().push(position),
            }
        }
        self.items.push(value);
    }

    /// Rebuilds the hash index if pushes happened since it was built.
    fn ensure_index(&mut self) {
        if self.index_built && !self.dirty {
            return;
        }
        self.index.clear();
        // One table allocation for the whole rebuild (keyed by item
        // count, an upper bound on unique keys); unique keys stay
        // inline `Single`, so the rebuild itself never mallocs per key.
        self.index.reserve(self.items.len());
        for (position, item) in self.items.iter().enumerate() {
            match self.index.entry(item.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(Positions::Single(position));
                }
                Entry::Occupied(mut entry) => entry.get_mut().push(position),
            }
        }
        self.index_built = true;
        self.dirty = false;
    }

    /// Removes and returns the last item, or `None` when empty. On a
    /// warm index the popped position is the last entry of its key's
    /// position list, so removal is O(1) with no rebuild.
    pub fn pop(&mut self) -> Option<T> {
        let warm = self.index_built && !self.dirty;
        if warm {
            let position = self.items.len().saturating_sub(1);
            let popped = self.items.pop()?;
            // The warm invariant guarantees `position` is the last
            // entry of its key's list, so a plain `pop` maintains it
            // (demoting `Many` to `Single`, or emptying the key).
            let became_empty = match self.index.get_mut(&popped) {
                Some(positions) if positions.last() == Some(position) => {
                    positions.pop();
                    positions.len() == 0
                }
                Some(positions) => positions.remove_position(position),
                None => false,
            };
            if became_empty {
                self.index.remove(&popped);
            }
            return Some(popped);
        }
        let popped = self.items.pop();
        if popped.is_some() {
            self.dirty = true;
        }
        popped
    }

    /// Removes the item at `index`, preserving order of the rest.
    ///
    /// # Panics
    /// Panics if `index` is out of bounds (same as `Vec::remove`).
    pub fn remove(&mut self, index: usize) -> T {
        let removed = self.items.remove(index);
        self.dirty = true;
        removed
    }

    /// Removes the item at `index` by swapping in the last item.
    /// Order of the remaining items is not preserved.
    ///
    /// # Panics
    /// Panics if `index` is out of bounds (same as `Vec::swap_remove`).
    pub fn swap_remove(&mut self, index: usize) -> T {
        if self.index_built && !self.dirty {
            let removed_key = self.items[index].clone();
            let last = self.items.len() - 1;
            let moved_key = (index != last).then(|| self.items[last].clone());
            let removed = self.items.swap_remove(index);
            index_remove_position(&mut self.index, &removed_key, index);
            if let Some(moved) = moved_key {
                index_remove_position(&mut self.index, &moved, last);
                index_insert_position(&mut self.index, moved, index);
            }
            return removed;
        }
        let removed = self.items.swap_remove(index);
        self.dirty = true;
        removed
    }

    /// Inserts `value` at `index`, shifting later items right.
    /// `index == len` appends.
    ///
    /// # Panics
    /// Panics if `index > len` (same as `Vec::insert`).
    pub fn insert(&mut self, index: usize, value: T) {
        self.items.insert(index, value);
        self.dirty = true;
    }

    /// Removes the first occurrence of `value` in insertion order,
    /// using the hash index when it is warm. Returns whether a
    /// matching item was present.
    pub fn remove_first(&mut self, value: &T) -> bool {
        match self.index_of(value) {
            Some(position) => {
                self.remove(position);
                true
            }
            None => false,
        }
    }

    /// First position holding `value`, in insertion order.
    pub fn index_of(&mut self, value: &T) -> Option<usize> {
        self.ensure_index();
        self.index.get(value).and_then(Positions::first)
    }

    /// Last position holding `value`, in insertion order.
    pub fn last_index_of(&mut self, value: &T) -> Option<usize> {
        self.ensure_index();
        self.index.get(value).and_then(Positions::last)
    }

    /// Removes every item. Resets to the never-queried state:
    /// `index_built = false`, `dirty = false`, so later pushes again
    /// pay zero hash cost until the next lookup rebuilds the index.
    pub fn clear(&mut self) {
        self.items.clear();
        self.index.clear();
        self.index_built = false;
        self.dirty = false;
    }

    /// Every position holding `value`, in insertion order (duplicates
    /// included). Empty when the value was never pushed.
    pub fn positions_of(&mut self, value: &T) -> &[usize] {
        self.ensure_index();
        self.index.get(value).map_or(&[], Positions::as_slice)
    }

    /// How many times `value` was pushed.
    pub fn count_of(&mut self, value: &T) -> usize {
        self.ensure_index();
        self.index.get(value).map_or(0, Positions::len)
    }

    /// Whether `value` was pushed at least once.
    pub fn contains(&mut self, value: &T) -> bool {
        self.ensure_index();
        self.index.contains_key(value)
    }

    /// Consumes the list, returning the items in insertion order.
    pub fn into_vec(self) -> Vec<T> {
        self.items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mchyper_core::BlockPos;

    fn words() -> IndexedVec<&'static str> {
        let mut v = IndexedVec::new();
        for word in ["a", "b", "a", "c", "b", "a"] {
            v.push(word);
        }
        v
    }

    #[test]
    fn preserves_insertion_order_and_duplicates() {
        let v = words();
        assert_eq!(v.len(), 6);
        assert!(!v.is_empty());
        assert_eq!(v.items(), &["a", "b", "a", "c", "b", "a"]);
        assert_eq!(v.get(3), Some(&"c"));
        assert_eq!(v.get(6), None);
        let collected: Vec<&str> = v.iter().copied().collect();
        assert_eq!(collected, ["a", "b", "a", "c", "b", "a"]);
    }

    #[test]
    fn positions_of_returns_every_duplicate_in_order() {
        let mut v = words();
        assert_eq!(v.positions_of(&"a"), &[0, 2, 5]);
        assert_eq!(v.positions_of(&"b"), &[1, 4]);
        assert_eq!(v.positions_of(&"c"), &[3]);
        assert!(v.positions_of(&"missing").is_empty());
        assert_eq!(v.count_of(&"a"), 3);
        assert!(v.contains(&"b"));
        assert!(!v.contains(&"missing"));
    }

    #[test]
    fn index_is_rebuilt_lazily_after_later_pushes() {
        let mut v = words();
        assert_eq!(v.count_of(&"a"), 3); // builds the index
        v.push("a"); // warm index is maintained incrementally
        assert_eq!(v.positions_of(&"a"), &[0, 2, 5, 6]);
        assert_eq!(v.count_of(&"a"), 4);
    }

    #[test]
    fn empty_list_lookups_are_empty() {
        let mut v: IndexedVec<i32> = IndexedVec::new();
        assert!(v.is_empty());
        assert!(v.positions_of(&1).is_empty());
        assert_eq!(v.count_of(&1), 0);
        assert!(!v.contains(&1));
    }

    #[test]
    fn indexes_core_and_world_keys() {
        let mut blocks: IndexedVec<BlockPos> = IndexedVec::new();
        blocks.push(BlockPos::new(1, 64, 1));
        blocks.push(BlockPos::new(2, 64, 2));
        blocks.push(BlockPos::new(1, 64, 1));
        assert_eq!(blocks.positions_of(&BlockPos::new(1, 64, 1)), &[0, 2]);

        #[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
        struct SectionKey(i32);
        let mut sections: IndexedVec<SectionKey> = IndexedVec::new();
        sections.push(SectionKey(-1));
        sections.push(SectionKey(4));
        sections.push(SectionKey(-2));
        assert_eq!(sections.count_of(&SectionKey(-1)), 1);
        assert!(sections.contains(&SectionKey(-2)));
    }

    #[test]
    fn mutations_keep_index_consistent_across_duplicates() {
        let mut v = words();
        assert_eq!(v.index_of(&"a"), Some(0));
        assert_eq!(v.last_index_of(&"a"), Some(5));
        assert_eq!(v.remove(0), "a");
        assert_eq!(v.items(), &["b", "a", "c", "b", "a"]);
        assert_eq!(v.positions_of(&"a"), &[1, 4]);
        assert!(v.remove_first(&"a"));
        assert_eq!(v.items(), &["b", "c", "b", "a"]);
        assert_eq!(v.positions_of(&"a"), &[3]);
        assert!(!v.remove_first(&"missing"));
        v.insert(1, "a");
        assert_eq!(v.items(), &["b", "a", "c", "b", "a"]);
        assert_eq!(v.swap_remove(0), "b");
        assert_eq!(v.items(), &["a", "a", "c", "b"]);
        assert_eq!(v.pop(), Some("b"));
        assert_eq!(v.count_of(&"a"), 2);
        v.clear();
        assert!(v.is_empty());
        assert_eq!(v.pop(), None);
        assert!(!v.contains(&"a"));
    }

    #[test]
    fn into_vec_returns_insertion_order() {
        assert_eq!(words().into_vec(), ["a", "b", "a", "c", "b", "a"]);
    }
}
