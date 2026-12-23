---
name: hyper-mmt
description: Build and test the active pure-Blood client in mc-client-hyper; marks legacy Horizon Rust crates reference-only.
---

# MC Client Hyper Workflow

Active client development in `mc-client-hyper` lives in `blood-client/` (pure Blood `v0.0.19` + thin C11 `wgpu-native v29` dynamic-load shim), paired with `mc-hyper/blood-server/` (`mchyper-blood`) and `mc-hyper/blood-jvm/` / `blood-mod-aot/`.

The Horizon Rust fork (`crates/horizon-mmt*`, `HORIZON_HOME`, `tools/hyper/sift.ts`, `third_party/mchyper`) is stopped and reference-only. Leave those Rust crates read-only and put all new client work in `blood-client/`.

## Real 1:1 Minecraft asset and world standard

- Load official Mojang `client.jar` textures, `blockstates/*.json`, and `models/block/*.json` directly via `--assets <path/to/1.21.1.jar>` or `$MC_ASSETS_JAR`. Keep the minimal solid-color fallback strictly for isolated unit tests with no JAR on disk.
- Run visual proofs, raycast break/place checks, and frame-rate measurements against real Vanilla 1.21.1 or ATM10 `.mca` worlds served by `mchyper-blood --world <real-world-dir>`, never generated fake islands or tiny mock grids.
- Keep Mojang JARs, extracted assets, player worlds, and credentials out of Git (`python tools/check_public_tree.py`). Keep player profiles and saves read-only.

## Build, test, and verify

See `docs/MC_CLIENT_HYPER.md` and `blood-client/README.md` for full Windows short-path (`%USERPROFILE%\.xwin\splat-desktop`, LLVM `clang.exe`, `wgpu_native.dll`) and Linux `x86-64-v3` (`$HOME/.blood/bin`, `libwgpu_native.so`) build snippets.

Core gates in `blood-client/`:

```sh
BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/*.blood
blood build voxel_client.main -o build/voxel_client
```

On Windows, sync `blood-client/` to a short cache directory (such as `%USERPROFILE%\.cache\win-blood-client`, preserving `.blood`) before running `blood check` / `blood build` so worktree paths do not hit Windows path limits.

## Legacy Horizon Rust reference

Read `crates/horizon-mmt*` or `docs/architecture.md` only when checking how Horizon handled vanilla parity, protocol details, or upstream licensing. Do not add features to Horizon Rust crates or route active client work through `sift.ts` or `HORIZON_HOME`.
