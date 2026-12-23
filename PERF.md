# MC Client Hyper — Performance Ledger

Active client rendering and live-play performance is measured in [`blood-client/`](blood-client/README.md) against real Mojang 1.21.1 `client.jar` textures and real Vanilla/ATM10 `.mca` worlds served by `mchyper-blood --world <real-world-dir>` (never tiny mock grids or placeholder textures). See [`blood-client/README.md`](blood-client/README.md) for current live 25-chunk 1080p measurements.

## Historical: Wave 4 pack-ingestion ledger (stopped Horizon Rust/Bun fork)

The measurements below come from the earlier Horizon Rust/Bun fork (`tools/hyper/startup-bench.ts`, now reference-only) and remain useful as ATM10 pack-ingestion and RTX 3070 stock-frame baselines.

The number a pack-installer/loader user feels: **cold time from a 494-jar modpack
directory to a fully indexed, census-complete pack state**, and the warm time after that.
Secondary: CPU-seconds, peak RSS, bytes actually read.

`bun tools/hyper/startup-bench.ts --tier atm10 --runs 3` measures it permanently.
Stages (per run, cold then warm, one JSONL line each in `.tmp/startup-bench.jsonl`):

- **A** — directory discovery + metadata + SHA-256 hashing (content-address key for every cache below)
- **B** — ZIP central-directory + class constant-pool family census (`tools/hyper/jar-census.ts`)
- **C** — per-jar blockstate/model/recipe/asset/metadata index scan from the central directory only

> ⚠️ Honesty note: A+B+C is the pack-ingestion pipeline that precedes launch, **not** a
> measured full playable-client boot. "Cold" here means *no application cache* — the OS
> page cache is warm after the first touch of the pack (dropping it needs admin; the
> interleaved A/B below keeps both sides in the same cache state, and the very first
> legacy run is reported separately as first-touch).

## Hardware (this PC, measured 2026-12-17)

- CPU: AMD Ryzen 9 3900X, 12 cores / 24 threads; RAM 64 GiB.
- GPU: NVIDIA GeForce RTX 3070, 8 GiB GDDR6, driver 610.88, max clocks 2100 MHz core / 7001 MHz mem.
- Pack: real ATM10 (`All the Mods 10 - ATM10/mods`), **494 jars, 1,477,832,323 bytes**,
  837,975 ZIP entries, 136,729 class entries, 53,529 blockstates, 200,138 models,
  131,306 recipes, 880 metadata (mods.toml/mixins), 2,434,077,247 uncompressed bytes.

## Headline real-user numbers

| path | cold | warm | source |
| --- | --- | --- | --- |
| Stock Java ATM10 launch | ~120 s, 10+ GB RAM | — | task-reported figure, **not measured this wave** (see ledger) |
| MC Client Hyper ingestion A+B+C (494 jars) | **2,492–2,838 ms** (3-run mean cold total 2,838 ms; repeat invocation 2,492 ms) | **9 ms** | measured, inv 3–4 below |
| └ A hash | 817–966 ms (1.6 GB/s effective) | 6–7 ms (stat-only) | `A_hash_*` |
| └ B census | 1,248–1,507 ms, 10.2 CPU-s/run-1 | 2 ms | `B_census_*` |
| └ C index | 327–427 ms, 124,034,499 bytes read | 0–1 ms | `C_index_*` |

Tier slices (same bench): Tier-1 (3 jars) cold 55 ms / warm 0 ms; Tier-2 (20 jars,
`tools/hyper/tier2-slice.json`) cold 220 ms / warm 1 ms.

Peak RSS during the ATM10 bench: ~400 MB (Stage A), ~300 MB (Stage B) — versus the
10+ GB stock-Java figure above. CPU-seconds per cold run: A 2.14 s, B 10.17 s, C 0.38 s.

### RTX 3070 frame baselines (from `mc-hyper/PERF.md`, 2026-12-10, not re-measured)

1920×1080, render distance 8 unless noted, means of 3 repeats on this same RTX 3070:

| scene | vanilla GL | Sodium GL | Sodium Vulkan | floor gap |
| --- | --- | --- | --- | --- |
| steady terrain | 1,783 FPS (0.53 ms p50) | 1,995 FPS (0.47 ms) | 3,555 FPS (0.28 ms) | GPU busy only 51–69%: render-thread bound |
| 256 mobs in view | 301 FPS (3.06 ms) | 480 FPS (1.82 ms) | 634 FPS (1.45 ms) | 6.0 µs CPU/mob vs ~0.5 µs GPU-skinning floor (~12×) |
| 1,000 mobs, rd 32 | 107 FPS | 154 FPS | 183 FPS | vanilla misses 144 Hz 100% of frames |
| 3,000 mobs, rd 16/32 | 38–45 FPS | 57–61 FPS | 62 FPS | 100% of frames miss 144 Hz in every config |
| storage room 2,583 block entities, rd 32 | 108 FPS | 179 FPS | 214 FPS | 1.4–1.9 µs/block-entity/frame for static geometry (floor ~0) |

Owner there: the render thread (CPU busy ≈ frame time, GPU 20–78% busy). The 3070 is
never the limit in these scenes; per-mob/per-block-entity CPU vertex building is.
Full tables: `PERF.md` §Client in the mc-hyper project.

## Physical floors vs measured

Floors from published hardware rates applied to the measured byte counts
(1,477,832,323 jar bytes; 124,034,499 CD-tail bytes; ~700 MB class-entry inflate est.):

| stage | unavoidable work | floor | measured now | gap |
| --- | --- | --- | --- | --- |
| A cold read | 1.478 GB ÷ ~7 GB/s NVMe seq (PCIe 4.0 x4 nameplate) | ~211 ms | 817–966 ms | ~4× (hash runs on one JS thread in the pool) |
| A cold SHA-256 | 1.478 GB ÷ ~1.5 GB/s/core SHA-NI; ÷8 cores | ~123 ms (parallel) | included above | hash is the serial sub-stage; parallelising it in workers is next |
| B cold inflate+scan | read 1.478 GB (~211 ms) ∥ inflate ~700 MB ÷ ~300 MB/s/core ÷ 8 cores (~290 ms) | ~350–500 ms | 1,248–1,507 ms | ~3× (JS CP-walk + native prefilter scans) |
| B legacy serial (pre-redesign) | same work, 1 thread, full decode | ~350–500 ms | 25,314 ms first-touch; 12,848 ms median warm-cache interleaved | 25–50× |
| C cold CD read+parse | 124 MB ÷ 7 GB/s ≈ 18 ms + parse 837,975 CD entries | ~60–120 ms | 327–427 ms | ~3–5× (single-thread JS CD parse; parallelise next) |
| A/B/C warm | stat 494 files (~10 µs each) + cache lookups | ~5 ms | 9 ms total | ~1.8× — near floor |
| RTX 3070 pixel flood | 2.07 Mpixel × overdraw ÷ 166 Gpix/s | ~12.5 µs/layer | GPU busy 160–350 µs/frame steady | 3–7×, but not the limit (CPU-bound) |
| RTX 3070 VRAM bandwidth | 448 GB/s GDDR6 (7001 MHz × 256-bit) | — | vertex upload 6.8–8.8 MB/s flying | 0.03% of PCIe 31.5 GB/s — no gap |
| RTX 3070 compute | 20.3 TFLOP/s FP32 (5,888 lanes × 1.73 GHz) | — | entity vertex building on CPU: 5.1–10.5 µs/mob | ~10–15× vs GPU-skinned floor (~0.5 µs/mob, est.) |

## Assumption ledger

| assumption | kind | note |
| --- | --- | --- |
| family counts after redesign must be **exactly** identical on all 494 jars | requirement | task brief; asserted in interleaved A/B and unit test |
| never mutate the player's pack directory; caches only under managed `.tmp` paths | requirement | repo `AGENTS.md`; pack-invariance unit test snapshots hashes before/after |
| cache keys are `(artifact_sha256, …)` content addresses | requirement | repo `AGENTS.md` managed-cache rule |
| ASCII patterns match byte-wise: modified UTF-8 stores ASCII bytes verbatim, so native byte `includes` ≡ decoded-string `includes` for every pattern | law | verified empirically: identical counts + identical first-hit examples on 494 jars |
| only constant-pool Utf8 constants may hit (bytecode tail bytes cannot) | requirement | legacy semantics preserved; unit-tested with pattern bytes planted in the class tail |
| "cold" = no app cache, OS page cache may be warm | choice (disclosed) | interleaved A/B keeps both engines in the same cache state |
| stock Java ATM10 ≈120 s / 10+ GB RAM | choice (task-reported) | **not measured this wave**; do not quote as measured |
| worker pool cap 8 | choice | `min(8, availableParallelism())`; 24-thread box could run more — measured, not guessed, next |
| NVMe ~7 GB/s, SHA-NI ~1.5 GB/s/core, zlib ~300 MB/s/core floors | law (published rates) | nameplate/class rates, not this-disk measured; gaps are ±~2× |
| GPU-skinning floor ~0.5 µs/mob | choice (estimate from `mc-hyper/PERF.md`) | kernel not yet built |

## Experiment ledger

| # | hypothesis | predicted | measured | parity / quality | kept? |
| --- | --- | --- | --- | --- | --- |
| E0 | legacy serial census is the bottleneck (inflate-everything + decode-every-Utf8 + 16-family string scan per ref, 1 thread) | — (baseline) | **25,314 ms** first-touch, 136,571 classes counted, 494 jars | golden counts saved (`.tmp/before-census.json`) | baseline |
| E1 | CP-structure-only targeted scan (native `Buffer.includes` prefilter → CP-scoped verify, decode only on hit) removes the decode+string-scan cost | 3–6× | prototype serial **4,704 ms** (5.4× vs E0); final serial interleaved median **6,059 ms** vs legacy warm median 12,848 ms (2.1× warm-to-warm) | counts identical on 494 jars | yes |
| E2 | bounded worker pool (≤8, size-bin-packed jars) parallelises inflate+scan | +4–8× over E1 | interleaved pairs: legacy 11,134 / 12,848 / 13,854 ms vs async **1,334 / 1,999 / 1,573 ms** → median **1,573 ms = 8.2× warm-to-warm, 16.1× vs E0 first-touch** | **PARITY-OK all 3 pairs**, all 16 family counts identical (Screen/GUI 321, ClientSetupEvents 296, Mixin 271, DeferredRegister 260, EntityRenderer/RenderType 252, Fluid 243, ModConfig 229, Menu/Container 218, CustomPacketPayload 213, JEI/EMI 177, BakedModel 162, LegacyNetworking 160, BlockEntityRenderer 155, KeyMapping 141, GeckoLib/Animation 27, KubeJS 12); first-hit examples identical. Classes scanned 136,570 vs legacy 136,571 (legacy counts one extra class on the jar that completes all 16 families — break-after-increment quirk; counts unaffected) | yes |
| E3 | Stage C needs only EOCD tail + central directory, not whole jars | ~12× fewer bytes read | **124,034,499 bytes read vs 1,477,832,323 (11.9×)**; 327–427 ms for 837,975 entries | index totals cross-checked cold vs warm in tests | yes |
| E4 | content-addressed warm caches (stat-keyed hashes; sha-keyed census/index) collapse warm startup | ~0 ms | **warm total 9 ms** (A 6–7 ms, B 2 ms, C 0–1 ms), 0 jar bytes read | warm counts == cold counts (tests + bench families) | yes |

### Next highest-leverage redesign

Stage C is now the largest *relative* gap creator after B: 327–427 ms single-threaded
JS parsing of 837,975 central-directory entries for ~124 MB of reads (floor ~60–120 ms).
Parallelise `readJarIndex` across the same worker pool (each worker reads tail+CD of its
shard) — predicted ~80–120 ms. Second: move Stage A hashing into the worker pool
(1.6 GB/s → ~8 cores ≈ 300–400 ms wall, read-bound ~211 ms floor). Together those take
cold A+B+C from ~2.5 s toward the ~0.9–1.2 s combined floor; beyond that, only *doing
less work* helps (e.g. persist the Stage C index keyed by sha256 at bake time so a
cold pack dir needs no CD parse at all — the E4 warm path, made durable).
