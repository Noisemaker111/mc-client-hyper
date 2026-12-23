# MC Hyper Pure-Blood 3D Voxel Client (Spike 4)

Standalone pure-Blood (`v0.0.19`) 3D Minecraft-style voxel renderer paired with a thin C11 `wgpu-native` (`v29.0.1.1`) GPU shim, proving the Blood + thin WebGPU client architecture that replaces the Horizon fork alongside the pure-Blood MC Hyper server (`mc-hyper/blood-mc-proto`).

## Architecture

- **Pure Blood (`client/*.blood`)** — owns 100% of game/engine logic and resource bookkeeping:
  - `chunk.blood`: Dense `16×16×16` Y-Z-X chunk storage (matching Minecraft section layout) + multi-block demo terrain generator (stone/cobblestone/gold-ore base, dirt/grass terraces, recessed sandy water pond, oak tree with canopy, cobblestone/planks watch-pavilion with lantern).
  - `mesher.blood`: 6-direction neighbor culling + AO-aware greedy quad mesher with per-vertex Minecraft Ambient Occlusion, directional face shading, quad-flip anisotropy fix, and CCW outward winding (`32 B/vertex`, `4 B/index`).
  - `atlas.blood`: `4×4` (`64×64 RGBA8`, `16×16` tiles) procedural pixel-art block texture atlas round-tripped through pure-Blood `pkg/image` (`image.png_encode` -> `image.decode`).
  - `camera.blood`: Right-handed `pkg/math` perspective (`Mat4.perspective_rh_zo` for WebGPU `[0, 1]` depth) + `Mat4.look_to_rh` view matrix, plus deterministic WASD + vertical + clamped mouse-look yaw/pitch state machine.
  - `frame_bookkeeping.blood`: Upstream `pkg/gpu` `LeaseTracker` (live/submitted/completed resource leases), 3-slot `FrameRing` aligned uniform allocator, `CacheKey` BLAKE3 scene fingerprinting, and `RowLayout` + `copy_rows` 256-byte-aligned BGRA readback unpadding.
  - `gpu_ffi.blood`: Narrow `extern service WgpuHost` declaration (10 C symbols, zero `std.Unsafe` in Blood).
  - `client_tests.blood`: 6 deterministic native unit tests covering chunk terrain, greedy culling + quad reduction, AO corner darkening, camera math + WASD/pitch clamp, lossless PNG atlas round-trip, and `pkg/gpu` lease/ring/256B row-unpadding.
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
blood lint client/chunk.blood client/atlas.blood client/mesher.blood client/camera.blood client/frame_bookkeeping.blood client/gpu_ffi.blood client/main.blood client/client_tests.blood
blood build voxel_client.main -o build/voxel_client

# Render 1080p textured, depth-tested voxel chunk PNG + 30-frame FPS benchmark
./build/voxel_client --out build/voxel-chunk-1080p.png --width 1920 --height 1080 --bench 30
```

Set `WGPU_NATIVE_LIB=/path/to/libwgpu_native.so` (or `wgpu_native.dll` on Windows) if `wgpu-native` is stored outside `$HOME/.cache/wgpu-native/lib/`.

## Measured Results (Linux `6.8.0-155-generic` x86-64, `blood 0.0.19`, `llvmpipe` Vulkan 1.4.318)

- **Quality gates**: `BLOOD_RT_SCRUB=1 blood test` **6/6 passed**, `blood check` OK, `blood lint` **0 findings**.
- **Build speed & binary size**:
  - Cold first release build (including `pkg/math`, `pkg/image`, `pkg/gpu`, and `wgpu_shim.c`): **10.20 s**
  - Warm 1-line incremental release build: **5.03 s** (`blood check`: **1.62 s**; no-op `blood build`: **0.27 s**)
  - Standalone native release binary (`voxel_client`): **1.30 MiB** (`1,365,544 B`)
- **1080p (`1920×1080`) Render & Meshing Timings (CPU software Vulkan `llvmpipe`, no discrete GPU)**:
  - Chunk generation (`1,587` solid blocks): **0.02 ms**
  - Procedural `64×64` atlas PNG encode + decode (`pkg/image`, `5,455 B` PNG): **0.49–0.75 ms**
  - AO-aware greedy meshing (`1,211` exposed faces -> **582 greedy quads**, `-51.9%`, `2,328` verts, `1,164` tris): **0.31–0.56 ms**
  - `wgpu-native` + `llvmpipe` init: **69–88 ms**; atlas + mesh upload: **0.13–0.21 ms**
  - 1080p depth-tested render-only throughput (`render_only`): **4.68–9.95 ms/frame (100–214 FPS)** on CPU `llvmpipe`
  - First-frame 1080p render + 8.3 MB BGRA CPU readback: **61.6–67.1 ms**
  - Pure-Blood `pkg/image` 1080p PNG encode: **50.1–82.9 ms** -> **662 KB** crisp 1080p PNG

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
