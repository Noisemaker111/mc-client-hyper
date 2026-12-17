use std::hint::black_box;
use std::time::Instant;

use mchyper_core::telemetry::{TickSample, TickTelemetry};
use mchyper_core::ChunkPos;

fn assert_approx_eq(actual: f64, expected: f64, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff < 1e-9,
        "{label}: expected {expected}, got {actual} (diff {diff})"
    );
}

#[test]
fn exact_percentile_and_tps_math_proof() {
    let mut telemetry = TickTelemetry::new(100);

    // Feed 100 samples (200..=20_000 us in steps of 200 us) in scrambled order.
    for i in 0..100usize {
        let rank = (i * 37) % 100;
        let val = ((rank as u64) + 1) * 200;
        telemetry.record_tick(TickSample {
            tick: i as u64,
            total_us: val,
            world_islands_us: val / 2,
            native_mods_us: val / 4,
            network_us: val / 10,
            lighting_us: val / 10,
            save_flush_us: val / 20,
        });
    }

    let snap = telemetry.snapshot(5);
    assert_eq!(snap.window_ticks, 100);
    assert_approx_eq(snap.tps, 20.0, "tps under 50ms budget");
    assert_approx_eq(snap.mean_mspt, 10.10, "mean_mspt");
    assert_approx_eq(snap.p50_mspt, 10.00, "p50_mspt");
    assert_approx_eq(snap.p95_mspt, 19.00, "p95_mspt");
    assert_approx_eq(snap.p99_mspt, 19.80, "p99_mspt");
    assert_approx_eq(snap.max_mspt, 20.00, "max_mspt");
    assert_eq!(
        snap.subsystem_avg_us,
        TickSample {
            tick: 0,
            total_us: 10_100,
            world_islands_us: 5_050,
            native_mods_us: 2_525,
            network_us: 1_010,
            lighting_us: 1_010,
            save_flush_us: 505,
        }
    );

    // Degraded TPS proof: mean == 100 ms (100_000 us) => exact 10.0 TPS.
    let mut degraded = TickTelemetry::new(100);
    for i in 0..100u64 {
        let total_us = if i % 2 == 0 { 50_000 } else { 150_000 };
        degraded.record_tick(TickSample {
            tick: i,
            total_us,
            world_islands_us: total_us,
            ..TickSample::default()
        });
    }
    let degraded_snap = degraded.snapshot(0);
    assert_eq!(degraded_snap.window_ticks, 100);
    assert_approx_eq(degraded_snap.tps, 10.0, "degraded tps at 100ms mean");
    assert_approx_eq(degraded_snap.mean_mspt, 100.0, "degraded mean_mspt");
    assert_approx_eq(degraded_snap.p50_mspt, 50.0, "degraded p50_mspt");
    assert_approx_eq(degraded_snap.p95_mspt, 150.0, "degraded p95_mspt");
    assert_approx_eq(degraded_snap.p99_mspt, 150.0, "degraded p99_mspt");
    assert_approx_eq(degraded_snap.max_mspt, 150.0, "degraded max_mspt");

    // Empty and zero-capacity clamping checks.
    let empty = TickTelemetry::new(0);
    assert_eq!(empty.window_capacity(), 1);
    let empty_snap = empty.snapshot(4);
    assert_eq!(empty_snap.window_ticks, 0);
    assert_approx_eq(empty_snap.tps, 20.0, "empty tps");
    assert_approx_eq(empty_snap.mean_mspt, 0.0, "empty mean_mspt");
}

#[test]
fn ring_buffer_wraparound_evicts_old_ticks_cleanly() {
    let mut telemetry = TickTelemetry::new(100);

    // 400 old slow ticks (250 ms each) that must be completely evicted.
    for tick in 0..400u64 {
        telemetry.record_tick(TickSample {
            tick,
            total_us: 250_000,
            world_islands_us: 200_000,
            native_mods_us: 50_000,
            ..TickSample::default()
        });
    }

    // 100 newest fast ticks: 1_000..=1_990 us in steps of 10 us.
    for i in 0..100u64 {
        let total_us = 1_000 + i * 10;
        telemetry.record_tick(TickSample {
            tick: 400 + i,
            total_us,
            world_islands_us: 400,
            native_mods_us: 300,
            network_us: 100,
            lighting_us: 100,
            save_flush_us: 100,
        });
    }

    let snap = telemetry.snapshot(1);
    assert_eq!(snap.window_ticks, 100);
    assert_approx_eq(snap.tps, 20.0, "tps after slow-tick eviction");
    assert_approx_eq(snap.mean_mspt, 1.495, "mean_mspt of newest 100 ticks");
    assert_approx_eq(snap.p50_mspt, 1.49, "p50_mspt of newest 100 ticks");
    assert_approx_eq(snap.p95_mspt, 1.94, "p95_mspt of newest 100 ticks");
    assert_approx_eq(snap.p99_mspt, 1.98, "p99_mspt of newest 100 ticks");
    assert_approx_eq(snap.max_mspt, 1.99, "max_mspt of newest 100 ticks");
    assert_eq!(snap.subsystem_avg_us.world_islands_us, 400);
    assert_eq!(snap.subsystem_avg_us.native_mods_us, 300);
    assert_eq!(snap.subsystem_avg_us.network_us, 100);
    assert_eq!(snap.subsystem_avg_us.lighting_us, 100);
    assert_eq!(snap.subsystem_avg_us.save_flush_us, 100);
}

#[test]
fn hotspot_attribution_and_negative_control() {
    let mut telemetry = TickTelemetry::new(100);
    telemetry.record_tick(TickSample {
        tick: 1,
        total_us: 260,
        world_islands_us: 120,
        native_mods_us: 80,
        network_us: 30,
        lighting_us: 20,
        save_flush_us: 10,
    });
    telemetry.record_tick(TickSample {
        tick: 2,
        total_us: 620,
        world_islands_us: 300,
        native_mods_us: 200,
        network_us: 60,
        lighting_us: 40,
        save_flush_us: 20,
    });

    // 4 bases x 16 chunks = 64 chunks.
    let base_origins = [
        (0, 0),     // Base 0
        (-20, 0),   // Base 1
        (0, -20),   // Base 2
        (10, -10),  // Base 3 (contains (12, -8))
    ];
    let spiked = ChunkPos::new(12, -8);

    for (base_idx, (bx, bz)) in base_origins.iter().enumerate() {
        for dx in 0..4 {
            for dz in 0..4 {
                let chunk = ChunkPos::new(bx + dx, bz + dz);
                if chunk != spiked {
                    telemetry.record_chunk_cost(
                        chunk,
                        15 + ((base_idx as u64) * 3) + ((dx + dz) as u64),
                        2,
                        1,
                    );
                }
            }
        }
    }

    // Deliberately spike Base 3 chunk (12, -8) across 5 samples totaling 8_500 us.
    let spike_costs = [1_200, 1_500, 2_400, 1_800, 1_600];
    for (idx, cost) in spike_costs.iter().enumerate() {
        telemetry.record_chunk_cost(spiked, *cost, 130 + idx as u32, 60 + idx as u32);
    }

    let snap = telemetry.snapshot(5);
    assert_eq!(snap.top_hotspots.len(), 5);
    assert_eq!(snap.top_hotspots[0].chunk, spiked);
    assert_eq!(snap.top_hotspots[0].total_us, 8_500);
    assert_eq!(snap.top_hotspots[0].samples, 5);
    assert_eq!(snap.top_hotspots[0].max_us, 2_400);
    assert_eq!(snap.top_hotspots[0].entity_count, 134);
    assert_eq!(snap.top_hotspots[0].block_entity_count, 64);

    let line = telemetry.format_tps_line();
    assert_eq!(
        line,
        "TPS: 20.00 | MSPT p50=0.26 p95=0.62 p99=0.62 max=0.62 | top_chunk=(12,-8) 8500us"
    );

    // Negative control: reset_hotspots clears chunk hotspots while retaining tick history,
    // and equal-cost chunks tie-break deterministically by (chunk.x, chunk.z).
    telemetry.reset_hotspots();
    let after_reset = telemetry.snapshot(5);
    assert_eq!(after_reset.window_ticks, 2);
    assert!(after_reset.top_hotspots.is_empty());
    assert!(telemetry.format_tps_line().ends_with("top_chunk=none"));

    telemetry.record_chunk_cost(ChunkPos::new(5, 1), 500, 1, 0);
    telemetry.record_chunk_cost(ChunkPos::new(-3, 9), 500, 1, 0);
    telemetry.record_chunk_cost(ChunkPos::new(-3, -2), 500, 1, 0);
    let tied = telemetry.snapshot(3);
    assert_eq!(
        tied.top_hotspots
            .iter()
            .map(|h| h.chunk)
            .collect::<Vec<_>>(),
        vec![
            ChunkPos::new(-3, -2),
            ChunkPos::new(-3, 9),
            ChunkPos::new(5, 1),
        ]
    );
}

#[test]
fn record_tick_overhead_under_5us_even_in_debug() {
    let mut telemetry = TickTelemetry::new(1_200);

    // Warm up ring cache lines.
    for i in 0..100u64 {
        telemetry.record_tick(TickSample {
            tick: i,
            total_us: 300,
            ..TickSample::default()
        });
    }

    let start = Instant::now();
    for i in 0..10_000u64 {
        telemetry.record_tick(black_box(TickSample {
            tick: i,
            total_us: 450,
            world_islands_us: 200,
            native_mods_us: 120,
            network_us: 50,
            lighting_us: 40,
            save_flush_us: 40,
        }));
    }
    let elapsed = start.elapsed();
    let mean_us_per_tick = (elapsed.as_nanos() as f64) / 10_000.0 / 1_000.0;
    println!(
        "record_tick overhead: {mean_us_per_tick:.4} us/tick ({} ns total for 10,000 ticks)",
        elapsed.as_nanos()
    );
    assert_eq!(telemetry.snapshot(0).window_ticks, 1_200);
    assert!(
        mean_us_per_tick < 5.0,
        "expected < 5.0 us/tick overhead, measured {mean_us_per_tick:.4} us/tick"
    );
}
