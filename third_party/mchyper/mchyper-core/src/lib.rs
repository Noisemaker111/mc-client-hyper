//! Core value types shared by every MC Hyper pure-Rust crate: block and
//! chunk positions, tick ids, structural shape hashes, and a deterministic
//! RNG. No external dependencies; everything here is `Copy`-friendly value
//! semantics so JNI batches can move plain data across the boundary.

pub mod entity;
pub mod inventory;
pub mod telemetry;

/// A block position in world coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BlockPos {
    /// East-west coordinate.
    pub x: i32,
    /// Vertical coordinate.
    pub y: i32,
    /// North-south coordinate.
    pub z: i32,
}

impl BlockPos {
    /// Creates a block position.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// The chunk column containing this block (floor division, so negative
    /// coordinates land in the chunk a player standing there would see).
    pub const fn chunk(&self) -> ChunkPos {
        ChunkPos {
            x: self.x.div_euclid(16),
            z: self.z.div_euclid(16),
        }
    }

    /// The vertical section (16 blocks tall) containing this block.
    pub const fn section_y(&self) -> i32 {
        self.y.div_euclid(16)
    }

    /// This position shifted by the given delta (wrapping).
    pub const fn offset(&self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            x: self.x.wrapping_add(dx),
            y: self.y.wrapping_add(dy),
            z: self.z.wrapping_add(dz),
        }
    }
}

/// A chunk column position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ChunkPos {
    /// Chunk column east-west index.
    pub x: i32,
    /// Chunk column north-south index.
    pub z: i32,
}

impl ChunkPos {
    /// Creates a chunk position.
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// The block coordinates of this chunk's corner block (wrapping).
    pub const fn block_origin(&self) -> BlockPos {
        BlockPos {
            x: self.x.wrapping_mul(16),
            y: 0,
            z: self.z.wrapping_mul(16),
        }
    }
}

/// A monotonic server tick counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TickId(u64);

impl TickId {
    /// The canonical zero tick.
    pub const ZERO: Self = Self(0);

    /// Creates a tick id from a raw count.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The raw count.
    pub const fn get(&self) -> u64 {
        self.0
    }

    /// The next tick (saturating at `u64::MAX`).
    pub const fn next(&self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// A structural hash of a bytecode/method shape. Matching is exact:
/// a row only applies to a target whose shape hash is byte-identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ShapeHash(pub [u8; 8]);

impl ShapeHash {
    /// The all-zero hash. The zero hash never matches anything (fail closed).
    pub const ZERO: Self = Self([0; 8]);

    /// Creates a hash from raw bytes.
    pub const fn new(bytes: [u8; 8]) -> Self {
        Self(bytes)
    }

    /// The raw bytes.
    pub const fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }

    /// Whether this is the zero hash.
    pub const fn is_zero(&self) -> bool {
        let mut acc = 0u8;
        let mut i = 0;
        while i < 8 {
            acc |= self.0[i];
            i += 1;
        }
        acc == 0
    }
}

/// SplitMix64: a tiny deterministic generator. Same seed, same stream, on
/// every machine and every run — the property parity checks rely on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Creates a generator from a seed.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// The next 64-bit value in the stream.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The next value reduced into `0..bound` (bound must be non-zero).
    pub fn next_below(&mut self, bound: u64) -> u64 {
        assert!(bound > 0, "bound must be non-zero");
        self.next_u64() % bound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_pos_chunk_and_section_use_floor_division() {
        assert_eq!(BlockPos::new(-1, -17, 15).chunk(), ChunkPos::new(-1, 0));
        assert_eq!(BlockPos::new(16, 16, -16).chunk(), ChunkPos::new(1, -1));
        assert_eq!(BlockPos::new(0, -1, 0).section_y(), -1);
        assert_eq!(BlockPos::new(0, 31, 0).section_y(), 1);
    }

    #[test]
    fn block_pos_offset_and_chunk_origin() {
        assert_eq!(
            BlockPos::new(1, 2, 3).offset(-1, 10, 0),
            BlockPos::new(0, 12, 3)
        );
        assert_eq!(
            ChunkPos::new(-2, 3).block_origin(),
            BlockPos::new(-32, 0, 48)
        );
    }

    #[test]
    fn tick_id_advances_and_saturates() {
        assert_eq!(TickId::ZERO.next().next().get(), 2);
        assert_eq!(TickId::new(u64::MAX).next().get(), u64::MAX);
        assert!(TickId::new(1) < TickId::new(2));
    }

    #[test]
    fn shape_hash_zero_detection() {
        assert!(ShapeHash::ZERO.is_zero());
        assert!(!ShapeHash::new([0, 0, 0, 0, 0, 0, 0, 1]).is_zero());
        assert_eq!(ShapeHash::new([1; 8]).as_bytes(), &[1; 8]);
    }

    #[test]
    fn splitmix64_is_deterministic_per_seed() {
        let mut a = SplitMix64::new(42);
        let mut b = SplitMix64::new(42);
        let seq_a: Vec<u64> = (0..16).map(|_| a.next_u64()).collect();
        let seq_b: Vec<u64> = (0..16).map(|_| b.next_u64()).collect();
        assert_eq!(seq_a, seq_b);
        assert!(seq_a.iter().any(|v| *v != 0));
    }

    #[test]
    fn splitmix64_differs_across_seeds_and_bounds() {
        let mut a = SplitMix64::new(1);
        let mut b = SplitMix64::new(2);
        assert_ne!(a.next_u64(), b.next_u64());
        let mut c = SplitMix64::new(7);
        for _ in 0..64 {
            assert!(c.next_below(10) < 10);
        }
    }
}
