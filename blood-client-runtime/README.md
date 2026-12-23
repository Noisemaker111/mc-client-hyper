# `blood-client-runtime` — Pure-Blood Real Minecraft `client.jar` + Modpack Bytecode Runtime

Executes **unmodified Minecraft Java Edition `client.jar`** (`net.minecraft.client.main.Main` from any MC version) plus **any Fabric/NeoForge modpack JARs** (e.g., ATM10) directly in pure Blood (`v0.0.19`), where Blood owns **ONLY the thin native bottom boundary** (`org.lwjgl.glfw.*`, `org.lwjgl.opengl.*`, `org.lwjgl.openal.*`, `org.lwjgl.stb.*`, `org.lwjgl.system.MemoryUtil`/`MemoryStack`, `sun.misc.Unsafe`, `java.nio.ByteBuffer`, sockets, and filesystem I/O) — **zero hand-written Minecraft game logic, HUD, items, entities, or worldgen**.

## Modules

- `jar_zip.blood` — Tolerant pure-Blood ZIP/JAR/JMOD (`JM\x01\x00`) archive reader + lazy `ClasspathIndex` (on-demand `.class` and resource extraction across `mods/*.jar` → `client.jar` → `libraries/**/*.jar` → `jmods/*.jmod`).
- `classfile.blood` — Complete JVMS §4 classfile parser (Java 1.1–25 / major 69, all 17 constant pool tags, MUTF-8, `Code` + `exception_table`, `BootstrapMethods`, annotations).
- `discovery.blood` — Version-agnostic client install, library, modpack (`--pack`), and OpenJDK JMOD discovery (reads `META-INF/MANIFEST.MF` `Main-Class`; zero hardcoded MC version constants).
- `census.blood` — Static external-boundary census scanning every `.class` constant pool across `client.jar`, client libraries, and modpack JARs to separate pure Java bytecode from the exact thin native boundary surface.
- `native_boundary.blood` — First real thin native bottom boundary derived straight from LWJGL3 JNI & `Unsafe` specs: byte-addressable off-heap `NativeMemHeap` (`MemoryUtil`, `MemoryStack`, `sun.misc.Unsafe`), `GlfwState` (`org/lwjgl/glfw/GLFW`), `GlState` (`org/lwjgl/opengl/GL*`), `OpenAlState` (`org/lwjgl/openal/ALC10`/`AL10`), and live `BoundaryTrace`.
- `jdk_boundary.blood` & `jdk_boundary_ext.blood` — Managed JVM heap, descriptor parser, and modular thin JDK/LWJGL3/Unsafe/Security(`MessageDigest` MD5/SHA-1/SHA-256/SHA-512)/NIO(`Files`/`FileSystemProvider`/`FileStore`)/SLF4J boundary dispatch (zero Minecraft game stubs).
- `gl_backend.blood` & `c/gl_wgl_shim.c` — Real thin Win32/WGL/OpenGL 3.3 Core native backend (`extern service GlWglHost`, 47 C FFI symbols mapping 1:1 to `GLFW`/`GL*` calls with hidden offscreen RGBA8+Depth24 FBO readback and clean POSIX headless stubs) plus pure-Blood RFC 2083 PNG encoder.
- `runtime_vm.blood` — Lazy-loading JVMS §5–§6 bytecode execution engine with symbolic owner+descriptor field layout (ProGuard field-shadowing safe), superinterface static field resolution, Java 8+ interface `default` method resolution, automatic `<clinit>` chains, `invokedynamic` (`LambdaMetafactory` + `REF_newInvokeSpecial` + `ObjectMethods` + `StringConcatFactory`), `VarHandle` (`static`/`instance`/`array`), `multianewarray`, and cross-frame `try/catch` exception unwinding.
- `main.blood` — CLI (`census`, `probe [--gpu]`, `verify-boundary`, `verify-gl [--dump-png <PATH>]`).
- `runtime_tests.blood` — Deterministic unit tests (`BLOOD_RT_SCRUB=1 blood test --release`).

## Verified Slice 2 Measurements (Real Unmodified Assets + Live RTX 3070 GPU)

### 1. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe Progression (Zero MC Stubs)

| Metric (`1.21.1/client.jar`) | Slice 1 (`ad06b5e1`) | Slice 2 | Gain |
|---|---:|---:|---:|
| Real JVM bytecode ops executed | `114,681` | **`169,559,379`** | **1,478x** |
| Real classes lazily loaded | `179` (`10` `client.jar`) | **`1,467`** (**`514`** `client.jar`, **`11`** `LWJGL3`, `369` `jmods`, `154` `Guava`, `127` `DataFixerUpper`, `100` `Gson`, `84` `FastUtil`) | **8.2x** (`51.4x` `client.jar`) |
| `<clinit>` chains completed | `51` | **`439`** | **8.6x** |
| `invokedynamic` / lambda closures | `160` / `5` | **`299,016`** / **`322,921`** | **1,869x** / **64,584x** |
| Handled thin boundary calls | `109` (`30` unique) | **`98,409`** (`194` unique) | **903x** |
| Execution throughput | `2.83M ops/s` | **`4.34M ops/s`** (`39.1 s` release) | **1.53x** |

**Milestones cleared live on unmodified `1.21.1/client.jar` bytecode:**
1. `SharedConstants.<clinit>()` (`ab`) + `SharedConstants.tryDetectVersion()` (`t.a()`) — reads real `/version.json` from `client.jar` and parses it with 100 real Gson classes + `ZonedDateTime`/`Instant`/`Date`.
2. Complete Mojang `DataFixers` (`azx`) + all 4,096 legacy SNBT blockstates (`BlockStateData`, `TagParser`, `Brigadier StringReader`, `Guava MapMakerInternalMap`, `ReentrantLock`/`AQS`, `Util.<clinit>()` + `ForkJoinPool` + `MessageDigest("MD5")`).
3. Complete `CrashReport.preload()` (`o.g()`) (`FileStore`, `ManagementFactory`, `ZoneId`, `DateTimeFormatter`).
4. Entered `Bootstrap.bootStrap()` (`akt`) → `BuiltInRegistries` (`lt`) → `Blocks` (`dga`), `BlockBehaviour` (`dtb`), `VoxelShape` (`exs`), `Fluids` (`epf` / `WaterFluid` / `LavaFluid`) → `Minecraft` (`fgo`) → `com/mojang/blaze3d/systems/RenderSystem.<clinit>()` → `org/lwjgl/system/MemoryUtil.<clinit>()` + `org/lwjgl/glfw/GLFW.<clinit>()` + `org/lwjgl/system/MemoryAccessJNI`!
- **Next Slice 3 boundaries:** `StateHolder` (`dte.a`) Guava `ArrayTable` neighbour lookup inside `SnowyDirtBlock` (`dnj`/`djj` `GrassBlock`) + `org/lwjgl/system/MemoryStack` real instance fields (`address`) → full `Bootstrap.bootStrap()` completion → `Minecraft.<init>()` → live `GLFW.glfwCreateWindow` + `VanillaPackResources` + `RenderSystem` drawing to our Win32/WGL RTX 3070 backend.

### 2. Live Win32/WGL OpenGL 3.3 Core Native Backend (`verify-gl` on RTX 3070)

Verified offscreen 1920x1080 hardware render driven through `try_dispatch_live_lwjgl` (`27` live LWJGL3 calls, hidden RGBA8+Depth24 FBO, zero interactive window popups):
- Driver: `vendor="NVIDIA Corporation"`, `renderer="NVIDIA GeForce RTX 3070/PCIe/SSE2"`, `version="3.3.0 NVIDIA 610.88"`, `max_tex=32768`, `gl_err=0`
- Framebuffer readback + pure-Blood RFC 2083 PNG write: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`, `188,870`-byte valid 1920x1080 PNG.

### 3. Version-Agnostic Multi-Version & Modpack Verification

- **ATM10 (`1.21.1` + 494 real NeoForge mods):** `614` archives, `196,846` classes, `646,184` resources indexed in `3.08 s`; `500,001` real ops (`617` classes, `166` `<clinit>`, `0` unhandled boundaries) in `140 ms`.
- **MC `26.3-client.jar` (Java 25 `major=69`, unobfuscated, zero version constants):** `45,865` classes (`11,383` `client.jar`), `95.87%` pure Java / `4.13%` thin boundary; live `Main.main()` probe cleared `SharedConstants`, `DetectedVersion`, `GsonHelper`, `ComponentSerialization`, `NbtOps`, `ExtraCodecs` (`54,705` ops, `332` classes, `94` `<clinit>` chains in `25.6 ms`).

## Static External-Boundary Census (`1.21.1/client.jar` + 46 Libraries + 494 ATM10 Mods)

| Scope | Archives | Classes | Methods (Concrete) | `ACC_NATIVE` | Bytecode | Scan Time |
|---|---:|---:|---:|---:|---:|---:|
| Unmodified `1.21.1/client.jar` | 1 | **8,269** | **73,432** (71,190) | **0** | 3.19 MB | — |
| `1.21.1/client.jar` + 46 client libraries | 47 (+24 native) | **34,574** | **392,144** (371,790) | **4,750** (4,490 LWJGL3) | 13.20 MB | **1.88 s** |
| Full ATM10 (`1.21.1/client.jar` + 46 libs + **494 ATM10 mods**) | **541** (+24 native) | **171,300** (136,726 mods) | **1,542,812** (1,478,727) | **4,755** (only **5** in 494 mods!) | **63.72 MB** | **14.07 s** |

**`client.jar` Call Surface (`170,224` total constant-pool method refs across all 8,269 classes):**
- **Pure Java bytecode (Blood executes directly):** **`163,900` (`96.28%`)**
- **Thin external boundary:** **`6,324` (`3.72%`)** — **`874` unique methods total**, of which **ALL of LWJGL3 is only `290` unique methods**.

## Commands

```sh
cd blood-client-runtime
blood check --all-errors
blood lint jar_zip.blood classfile.blood discovery.blood census.blood native_boundary.blood gl_backend.blood jdk_boundary.blood jdk_boundary_ext.blood runtime_vm.blood main.blood runtime_tests.blood
BLOOD_RT_SCRUB=1 blood test --release
blood build client_runtime.main -o build/blood-client-runtime

./build/blood-client-runtime verify-boundary
./build/blood-client-runtime verify-gl --width 1920 --height 1080 --dump-png out.png
./build/blood-client-runtime census --client-dir /path/to/mc-version-dir [--pack /path/to/modpack]
./build/blood-client-runtime probe --client-dir /path/to/mc-version-dir --jmods /path/to/jdk/jmods [--gpu]
```
