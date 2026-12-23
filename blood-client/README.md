# MC Hyper Pure-Blood 3D Voxel Client (Spike 4)

Standalone pure-Blood (`v0.0.19`) 3D Minecraft-style voxel renderer paired with a thin C11 `wgpu-native` (`v29.0.1.1`) GPU shim, proving the Blood + thin WebGPU client architecture that replaces the Horizon fork alongside the pure-Blood MC Hyper server (`mc-hyper/blood-mc-proto`).

## Architecture

- **Pure Blood (`client/*.blood`)** — owns 100% of game/engine logic and resource bookkeeping:
  - `chunk.blood`: Dense `16×16×16` Y-Z-X chunk storage (`SectionKey` world section keys + Vanilla 1.21.1 block state ID -> atlas block mapper covering grass, dirt, stone, bedrock, water, oak/spruce/birch logs & leaves, sand, planks, cobblestone, gold ore, glowstone/lantern) + local demo terrain generator.
  - `net_mc.blood`: Pure-Blood MC 1.21.1 (protocol `767`) TCP client using `std.sys.Net` + `std.sys.Poll` + LEB128 VarInt + `std.compress.deflate` framing. Completes Handshake (`0x00`), Offline Login + `SetCompression`, Configuration (`SelectKnownPacks`, `RegistryData`, `FinishConfiguration`), Play Join (`VanillaPlayLogin`, 24-section paletted `ChunkData 0x27` across single-value/indirect/direct containers + anonymous network NBT heightmaps, `SynchronizePlayerPosition 0x40`, `PlayKeepAlive 0x26`), and replies with `ChunkBatchReceived`, `ConfirmTeleportation`, `MovePlayerPosRot`, and `PlayKeepAlive`.
  - `mesher.blood`: 6-direction neighbor culling + AO-aware greedy quad mesher with per-vertex Minecraft Ambient Occlusion, directional face shading, quad-flip anisotropy fix, CCW outward winding (`32 B/vertex`, `4 B/index`), and cross-section parallel world meshing via `std.tasks.PoolTasks` (`mesh_world_sections_parallel`).
  - `atlas.blood`: `4×4` (`64×64 RGBA8`, `16×16` tiles, including bedrock) procedural pixel-art block texture atlas round-tripped through pure-Blood `pkg/image` (`image.png_encode` -> `image.decode`).
  - `camera.blood`: Right-handed `pkg/math` perspective (`Mat4.perspective_rh_zo` for WebGPU `[0, 1]` depth) + `Mat4.look_to_rh` view matrix, plus deterministic WASD + vertical + clamped mouse-look yaw/pitch state machine.
  - `frame_bookkeeping.blood`: Upstream `pkg/gpu` `LeaseTracker` (live/submitted/completed resource leases), 3-slot `FrameRing` aligned uniform allocator, `CacheKey` BLAKE3 scene fingerprinting, and `RowLayout` + `copy_rows` 256-byte-aligned BGRA readback unpadding.
  - `gpu_ffi.blood`: Narrow `extern service WgpuHost` declaration (10 C symbols, zero `std.Unsafe` in Blood).
  - `client_tests.blood`: 9 deterministic native unit tests covering chunk terrain, greedy culling + quad reduction, AO corner darkening, camera math + WASD/pitch clamp, lossless PNG atlas round-trip, `pkg/gpu` lease/ring/256B row-unpadding, MC 1.21.1 VarInt/zlib framing, 24-section single-value/indirect/direct `ChunkData` decoding, and parallel `PoolTasks` cross-section meshing.
- **Thin C11 `wgpu-native` shim (`client/c/wgpu_shim.c`, 516 LOC)**:
  - Dynamically loads `libwgpu_native.so` (Linux, checking `$WGPU_NATIVE_LIB`, `$HOME/.cache/wgpu-native/lib/libwgpu_native.so`, `./libwgpu_native.so`, and `libwgpu_native.so`) or `wgpu_native.dll` (Windows) so `blood check`, `blood test`, `blood lint`, and `blood build` stay hermetic with zero external `-dev` packages.
  - Compiles official WebGPU headers (`client/c/include/webgpu/{webgpu,wgpu}.h`, MIT/Apache-2.0 from `wgpu-native v29.0.1.1`).
  - Drives headless `BGRA8Unorm` + `Depth24Plus` WebGPU rendering + 256-byte-aligned BGRA readback, PLUS real desktop window presentation hooks (`wgpu_host_attach_window_xlib`, `wgpu_host_attach_window_win32`, `wgpu_host_present_window`).

## Build, Test, and Render (Linux x86-64, `blood 0.0.19`)

```sh
cd blood-client
blood pkg lock
BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/chunk.blood client/atlas.blood client/mesher.blood client/camera.blood client/frame_bookkeeping.blood client/gpu_ffi.blood client/net_mc.blood client/main.blood client/client_tests.blood
blood build voxel_client.main -o build/voxel_client

# Render local demo chunk at 1080p + 30-frame FPS benchmark
./build/voxel_client --out build/voxel-chunk-1080p.png --width 1920 --height 1080 --bench 30

# Connect LIVE over TCP to pure-Blood MC 1.21.1 server (`mc-hyper/blood-mc-proto`),
# decode 24-section paletted ChunkData, mesh in parallel via PoolTasks, and render 1080p PNG
./build/voxel_client --connect 127.0.0.1:25565 --user BloodPlayer --out build/live-server-join-1080p.png --width 1920 --height 1080 --bench 30
```

Set `WGPU_NATIVE_LIB=/path/to/libwgpu_native.so` (or `wgpu_native.dll` on Windows) if `wgpu-native` is stored outside `$HOME/.cache/wgpu-native/lib/`.

## Measured Results

### Live TCP Join -> Pure-Blood MC 1.21.1 Server (Linux `6.8.0-155-generic` x86-64, `llvmpipe` Vulkan)

- **Quality gates**: `BLOOD_RT_SCRUB=1 blood test` **9/9 passed**, `blood check` OK, `blood lint` **0 findings**.
- **Standalone native release binary (`voxel_client`)**: **1.64 MiB** (`1,714,832 B`) on Linux x86-64; **1.71 MiB** (`1,789,440 B`) `blood-client.exe` on Windows x86-64.
- **Live MC 1.21.1 TCP join (`127.0.0.1`, `SetCompression(256)`, 11 registries, 26 packets in / 9 out)**:
  - TCP connect: **0.07 ms**; full Handshake -> Login -> Config -> Play Join + `ChunkData` + `SynchronizePlayerPosition` + `PlayKeepAlive` + `MovePlayerPosRot`: **1.00 ms**
  - Parallel `std.tasks.PoolTasks` meshing (24 sections decoded, 8 non-empty / `32,768` solid blocks, `8,704` exposed faces -> **46 greedy quads**, `-99.47%`): **1.74 ms**
  - Join-to-first-frame 1080p render (including cold `llvmpipe` Vulkan init `68.04 ms` + 8.3 MB BGRA readback `21.03 ms`): **101.18 ms**
  - 1080p render-only throughput (`30` frames on CPU `llvmpipe`): **4.76 ms/frame (210.0 FPS)** -> **714 KB** crisp 1080p PNG

### Windows Native Desktop Build (`blood 0.0.19` + `xwin/splat-desktop` + `wgpu_native.dll v29.0.1.1`)

- Builds natively with `blood.exe build voxel_client.main -o build\blood-client.exe` (**1.71 MiB**, `9/9` tests pass).
- Runs hardware-accelerated on **NVIDIA GeForce RTX 3070** via `wgpu_native.dll`: **0.17 ms/frame (5,788 FPS)** at `1920×1080`!

## Sharp Edges Discovered (`blood 0.0.19` + `wgpu-native v29`)

1. **`package.blood` FFI path sandbox**: `include_dirs`, `lib_dirs`, and `c_flags` (`-I...`) reject arbitrary absolute host paths outside the package or system prefixes (`/usr/local`, `/opt/homebrew`). Vendoring the MIT/Apache-2.0 `webgpu.h`/`wgpu.h` headers under `client/c/include/webgpu/` and dynamically loading `libwgpu_native.so` / `wgpu_native.dll` via `dlopen` / `LoadLibraryA` keeps builds 100% hermetic and cross-platform.
2. **Checked arithmetic traps on hash multiplies**: Blood traps on integer overflow by default (which caught our pixel-noise multiply on the first test run). Annotating only the tiny leaf hash functions (`px_noise`, `cell_hash`) with `@overflow(wrap)` keeps loops checked for LLVM bounds-check hoisting.
3. **Enum error `catch` vs `try expr`**: Enum error types (`image.Error`, `BookkeepError`, `gpu.LeaseError`) cannot be matched with struct wildcard `{ .. }`; using `let .Ok(v) = try call() else { ... }` eliminates boilerplate cleanly.
4. **Loop range defaults**: `for x in 0..16` defaults to `u64`; use `0i64..16i64` for signed voxel coordinates.
5. **`wgpu-native v29` C ABI**: Uses `WGPUStringView { data, length }`, `WGPUCallbackMode_AllowSpontaneous`, `WGPU_*_INIT` struct initializers, and `WGPUOptionalBool_True` for `depthWriteEnabled` (not `WGPUBool`).

## Next Steps to Connect to `mc-hyper/blood-mc-proto` (Live MC 1.21.1 Server)

1. **Client Protocol Module (`net_mc.blood`)**: Mirror `mc-hyper/blood-mc-proto`'s pure-Blood VarInt + zlib (`std.compress.deflate`) framing over `std.sys.Net` + `std.sys.Poll` to complete Handshake (`0x00`), Offline Login + `SetCompression`, Configuration (`SelectKnownPacks` / `FinishConfiguration`), and Play Join (`ChunkData`, `SynchronizePlayerPosition`, `PlayKeepAlive`).
2. **Paletted Section Decoder -> `Chunk`**: Decode incoming 1.21.1 `ChunkData` (`0x27`) 24-section paletted container bit-arrays directly into `Chunk` instances keyed by `(chunk_x, section_y, chunk_z)`, mapping vanilla block state IDs to `BLOCK_*` / atlas tile IDs.
3. **Multi-Chunk Scene & Async Meshing**: Hold a `Map<(i32, i32, i32), ChunkMeshSlot>` in Blood, mesh newly arrived/dirty sections with `mesh_chunk_greedy` across `std.tasks.PoolTasks`, and upload each section into pooled GPU vertex/index buffers tracked by `pkg/gpu`'s `LeaseTracker`.
4. **Desktop Window & Live Input Loop**: Open a native window via Blood `pkg/ui` (or a tiny X11/Win32/GLFW surface shim), pass `(display, window)` / `(hinstance, hwnd)` once to `WgpuHost.attach_window_xlib` / `attach_window_win32`, pump WASD + mouse events into `Camera.step`, send `MovePlayerPosRot` packets back to `blood-mc-proto`, and call `WgpuHost.present_window` each frame.
