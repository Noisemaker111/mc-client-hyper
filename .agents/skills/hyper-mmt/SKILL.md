---
name: hyper-mmt
description: Build and test the active pure-Blood client runtime in mc-client-hyper; blood-client and the Horizon Rust crates are frozen reference.
---

# MC Client Hyper Workflow

Active client work lives in `blood-client-runtime/`: it runs unmodified Mojang `client.jar` and mod JARs in Blood, paired with `mc-hyper/blood-server/` (`mchyper-blood`) and the shared JVM core in `mc-hyper/blood-jvm/` and `blood-mod-aot/`.

`blood-client/`, the Horizon Rust crates (`crates/horizon-mmt*`), `tools/hyper/sift.ts`, `HORIZON_HOME` and `third_party/mchyper` are frozen reference. Do not add code to them.

## Real 1:1 standard

- Execute the real game and mod bytecode and load real assets from `client.jar`; no hand-written game or UI code.
- Run visual, raycast and frame-rate proofs against real Vanilla 1.21.1 or ATM10 `.mca` worlds served by `mchyper-blood --world <real-world-dir>`, never generated islands or mock grids.
- Keep Mojang JARs, extracted assets, player worlds and credentials out of Git, and profiles and saves read-only.

## Build and test

The edit loop is one `blood test` (from Windows, `blood-t3 blood-client-runtime -- test`). Add `BLOOD_RT_SCRUB=1 blood test --release` only for memory, FFI or unsafe changes and releases. Build and run details are in `blood-client-runtime/README.md`.
