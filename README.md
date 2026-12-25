# MC Client Hyper

Pure-[Blood](https://github.com/anomalyco/blood) 3D Minecraft 1.21.1 client (`blood-client/`) built with real Mojang `1.21.1/client.jar` assets, Protocol 767 multiplayer (connecting live to both real stock Vanilla 1.21.1 `server.jar` and `mc-hyper`'s pure-Blood `mchyper-blood` server), and only a thin dumb `wgpu-native` + Win32 C FFI boundary (`blood-client/client/c/`).

## The repositories

| Repository | What it is |
| --- | --- |
| **[mc-client-hyper](https://github.com/Noisemaker111/mc-client-hyper)** (this one, `main`) | Pure-Blood 3D Minecraft 1.21.1 client (`blood-client/`). (`blood-client-runtime/` Java interpreter and legacy Rust `crates/` are inactive fallback/reference only.) |
| [mc-hyper](https://github.com/Noisemaker111/mc-hyper) | Pure-Blood Minecraft server (`mchyper-blood`) and shared `blood-jvm` (public, MIT) |
| [minecraft-modding-tools](https://github.com/Noisemaker111/minecraft-modding-tools) | Minecraft Modding Tools (MMT): shared version/loader knowledge and Java-vs-Blood oracles |

Full measurements, CLI usage, and remaining parity gaps are tracked in **[blood-client/README.md](blood-client/README.md)**.

## Verified status

- **Thin C FFI only:** `wgpu_shim.c` shrunk from `2,060` -> `915` lines; all 6 Vanilla 1.21.1 WGSL shaders, unit meshes, pass flags, and `u16` index compaction live in pure Blood (`client/shaders.blood`, `client/gpu_ffi.blood`).
- **`[LIVE-STOCK]` real Mojang `1.21.1/server.jar`:** `0.81s` native client startup (`assets=100.5ms`, `gpu_init=709.8ms`), joins live over Protocol 767 (`11` registries, `95` chunks / `3.02M` solid blocks, `wire_biomes=true`, `108` live entities, 1:1 empty survival hotbar/hand sync, `--demo-edit` break/place acknowledged `acks=1`), renders 1920×1080 on RTX 3070 (`[HEADLESS]` readback).
- **`[LIVE-BLOOD]` pure-Blood `mchyper-blood`:** joins live (`25` chunks / `834k` solid blocks, `--demo-edit` `acks=3`), renders 1920×1080 on RTX 3070 (`[HEADLESS]`).
- **Gameplay & parity gates:** movement/collision/swimming (`physics.blood`), raycast break/place, Protocol 767 entity attack/interact/respawn + sub-second Stock wire replay (`combat.blood`), survival HUD + containers + chat, silent `.ogg` Vorbis verification, and `blood test` + `check_blood_client_parity.py` + `derived-audit` gated on every landing in `door`.

## Quickstart

Requires [Blood](https://github.com/anomalyco/blood) `v0.0.19` and a local read-only Minecraft `1.21.1/client.jar`.

```sh
cd blood-client
blood test
blood build voxel_client.main -o build/voxel_client

# Connect live to a local 1.21.1 server (Stock server.jar or mchyper-blood)
./build/voxel_client --window --connect 127.0.0.1:25565 --assets /path/to/1.21.1/client.jar
```
