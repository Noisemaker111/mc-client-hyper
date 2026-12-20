# MC Hyper client for Horizon

Run existing Java Edition mods inside Horizon while preserving the player's launcher and pack. Verify that a registered block looks right in the hand and world, changes the server's state and survives reconnect. See [the fork guide](docs/MC_CLIENT_HYPER.md).

## Check the checkout

- Treat each player journey as an acceptance check for reusable support. Share execution fixes through the pinned server mirror. Use MMT's versioned observations and the server's `docs/compatibility-workflow.md` for cross-pack measurements. Keep independent client evidence.
- Resolve IDs from registrations and wire assignments, assets from declared resources and pack precedence, and side from loader metadata. Filenames, paths and field spellings are search hints. Never guess a binding, model, state or success from them. Exercise missing providers and changed resources on a disposable profile.

- Verify local `main` contains `crates/horizon-mmt-host` and `tools/hyper/list.ts`. An upstream-only checkout lacks the fork. Inspect remotes before publishing. The `upstream` remote belongs to Horizon.
- Discover commands with `bun tools/hyper/list.ts`. Start with `bun tools/hyper/sift.ts test` or `bun tools/hyper/sift.ts clippy`. Route full client builds through Compute. Verify the worker can read MMT before diagnosing a bake failure.
- Keep integration in the Horizon MMT crates, fork tools and narrow engine hooks. Preserve upstream licenses, notices, symlinks and skills. Put fork skills under `.agents/skills/`.

## Keep the runtimes aligned

- MC Hyper owns server simulation and the shared Java execution source. Horizon builds a pinned mirror of the world-independent subset. Check `bun tools/hyper/sync-dispatch.ts --check` against the sibling server. Review the pin and file list when adopting shared fixes.
- MMT owns version data, loader rules and Java references. Keep the Git dependency and lockfile. `MMT_ROOT` selects knowledge files at runtime. Verify the revision and fingerprint against the server. Avoid copied tables and local path dependencies.
- Replay a trusted Java transcript with `bun tools/hyper/dispatch-proof.ts RUN`. Decide on native fallback before entering the frame. Preserve exceptions and writes without re-executing the frame.
- Require actual registrations, matching server IDs and visible results. Check live placement and reconnect independently. A model file, channel declaration or draw command alone cannot establish play. Use `bun tools/hyper/prove-client.ts` for coverage gaps and the fork guide for desktop evidence.

## Protect the player and the fork

- Keep original profiles and saves read-only. Put staged bundles, baked assets and compiled objects in managed caches keyed by artifact and MMT inputs. Use fresh `HORIZON_HOME` and `--game-dir` for tests, with `HORIZON_NO_AUDIO=1` and `--offscreen` for unattended checks. Keep launcher credentials out of logs.
- Keep Mojang jars, assets and decompiled source out of commits. Run `python tools/check_public_tree.py` and respect the crate boundaries checked by `tools/check_layers.py`. See [upstream architecture](docs/architecture.md).
- Match vanilla math and random draw order with `horizon_core::jmath` and `horizon_core::random`. Localize UI with `Text::tr` or `lang::get`, preserve controller access and follow [HDR pass rules](docs/hdr-passes.md).
