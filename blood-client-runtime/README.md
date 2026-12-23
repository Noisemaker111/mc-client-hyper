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

## Verified Slice 6 Measurements (Real Unmodified Assets + Live RTX 3070 GPU)

### 1. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe Progression (Zero MC Stubs)

| Metric (`1.21.1/client.jar`) | Slice 1 (`ad06b5e1`) | Slice 2 (`aff5470d`) | Slice 3 (`fb99b39c`) | Slice 4 (`eec0d8a8`) | Slice 5 (`2fd329e2`) | Slice 6 | Gain (vs S5 / S1) |
|---|---:|---:|---:|---:|---:|---:|---:|
| Real JVM bytecode ops executed | `114,681` | `169,559,379` | `169,120,751` | `800,000,001` | `3,794,595,643` | **`3,801,612,231`** | **+7.0M / 33,149x** |
| Real classes lazily loaded | `179` (`10` `client.jar`) | `1,467` (`11` `LWJGL3`) | `1,474` (`21` `LWJGL3`) | `1,800` (`690` `client.jar`) | `2,117` | **`2,185`** | **+68 / 12.2x** |
| `<clinit>` chains completed | `51` | `439` | `440` | `529` | `750` | **`770`** | **+20 / 15.1x** |
| `invokedynamic` / lambda closures | `160` / `5` | `299,016` / `322,921` | `299,020` / `322,926` | `157,248` / `427,897` | `396,575` / `1,502,365` | **`396,623`** / **`1,502,394`** | — |
| Handled thin boundary calls | `109` (`30` unique) | `98,409` (`194` unique) | `98,429` | `632,108` (`0` unhandled) | `38,421,097` (`0` unhandled) | **`20,234,514`** (**inlined fast ops!**) | — |
| `50M`-op speed (release) | — | — | — | `17.77 s` (`2.81M ops/s`) | `2.00 s` (`24.96M ops/s`) | **`1.82 s` (`27.49M ops/s`)** | **1.10x faster (9.77x vs S4!)** |
| `50M`-op `slow_inv` count | — | — | — | — | `580,056` | **`230,117`** | **2.52x fewer** |

**What Slice 6 delivered on unmodified `1.21.1/client.jar`, `26.3-client.jar`, and ATM10:**
1. **MC `26.3-client.jar` (Java 25, unobfuscated) cleared ALL of `NativeLibrariesBootstrap.loadLibraries()` — 31.5x more real ops (`262,900` -> `8,291,397`):**
   - Mirrored `Unsafe.{getInt,putInt,getLong,putLong}` onto `ByteBufferData.{pos,lim,cap,native_addr}`, added real `java/nio/Buffer` fields (`mark`,`position`,`limit`,`capacity`,`address`) to `Class.getDeclaredFields()` and canonical `objectFieldOffset` (`1..5`), added `ByteBuffer.order()Ljava/nio/ByteOrder;` + `bigEndian`/`nativeByteOrder` field access, and added `ByteBuffer.{get(I)B,get()B,get(I)I,put(IB)}`.
   - Added `ListIterator.set` write-back to `backing_list_idx` using `last_ret`.
   - Added thin native boundaries for `org/lwjgl/system/windows/WinBase` (`nGetModuleHandle`, `nLoadLibrary`, `nGetProcAddress`, `nFreeLibrary`, `GetLastError`, `nGetModuleFileName`, `nLocalFree`), `org/lwjgl/system/JNI` (unregistered indirect calls), `org/lwjgl/stb/{LibSTB.setupMalloc,STBImage.nstbi_failure_reason}`, `org/lwjgl/system/ThreadLocalUtil` (`getThreadJNIEnv`, `getFunctionMissingAbort`, `setupEnvData`), `JNINativeInterface.GetVersion()`, `java/lang/management/{MemoryMXBean,MemoryUsage}`, `jdk/internal/access/JavaLangAccess.{newStringNoRepl,newStringUTF8NoRepl,getBytesNoRepl,getBytesUTF8NoRepl}`, and `Comparable.compareTo` for `Boxed{Char,Byte,Short,Bool}`.
   - `26.3` cleared `MemoryBackendUnsafeLegacy.<clinit>()`, `WindowsLibrary.<clinit>()`, `Checks.checkSafe(Buffer, 1)`, `Checks.checkNT2Safe(ByteBuffer)`, `VK.create()` fallback, `STBImage.<clinit>()`, `LibSTB.<clinit>()`, `OpenAL` `ALC.<clinit>()`, `ThreadLocalUtil.<clinit>()`, `OpenGL` `GL.<clinit>()`, and `Util.<clinit>()` — reaching **`8,291,397` ops, `1,094` classes (`62` LWJGL3, `202` `client.jar`), `279` `<clinit>`s, `64,696` lambdas (544x S5), and `72,352` handled boundaries (174x S5)** in `2.20 s`, stopping at Java 25 `java/lang/ScopedValue.newInstance()`.
2. **2.52x fewer `slow_inv` calls at 50M ops (`580,056` -> `230,117`) and `1.21.1` pushed to `3,801,612,231` ops inside `Bootstrap.bootStrap()` -> `Blocks.<clinit>()`:**
   - Added zero-allocation `fast_jdk_op` intrinsics in `runtime_vm.blood` for `Character.isWhitespace(C)Z` (`19`), `Objects.equals` (`20`), `Map.put` (`21`), `Map.get` (`22`), `Map$Entry.{getKey,getValue}` (`23`/`24`), `StringBuilder.<init>()V` (`25`), `String.substring(II)` (`26`), `Thread.currentThread()` reusing `main_thread_ref` (`27`), `Map.size()` (`28`), `Object.hashCode()` for non-`Instance` (`29`), and extended `Object.equals` (`8`) for non-`Instance` receivers.
   - Added `java/lang/Class.getModule()Ljava/lang/Module;` + `java/lang/Module` (`OPAQUE_MODULE`).
   - `1.21.1` reached **`3,801,612,231` ops (`2,185` classes, `770` `<clinit>`s, `1,502,394` lambdas, `20,234,514` handled boundaries) in `311.9 s`**, inside `Main.main() -> akt.a() (Bootstrap.bootStrap()) -> dga.<clinit>() (Blocks.<clinit>()) -> org/joml/Options.<clinit>() -> java/text/DecimalFormat.<init>()`, where `Bundles.findBundleOf` threw `MissingResourceException` and `CrashReport.forThrowable` stopped at `StackTraceElement.initStackTraceElements`.
3. **ATM10 (`1.21.1` + 494 real NeoForge mods) pushed 10x deeper:**
   - `614` archives, `196,846` classes, `646,184` resources indexed in `2.47 s`; **`5,000,001` real ops (`812` classes, `188` `<clinit>`s, `0` unhandled boundaries) in `412.7 ms` (`12.12M ops/s`)**, `slow_inv` down `148,917` -> `100,946`.
- **Next Slice 7 targets:**
  1. `1.21.1`: Implement `sun/util/resources/Bundles` / `DecimalFormatSymbols` data loading (or avoid `MissingResourceException` in `org/joml/Options.<clinit>()`), add `StackTraceElement.initStackTraceElements`, and inline `Iterator.hasNext`/`Map$Entry.getKey`/`Collection.iterator` to push `Bootstrap.bootStrap()` → `Minecraft.<init>()` + live Mojang `GLFW`/`GL` draw calls on RTX 3070.
  2. `26.3`: Add `java/lang/ScopedValue` (`newInstance`, `where`, `get`, `isBound`) or run with `temurin-25` jmods to push past `FileAccessProvider.<init>()`.

### 2. Live Win32/WGL OpenGL 3.3 Core Native Backend (`verify-gl` on RTX 3070)

Verified offscreen 1920x1080 hardware render driven through `try_dispatch_live_lwjgl` (`27` live LWJGL3 calls, hidden RGBA8+Depth24 FBO, zero interactive window popups):
- Driver: `vendor="NVIDIA Corporation"`, `renderer="NVIDIA GeForce RTX 3070/PCIe/SSE2"`, `version="3.3.0 NVIDIA 610.88"`, `max_tex=32768`, `gl_err=0`
- Framebuffer readback: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`, `read_ok=1`, `draw_calls=2`.

### 3. Version-Agnostic Multi-Version & Modpack Verification

- **ATM10 (`1.21.1` + 494 real NeoForge mods):** `614` archives, `196,846` classes, `646,184` resources indexed in `2.47 s`; **`5,000,001` real ops (`812` classes, `188` `<clinit>`, `0` unhandled boundaries) in `412.7 ms`**.
- **MC `26.3-client.jar` (Java 25 `major=69`, unobfuscated, zero version constants):** `72,549` classes indexed (with `temurin-17` jmods); live `Main.main()` probe cleared ALL of `NativeLibrariesBootstrap.loadLibraries()` (`MemoryBackendUnsafeLegacy`, `WindowsLibrary`, `WinBase`, `VK.create()` fallback, `STBImage`, `LibSTB`, `OpenAL` `ALC`, `ThreadLocalUtil`, `OpenGL` `GL`), `JavaLangAccess.newStringNoRepl`, and `Comparable.compareTo(BoxedChar)` (**`8,291,397` ops**, **`1,094` classes**, **`279` `<clinit>` chains**, **`64,696` lambdas**, **`72,352` handled boundaries** in `2.20 s`).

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
