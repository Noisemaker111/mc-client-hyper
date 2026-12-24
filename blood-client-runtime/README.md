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

## Verified Slice 7 Measurements (Real Unmodified Assets + Live RTX 3070 GPU)

### 1. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe Progression (Zero MC Stubs)

| Metric (`1.21.1/client.jar`) | Slice 1 (`ad06b5e1`) | Slice 4 (`eec0d8a8`) | Slice 5 (`2fd329e2`) | Slice 6 (`fbc11d73`) | Slice 7 | Gain (vs S6 / S1) |
|---|---:|---:|---:|---:|---:|---:|
| Real JVM bytecode ops executed | `114,681` | `800,000,001` | `3,794,595,643` | `3,801,612,231` | **`10,000,000,001`** (**10B cap, 0 exceptions!**) | **2.63x / 87,198x** |
| Real classes lazily loaded | `179` (`10` `client.jar`) | `1,800` (`690` `client.jar`) | `2,117` | `2,185` | **`2,495`** | **+310 / 13.9x** |
| `<clinit>` chains completed | `51` | `529` | `750` | `770` | **`913`** | **+143 / 17.9x** |
| `invokedynamic` / lambda closures | `160` / `5` | `157,248` / `427,897` | `396,575` / `1,502,365` | `396,623` / `1,502,394` | **`740,259`** / **`2,676,310`** | **1.87x / 1.78x** |
| Handled thin boundary calls | `109` (`30` unique) | `632,108` (`0` unhandled) | `38,421,097` (`0` unhandled) | `20,234,514` (`1` unhandled) | **`72,964,805`** (**`0` unhandled!**) | **3.61x** |
| `50M`-op speed (release) | — | `17.77 s` (`2.81M ops/s`) | `2.00 s` (`24.96M ops/s`) | `1.82 s` (`27.49M ops/s`) | **`1.65 s` (`30.38M ops/s`)** | **1.10x (10.8x vs S4!)** |
| `50M`-op `slow_inv` count | — | — | `580,056` | `230,117` | **`174,797`** | **1.32x (3.32x vs S5!)** |

**What Slice 7 delivered on unmodified `1.21.1/client.jar`, `26.3-client.jar`, and ATM10:**
1. **`1.21.1/client.jar` hit the 10B step cap with ZERO exceptions and ZERO unhandled boundaries (`3.80B` -> `10,000,000,001` ops, `20.65M ops/s` sustained):**
   - **Fixed `Class.forName(Module, String)`** (read class name from `args[1]` instead of `args[0]`, skip `<clinit>`, return `null` on miss instead of throwing `ClassNotFoundException`).
   - **Added JLS §3.10.5 string interning (`JvmHeap.intern_string` + `empty_string_ref`)** for `ldc` string constants, `String.intern()`, and `Locale.ROOT` getters (keeping `alloc_string` fresh so `new String(...)` never mutates `""`) — fixed `ResourceBundle$Control.toBundleName` reference equality (`!= ""`) that turned `FormatData`/`FormatData_en` into `FormatData____`/`FormatData_en___`.
   - **Removed fake `OPAQUE_LOCALE_ROOT` override on `getstatic java/util/Locale.ROOT`** so `JAVA_BASE_LOCALES.contains(Locale.ROOT)` returns `true` against the real OpenJDK `Locale.ROOT` singleton — both `FormatData` and `FormatData_en` now load from `java.base.jmod` with zero `MissingResourceException`!
   - **Added `StackTraceElement.{initStackTraceElements,initStackTraceElement,isHashedInJavaBase}` + `Class.getClassLoader0`**, **`Constructor.{getModifiers,setAccessible,trySetAccessible,getDeclaringClass}` + `.ReflectCtorObj`/`.ReflectMethodObj` `modifiers` field access**, **`String.{chars,codePoints}`** (delegating to real OpenJDK `Arrays.stream(int[])`), **JVMS §2.10 `try/catch` unwinding on `new` + `<clinit>`** (allowing `org/joml/MemUtil` to catch `MemUtilUnsafe`'s `UnsupportedOperationException` and fall back cleanly to `MemUtilNIO`), **`Class.isInstance` via `vm.ref_instanceof`**, and lowercase **`WinBase.getLastError()`** (clearing all of `GLFW.<clinit>()` + `117` `GLFW$Functions` + `GLX.<clinit>()` on the earlier crash-report path!).
   - **Added `IC_FLAG_INST_IC` monomorphic inline caching** for hot JDK interfaces/base classes on real `.Instance` receivers (`Iterator`, `Map$Entry`, `Collection`, `Set`, `AbstractCollection`, `Object`, `Spliterator`, `ReentrantLock*`, `AbstractQueuedSynchronizer`, `AbstractOwnableSynchronizer`, `java/util/function/*`, `java/util/stream/Sink*`) plus `fast_jdk_op` `30–32` (`Integer.intValue`, `System.identityHashCode`, `Integer.rotateLeft`) — eliminating `Iterator.hasNext` & `Map$Entry.getKey` from the top `slow_inv` samples and cutting deep-run `slow_inv` rate drastically (`20.65M ops/s` over 10B ops vs `12.19M ops/s` in S6!).
   - `1.21.1` ran **`10,000,000,001` ops (`2,495` classes, `913` `<clinit>` chains, `2,676,310` lambdas, `72,964,805` handled boundaries, `0` unhandled, `0` exceptions) in `484.2 s`**, executing inside `Bootstrap.bootStrap() -> Blocks.<clinit>() -> BlockState.initCache() -> LocalCache.getUnchecked()`.
2. **`26.3-client.jar` (Java 25, unobfuscated) jumped 7.91x deeper (`8.29M` -> `65,581,128` ops) and entered `Blocks.<clinit>()` → `Fluids.<clinit>()`:**
   - Added **`java/lang/ScopedValue` (`newInstance`, `isBound`, `get`, `orElse`, `where`) + `ScopedValue$Carrier` (`where`, `get`, `run`, `call` with `defer`-restored `tls_values`)**, **`SequencedMap`/`SequencedSet`/`SequencedCollection`**, Java 21 **`List.{getFirst,getLast,addFirst,addLast,removeFirst,removeLast,reversed,indexOf,lastIndexOf}`** (generalized via `vm.is_subclass(cid, "java/util/List")` for `ImmutableList`/`SingletonImmutableList`), **`Properties.map` field access**, and **`List.copyOf`/`Set.copyOf`** iterator extraction for real `.Instance` collections (fixing `CartesianList$1` in `StateDefinition.createMultiPropertyStates`) plus `ArrayList.set` bounds guard.
   - Note: `temurin-25-windows-x64` ships without `jmods/` (JEP 493), so `26.3` continues running with `temurin-17` jmods.
   - `26.3` hit **`65,581,128` ops, `1,876` classes (+782 vs S6), `506` `<clinit>`s (+227 vs S6), `524,718` lambdas (8.11x vs S6), `110,497` handled boundaries, `0` unhandled boundaries in `5.58 s`**, stopping at `NullPointer(pc=4 at StateHolder.valueIndex)`.
3. **ATM10 (`1.21.1` + 494 real NeoForge mods) jumped 10x deeper at 2.5x higher ops/s:**
   - `614` archives, `196,846` classes, `646,184` resources; **`50,000,001` real ops (`811` classes, `187` `<clinit>`s, `0` unhandled boundaries) in `1.65 s` (`30.24M ops/s`)**, `slow_inv` `174,797`.
- **Next Slice 8 targets:**
  1. `1.21.1`: Run with higher step cap / optimize Guava `LocalCache` `ReentrantLock` + `Unsafe.compareAndSetInt` + `Function.apply` hot loop so `Blocks.<clinit>()` finishes into `Bootstrap.bootStrap()` → `Minecraft.<init>()` → live Mojang `GLFW`/`GL` draw calls on RTX 3070 (note `GLFW.<clinit>()` + `GLX.<clinit>()` already pass cleanly!).
  2. `26.3`: Diagnose the `null` receiver in `StateHolder.valueIndex` to advance past `Fluids.<clinit>()` inside `Blocks.<clinit>()`.

### 2. Live Win32/WGL OpenGL 3.3 Core Native Backend (`verify-gl` on RTX 3070)

Verified offscreen 1920x1080 hardware render driven through `try_dispatch_live_lwjgl` (`27` live LWJGL3 calls, hidden RGBA8+Depth24 FBO, zero interactive window popups):
- Driver: `vendor="NVIDIA Corporation"`, `renderer="NVIDIA GeForce RTX 3070/PCIe/SSE2"`, `version="3.3.0 NVIDIA 610.88"`, `max_tex=32768`, `gl_err=0`
- Framebuffer readback: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`, `read_ok=1`, `draw_calls=2`.

### 3. Version-Agnostic Multi-Version & Modpack Verification

- **ATM10 (`1.21.1` + 494 real NeoForge mods):** `614` archives, `196,846` classes, `646,184` resources; **`50,000,001` real ops (`811` classes, `187` `<clinit>`, `0` unhandled boundaries) in `1.65 s` (`30.24M ops/s`)**.
- **MC `26.3-client.jar` (Java 25 `major=69`, unobfuscated, zero version constants):** `72,549` classes indexed (with `temurin-17` jmods); live `Main.main()` probe cleared `NativeLibrariesBootstrap.loadLibraries()`, `ScopedValue`, `SequencedMap`, `List.getLast`, `Properties.map`, `List.indexOf`, `SingletonImmutableList.getFirst`, and `List.copyOf(CartesianList$1)` into `Blocks.<clinit>()` → `Fluids.<clinit>()` (**`65,581,128` ops**, **`1,876` classes**, **`506` `<clinit>` chains**, **`524,718` lambdas**, **`110,497` handled boundaries**, **`0` unhandled** in `5.58 s`).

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

# First call where this runtime differs from HotSpot (run from the modding-accelerator checkout):
#   mmt diff-trace [--call Class.method --jar x.jar]   (calls to java/lang/MmtTrace are its observations, on stderr)
./build/blood-client-runtime verify-boundary
./build/blood-client-runtime verify-gl --width 1920 --height 1080 --dump-png out.png
./build/blood-client-runtime census --client-dir /path/to/mc-version-dir [--pack /path/to/modpack]
./build/blood-client-runtime probe --client-dir /path/to/mc-version-dir --jmods /path/to/jdk/jmods [--gpu]
```
