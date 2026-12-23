# MC Hyper Pure-Blood 3D Minecraft 1.21.1 Client

Standalone pure-Blood (`v0.0.19`) 3D Minecraft 1.21.1 client paired with thin C11 `wgpu-native` (`v29.0.1.1`) and native Win32 window shims, connecting live to our pure-Blood MC 1.21.1 server (`mc-hyper/blood-server`, `mchyper-blood`) or stock Vanilla 1.21.1 servers.

## Real-Assets-Only Architecture (Phase 6)

Zero procedural placeholder textures, zero synthetic toy worlds, and zero custom debug watermarks. Every blockstate, block model, block texture, `.png.mcmeta` animation strip, entity skin sheet, colormap, HUD sprite, sun texture, and 3D cloud bitmap is loaded directly from a real local Mojang `1.21.1/client.jar` at runtime:

- **Pure Blood (`client/*.blood`)** — owns 100% of game/engine logic, Mojang JSON parsing, dynamic atlas packing, `.png.mcmeta` animation timing, biome blending, networking, cross-chunk lighting, articulated mob rendering, physics, raycasting, HUD, world state, 3-pass meshing, and GPU bookkeeping:
  - `vanilla_blocks.blood`: Complete Vanilla 1.21.1 (protocol `767`) global block-state registry (`0..26,683`) covering all 1,060 Vanilla blocks plus exact state-ID ranges for stairs, slabs, fences, walls, glass panes, doors, wall torches, double-height plants, snow layers, horizontal logs, water/lava levels, leaves, fire, and nether portals.
  - `models.blood`: Pure-Blood `std.json.Cursor` parser for real Mojang `assets/minecraft/blockstates/*.json` (full `"variants"` AND `"multipart"` `when`/`OR`/`apply` schemas with `x`/`y` rotations) and `assets/minecraft/models/block/*.json` with recursive `parent` chains, `#texture` variable resolution, element-level `rotation` (`origin`/`axis`/`angle`, e.g. `-22.5°` angled wall torches), 2-layer `grass_block` overlay compositing, flowing fluid models, and cross vegetation baked into an O(1) `BakedRegistry` (`55` multipart models + `15,225` rotated/connected variant states).
  - `atlas.blood`: Dynamic `1024×1024` RGBA8 GPU atlas packer via pure-Blood `pkg/zip` + `pkg/image`. Packs every referenced real `16×16` Mojang block PNG (`824` tiles) with alpha preservation, parses real `.png.mcmeta` (`frametime`, `interpolate`, `frames`) for all `33` vertical-strip animated textures (`water_still`, `water_flow`, `lava_still`, `lava_flow`, `fire_0`, `nether_portal`, etc.) with live GPU sub-rect updates, packs all `8` authentic Vanilla entity skin sheets (`cow.png`, `pig.png`, `sheep.png`, `sheep_fur.png`, `zombie.png`, `skeleton.png`, `creeper.png`, `steve.png`), and packs exact 1:1 Mojang HUD/sky sprites (`hotbar.png`, `hotbar_selection.png`, `crosshair.png`, `sun.png`, `clouds.png`) + `grass.png` / `foliage.png` colormaps. Fails cleanly if no real `1.21.1/client.jar` is found.
  - `biomes.blood` & `mca_reader.blood`: Real Vanilla 1.21.1 Overworld biome climate & water tint table sampled straight from `grass.png` / `foliage.png` (plus Mojang special overrides for `dark_forest`, `swamp`, `mangrove_swamp`, `badlands`, `cherry_grove`) with smooth 3×3 horizontal cross-chunk quart-biome blending (`4×6×6` neighbor grid). Includes a pure-Blood `.mca` region biome & entity reader (`--world-dir`) for servers that send uniform placeholder biomes.
  - `entities.blood`: Pixel-accurate Mojang UV-unwrapped cuboid mob & player renderer for `cow`, `pig`, `sheep` (with inflated `sheep_fur.png` wool overlay), `zombie`, `skeleton`, `creeper`, and `player` (`steve.png`), with walking limb swing (`walk_phase`) and world-sampled SkyLight/BlockLight.
  - `chunk.blood` & `net_mc.blood`: Persistent non-blocking MC 1.21.1 (protocol `767`) TCP client (`linear struct McClientConn`) sending `ClientInformation (0x00)` and decoding `RegistryData (0x07)` (`minecraft:worldgen/biome`), exact `u16` block states, `4×4×4` paletted biome containers, and 2,048-byte 4-bit `SkyLight`/`BlockLight` nibble arrays from `ChunkData (0x27)` alongside live `AddEntity`, `MoveEntityPos*`, `BlockUpdate (0x09)`, `SectionBlocksUpdate (0x49)`, and `AcknowledgeBlockChange (0x05)`.
  - `mesher.blood` & `world.blood`: 3-pass (`Opaque` + `Cutout` + `Translucent`) parallel `std.tasks.PoolTasks` mesher with smooth 3×3 biome tinting packed into a 32-byte vertex (`packed_color`), smooth 4-neighbor SkyLight/BlockLight + AO, true cross-chunk horizontal SkyLight + BlockLight BFS across chunk borders (`propagate_cross_chunk_lighting`), full 3D element + blockstate `(x, y)` rotations, multipart evaluation, double-sided cutout vegetation/entities, translucent water/ice seam culling, 3D extruded `12×4×12` Vanilla Fancy clouds at `Y = 192`, and zero-allocation (`@budget(max_heap_allocs: 0)`) 3-pass frustum culling with back-to-front translucent sorting.
  - `physics.blood`, `hud.blood`, `camera.blood`, `frame_bookkeeping.blood`, `gpu_ffi.blood`: Amanatides-Woo DDA raycast and swept player AABB collision, 70° Vanilla FOV camera + Gribb-Hartmann frustum, authentic Mojang hotbar/crosshair HUD (F3 debug OFF by default), `pkg/gpu` `LeaseTracker` + `FrameRing` + `RowLayout` readback unpadding, and narrow `extern service` FFI (zero `std.Unsafe`).
  - `client_tests.blood`: 18 deterministic native unit tests using an in-memory Mojang-schema test JAR covering parent-chain JSON parsing, dynamic `1024×1024` atlas + entity sheets + `.png.mcmeta` animation timing, smooth 3×3 biome colormap blending, multipart & rotated blockstate variants (stairs, slabs, fences, walls, panes, doors, wall torches), articulated mob UV boxes, `ChunkData (0x27)` biome + light nibble decoding, cross-chunk horizontal light BFS, parallel 3-pass meshing, 3D clouds, DDA raycast + AABB physics, zero-alloc 3-pass frustum culling, and clean default HUD verification.
- **Thin C11 GPU + Win32 shims (`client/c/`)**:
  - `wgpu_shim.c`: Dynamically loads `libwgpu_native.so` / `wgpu_native.dll`, supports live `16×16` animated atlas tile sub-rect uploads (`wgpuQueueWriteTexture`), raw-atlas UV entity sampling, per-vertex biome tint unpacking, and executes 5 render passes: (1) Vanilla Overworld sky gradient + additive Mojang `sun.png`, (2) Opaque terrain with dual SkyLight/BlockLight + horizon fog, (3) Cutout alpha-tested vegetation/leaves/glass/mobs, (4) Translucent back-face-culled water/ice/stained glass/3D clouds, and (5) Real Mojang 2D HUD.
  - `win32_window.c`: Native Win32 interactive window & input loop (`WASD`, `Space` jump/double-tap fly, `Shift` sneak, `Ctrl` sprint, `F` fly toggle, `F3` debug toggle, `1`–`9` + scroll hotbar, LMB break, RMB place, `ESC` release, `WM_SIZE` resize; clean stubs on POSIX).

## Build, Test, and Headless Proof

```sh
cd blood-client
BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/*.blood
blood build voxel_client.main -o build/voxel_client

# Connect live to a real Vanilla 1.21.1 server (stock server.jar or mchyper-blood)
./build/voxel_client --headless --connect 127.0.0.1:25565 --assets /path/to/1.21.1/client.jar --chunks 121 --out vanilla-121-phase6-1080p.png --width 1920 --height 1080 --bench 30
```

## Measured Results (Phase 6 — Real Vanilla 1.21.1 Village & 169-Chunk `mchyper-blood` World)

- **Quality gates**: `BLOOD_RT_SCRUB=1 blood test` **18/18 passed** (Windows & Linux), `blood check` OK, `blood lint` **0 findings**.
- **Native binary size**: `2.59 MiB` (`2,713,600 B`) Windows `blood-client.exe` / `2.49 MiB` (`2,606,312 B`) Linux `voxel_client`.
- **Real Mojang `1.21.1/client.jar` assets loaded (in `~90.8 ms`)**: `1,054/1,060` blockstates parsed, `1,449` block models resolved, `7,603` JSON cuboid elements baked, `55` multipart models, `15,225` rotated/connected variant states, `33` `.png.mcmeta` animated flipbook tiles, `8` authentic entity skin sheets, and `824` real `16×16` PNG block tiles packed into `1024×1024` RGBA8.
- **Live stock Vanilla 1.21.1 riverfront village (`1.21.1/server.jar`, 177 real chunks, `wire_biomes=true`, `104` live wire entities) on NVIDIA GeForce RTX 3070 (1920×1080)**:
  - **Geometry**: `1,074,738` total triangles (`849,174` opaque, `177,378` cutout, `48,186` translucent, `2,896` 3D clouds, `2,352` mob quads) across `4,248` sections (`1,752` meshed, `5,565,022` solid blocks); `10,016` cross-chunk BFS light updates; `528` animated GPU tile uploads across 30 frames.
  - **Frame time**: `2.02 ms/frame` avg over 30 frames at 1920×1080 (`0.740 ms/frame` on 169-chunk `mchyper-blood` real `.mca` world with `1,274,394` tris).

## Remaining Gaps for 100% Vanilla 1.21.1 Visual Parity

- **Remaining blockstate & block-entity renderers**: redstone wire/repeaters, sloped flowing water height interpolation, chests, signs, beds, banners, and additional mob types (villagers, iron golems, chickens, horses).
- **Full Vanilla HUD, sky cycle, underwater effects, and mipmaps**: health/hunger/armor/XP bars, first-person held item/block hand model, dynamic day/night moon & stars cycle, underwater fog/refraction, and atlas mipmapping / anisotropic filtering.
