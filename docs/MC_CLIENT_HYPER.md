# MC Client Hyper — Integrated Horizon + MMT Fork

MC Client Hyper is an open-source `LGPL-3.0-or-later` fork of `horizon-rust/horizon` (`upstream` remote) that integrates `modding-accelerator` (`mmt-layer`) and Cranelift AOT Java-mod execution directly inside Horizon's native Rust engine. The delivery target is a single drop-in `mcclient-hyper` runtime file for existing CurseForge, Prism, Modrinth, and vanilla Minecraft instances, never asking players to switch launchers or rebuild their modpacks.

## Intended drop-in UX (zero new launcher)

- Players point their existing CurseForge, Prism, Modrinth, or vanilla instance's Java executable setting at `mcclient-hyper` (or drop it into the instance folder).
- `mcclient-hyper` intercepts standard launcher `javaw.exe` invocations (`-Xmx...`, `--gameDir`, `--assetsDir`, `--version`, `--username`, `--accessToken`), auto-reads CurseForge `minecraftinstance.json`, Modrinth `profile.json`, or Prism `mmc-pack.json`, ignores JVM heap/GC flags, bakes assets once into a cache keyed by `(pack + MMT fingerprint)`, and launches straight into the integrated Horizon runtime using the player's existing `mods/`, `saves/`, `config/`, `kubejs/`, `resourcepacks/`, and `options.txt` in place.

## Running Java methods in Horizon

Inspection and cache planning execute no Java methods. Installation creates a fresh method dispatcher for the selected jars. The first call indexes their archives, loads classes on demand and uses one heap for both Cranelift JIT and Rust bytecode execution. The loader decides before entering each frame. A Java throw returns to the matching handler without replaying writes. A missing provider fails the call even under a Java catch-all. Cached object receipts remain a separate build artifact.

For Fabric, installation runs class-based default `main` initializers before `client` initializers. Server-only jars are excluded from that classpath. Unsupported adapters and method references in those phases fail launch before a world opens. Discovery order is the session's jar order within each phase. Full loader dependency resolution, other startup phases, NeoForge event dispatch and live world bindings remain unverified. A successful method replay does not establish gameplay compatibility.

Run `bun tools/hyper/sift.ts test --crate horizon-mmt-runtime` with a JDK to compare two compiled jars against Java. To reuse isolated Minecraft calls, run `bun tools/hyper/dispatch-proof.ts COMPILED_RUN` with one or more output directories from the server's `compiled-proof.ts`. The checker verifies the transcript digest and runs mutated result, exception, state and absent-provider controls. Only use trusted local probe output.

## Publishing registrations

For Fabric initializers in the supported named API, direct registry writes select which mounted block and item declarations reach the content provider. The host validates all required declarations before replacing the installed session. A model alone cannot publish an entry in a namespace with an executed initializer. A registered block can exist without its inventory item. Missing content declarations fail installation with the unresolved key. Discovery reports still describe available assets. A namespace outside this execution path retains the existing asset-based behavior.

Run `bun tools/registry-calls.ts --horizon` in the sibling server checkout for the offline comparison. To replay one trusted output directory from here, run `cargo run --locked -p horizon-mmt-cli --example registry_calls -- RUN`. This tests the inputs to the content provider.

For Fabric 1.21.1, a versioned session uses the local MMT VersionMap snapshot selected by the exact mappings path, version manifest and intermediary archive metadata. A fresh installation still needs that snapshot provisioned. The loader translates exact references and descriptors. Inherited member discovery, mixins, reflection and deferred suppliers remain open.

Generate the named and packaged cases together with `bun tools/registry-calls.ts --fabric --horizon` in the server checkout. Repeat with `bun tools/registry-calls.ts --replay RUN --horizon` after Rust changes. The test feeds Fabric API 0.116.18 direct sync packets to two 1.21.1 connections and checks both slot updates and creative writes. The local registry report uses the initializer's item names with deliberately different test IDs. Missing names, invalid transfers and incomplete synchronization block play. Modded non-item registry entries still require additional bindings.

Use `bun tools/registry-calls.ts --replay RUN --client-stacks` in that checkout to exercise the game item decoder on Compute. For the actual inventory handler, replace `--client-stacks` with `--inventory`. This mode replays the initializer's writes on the packaged jars, uses Horizon's generated report and feeds the game two slot updates per connection. The creative write must come from the hotbar stack. The reduced case must reject both connections before play.

Off-PC boot and stock Fabric checks use the locked MMT checkout plus the three local 1.21.1 contracts for networking, registries and crafting remainders. Set `MMT_ROOT` to the same checkout used for the desktop check. The worker verifies each contract digest in a temporary directory and leaves its Cargo checkout unchanged.

To check the desktop client separately, build current Windows executables on Compute with `compute --out '.tmp/windows/*.exe' -- bash tools/hyper/windows-build.sh`. Build the current Rust server too. Run `python -u tools/hyper/windows_play.py BASELINE --registered RUN` with absolute paths to the existing 1.21.1 crafting baseline and verified registry run. This stages a small pack, checks its active item and block tables on all six launches, and uses separate copies for the recipe and removal comparisons. The recipe copy installs the item-only jar in the server's mods directory. Both starts must discover it without a jar argument, and its bytes must remain unchanged. Horizon must advertise the direct channel before pong, complete the registry transfer, then receive three registered items from the server. A second Rust process opens the saved recipe copy and must restore the same stack after a fresh handshake. The removed copy must reject the same command without changing inventory. The rollback copy contains vanilla items only. This is a controlled Rust pair, distinct from joining a stock Fabric server or loading a full pack.

Routine checks run synthetic model and renderer cases. To run the two full archive checks, set `HORIZON_MMT_ATM10_MODS` to an isolated mods directory and run `cargo test -p horizon-mmt-assets -p horizon-mmt-render live_atm10_ -- --ignored`. The small reference comparison remains part of the default client report.

## Shared MMT layer architecture

```
            [ modding-accelerator (MMT) ]  <-- Single source of truth
              knowledge/*.json + coverage/changes/ (1.7.10-26.3)
              exported via crates/mmt-layer (SHA-256 fingerprinted)
                      /                          \
                     v                            v
         [ mc-hyper (Server) ]         [ mc-client-hyper (Horizon Fork) ]
         Pure-Rust zero-JVM server       - crates/horizon-mmt        (live mmt-layer + 1.7.10->26.3 routes)
                                         - crates/horizon-mmt-assets (bake-once model/atlas/recipe cache)
                                         - crates/horizon-mmt-aot    (Cranelift AOT jar cache planner)
                                         - crates/horizon-mmt-cli    (links directly with horizon-mod-package)
                                         - Native integration into Horizon's wgpu renderer, registries & runtime
```

## Fork hygiene and merge discipline

- Keep 95%+ of MC Client Hyper code inside `crates/horizon-mmt*`, `tools/hyper/`, and `.agents/skills/` so `git fetch upstream && git merge upstream/main` stays nearly conflict-free.
- Preserve upstream `LICENSE`, `THIRD_PARTY_NOTICES.md`, `CLAUDE.md` symlink, and `.claude/skills/` untouched so upstream merges stay clean.
- Never copy `modding-accelerator` JSON tables into this repository; always ingest live via `mmt-layer` (`https://github.com/Noisemaker111/minecraft-modding-tools.git`, or set `MMT_ROOT=../modding-accelerator` at runtime for instant uncommitted local edits).
- Never mutate a user's original modpack directory; write baked caches, staged `.hmod` folders, and AOT `.o` files only inside managed cache paths keyed by `(artifact_sha256, mmt_fingerprint)`.
- Never compile the full `horizon-client` or `horizon-game` binary locally in inner loops; use `bun tools/hyper/sift.ts test` (`<2s` warm, scoped to `horizon-mmt*` crates) and route heavy full-client Rust builds off-PC via `compute`.
- Mechanical guardrails live in `potholes.json` (`repo-check --potholes .`), and fork workflow guidance lives in `.agents/skills/hyper-mmt/SKILL.md`.

## Toolshed commands

Use `bun tools/hyper/oracle.ts check` to run the shared Java transcript through the server and Horizon. The [MMT guide](../../modding-accelerator/bench/oracle/README.md) owns the replay formats, controls and scenario commands.

Run `bun tools/hyper/list.ts` to auto-discover every fork tool directly from source headers:

- `bun tools/hyper/sift.ts check|test|clippy`: fast structured Rust check/test/clippy scoped to `horizon-mmt*` crates (`--json`).
- `bun tools/hyper/mmt-scoop.ts`: inspect the live ingested `modding-accelerator` fingerprint, 1.7.10->26.3 routes, and client render recipes.
- `bun tools/hyper/pack-bake-bucket.ts --tier 0`: bake-once cache + real `horizon-mod-package::Manifest::read` validation benchmark.
- `bun tools/hyper/prove-client.ts`: honest executable parity proof (starts RED until full Horizon client boot + live ATM10 AOT mod execution pass).

## Verified Horizon integration seams

- Manifest and content packaging (live): `horizon-mod-package::Manifest::parse` and `Manifest::read` (`api = "0.2"`, `capabilities = ["registries"]`), already exercised directly by `crates/horizon-mmt-cli`.
- Built-in native mod host (next): `horizon-mod-host::register_builtin` (`BuiltinMod`) compiles the MMT + Cranelift AOT Java-mod engine directly into the Horizon binary with full `mod_api::ModEntry` access.
- Baked asset and model mounting (next): `horizon-assets` + `horizon-client-render` for mounting `horizon-mmt-assets` disk caches directly into GPU texture/model upload without Java JSON re-baking.
- Custom mod rendering escape hatch (next): `horizon-mod-render` (`render` module) for native GPU frame injection by mods needing custom shaders or block-entity renderers.
- Multi-era modded networking (next): `horizon-protocol` (currently 26.3 protocol 777) for Forge/NeoForge/Fabric login/config custom payloads so Horizon joins modded servers and MC Hyper.
