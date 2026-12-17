# MC Client Hyper — Integrated Horizon + MMT Fork

MC Client Hyper is an open-source (**LGPL-3.0-or-later**) fork of `horizon-rust/horizon` that integrates `modding-accelerator` (`mmt-layer`) and Cranelift AOT Java-mod execution directly inside Horizon's native Rust engine — designed as a **single drop-in runtime file** for existing CurseForge, Prism, Modrinth, and vanilla Minecraft instances (never asking players to switch to another launcher or rebuild their modpacks).

## Drop-In UX (Zero New Launcher)

- Players point their existing CurseForge / Prism / Modrinth instance's Java executable setting at `mcclient-hyper` (or drop it into the instance folder).
- `mcclient-hyper` intercepts standard launcher `javaw.exe` invocations (`-Xmx...`, `--gameDir`, `--assetsDir`, `--version`, `--username`, `--accessToken`), auto-reads CurseForge `minecraftinstance.json` / Modrinth `profile.json` / Prism `mmc-pack.json`, ignores JVM heap/GC flags, bakes assets once into a cache keyed by `(pack + MMT fingerprint)`, and launches straight into the integrated Horizon runtime using the player's existing `mods/`, `saves/`, `config/`, `kubejs/`, `resourcepacks/`, and `options.txt` in place.

## Shared MMT Layer Architecture

```
            [ modding-accelerator (MMT) ]  <-- Single source of truth
              knowledge/*.json + coverage/changes/ (1.7.10-26.3)
              exported via crates/mmt-layer (SHA-256 fingerprinted)
                      /                          \
                     v                            v
         [ mc-hyper (Server) ]         [ mc-client-hyper (Horizon Fork) ]
         Pure-Rust zero-JVM server       • crates/horizon-mmt        (live mmt-layer + 1.7.10->26.3 routes)
                                         • crates/horizon-mmt-assets (bake-once model/atlas/recipe cache)
                                         • crates/horizon-mmt-aot    (Cranelift AOT jar cache planner)
                                         • crates/horizon-mmt-cli    (links directly with horizon-mod-package)
                                         • Native integration into Horizon's wgpu renderer, registries & runtime
```

## Fork Hygiene & Merge Discipline

- Keep 95%+ of MC Client Hyper code inside `crates/horizon-mmt*` and `tools/hyper/` so `git fetch upstream && git merge upstream/main` stays nearly conflict-free.
- Never copy `modding-accelerator` JSON tables into this repository; always ingest live via `mmt-layer` (`https://github.com/Noisemaker111/minecraft-modding-tools.git`, or set `MMT_ROOT=../modding-accelerator` for instant uncommitted local edits).
- Never mutate a user's original modpack directory; write baked caches, staged `.hmod` folders, and AOT `.o` files only inside managed cache paths keyed by `(artifact_sha256, mmt_fingerprint)`.
- Never compile the full `horizon-client` binary inside inner loops; use `bun tools/hyper/sift.ts test` (`<2s` scoped to `horizon-mmt*` crates) and reserve full `horizon-client` builds for Rung-3 live gameplay proofs.

## Toolshed Commands

- `bun tools/hyper/sift.ts check|test|clippy`: fast structured Rust check/test/clippy scoped to `horizon-mmt*` crates (`--json`).
- `bun tools/hyper/mmt-scoop.ts`: inspect the live ingested `modding-accelerator` fingerprint, 1.7.10->26.3 routes, and client render recipes.
- `bun tools/hyper/pack-bake-bucket.ts --tier 0`: bake-once cache + real `horizon-mod-package::Manifest::read` validation benchmark.
- `bun tools/hyper/prove-client.ts`: honest executable parity proof (starts RED until full Horizon client boot + live ATM10 AOT mod execution pass).

## Verified Horizon Integration Seams

- Manifest & content packaging (live): `horizon-mod-package::Manifest::parse` and `Manifest::read` (`api = "0.2"`, `capabilities = ["registries"]`), already exercised directly by `crates/horizon-mmt-cli`.
- Built-in native mod host (next): `horizon-mod-host::register_builtin` (`BuiltinMod`) compiles the MMT + Cranelift AOT Java-mod engine directly into the Horizon binary with full `mod_api::ModEntry` access.
- Baked asset & model mounting (next): `horizon-assets` + `horizon-client-render` for mounting `horizon-mmt-assets` disk caches directly into GPU texture/model upload without Java JSON re-baking.
- Custom mod rendering escape hatch (next): `horizon-mod-render` (`render` module) for native GPU frame injection by mods needing custom shaders/block-entity renderers.
- Multi-era modded networking (next): `horizon-protocol` (currently 26.3 protocol 777) for Forge/NeoForge/Fabric login/config custom payloads so Horizon joins modded servers and MC Hyper.
