# MC Hyper Pure-Blood 3D Minecraft 1.21.1 Client

Standalone pure-Blood (`v0.0.19`) 3D Minecraft 1.21.1 client paired with thin C11 `wgpu-native` (`v29.0.1.1`) and native Win32 window shims, connecting live to our pure-Blood MC 1.21.1 server (`mc-hyper/blood-server`, `mchyper-blood`) or stock Vanilla 1.21.1 servers.

## Real-Assets-Only Architecture (Phase 5)

Zero procedural placeholder textures, zero synthetic toy worlds, and zero custom debug watermarks. Every blockstate, block model, block texture, colormap, HUD sprite, sun texture, and 3D cloud bitmap is loaded directly from a real local Mojang `1.21.1/client.jar` at runtime:

- **Pure Blood (`client/*.blood`)** — owns 100% of game/engine logic, Mojang JSON parsing, dynamic atlas packing, networking, lighting, physics, raycasting, HUD, world state, 3-pass meshing, avatars, and GPU bookkeeping:
  - `vanilla_blocks.blood`: Complete Vanilla 1.21.1 (protocol `767`) global block-state registry (`0..26,683`) covering all 1,060 Vanilla blocks plus key multi-state ranges (`grass_block[snowy=true]`, `snow[layers=1..8]`, horizontal logs, water/lava levels, leaves).
  - `models.blood`: Pure-Blood `std.json.Cursor` parser for real Mojang `assets/minecraft/blockstates/*.json` (`variants` + `multipart`) and `assets/minecraft/models/block/*.json` with recursive `parent` chain resolution, `#texture` variable resolution, multi-element cuboid baking (`from`/`to`/`uv`/`tintindex`/`cullface`/`shade`), 2-layer `grass_block` overlay compositing, built-in fluid models, and cross vegetation (`cross`/`tinted_cross`) baked into an O(1) `BakedRegistry`.
  - `atlas.blood`: Dynamic `1024×1024` RGBA8 GPU atlas packer via pure-Blood `pkg/zip` + `pkg/image`. Packs every referenced real `16×16` Mojang block PNG into the top half (`64×32 = 2,048` tiles) with alpha preservation (cutout & translucent) and real `colormap/grass.png` + `colormap/foliage.png` + Vanilla spruce/birch/water tints, plus `steve.png` and exact 1:1 Mojang sprites in the bottom half (`hotbar.png`, `hotbar_selection.png`, `crosshair.png`, `sun.png`, `clouds.png`). Fails cleanly if no real `1.21.1/client.jar` is found.
  - `chunk.blood` & `net_mc.blood`: Persistent non-blocking MC 1.21.1 (protocol `767`) TCP client (`linear struct McClientConn`) storing exact `u16` protocol-767 state IDs plus 2,048-byte 4-bit `SkyLight` and `BlockLight` nibble arrays decoded from `ChunkData (0x27)` alongside live `BlockUpdate (0x09)`, `SectionBlocksUpdate (0x49)`, `AcknowledgeBlockChange (0x05)`, multiplayer entities, and `PlayerAction`/`UseItemOn`/`SetHeldItem`/`MovePlayerPosRot`.
  - `mesher.blood` & `world.blood`: 3-pass (`Opaque` + `Cutout` + `Translucent`) parallel `std.tasks.PoolTasks` mesher supporting greedy-merged opaque cubes with smooth 4-neighbor SkyLight/BlockLight + AO, double-sided alpha-tested cutout Fancy leaves/cross plants/flowers/torches, Mojang JSON multi-element models (`snow_height2..14`, slabs, stairs, fences, rails), translucent water/ice with interior water-ice seam culling, and 3D extruded `12×4×12` Vanilla Fancy clouds at `Y = 192` built from `clouds.png`. Propagates real top-down skylight + 6-neighbor BFS skylight/blocklight when a server sends uniform placeholder light, and runs zero-allocation (`@budget(max_heap_allocs: 0)`) 3-pass frustum culling with back-to-front translucent chunk sorting.
  - `physics.blood`, `hud.blood`, `camera.blood`, `frame_bookkeeping.blood`, `gpu_ffi.blood`: Amanatides-Woo DDA raycast and swept player AABB collision driven by `BakedRegistry.is_solid_collider`, 70° Vanilla FOV camera + Gribb-Hartmann frustum, authentic Mojang hotbar/crosshair HUD (F3 debug OFF by default), `pkg/gpu` `LeaseTracker` + `FrameRing` + `RowLayout` readback unpadding, and narrow `extern service` FFI (zero `std.Unsafe`).
  - `client_tests.blood`: 13 deterministic native unit tests using an in-memory Mojang-schema test JAR covering parent-chain JSON parsing, dynamic `1024×1024` atlas + HUD/sun/cloud sprite loading, 3-pass meshing, AO + skylight curves, `ChunkData (0x27)` + 4-bit `SkyLight`/`BlockLight` nibble decoding, column lighting propagation, parallel cross-section & cross-chunk water/ice border culling, 3D clouds, DDA raycast + AABB physics, zero-alloc 3-pass frustum culling, and clean default HUD verification.
- **Thin C11 GPU + Win32 shims (`client/c/`)**:
  - `wgpu_shim.c`: Dynamically loads `libwgpu_native.so` / `wgpu_native.dll` and executes 5 render passes: (1) Vanilla Overworld sky gradient + additive Mojang `sun.png`, (2) Opaque terrain with dual SkyLight/BlockLight + horizon fog, (3) Cutout alpha-tested vegetation/leaves/glass, (4) Translucent back-face-culled water/ice/stained glass/3D clouds, and (5) Real Mojang 2D HUD.
  - `win32_window.c`: Native Win32 interactive window & input loop (`WASD`, `Space` jump/double-tap fly, `Shift` sneak, `Ctrl` sprint, `F` fly toggle, `F3` debug toggle, `1`–`9` + scroll hotbar, LMB break, RMB place, `ESC` release, `WM_SIZE` resize; clean stubs on POSIX).

## Build, Test, and Headless Proof

```sh
cd blood-client
BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/*.blood
blood build voxel_client.main -o build/voxel_client

# Connect live to a real Vanilla 1.21.1 .mca world served by mchyper-blood (169 real chunks, --radius 6)
./build/voxel_client --headless --connect 127.0.0.1:25565 --assets /path/to/1.21.1/client.jar --chunks 169 --out vanilla-121-real-1080p.png --width 1920 --height 1080 --bench 30
```

## Measured Results (Phase 5 — 169-Chunk Real Vanilla 1.21.1 `.mca` World)

- **Quality gates**: `BLOOD_RT_SCRUB=1 blood test` **13/13 passed** (Windows & Linux), `blood check` OK, `blood lint` **0 findings**.
- **Native binary size**: `2.42 MiB` (`2,535,936 B`) Windows `blood-client.exe`.
- **Real Mojang `1.21.1/client.jar` assets loaded (in `63.3 ms`)**: `1,054/1,060` blockstates parsed, `1,008` block models resolved, `1,157` JSON cuboid elements baked, `794` real `16×16` PNG block tiles packed into `1024×1024` RGBA8, plus official `hotbar.png`, `hotbar_selection.png`, `crosshair.png`, `sun.png`, `clouds.png`, `grass.png`, and `foliage.png`.
- **Live 169-chunk (`13×13`) real Vanilla 1.21.1 Overworld (`mchyper-blood --world`, `disk_chunks=169`, `gen_chunks=0`) on NVIDIA GeForce RTX 3070 (1920×1080)**:
  - **Geometry**: `1,297,210` total triangles (`1,153,692` opaque, `115,324` cutout, `28,194` translucent, `2,402` 3D clouds) across `4,056` sections (`1,740` meshed, `5,668,915` solid blocks); light + parallel `PoolTasks` mesh + GPU upload in `300.6 ms`.
  - **Frame time**: `0.486 ms/frame` avg over 30 frames (22/169 chunks in frustum) to `0.616 ms/frame` (44/169 chunks in frustum) at 1920×1080.

## Remaining Gaps for 100% Vanilla 1.21.1 Visual Parity

- **Per-biome smooth colormap blending**: currently uses a single Overworld grass/foliage colormap sample plus spruce/birch overrides rather than per-column biome decoding and 5×5 biome-border blending.
- **Cross-chunk horizontal light BFS**: local lighting propagation runs per chunk column when wire light is uniform, so deep horizontal light bleeding across chunk borders (e.g. a torch placed at `x = 15`) is not yet propagated into `x = 0` of the neighbor chunk.
- **Arbitrary JSON element rotations & all state properties**: `cross`/`tinted_cross`, horizontal logs, snowy grass, and `snow[layers=1..8]` are baked, while arbitrary element `rotation` angles (e.g. angled wall torches) and every directional/shape blockstate variant (e.g. inner/outer stairs, connected fences/walls/panes) are not yet individually rotated per state ID.
- **Animated textures & fluid flow**: static first `16×16` frame of `water_still`/`lava_still` is sampled rather than ticking `.png.mcmeta` flipbook frames and sloped flowing water meshes.
- **Full Vanilla HUD, sky cycle, entities, and mipmaps**: missing health/hunger/armor/XP bars, item/block hand model, full mob/entity/block-entity (chests, signs, beds) renderers, dynamic day/night moon & stars cycle, underwater fog/refraction, and atlas mipmapping / anisotropic filtering.
