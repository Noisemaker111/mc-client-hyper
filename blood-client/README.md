# MC Hyper Pure-Blood 3D Voxel Client

Standalone pure-Blood (`v0.0.19`) interactive multi-chunk 3D Minecraft 1.21.1 client paired with thin C11 `wgpu-native` (`v29.0.1.1`) and native Win32 window shims, connecting live to our pure-Blood MC 1.21.1 server (`mc-hyper/blood-server`, `mchyper-blood`) or Vanilla 1.21.1 servers.

## Architecture

- **Pure Blood (`client/*.blood`)** — owns 100% of game/engine logic, networking, world state, meshing, avatars, and GPU bookkeeping:
  - `world.blood`: Arbitrary multi-chunk streaming world (`VoxelWorld`, `(cx, cz)` grid for 5×5, 9×9, or larger worlds), cross-chunk neighbor dirty tracking on `ChunkData` / `BlockUpdate` / `SectionBlocksUpdate`, parallel per-chunk `std.tasks.PoolTasks` meshing into dedicated per-chunk GPU buffer slots (`1..2039`), and articulated 3D voxel player avatar builder (`AVATAR_GPU_SLOT = 2040`).
  - `net_mc.blood`: Persistent non-blocking MC 1.21.1 (protocol `767`) TCP client (`linear struct McClientConn`) built on `std.sys.Net` + `std.sys.Poll` + LEB128 VarInt/VarLong + `std.compress.deflate`. Completes Handshake (`0x00`), Offline Login + `SetCompression`, Configuration (`SelectKnownPacks`, `RegistryData`, `FinishConfiguration`), and continuous Play streaming (`ChunkData 0x27`, `BlockUpdate 0x09`, `SectionBlocksUpdate 0x49`, `AddEntity 0x01`, `MoveEntityPos/PosRot/Rot 0x2E/0x2F/0x30`, `TeleportEntity 0x70`, `RotateHead 0x48`, `RemoveEntities 0x42`, `SynchronizePlayerPosition 0x40`, `PlayKeepAlive 0x26`), while sending `ChunkBatchReceived`, `ConfirmTeleportation`, `PlayKeepAlive`, and 20 Hz `MovePlayerPosRot` (`0x1B`).
  - `chunk.blood`: Dense `16×16×16` Y-Z-X section storage + Vanilla 1.21.1 block state mapper + local showcase terrain generator.
  - `mesher.blood`: 6-direction cross-chunk/cross-section neighbor culling + AO-aware greedy quad mesher with per-vertex Minecraft Ambient Occlusion, directional face shading, quad-flip anisotropy fix, and CCW outward winding (`32 B/vertex`, `4 B/index`).
  - `atlas.blood`: `4×4` (`64×64 RGBA8`, `16×16` tiles including terrain blocks + voxel player face & tunic) procedural pixel-art atlas round-tripped through pure-Blood `pkg/image`.
  - `camera.blood`: Right-handed `pkg/math` perspective (`Mat4.perspective_rh_zo`, `z_far = 384`) + `Mat4.look_to_rh` + WASD/vertical/sprint/mouse-look state machine + Minecraft protocol yaw/pitch conversion.
  - `frame_bookkeeping.blood`: Upstream `pkg/gpu` `LeaseTracker`, 3-slot `FrameRing`, `CacheKey` BLAKE3 fingerprinting, and `RowLayout` + `copy_rows` 256-byte BGRA readback unpadding.
  - `gpu_ffi.blood`: Narrow `extern service WgpuHost` and `Win32Host` declarations (zero `std.Unsafe` in Blood).
  - `client_tests.blood`: 11 deterministic native unit tests covering chunk terrain, greedy meshing, AO corner darkening, camera math, lossless PNG atlas round-trip, `pkg/gpu` bookkeeping, VarInt/zlib framing, 24-section paletted `ChunkData` decoding, parallel cross-section seam culling, multi-chunk `VoxelWorld` + `BlockUpdate`/`SectionBlocksUpdate` border re-meshing, and remote player entity sync + 3D avatar mesh generation.
- **Thin C11 GPU + Win32 shims (`client/c/`)**:
  - `wgpu_shim.c`: Dynamically loads `libwgpu_native.so` / `wgpu_native.dll` (checking `$WGPU_NATIVE_LIB`, local dir, and `~/.cache/wgpu-native*`), manages up to `2048` independent per-chunk/avatar GPU VBO/IBO mesh slots rendered in one pass, supports dynamic swapchain/depth resize (`wgpu_host_resize`), headless BGRA readback, and Win32/Xlib window presentation.
  - `win32_window.c`: ~120-LOC native Win32 `CreateWindowExW` + `PeekMessageW` window & input loop (`WASD`, `Space`/`Shift`, `Ctrl` sprint, left-click/drag captured mouse look with `ESC` release, `WM_SIZE` resize, `WM_CLOSE` clean exit; clean no-op stubs on POSIX).

## Running Interactively on Windows

Start the pure-Blood 5×5 multi-chunk MC 1.21.1 server (`mchyper-blood.exe`), then launch the live interactive window:

```powershell
# Interactive live multiplayer window (WASD move, Space/Shift up/down, Ctrl sprint, Click to look, ESC to release)
.\build\blood-client.exe --window --connect 127.0.0.1:25565

# Or offline showcase fly-around (no server needed)
.\build\blood-client.exe --window
```

## Headless Build, Test, and Visual Proof

```sh
cd blood-client
BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/chunk.blood client/atlas.blood client/mesher.blood client/camera.blood client/frame_bookkeeping.blood client/gpu_ffi.blood client/world.blood client/net_mc.blood client/main.blood client/client_tests.blood
blood build voxel_client.main -o build/voxel_client

# Headless live multi-chunk 1080p capture + 60-frame GPU benchmark
./build/voxel_client --headless --connect 127.0.0.1:25565 --chunks 25 --out multi-chunk-live-1080p.png --width 1920 --height 1080 --bench 60
```

## Measured Results (Live 5×5 = 25-Chunk Multiplayer World)

- **Quality gates**: `BLOOD_RT_SCRUB=1 blood test` **11/11 passed** (Linux & Windows), `blood check` OK, `blood lint` **0 findings**.
- **Native binary size**: **`1.79 MiB`** (`1,873,920 B`) Windows `blood-client.exe`; **`1.72 MiB`** (`1,806,568 B`) Linux `voxel_client`.
- **Live 25-chunk multiplayer join on Windows RTX 3070 (`mchyper-blood.exe --radius 2`, `SetCompression(256)`, 2 connected players + 3 live `BlockUpdate` edits)**:
  - **25 chunks** (`600` sections decoded, `223` non-empty sections, `829,241` solid blocks) meshed in parallel via `PoolTasks` and uploaded into **25 per-chunk GPU mesh slots + 1 remote player avatar slot (`36` quads)** in **`11.97 ms`**.
  - **Geometry**: `62,089` exposed faces -> `11,610` greedy quads (`23,220` tris).
  - **1080p multi-chunk throughput (NVIDIA GeForce RTX 3070, 60 frames)**: **`0.279 ms/frame` (`3,589 FPS`)**!
