# MC Hyper Blood Client Guide

Active client development in `mc-client-hyper` lives in [`blood-client/`](../blood-client/README.md): a standalone pure-Blood (`v0.0.19`) 3D Minecraft 1.21.1 client paired with a thin C11 `wgpu-native v29` dynamic-load shim (`wgpu_native.dll` on Windows, `libwgpu_native.so` on Linux) and Win32 windowing. It connects live to MC Hyper's pure-Blood Minecraft 1.21.1 server (`mchyper-blood` in sibling `mc-hyper/blood-server/`), pairs with zero-JVM mod execution (`mc-hyper/blood-jvm/` and `blood-mod-aot/`), and works against Vanilla 1.21.1 servers.

The Horizon Rust fork (`crates/`, `launcher/`) is frozen; what is kept, and why, is at the end of this page.

## Real 1:1 Minecraft asset and world standard

Every visual check, interactive run, and benchmark runs on real Minecraft data from turn 1:

- **Real JAR assets:** load official Mojang `client.jar` textures (`assets/minecraft/textures/block/*.png`, `steve.png`), `blockstates/*.json`, and `models/block/*.json` directly via `--assets <path/to/1.21.1.jar>`, `$MC_ASSETS_JAR`, or automatic local cache discovery (`~/.mmt/game/1.21.1/client.jar` and standard `.minecraft/versions/1.21.1/1.21.1.jar` paths). Keep the minimal solid-color atlas fallback strictly for isolated `blood test` runs with no JAR on disk; never present procedural placeholder textures as client visuals.
- **Real `.mca` worlds:** connect to `mchyper-blood --world <real-world-dir>` serving real Vanilla 1.21.1 or ATM10 `.mca` region files. Verify screenshots, live DDA raycast break/place sync, and frame rates on those streamed multi-chunk worlds—never on generated fake islands or tiny mock grids.
- **Keep proprietary data out of Git:** Mojang JARs, extracted assets, player worlds, and launcher credentials stay outside commits (`python tools/check_public_tree.py` enforces this). Keep the player's profiles and saves read-only.

## Building and running on Windows (short path)

Deep nested worktree paths on Windows break Clang/MSVC and Blood store paths. Sync `blood-client/` into a short local cache directory (keeping its `.blood` store across runs for fast incremental builds), point `INCLUDE` and `LIB` at `%USERPROFILE%\.xwin\splat-desktop`, and put Blood (`%LOCALAPPDATA%\Programs\Blood\bin`) and LLVM (`%LOCALAPPDATA%\Programs\LLVM\bin`) on `PATH`:

```powershell
$dst = Join-Path $env:USERPROFILE ".cache\win-blood-client"
New-Item -ItemType Directory -Force -Path "$dst\build" | Out-Null
robocopy "blood-client" "$dst" /E /XD .blood build /NFL /NDL /NJH /NJS /NC /NS | Out-Null

$splat = Join-Path $env:USERPROFILE ".xwin\splat-desktop"
$env:PATH = "$env:LOCALAPPDATA\Programs\Blood\bin;$env:LOCALAPPDATA\Programs\LLVM\bin;$env:PATH"
$env:BLOOD_CC = "$env:LOCALAPPDATA\Programs\LLVM\bin\clang.exe"
$env:INCLUDE = "$splat\crt\include;$splat\sdk\include\ucrt;$splat\sdk\include\um;$splat\sdk\include\shared"
$env:LIB = "$splat\crt\lib\x86_64;$splat\sdk\lib\ucrt\x86_64;$splat\sdk\lib\um\x86_64"

Push-Location $dst
blood check
blood build voxel_client.main -o build\blood-client.exe
Pop-Location
```

`wgpu_shim.c` loads `wgpu_native.dll` dynamically at runtime from `$env:WGPU_NATIVE_LIB`, `./wgpu_native.dll` next to the executable, or `%USERPROFILE%\.cache\wgpu-native-win\lib\wgpu_native.dll`.

Start the pure-Blood server on a real world (`mchyper-blood.exe --world <real-world-dir>`), then launch the desktop window or headless proof with a real `client.jar`:

```powershell
# Interactive Win32 window connected to a live 1.21.1 server with real JAR assets
& "$env:USERPROFILE\.cache\win-blood-client\build\blood-client.exe" --window --connect 127.0.0.1:25565 --assets <path\to\1.21.1.jar>

# Headless 1080p capture + live raycast break/place + 60-frame GPU bench
& "$env:USERPROFILE\.cache\win-blood-client\build\blood-client.exe" --headless --connect 127.0.0.1:25565 --assets <path\to\1.21.1.jar> --chunks 25 --camera playable --demo-edit --out playable-1080p.png --width 1920 --height 1080 --bench 60
```

## Building and testing on Linux (`x86-64-v3`)

On a Linux `x86-64-v3` build host (`blood v0.0.19` in `$HOME/.blood/bin`), sync `blood-client/` into `$HOME/.cache/mc-client-hyper-blood` (or work directly inside `blood-client/`). `wgpu_shim.c` loads `libwgpu_native.so` dynamically from `$WGPU_NATIVE_LIB`, `$HOME/.cache/wgpu-native/lib/libwgpu_native.so`, or `./libwgpu_native.so`:

```sh
export PATH="$HOME/.blood/bin:$PATH"
cd "$HOME/.cache/mc-client-hyper-blood"

BLOOD_RT_SCRUB=1 blood test
blood check
blood lint client/*.blood
blood build voxel_client.main -o build/voxel_client

./build/voxel_client --headless --connect 127.0.0.1:25565 --assets /path/to/1.21.1/client.jar --chunks 25 --camera playable --demo-edit --out playable-1080p.png --width 1920 --height 1080 --bench 60
```

## Companion repositories

- **Server and zero-JVM mod runtime (`mc-hyper`):** `mc-hyper/blood-server/` (`mchyper-blood`) owns the pure-Blood Minecraft 1.21.1 server, `.mca` persistence (`blood-anvil`), and SoA simulation; `mc-hyper/blood-jvm/` and `blood-mod-aot/` own zero-JVM Java bytecode loading and mod execution.
- **Version knowledge and oracles (`modding-accelerator` / MMT):** owns cross-version mappings, loader rules, and stock Java comparison references.
- **Landing changes:** commit and run `door` to fast-forward `main` after format, public-tree, and hygiene checks pass.

## Horizon Rust (frozen)

`crates/`, `launcher/` and `third_party/` hold the upstream Horizon client. It stays because Blood still lacks what it does: the launcher and updates, account sign-in, singleplayer, Linux and macOS, saved settings and keys, full audio, gamepads, shader and resource packs, and the mod API (see [Horizon architecture](architecture.md)). Do not add features to it. The Rust Java-mod runtime (`horizon-mmt*`, `third_party/mchyper`, `tools/hyper`) was deleted; `mc-hyper/blood-jvm/` and `blood-mod-aot/` do that work.
