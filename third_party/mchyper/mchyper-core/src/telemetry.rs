//! Zero-allocation server tick profiler and per-chunk hot-spot telemetry.
//!
//! Replaces heavy JVM sampling profilers with a fixed-capacity ring buffer
//! for tick timings and an aggregated per-chunk cost map for locating laggy
//! bases/islands with sub-microsecond recording overhead.

use std::collections::HashMap;

use crate::ChunkPos;

/// Timing breakdown (in microseconds) for a single server tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TickSample {
    /// Monotonic server tick index.
    pub tick: u64,
    /// Total tick duration in microseconds.
    pub total_us: u64,
    /// Time spent ticking world islands / regions.
    pub world_islands_us: u64,
    /// Time spent executing native / AOT-compiled mods.
    pub native_mods_us: u64,
    /// Time spent encoding, flushing, and decoding network packets.
    pub network_us: u64,
    /// Time spent updating chunk lighting.
    pub lighting_us: u64,
    /// Time spent flushing dirty chunk saves.
    pub save_flush_us: u64,
}

/// Accumulated compute cost and entity density for a single chunk column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChunkHotspot {
    /// Chunk column coordinates.
    pub chunk: ChunkPos,
    /// Cumulative microseconds spent in this chunk since the last reset.
    pub total_us: u64,
    /// Number of cost samples recorded for this chunk.
    pub samples: u64,
    /// Maximum single-sample cost in microseconds.
    pub max_us: u64,
    /// Most recently observed entity count in this chunk.
    pub entity_count: u32,
    /// Most recently observed block-entity count in this chunk.
    pub block_entity_count: u32,
}

/// Point-in-time summary of the active tick window and top chunk hot-spots.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TelemetrySnapshot {
    /// Number of ticks currently retained in the ring buffer.
    pub window_ticks: usize,
    /// Effective server ticks per second, capped at `20.0`.
    pub tps: f64,
    /// Mean milliseconds per tick across the window.
    pub mean_mspt: f64,
    /// 50th percentile (nearest-rank) milliseconds per tick.
    pub p50_mspt: f64,
    /// 95th percentile (nearest-rank) milliseconds per tick.
    pub p95_mspt: f64,
    /// 99th percentile (nearest-rank) milliseconds per tick.
    pub p99_mspt: f64,
    /// Maximum milliseconds per tick observed in the window.
    pub max_mspt: f64,
    /// Mean microseconds per subsystem across the window (`tick` is `0`).
    pub subsystem_avg_us: TickSample,
    /// Top chunk hot-spots sorted descending by `total_us`, tie-broken by `(chunk.x, chunk.z)`.
    pub top_hotspots: Vec<ChunkHotspot>,
}

/// Fixed-capacity ring-buffer tick profiler and per-chunk hot-spot tracker.
///
/// [`TickTelemetry::record_tick`] writes in place into pre-allocated storage
/// and performs zero heap allocations on the hot path.
#[derive(Debug, Clone)]
pub struct TickTelemetry {
    capacity: usize,
    ring: Vec<TickSample>,
    head: usize,
    len: usize,
    hotspots: HashMap<ChunkPos, ChunkHotspot>,
}

impl TickTelemetry {
    /// Creates a telemetry collector retaining up to `window_capacity` ticks
    /// (clamped to `>= 1`).
    pub fn new(window_capacity: usize) -> Self {
        let capacity = window_capacity.max(1);
        Self {
            capacity,
            ring: vec![TickSample::default(); capacity],
            head: 0,
            len: 0,
            hotspots: HashMap::with_capacity(64),
        }
    }

    /// Configured ring-buffer capacity in ticks.
    pub fn window_capacity(&self) -> usize {
        self.capacity
    }

    /// Records a tick sample in O(1) time with zero heap allocations.
    pub fn record_tick(&mut self, sample: TickSample) {
        self.ring[self.head] = sample;
        self.head = (self.head + 1) % self.capacity;
        if self.len < self.capacity {
            self.len += 1;
        }
    }

    /// Records the execution cost and object counts for a chunk column.
    pub fn record_chunk_cost(
        &mut self,
        chunk: ChunkPos,
        cost_us: u64,
        entities: u32,
        block_entities: u32,
    ) {
        self.hotspots
            .entry(chunk)
            .and_modify(|entry| {
                entry.total_us = entry.total_us.saturating_add(cost_us);
                entry.samples = entry.samples.saturating_add(1);
                entry.max_us = entry.max_us.max(cost_us);
                entry.entity_count = entities;
                entry.block_entity_count = block_entities;
            })
            .or_insert(ChunkHotspot {
                chunk,
                total_us: cost_us,
                samples: 1,
                max_us: cost_us,
                entity_count: entities,
                block_entity_count: block_entities,
            });
    }

    /// Computes TPS, MSPT percentiles, subsystem averages, and the top `top_n`
    /// chunk hot-spots.
    pub fn snapshot(&self, top_n: usize) -> TelemetrySnapshot {
        let top_hotspots = if top_n == 0 {
            Vec::new()
        } else {
            let mut all: Vec<ChunkHotspot> = self.hotspots.values().copied().collect();
            all.sort_unstable_by(|a, b| {
                b.total_us
                    .cmp(&a.total_us)
                    .then_with(|| a.chunk.x.cmp(&b.chunk.x))
                    .then_with(|| a.chunk.z.cmp(&b.chunk.z))
            });
            all.truncate(top_n);
            all
        };

        if self.len == 0 {
            return TelemetrySnapshot {
                window_ticks: 0,
                tps: 20.0,
                mean_mspt: 0.0,
                p50_mspt: 0.0,
                p95_mspt: 0.0,
                p99_mspt: 0.0,
                max_mspt: 0.0,
                subsystem_avg_us: TickSample::default(),
                top_hotspots,
            };
        }

        let active = &self.ring[..self.len];
        let mut totals_us = Vec::with_capacity(self.len);
        let mut sum_total: u128 = 0;
        let mut sum_world: u128 = 0;
        let mut sum_mods: u128 = 0;
        let mut sum_net: u128 = 0;
        let mut sum_light: u128 = 0;
        let mut sum_save: u128 = 0;

        for s in active {
            totals_us.push(s.total_us);
            sum_total += u128::from(s.total_us);
            sum_world += u128::from(s.world_islands_us);
            sum_mods += u128::from(s.native_mods_us);
            sum_net += u128::from(s.network_us);
            sum_light += u128::from(s.lighting_us);
            sum_save += u128::from(s.save_flush_us);
        }

        totals_us.sort_unstable();
        let n = self.len;
        let n_u128 = n as u128;
        let mean_us = (sum_total as f64) / (n as f64);
        let tps = (1_000_000.0 / mean_us.max(50_000.0)).min(20.0);

        let p50_us = percentile_nearest_rank(&totals_us, 50);
        let p95_us = percentile_nearest_rank(&totals_us, 95);
        let p99_us = percentile_nearest_rank(&totals_us, 99);
        let max_us = totals_us[n - 1];

        let subsystem_avg_us = TickSample {
            tick: 0,
            total_us: (sum_total / n_u128) as u64,
            world_islands_us: (sum_world / n_u128) as u64,
            native_mods_us: (sum_mods / n_u128) as u64,
            network_us: (sum_net / n_u128) as u64,
            lighting_us: (sum_light / n_u128) as u64,
            save_flush_us: (sum_save / n_u128) as u64,
        };

        TelemetrySnapshot {
            window_ticks: n,
            tps,
            mean_mspt: mean_us / 1_000.0,
            p50_mspt: (p50_us as f64) / 1_000.0,
            p95_mspt: (p95_us as f64) / 1_000.0,
            p99_mspt: (p99_us as f64) / 1_000.0,
            max_mspt: (max_us as f64) / 1_000.0,
            subsystem_avg_us,
            top_hotspots,
        }
    }

    /// Formats a compact one-line `/tps` summary including TPS, MSPT
    /// percentiles, and the hottest chunk column.
    pub fn format_tps_line(&self) -> String {
        let snap = self.snapshot(1);
        match snap.top_hotspots.first() {
            Some(top) => format!(
                "TPS: {:.2} | MSPT p50={:.2} p95={:.2} p99={:.2} max={:.2} | top_chunk=({},{}) {}us",
                snap.tps,
                snap.p50_mspt,
                snap.p95_mspt,
                snap.p99_mspt,
                snap.max_mspt,
                top.chunk.x,
                top.chunk.z,
                top.total_us
            ),
            None => format!(
                "TPS: {:.2} | MSPT p50={:.2} p95={:.2} p99={:.2} max={:.2} | top_chunk=none",
                snap.tps, snap.p50_mspt, snap.p95_mspt, snap.p99_mspt, snap.max_mspt
            ),
        }
    }

    /// Clears accumulated chunk hot-spot entries while keeping the ring-buffer
    /// tick history intact.
    pub fn reset_hotspots(&mut self) {
        self.hotspots.clear();
    }
}

fn percentile_nearest_rank(sorted: &[u64], pct: usize) -> u64 {
    let n = sorted.len() as u128;
    let rank = (n * (pct as u128)).div_ceil(100) as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}
