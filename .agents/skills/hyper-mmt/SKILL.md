---
name: hyper-mmt
description: Build, test, and integrate MC Client Hyper MMT crates and drop-in runtime seams.
---

# MC Client Hyper MMT Workflow

Use this workflow when changing `crates/horizon-mmt*`, `tools/hyper/*`, or Horizon integration seams in `mc-client-hyper`.

## Fast local inner loop

Run scoped checks locally (`<2s` warm) and keep heavy `horizon-client` / `horizon-game` Rust builds off this PC via `compute`:

```bash
bun tools/hyper/list.ts
bun tools/hyper/sift.ts test
bun tools/hyper/sift.ts clippy
bun tools/hyper/pack-bake-bucket.ts --tier 0
repo-check --potholes .
```

Run `bun tools/hyper/prove-client.ts` to inspect the live honest status of all 5 client parity pillars.

## Shared MMT ingestion (`modding-accelerator`)

- `crates/horizon-mmt/Cargo.toml` pulls `mmt-layer` from `https://github.com/Noisemaker111/minecraft-modding-tools.git` so CI and remote `compute` builds always resolve identically to `mc-hyper`.
- For instant local testing against uncommitted edits in the sibling repo, pass `MMT_ROOT=../modding-accelerator` at runtime instead of editing `Cargo.toml` to a local `path` dependency.
- Inspect the live fingerprint, 1.7.10->26.3 routes, and client render recipes with `bun tools/hyper/mmt-scoop.ts`.

## Drop-in launcher shim and cache contract

- `mcclient-hyper` (`crates/horizon-mmt-cli`) intercepts standard CurseForge, Prism, Modrinth, and vanilla `javaw.exe` flags (`-Xmx`, `--gameDir`, `--assetsDir`, `--version`, `--username`, `--accessToken`) and reads `minecraftinstance.json`, `profile.json`, or `mmc-pack.json` read-only.
- Never write into the player's modpack folder; write baked models/atlases/recipes, staged `.hmod` bundles, and AOT `.o` outputs strictly under managed cache directories keyed by `(artifact_sha256, mmt_fingerprint)`.

## Horizon integration seams

Keep fork logic inside `crates/horizon-mmt*` and connect to Horizon through narrow seams so `git merge upstream/main` stays clean:

- Manifest validation (live): `horizon-mod-package::Manifest::parse` / `Manifest::read` (`api = "0.2"`).
- Native mod registration: `horizon-mod-host::register_builtin` (`BuiltinMod`).
- Baked asset mounting: `horizon-assets` + `horizon-client-render`.
- Custom mod rendering: `horizon-mod-render`.
- Multi-era modded login/config payloads: `horizon-protocol`.
