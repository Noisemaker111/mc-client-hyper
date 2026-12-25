# `blood-client-runtime`: the Blood client

Runs unmodified Minecraft `client.jar` and mod JARs on [`blood-jvm`](https://github.com/Noisemaker111/mc-hyper/tree/hyper-v1/blood-jvm), the same JVM the server uses. No Minecraft logic, UI or worldgen is written by hand.

## What lives here

- `main.blood`: the CLI (`probe`, `verify-boundary`). Builds the class path from the install (libraries, LWJGL's natives jars, mods), sets `java.class.path` to it and calls `jvm.launch_pack`.
- `probe/`: `gl-window.sh` runs `GlWindow.java` (`SdlWindow.java` for SDL clients) on real Java and on this runtime with the client's own LWJGL, and compares the result lines.
- `discovery.blood`: client install, library and mod discovery.
- `jdk_home.blood`: picks the JDK from the client's own data (`java_version` in `client.jar`, else the main class's version).
- `lwjgl_bridge.blood`: the `jvm.HostLibs` provider. Every `org/lwjgl` native and `System.loadLibrary` comes here; a native it cannot call stops the run.
- `lwjgl_native.blood` and `c/mmt_lwjgl.c`: generated table of LWJGL's natives. Do not edit; regenerate from a `modding-accelerator` checkout with `./mmt gen-bindings --version 1.21.1 --version 26.3 --no-boot --no-verify --emit-runtime <this dir> [--check]`.
- `native_host.blood` and `c/native_host.c`: off-heap memory, calls into the table, the `JNIEnv` array natives use, and upcalls.

Everything else (classfiles, the interpreter, the JDK, jars, files) is `blood-jvm`.

## Native boundary

- A JNI global ref pins its object against the collector until it is deleted.
- Off-heap memory is real memory: `Unsafe`, `MemoryUtil` and direct `ByteBuffer`s share addresses with C.
- A callback from a library runs the Java method, then the native call resumes. A callback on another thread aborts.
- Primitive arrays passed to natives are copied to native memory and back.

## Commands

```sh
cd blood-client-runtime
blood test
blood build client_runtime.main -o build/blood-client-runtime   # quick build for edits
./build.sh <client dir> [--jdk <java home>]                     # the build to run: LTO and a boot profile
./build/blood-client-runtime verify-boundary
./build/blood-client-runtime probe --client-dir <dir with client.jar and libraries/> [--pack <modpack dir>] [--jdk <java home>] [--trace-exceptions] [--profile-ops]
```

To take a newer VM: `blood pkg update jvm && blood pkg update mixin`, then commit `package.lock`.

## Speed

The client is a bytecode interpreter, so startup is slow: 4-12x slower than HotSpot's own interpreter on basic operations. Measured 2026-12-24 on Windows (1.21.1, first 1,000,000,000 bytecodes of the boot):

| Build | Time |
|---|---:|
| Plain `blood build`, VM at mc-hyper `7cdeda210` | 42.3 s |
| Plain `blood build`, VM at `95724af48` | 29.9 s |
| `build.sh`, VM at `95724af48` | 22.9 s |
| `build.sh`, VM at `971efaed6` | 19.7-21.6 s |

Those rows used an interpreter-only VM. The VM now compiles hot code and does not count compiled bytecodes, so later builds are timed from launch to real frames (`build.sh`, one `probe` run each on a hidden desktop, RTX 3070, 854x480):

| Build (mc-hyper) | First loading-screen frame | First-run menu |
|---|---:|---:|
| `e48d7ed19` plus the frame-limiter fix | 124 s | 247-267 s |
| `fce541e5d` (compiled methods call each other) | 78 s | 161-181 s |
| `81667a22a` | 67 s | 127-147 s |
| `798f9d4f` (frames every 5 s) | 69 s | 150 s |

Frames are saved every 20 s, so the menu time is a range. Before the frame-limiter fix the loading screen never finished: `glfwWaitEventsTimeout` held the one OS thread every Java thread runs on. The 2-minute goal is not met.

`BLOOD_RT_FRAME_DIR=<dir>` saves the back buffer to `frame-<seconds>.bmp` at buffer swap, the first and then every 20 s, or every `BLOOD_RT_FRAME_EVERY` seconds (Windows only). `BLOOD_JVM_DUMP_EVERY=<seconds>` prints every Java thread's stack.

Use `build.sh` for anything timed; it takes about 90 s. Its profiling step needs compiler-rt for Blood's LLVM (`libclang-rt-20-dev`); without it, `blood build client_runtime.main --release --opt 3 --lto thin` is the fallback.

### Whole boot on Linux (2026-12-25)

VM at `5d5c6e311`, thin LTO without a boot profile, Xvfb with software rendering, a shared 8-core host, both versions booting side by side while the load average rose from 6 to about 25. These are upper bounds, not clean benchmarks.

| Milestone, seconds after launch | 1.21.1 | 26.3 |
|---|---:|---:|
| LWJGL starts, resource reload begins | 132 | 156 |
| First menu drawn | about 700 | 376 |

A second 1.21.1 boot, with the real asset index and load 15-25, reached the title screen about 1,030 s after launch. The two-minute goal is not met. Model baking (1.21.1) and noise sampling (world creation) dominate; the compiler only takes methods that contain loops.

### Real assets

By default the client runs with `--assetsDir .`, so the title panorama is a grey placeholder and sounds are missing. Pass a launcher's asset folder after `--`, with the whole argument list, since it replaces the default one:

```sh
./build/blood-client-runtime probe --client-dir <dir> -- --version 1.21.1 --accessToken 0 --assetsDir <assets> --assetIndex 17 --gameDir . --username BloodProbe --uuid 00000000-0000-0000-0000-000000000000 --userType legacy --versionType release
```

## Windows

Built and run natively on Windows x86-64 (2026-12-24, JDK 21, Mojang 1.21.1): `verify-boundary` passes (5,096 LWJGL bindings), and `probe` gets through JDK startup, Minecraft's `Bootstrap`, LWJGL and GL context creation on the RTX 3070 and compiles the client's shaders. `java.util.zip` needs no extra DLL.

Run test probes on a separate Windows desktop (`CreateDesktopW` + `STARTUPINFO.lpDesktop`), or the game window appears on the user's screen. The first-run menu has been read back from the card (see Speed); it has not been compared pixel for pixel with real Java on Windows.

## In a world (2026-12-24)

Windows, RTX 3070, 854x480, 1.21.1, `build.sh` binary with VM `3eedde25f`, real asset index, `--quickPlayMultiplayer`. Server: `mchyper-blood` with a copy of a pre-generated flat world and one staged scene. Real Java 21 ran the same scripted input against the same server. The comparison below was run on VM `f985074ef` with the scene staged 30 s after joining.

- At every step (start, place, break, walk into the wall) the screenshots match Java's apart from chat lines and the drifting clouds; the first frame has no pixel below the clouds that differs by more than 8/255. F3 reads the same position, target and block light (7, then 9).
- **1-2 fps against Java's 60.** Holding a mouse button 50 ms is one placement in Java but can last several ticks here.
- At 1-2 fps the client is still applying the light sent with the chunks tens of seconds after joining. A torch placed 2 s after joining reads block light 0 until a later update; placed after 30 s it matches Java. The game's light engine run on this VM alone gives Java's values.
- Rechecked on VM `64a7f6879`: with the 30 s delay the torch reads 7 as in Java.
- **The stock 1.21.1 server disconnects the client.** It allows 15 s after configuration ends; `Blocks.rebuildCache` alone takes about 18 s here. In a standalone VM (`--release --opt 1`) the call takes 36 s against Java's 0.42 s, the same on a second and third pass. With the register compiler for hot methods (VM `64a7f6879`) it takes 39 s on Windows, and the stock server still times the client out.
- Working set in-world is about 3.0 GB against Java's 1.1 GB (F3's "Mem" is process memory here and heap only in Java). About 4.8 million objects are live, each instance with its own field allocation; a `BLOOD_JVM_DUMP_EVERY` dump now starts with `MEM` lines. Collecting four times sooner gave 2.3 GB but joined about 30 s later (one run each, `--release` without a boot profile), so it was not kept. Getting near Java needs a compact object layout, which the VM's compiled code reads.
- Windows Defender removed a copy of a freshly built profile-optimized (`build.sh`) client as `Trojan:Win32/Bearfoos.A!ml`, a machine-learning verdict, on 2026-12-24. The binary is unsigned. The runs on VM `64a7f6879` use the `--release` build.
- Sound: OpenAL opens the default device and the sound engine starts, as in Java. Nobody has listened to it.
- 26.3 (Java 25) on Windows reaches its title screen, with the panorama, on the RTX 3070 (VM `64a7f6879`, `--release` without a boot profile). The earlier crash in `shaderc.dll` was the VM switching Java threads inside a library callback; it no longer does. No world has been entered: the Blood server used here speaks only 1.21.1.
- The dark sky and clouds look the same in real Java on this server, so they come from the server.

## Not done

- On Windows (RTX 3070) clicking Continue reaches the title screen. Its F2 screenshot differed from real Java 21's (same driver, arguments and fresh game folder) only in the random splash text and the `(Modded)` label since fixed: no other pixel differed. These arguments give no asset index, so neither draws the panorama. `python probe/drive.py <log> <seconds> "165=click:426,447;215=key:F2" <command...>` runs a client on a hidden desktop, from the current folder as game folder, and posts real mouse and key messages to its window; see the script for waiting on a server, holding keys and tapping mouse buttons.
- The VM's local time zone is UTC: log times and date-based splash texts differ from Java's.
- Title screen: with real assets and the panorama held still, 1.21.1's matches real Java 21 in every pixel outside the random splash text and the version line. 26.3's matched real Java 25 by eye without assets; its pixels were not counted.
- Both versions showed "(Modded)" after the version until the VM's `Class.getSigners()` returned the client jar's verified signers (VM `64a7f6879`); Windows title screens of 1.21.1 and 26.3 now read the plain version.
- Singleplayer: 26.3 reaches Create New World, starts the integrated server and draws "Loading terrain...". The server was still placing stronghold rings (biome noise sampling on one core) after about 30 minutes, so no world has been entered. 1.21.1 also reaches Create New World and starts the integrated server; about 6 minutes later it was still searching biomes on one core, and the run was stopped there. Modpacks have not been tried.
- Multiplayer on the shared Linux host (1.21.1): the client logs in but never reaches the world. It spends about 52 s on the render thread applying the server's registries and tags (block-state shape cache, then the creative search index), past its own 30 s read timeout; a warm retry took as long. A stock server drops it sooner, about 15 s after configuration ends. Real Java 21 joins `mchyper-blood` there. On Windows it does get in (below).
- The Narrator reads "Not Available": it loads through JNA, which has no natives wired.
- 26.3 logs "Failed to create backend OpenGL" and renders with Vulkan. Real Java 25 on the same virtual display does exactly the same, so it is the display, not the VM.
- JNA has no natives wired.
- Mojang's HTTPS services fail on 1.21.1 (JDK 21): the VM connects, then spends about 12 s on its first `secp256r1` key pair (later ones take 0.1 s), and the server has closed the connection before the ClientHello arrives. It is interpreter speed, not a TLS bug.
- The Linux boots above ran on VMs older than the current lock.
- On Linux, windows are checked under Xvfb with software OpenGL.
- Mods are on the class path but not woven (no loader boot).
