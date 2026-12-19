# MC Client Hyper

Open-source `LGPL-3.0-or-later` fork of `horizon-rust/horizon` integrating `modding-accelerator`'s shared `mmt-layer` and Cranelift AOT Java-mod execution directly inside Horizon's native Rust engine. The target is a single drop-in `mcclient-hyper` runtime for existing CurseForge, Prism, Modrinth, and vanilla launchers (intercepting `javaw.exe` flags in place, never asking players to switch launchers).

Fork architecture and verified Horizon seams: [docs/MC_CLIENT_HYPER.md](docs/MC_CLIENT_HYPER.md). Upstream Horizon crate map: [docs/architecture.md](docs/architecture.md).

The shared goal is a real join, craft and reconnect against the MC Hyper Rust server. Pin the version and MMT fingerprint. A successful pack scan only proves discovery. Check the push destination because upstream belongs to Horizon.

## Commands

- Discover fork tools: `bun tools/hyper/list.ts`
- Fast inner loop (`horizon-mmt*` crates only): `bun tools/hyper/sift.ts test` and `bun tools/hyper/sift.ts clippy`
- On Windows without MSVC, the parity report routes the bake and scoped Cargo checks through Compute. Check that the worker can read MMT before interpreting a failed bake.
- Client parity gaps: `bun tools/hyper/prove-client.ts`
- Compare shared API behavior with compiled calls. Reuse a verified transcript with `bun tools/hyper/dispatch-proof.ts RUN`. Keep full-pack scans explicit and use isolated inputs. A native fallback must run original bytecode before any write in the frame, preserve exceptions and state, and never retry an executed frame. Model files alone do not prove registration.
- Fast fork pothole check: `repo-check --potholes .`

## Fork and MMT boundaries

- Keep fork code inside `crates/horizon-mmt*`, `tools/hyper/`, and thin Horizon seam hooks so `git fetch upstream && git merge upstream/main` stays nearly conflict-free.
- Preserve upstream `LICENSE`, `THIRD_PARTY_NOTICES.md`, `CLAUDE.md` symlink, and `.claude/skills/` untouched to avoid upstream merge conflicts; add fork skills under `.agents/skills/`.
- Ingest `mmt-layer` live from `Noisemaker111/minecraft-modding-tools` (set `MMT_ROOT=../modding-accelerator` at runtime for uncommitted local edits). Never copy MMT JSON tables into this repo or switch `Cargo.toml` to a local `path` dependency.
- Never mutate a player's modpack directory (`mods/`, `saves/`, `config/`, `options.txt`); write baked assets, staged `.hmod` bundles, and AOT objects only under managed cache paths keyed by `(artifact_sha256, mmt_fingerprint)`.
- Keep heavy full `horizon-client` and `horizon-game` Rust builds off this PC via `compute` (`compute run --need cpu`); local inner loops stay scoped to `horizon-mmt*` via `bun tools/hyper/sift.ts`.

## Upstream Horizon invariants

- Never commit Mojang game jars, assets, or decompiled source (`tools/check_public_tree.py`).
- Isolate game runs with fresh `HORIZON_HOME`, `--game-dir`, `HORIZON_NO_AUDIO=1`, and `--offscreen` so tests never touch user profiles or grab focus.
- Respect Horizon crate layers (`tools/check_layers.py`): engine uses engine, platform uses engine + platform, Horizon uses platform + Horizon only.
- Match vanilla math and RNG draw order through `horizon_core::jmath` and `horizon_core::random` when touching gameplay or worldgen crates.
- Keep user-facing strings localized (`Text::tr` / `lang::get`) and controller/HDR changes compliant with [docs/hdr-passes.md](docs/hdr-passes.md) when editing upstream client UI or rendering crates.
