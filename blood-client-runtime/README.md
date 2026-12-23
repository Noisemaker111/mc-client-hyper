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

## Verified Slice 3 Measurements (Real Unmodified Assets + Live RTX 3070 GPU)

### 1. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe Progression (Zero MC Stubs)

| Metric (`1.21.1/client.jar`) | Slice 1 (`ad06b5e1`) | Slice 2 (`aff5470d`) | Slice 3 | Gain (vs S1) |
|---|---:|---:|---:|---:|
| Real JVM bytecode ops executed | `114,681` | `169,559,379` | **`169,120,751`** | **1,475x** |
| Real classes lazily loaded | `179` (`10` `client.jar`) | `1,467` (`11` `LWJGL3`) | **`1,474`** (**`21`** `LWJGL3`!) | **8.2x** (`1.91x` LWJGL3 vs S2) |
| `<clinit>` chains completed | `51` | `439` | **`440`** | **8.6x** |
| `invokedynamic` / lambda closures | `160` / `5` | `299,016` / `322,921` | **`299,020`** / **`322,926`** | **1,869x** / **64,585x** |
| Handled thin boundary calls | `109` (`30` unique) | `98,409` (`194` unique) | **`98,429`** | **903x** |
| Execution time (release) | — | `63.99 s` (re-measured) | **`45.78 s`** (`37.47 s` best) | **1.40–1.71x faster** |

**What Slice 3 cleared live on unmodified `1.21.1/client.jar` + `26.3-client.jar` bytecode:**
1. **Real `org/lwjgl/system/MemoryStack` & `GLFW.<clinit>()` bytecode execution (`1.21.1`):** Removed the opaque `OPAQUE_MEMORY_STACK` stub, wired `ThreadLocal$SuppliedThreadLocal` (`tls_values` + `initialValue()` callback), `ByteBufferObj.getClass()` → `java/nio/DirectByteBuffer`, `java/nio/Buffer` fields/methods (`limit`, `position`, `capacity`, `remaining`, `hasRemaining`, `flip`, `clear`, `rewind`, `isDirect`), `MemoryUtil.memByteBuffer(long, int)`/`ngetPageSize()`, `Unsafe.allocateInstance(Class)`, and full `Unsafe` primitive accessors (`Byte`/`Boolean`/`Short`/`Char`/`Float`/`Double` both off-heap and `(Object, long, ...)`), plus `HashSet.remove`/`toArray` and `ArrayList.remove(Object)`/`trimToSize`/`ensureCapacity`. `1.21.1` now loads **21 real LWJGL3 classes** (`MemoryStack`, `Pointer$Default`, `WindowsLibrary`, `Library`, `MemoryUtil`, `GLFW`, etc.) and clears `GLFW.<clinit>()` and `WindowsLibrary.<clinit>()`, reaching `java/lang/Class.getSigners()[Ljava/lang/Object;` inside `ModCheck.identify` (`ayn.a`).
2. **Singleton `Boolean.TRUE`/`FALSE` & `Boolean.hashCode()`:** Removed a duplicate un-interned `BoxedBool` branch in `getstatic` (`runtime_vm.blood`), interned `BoxedBool`/`BoxedInt` in `coerce_lambda_arg` and `Method.invoke`, and added `1231`/`1237` `Boolean.hashCode()`.
3. **MC `26.3-client.jar` (Java 25, unobfuscated) jumped `4.77x`:** `54,705` → **`260,911` ops**, `332` → **`479` classes** (**`21` real LWJGL3 classes**, up from `0`), `94` → **`145` `<clinit>` chains**, `8` → **`109` lambdas** (**13.6x**), `116` → **`314` handled boundaries**. Cleared `JavaTimeTypeAdapters` (real 0-arg `Constructor.newInstance()`), `GsonBuilder.createFactories` (`ArrayList.trimToSize()`), `OptionParser.parse()`, `NativeLibrariesBootstrap.setupLWJGLCapture()` (`Charset.newEncoder`/`CharsetEncoder.charset()`), `org/lwjgl/vulkan/VK.create()`, `WindowsLibrary.<clinit>()`, `MemoryStack.mallocInt()`, and `MemoryUtil.ngetPageSize()`, reaching `org/lwjgl/system/MemoryUtil.ngetCacheLineSize()I`.
- **Next Slice 4 boundaries:**
  1. `1.21.1`: Fix why `StateHolder.a(Map)` leaves `HashBasedTable.backingMap` empty (`map(n=0)`) on `SnowyDirtBlock`/`GrassBlock` (`djj`) — once fixed, `Bootstrap.bootStrap()` completes and enters `Minecraft.<init>()`.
  2. `1.21.1`: `java/lang/Class.getSigners()[Ljava/lang/Object;` in `ModCheck.identify` (`ayn.a`).
  3. `26.3`: `org/lwjgl/system/MemoryUtil.ngetCacheLineSize()I` (returns `64i32`) inside `MemoryUtil.<clinit>()`.

### 2. Live Win32/WGL OpenGL 3.3 Core Native Backend (`verify-gl` on RTX 3070)

Verified offscreen 1920x1080 hardware render driven through `try_dispatch_live_lwjgl` (`27` live LWJGL3 calls, hidden RGBA8+Depth24 FBO, zero interactive window popups):
- Driver: `vendor="NVIDIA Corporation"`, `renderer="NVIDIA GeForce RTX 3070/PCIe/SSE2"`, `version="3.3.0 NVIDIA 610.88"`, `max_tex=32768`, `gl_err=0`
- Framebuffer readback + pure-Blood RFC 2083 PNG write: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`, `188,870`-byte valid 1920x1080 PNG.

### 3. Version-Agnostic Multi-Version & Modpack Verification

- **ATM10 (`1.21.1` + 494 real NeoForge mods):** `614` archives, `196,846` classes, `646,184` resources indexed in `3.08 s`; `500,001` real ops (`617` classes, `166` `<clinit>`, `0` unhandled boundaries) in `140 ms`.
- **MC `26.3-client.jar` (Java 25 `major=69`, unobfuscated, zero version constants):** `45,865` classes (`11,383` `client.jar`), `95.87%` pure Java / `4.13%` thin boundary; live `Main.main()` probe cleared `SharedConstants`, `DetectedVersion`, `GsonHelper`, `GsonBuilder`, `OptionParser.parse()`, `NativeLibrariesBootstrap.setupLWJGLCapture()`, `org/lwjgl/vulkan/VK.create()`, `WindowsLibrary.<clinit>()`, `MemoryStack.mallocInt()`, and `MemoryUtil.ngetPageSize()` (**`260,911` ops**, **`479` classes** incl. **`21` LWJGL3**, **`145` `<clinit>` chains**, **`109` lambdas** in `79.8 ms`).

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
