# MC Hyper client for Horizon

Run existing Java Edition mods inside Horizon while preserving the player's launcher and pack. **North Star:** any mod, any modpack, and any version (`1.7.10`–`26.x`) across Forge, NeoForge, Fabric, Quilt, and Paper — tracked in the unified cross-version scoreboard at `../mc-hyper/scoreboard.md`. Verify that a registered block looks right in the hand and world, changes the server's state and survives reconnect. See [the fork guide](docs/MC_CLIENT_HYPER.md).

**Operating model:** Jon sets product direction (non-technical partner). Agents own implementation, proof, keeping the shared scoreboard truthful, and pushing verified trunk commits so new chats never start behind.

## Work on the client

- Treat each player journey as an acceptance check for reusable support. Use MMT's versioned observations and keep independent client evidence.
- Resolve IDs from registrations and wire assignments, assets from declared resources and pack precedence, and side from loader metadata. Filenames, paths and field spellings are search hints. Never guess a binding, model, state or success from them. Exercise missing providers and changed resources on a disposable profile.

- Use `bun tools/hyper/sift.ts test` for Rust integration checks and `bun test tools/hyper` for fork tools. Route full client builds through Compute. The `upstream` remote belongs to Horizon.
- Keep integration in the Horizon MMT crates, fork tools and narrow engine hooks. Preserve upstream licenses, notices, symlinks and skills. Put fork skills under `.agents/skills/`.

## Keep the runtimes aligned

- MC Hyper owns server simulation and shared Java execution. MMT owns version data, loader rules and Java references. Use `bun tools/hyper/oracle.ts check` for shared changes. See [the fork guide](docs/MC_CLIENT_HYPER.md#update-the-shared-execution-code) when adopting a new server revision.
- Decide on native fallback before entering the frame. Preserve exceptions and writes without re-executing the frame.
- Require actual registrations, matching server IDs and visible results. Check live placement and reconnect independently. A model file, channel declaration or draw command alone cannot establish play. Use `bun tools/hyper/prove-client.ts` for coverage gaps and the fork guide for desktop evidence.

## Protect the player and the fork

- Keep original profiles and saves read-only. Put staged bundles, baked assets and compiled objects in managed caches keyed by artifact and MMT inputs. Use fresh `HORIZON_HOME` and `--game-dir` for tests, with `HORIZON_NO_AUDIO=1` and `--offscreen` for unattended checks. Keep launcher credentials out of logs.
- Keep Mojang jars, assets and decompiled source out of commits. Run `python tools/check_public_tree.py` and respect the crate boundaries checked by `tools/check_layers.py`. See [upstream architecture](docs/architecture.md).
- Match vanilla math and random draw order with `horizon_core::jmath` and `horizon_core::random`. Localize UI with `Text::tr` or `lang::get`, preserve controller access and follow [HDR pass rules](docs/hdr-passes.md).
