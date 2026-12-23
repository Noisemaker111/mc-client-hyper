# MC Hyper client for Horizon

Play an existing Java Edition modpack in Horizon with the launcher and pack you already have. It works when a modded block looks right in your hand and in the world, changes the server's state, and is still there after you reconnect. [The fork guide](docs/MC_CLIENT_HYPER.md) has the detail.

## Getting going

- Local `main` should contain `crates/horizon-mmt-host` and `tools/hyper/list.ts`; a checkout without them is plain upstream. The `upstream` remote is Horizon's, so look at remotes before publishing.
- `bun tools/hyper/list.ts` lists the commands. Start with `bun tools/hyper/sift.ts test` or `sift.ts clippy`. Full client builds go through `compute`; if a bake fails there, first check the worker can read MMT.
- Keep our work in the Horizon MMT crates, `blood-client/`, fork tools and narrow engine hooks, with upstream licenses, notices, symlinks and skills intact. Fork skills go in `.agents/skills/`.
- **Blood client (`blood-client/`) & real-assets-only rule:** load all blockstates, block models, block textures, colormaps, HUD sprites, sun, and clouds straight from a real local Mojang `1.21.1/client.jar`, and verify against real Vanilla `.mca` worlds at real render distance (zero procedural placeholder textures, zero synthetic fake islands, zero custom watermark HUDs). Keep F3 debug off by default in screenshots, verify via headless 1080p PNGs instead of popping interactive windows unattended, and gate changes with `BLOOD_RT_SCRUB=1 blood test`, `blood check`, `blood lint`, and `blood build`.

## Staying in step with the other two repos

- MC Hyper owns the server simulation and the shared Java execution source; Horizon builds a pinned mirror of the world-independent part. `bun tools/hyper/sync-dispatch.ts --check` compares against the sibling server; review the pin and file list when adopting a shared fix.
- MMT owns version data, loader rules and Java references. Use the Git dependency and lockfile (no copied tables or local path dependencies); `MMT_ROOT` picks knowledge files at runtime, and its revision and fingerprint should match the server's.
- `bun tools/hyper/dispatch-proof.ts RUN` replays a trusted Java transcript. Native fallback is decided before entering a frame, so exceptions and writes happen once.
- Proof of play is a real registration, matching server IDs and something visible, with live placement and reconnect each checked. A model file, channel declaration or draw command on its own shows nothing. `bun tools/hyper/prove-client.ts` finds coverage gaps.

## Protecting the player and the fork

- The player's profiles and saves are read-only. Staged bundles, baked assets and compiled objects live in managed caches keyed by artifact and MMT inputs. Tests use a fresh `HORIZON_HOME` and `--game-dir`, with `HORIZON_NO_AUDIO=1` and `--offscreen` when unattended. Launcher credentials stay out of logs.
- Mojang jars, assets and decompiled source never go in commits. Crate boundaries are in `tools/check_layers.py`; [upstream architecture](docs/architecture.md) explains them.
- Match vanilla math and random draw order with `horizon_core::jmath` and `horizon_core::random`, localize UI with `Text::tr` or `lang::get`, keep controller access, and follow the [HDR pass rules](docs/hdr-passes.md).

## Landing

`door` runs the layer check, rustfmt, clippy and tests for the crates you touched, then fast-forwards `main`. `door status --wait` blocks until the after-land suites finish, which beats sleeping or logging into the runner to look.
