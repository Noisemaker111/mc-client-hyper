# MC Client Hyper

The Blood client of [MC Hyper](https://github.com/Noisemaker111/mc-hyper): pure [Blood](https://github.com/anomalyco/blood) (`blood-client/`), Minecraft 1.21.1, using real Mojang `1.21.1/client.jar` assets and Protocol 767. **It belongs inside the MC Hyper repository**; it has not been moved yet.

## Goal

- **A Blood client.** Looks exactly like real Minecraft and beats Java on real FPS.

And for it, as for all of MC Hyper:

- Copied from the real game's files, never invented.
- All Blood, with no hidden C or Rust.
- Speed only counts when the comparison is fair.

## Score

- **How far the client is:** the [whole list](https://github.com/Noisemaker111/mc-client-hyper/blob/client-list/score.json) of what Minecraft's client has, proven against its own code.
- **Alarm, not progress:** [![recorded features matched](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/Noisemaker111/mc-client-hyper/score/badge.json)](https://github.com/Noisemaker111/mc-client-hyper/blob/score/README.md) (`bun truth-pack/score.ts`, locked; fast builder checks: `bun truth-pack/score.ts --scene <name>` or `--family <name>`)

**This number overstates the client.** An independent audit on 2026-12-26 deleted whole features from the client and re-scored it: with all item icons removed the score did not change, and with text, entities, the first-person hand or the gameplay layer removed it moved by under 2%. About half the checks compare real output with the recording; the rest read what the client reports about itself or values typed into the scorer. The recorder is correcting the scorer, and removes this paragraph when a pack lands whose checks fail those broken clients.

The local scorer reuses a number family when the executable, game jar, comparison code and that family's recordings still match. A failed client run is retried. The recorder checks the files already in the checkout against the previous run before reusing them. It runs vanilla again when an input or output changes.

A score is how much of everything the real game has, listed by a program from its own code, gives the answer the game's own function gives. The replayed recordings are only an alarm that a merge broke something: they cover a small part of the game, so a full one never means finished. The queue that merges a change writes the number above from its own run; nobody types it. It runs on GitHub's machines. Builders' notes on measurements and gaps (not checked) are in [blood-client/README.md](blood-client/README.md). A thin `wgpu-native` + Win32 C layer (`blood-client/client/c/`) is still there, and so is the Rust Horizon client (`crates/`, `launcher/`), kept for what Blood cannot do yet: the launcher, account sign-in, singleplayer, other platforms, full audio, saved settings, packs and the mod API. So "all Blood" is not met.

## The repositories

| Repository | What it is |
| --- | --- |
| **[mc-client-hyper](https://github.com/Noisemaker111/mc-client-hyper)** (this one, `main`) | The pure-Blood client (`blood-client/`), to be moved into MC Hyper. `blood-client-runtime/` (Java reader) and the Rust `crates/` and `launcher/` are inactive |
| [mc-hyper](https://github.com/Noisemaker111/mc-hyper) | The home of MC Hyper: drop-in, Blood server, and this client once moved |
| [minecraft-modding-tools](https://github.com/Noisemaker111/minecraft-modding-tools) | Minecraft Modding Tools (MMT): the home of the mod-loader tooling |

## Quickstart

Requires [Blood](https://github.com/anomalyco/blood) `v0.0.19` and a local read-only Minecraft `1.21.1/client.jar`.

```sh
cd blood-client
blood test
blood build voxel_client.main -o build/voxel_client

# Connect live to a local 1.21.1 server (Stock server.jar or mchyper-blood)
./build/voxel_client --window --connect 127.0.0.1:25565 --assets /path/to/1.21.1/client.jar
```
