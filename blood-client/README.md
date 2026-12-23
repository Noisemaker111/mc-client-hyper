# MC Hyper Pure-Blood 3D Voxel Client

Standalone pure-Blood (`v0.0.19`) playable multi-chunk 3D Minecraft 1.21.1 client paired with thin C11 `wgpu-native` (`v29.0.1.1`) and native Win32 window shims, connecting live to our pure-Blood MC 1.21.1 server (`mc-hyper/blood-server`, `mchyper-blood`) or Vanilla 1.21.1 servers.

## Architecture

- **Pure Blood (`client/*.blood`)** — owns 100% of game/engine logic, networking, physics, raycasting, HUD, world state, meshing, avatars, asset loading, and GPU bookkeeping:
  - `atlas.blood`: Real Minecraft 1.21.1 texture atlas loader using pure-Blood `pkg/zip` + `pkg/image`. Extracts official `16×16` `assets/minecraft/textures/block/*.png` and `steve.png` directly from a local Minecraft 1.21.1 client JAR (`--assets <path/to/1.21.1.jar>`, `$MC_ASSETS_JAR`, or automatic cache discovery), applies authentic Vanilla biome colormaps to grayscale grass/foliage/water textures, and packs an `8×4` (`128×64 RGBA8`, 32 tiles) GPU atlas (with a tiny minimal solid-color fallback only for isolated unit tests without a JAR on disk).
  - `physics.blood`: Exact Amanatides-Woo 3D DDA voxel raycast (`5.0`-block reach returning hit block, face normal, MC 1.21.1 face ID, and sub-block cursor coordinates), 12-edge 3D wireframe block selection outline mesh builder (`SELECTION_GPU_SLOT = 2041`), and real Minecraft player AABB (`0.6 × 1.8 × 0.6`) swept axis-separated collision against loaded chunks with gravity, ground detection, `Space` jump, `Shift` sneak edge-guard, and double-tap `Space` / `F` fly toggle.
  - `hud.blood`: Pure-Blood 2D HUD overlay geometry builder rendering a high-contrast centered crosshair, a 9-slot bottom hotbar with isometric 3-face textured block icons (`1`–`9` + scroll wheel) and active-slot highlight, and a toggleable (`F3`) top-left debug bar (FPS, XYZ, visible/loaded chunks, physics mode, raycast target, break/place edit counters) using a built-in `5×7` pixel bitmap font.
  - `world.blood`: Arbitrary multi-chunk streaming world (`VoxelWorld`), cross-chunk neighbor dirty tracking on `ChunkData` / `BlockUpdate` / `SectionBlocksUpdate`, parallel per-chunk `std.tasks.PoolTasks` meshing into per-chunk GPU buffer slots (`1..2039`), zero-allocation per-frame view frustum culling (`cull_visible_slots`), and articulated 3D voxel player avatar builder (`AVATAR_GPU_SLOT = 2040`).
  - `net_mc.blood`: Persistent non-blocking MC 1.21.1 (protocol `767`) TCP client (`linear struct McClientConn`) built on `std.sys.Net` + `std.sys.Poll` + LEB128 VarInt/VarLong + `std.compress.deflate`. Handles Handshake, Offline Login + `SetCompression`, Configuration, and Play streaming (`ChunkData 0x27`, `BlockUpdate 0x09`, `SectionBlocksUpdate 0x49`, `AcknowledgeBlockChange 0x05`, `AddEntity` / `MoveEntity*` / `TeleportEntity` / `RotateHead` / `RemoveEntities`, `SynchronizePlayerPosition 0x40`, `PlayKeepAlive 0x26`), while sending `MovePlayerPosRot 0x1B`, `PlayerAction 0x24` (instant creative break), `UseItemOn 0x38` (face-normal block placement), `SetHeldItem 0x2F`, and `SwingArm 0x36`.
  - `camera.blood`: Right-handed `pkg/math` perspective (`Mat4.perspective_rh_zo`, `z_far = 384`) + `Mat4.look_to_rh` + Gribb-Hartmann WebGPU `[0, 1]` 6-plane `Frustum` extraction and AABB visibility tests + Minecraft protocol yaw/pitch conversion.
  - `chunk.blood` & `mesher.blood`: Dense `16×16×16` Y-Z-X section storage, Vanilla 1.21.1 block state mapping (including thin snow layers, ice, spruce/oak biomes, ores, deepslate, stone variants, and non-cube vegetation filtering), 6-direction cross-chunk neighbor culling, 4-neighbor per-vertex Minecraft Ambient Occlusion, directional face shading, quad-flip anisotropy fix, and AO-aware greedy quad meshing.
  - `frame_bookkeeping.blood` & `gpu_ffi.blood`: Upstream `pkg/gpu` `LeaseTracker`, 3-slot `FrameRing`, `CacheKey` BLAKE3 fingerprinting, `RowLayout` + `copy_rows` 256-byte BGRA readback unpadding, and narrow `extern service` FFI declarations (zero `std.Unsafe` in Blood).
  - `client_tests.blood`: 16 deterministic native unit tests covering chunk terrain, greedy meshing, AO corner darkening, camera math, lossless PNG atlas round-trip, `pkg/gpu` bookkeeping, VarInt/zlib framing, 24-section paletted `ChunkData` decoding, parallel cross-section seam culling, multi-chunk `VoxelWorld` border re-meshing, remote entity sync + 3D avatars, Amanatides-Woo DDA raycast + wireframe box, player AABB gravity/wall/jump/sneak-edge/fly physics, zero-allocation (`@budget(max_heap_allocs: 0)`) frustum culling, 2D HUD geometry, and `PlayerAction`/`UseItemOn` wire encoding + in-memory `pkg/zip` JAR texture loading.
- **Thin C11 GPU + Win32 shims (`client/c/`)**:
  - `wgpu_shim.c`: Dynamically loads `libwgpu_native.so` / `wgpu_native.dll`, renders frustum-culled per-chunk/avatar/wireframe 3D slots with `8×4` nearest-neighbor atlas sampling and horizon fog, followed by an alpha-blended 2D HUD pass in the same render pass, with dynamic swapchain resize, headless BGRA readback, and Win32/Xlib window presentation.
  - `win32_window.c`: Native Win32 `CreateWindowExW` + `PeekMessageW` window & input loop (`WASD`, `Space` jump/double-tap fly, `Shift` sneak, `Ctrl` sprint, `F` fly toggle, `F3` HUD toggle, `1`–`9` + mouse wheel hotbar, LMB capture/break, RMB place, `ESC` release, `WM_SIZE` resize; clean stubs on POSIX).

## Running Interactively on Windows

Start the pure-Blood MC 1.21.1 server (`mchyper-blood.exe --world <vanilla-world-dir>`), then launch the playable interactive window:

```powershell
# Interactive live multiplayer window (auto-discovers local 1.21.1 client JAR, or pass --assets <path/to/1.21.1.jar>)
.\build\blood-client.exe --window --connect 127.0.0.1:25565

# Or offline playable showcase (no server needed)
.\build\blood-client.exe --window
```

## Headless Build, Test, and Visual Proof

```sh
cd blood-client
BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/chunk.blood client/atlas.blood client/mesher.blood client/camera.blood client/physics.blood client/hud.blood client/frame_bookkeeping.blood client/gpu_ffi.blood client/world.blood client/net_mc.blood client/main.blood client/client_tests.blood
blood build voxel_client.main -o build/voxel_client

# Headless live multi-chunk playable proof with real 1.21.1 JAR textures + live raycast break/place + 60-frame GPU bench
./build/voxel_client --headless --connect 127.0.0.1:25565 --assets /path/to/1.21.1/client.jar --chunks 25 --camera playable --demo-edit --out playable-hud-1080p.png --width 1920 --height 1080 --bench 60
```

## Measured Results (Phase 4 — Live Real Vanilla 1.21.1 World + Real Minecraft Textures)

- **Quality gates**: `BLOOD_RT_SCRUB=1 blood test` **16/16 passed** (Linux & Windows), `blood check` OK (`1.02 s` incremental), `blood lint` **0 findings**, incremental native rebuild `5.19 s`.
- **Native binary size**: **`1.96 MiB`** (`2,051,072 B`) Windows `blood-client.exe`; **`1.89 MiB`** (`1,977,008 B`) Linux `voxel_client`.
- **Live 25-chunk real Vanilla 1.21.1 Overworld (`mchyper-blood --world`, `disk_chunks=25`, `gen_chunks=0`, `spawn_y=90`, real `1.21.1/client.jar` `31/31` tiles loaded in `49.8 ms`) on NVIDIA GeForce RTX 3070**:
  - **Geometry**: `100,076` exposed faces -> `46,024` greedy quads (`92,048` tris) + 3D Steve avatar (`36` quads) + 3D wireframe selection box (`72` quads) + 2D crosshair/hotbar/F3 HUD, meshed in parallel via `PoolTasks` and uploaded in **`19.98 ms`**.
  - **Live DDA raycast break/place sync**: 1 block broken (`PlayerAction 0x24`) + 2 blocks placed (`SetHeldItem 0x2F` + `UseItemOn 0x38`), `3/3` acknowledged (`AcknowledgeBlockChange 0x05`) and broadcast live (`BlockUpdate 0x09`) to remote peer `PeerSteve`.
  - **1080p throughput with zero-alloc frustum culling (`12/25` chunks visible, 60 frames)**: **`0.255 ms/frame` (`3,919 FPS`)**!
