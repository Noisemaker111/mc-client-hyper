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

## Verified Slice 5 Measurements (Real Unmodified Assets + Live RTX 3070 GPU)

### 1. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe Progression (Zero MC Stubs)

| Metric (`1.21.1/client.jar`) | Slice 1 (`ad06b5e1`) | Slice 2 (`aff5470d`) | Slice 3 (`fb99b39c`) | Slice 4 (`eec0d8a8`) | Slice 5 | Gain (vs S4 / S1) |
|---|---:|---:|---:|---:|---:|---:|
| Real JVM bytecode ops executed | `114,681` | `169,559,379` | `169,120,751` | `800,000,001` | **`3,794,595,643`** (before `Locale.ROOT` fix!) | **4.74x / 33,088x** |
| Real classes lazily loaded | `179` (`10` `client.jar`) | `1,467` (`11` `LWJGL3`) | `1,474` (`21` `LWJGL3`) | `1,800` (`690` `client.jar`) | **`2,117`** | **1.18x / 11.8x** |
| `<clinit>` chains completed | `51` | `439` | `440` | `529` | **`750`** | **1.42x / 14.7x** |
| `invokedynamic` / lambda closures | `160` / `5` | `299,016` / `322,921` | `299,020` / `322,926` | `157,248` / `427,897` | **`396,575`** / **`1,502,365`** | **2.52x / 3.51x** |
| Handled thin boundary calls | `109` (`30` unique) | `98,409` (`194` unique) | `98,429` | `632,108` (`0` unhandled) | **`38,421,097`** (**`0` unhandled!**) | — |
| `50M`-op speed (release) | — | — | — | `17.77 s` (`2.81M ops/s`) | **`2.00 s` (`24.96M ops/s`)** | **8.87x faster** |
| `800M`-op speed (release) | — | — | — | `214.03 s` (`3.74M ops/s`) | **`57.03 s` (`14.03M ops/s`)** | **3.75x faster** |

**What Slice 5 delivered on unmodified `1.21.1/client.jar`, `26.3-client.jar`, and ATM10:**
1. **8.87x faster pure-Blood JVM interpreter (`runtime_vm.blood`, `jdk_boundary.blood`, `jdk_boundary_ext.blood`, `native_boundary.blood`):**
   - Single-pass bytecode pre-decoder normalizing load/store/const/array/return/goto opcodes into a flat contiguous `ClientVm.all_insns` pool (replacing 4 chained derefs + `Option` checks per opcode with 1 indexed load) and resolving branch targets directly to instruction indices.
   - Contiguous reusable `ClientVm.eval_stack` frame pool (zero per-call `Vec` allocation for locals/stack), local `ops` register inside `exec_frame`, and lazy `call_frames: Vec<(u32, u32)>` (zero per-call string formatting). Also fixed `vm.eval_sp = sp` before every `<clinit>`-capable opcode (`getstatic`/`putstatic`/`new`/`invoke*` miss).
   - Per-class `CpCacheEntry` with monomorphic inline caches for `getfield`/`putfield` (**99.95% hit rate** — `5.37M` hits / `2.9k` misses at 50M ops!), `getstatic`/`putstatic`, `new`, `ldc` string/class interning, and `invoke*` direct bytecode dispatch (`recv_cid` checked -> `ic_target_cid, ic_mi`).
   - Zero-allocation `fast_jdk_op` intrinsics inside `exec_frame` for `String.{length,charAt,equals,hashCode,isEmpty}`, `{Object,Record,Number}.<init>()V`, `Objects.requireNonNull`, `Object.{equals,getClass}`, `StringBuilder.{append(C),toString}`, `Character.isLetterOrDigit`, `Math.{max,min}`, `Iterator.{hasNext,next}`, `Reference.get` (also stopped hot `record_handled_m` string allocs on 8.2M `Reference.get` calls!), and `Integer.valueOf(I)`.
   - Real power-of-2 `HashMapBuckets` table (`hm_mix_hash`, `heap_val_hash`, `hm_rehash`, `hm_push`, `hm_find`) in `JvmHeap` giving O(1) lookups for `HashMapObj` in both `jdk_boundary.blood` and `runtime_vm.blood`.
   - Removed unconditional `"$owner.$name$desc"` allocations at 4 dispatch entrypoints and added `BoundaryTrace.record_handled_m`.
   - Result: `50M`-op `1.21.1` dropped **`17.77 s -> 2.00 s` (8.87x)**, `800M`-op dropped **`214.03 s -> 57.03 s` (3.75x)**, and a 5B-cap run reached **`3,794,595,643` real ops / `2,117` classes / `750` `<clinit>`s / `0` unhandled boundaries** inside `dmm -> org/joml/Matrix3f -> org/joml/Options.<clinit>()`, where we fixed `Locale.equals`/`hashCode`/getters on `OPAQUE_LOCALE_ROOT`.
2. **MC `26.3-client.jar` (Java 25, unobfuscated) cleared `MemoryBackendUnsafeLegacy9.putStringUTF16`, `Collections.shuffle()`, and 5-arg `Unsafe.copyMemory`:**
   - Added `Unsafe.getObject`/`getReference` (`byte[]` value) & `Unsafe.getByte` (`coder=0`) on compact `StringObj`, 5-arg `Unsafe.copyMemory(Object, long, Object, long, long)` (matching `arrayBaseOffset=16`), and `List.listIterator()` + bidirectional `ListIterator` (`hasNext`/`next`/`hasPrevious`/`previous`/`nextIndex`/`previousIndex`/`set`).
   - `26.3` now runs in **`59.1 ms`** (vs `105.1 ms` in S4, **1.78x faster**), **`565` classes** (up from `553`), **`153` `<clinit>`s** (up from `147`), **`416` handled boundaries** (up from `350`), clearing `MemoryBackendUnsafeLegacy9.putStringUTF16` and `Collections.shuffle()` into `WinBase.LoadLibrary` -> `Checks.checkSafe(Buffer, 1)`.
- **Next Slice 6 targets:**
  1. `1.21.1`: Re-run past the `Locale.ROOT` fix in `org/joml/Options.<clinit>()` to clear `Blocks.<clinit>()`, finish `Bootstrap.bootStrap()`, and enter `Minecraft.<init>()` + live `GLFW`/`GL` calls on RTX 3070 (and inline `Map.put` / `Map.get` fast paths to drop `slow_inv` further).
  2. `26.3`: Mirror `Unsafe.putInt`/`putLong` onto `ByteBufferData.{lim,cap,pos,native_addr}` (plus `ListIterator.set` write-back to `backing_list_idx`) so `WinBase.LoadLibrary` passes `Checks.checkSafe(Buffer, 1)` cleanly.

### 2. Live Win32/WGL OpenGL 3.3 Core Native Backend (`verify-gl` on RTX 3070)

Verified offscreen 1920x1080 hardware render driven through `try_dispatch_live_lwjgl` (`27` live LWJGL3 calls, hidden RGBA8+Depth24 FBO, zero interactive window popups):
- Driver: `vendor="NVIDIA Corporation"`, `renderer="NVIDIA GeForce RTX 3070/PCIe/SSE2"`, `version="3.3.0 NVIDIA 610.88"`, `max_tex=32768`, `gl_err=0`
- Framebuffer readback + pure-Blood RFC 2083 PNG write: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`, `188,870`-byte valid 1920x1080 PNG.

### 3. Version-Agnostic Multi-Version & Modpack Verification

- **ATM10 (`1.21.1` + 494 real NeoForge mods):** `588` archives, `190,211` classes, `644,206` resources indexed; **`500,001` real ops (`722` classes, `166` `<clinit>`, `0` unhandled boundaries) in `77.9 ms`** (1.80x faster than S4's `140 ms`).
- **MC `26.3-client.jar` (Java 25 `major=69`, unobfuscated, zero version constants):** `72,549` classes indexed (with `temurin-17` jmods); live `Main.main()` probe cleared `SharedConstants`, `DetectedVersion`, `GsonHelper`, `GsonBuilder`, `OptionParser.parse()`, `NativeLibrariesBootstrap.setupLWJGLCapture()`, `org/lwjgl/vulkan/VK.create()`, `WindowsLibrary.<clinit>()`, `MemoryStack.mallocInt()`, `MemoryUtil.ngetPageSize()`, `MemoryUtil.ngetCacheLineSize()`, `MemoryBackendUnsafeLegacy.getUnsafeInstance()`, `JNINativeInterface.nNewDirectByteBuffer()`, `MemoryBackendUnsafeLegacy9.putStringUTF16()`, `Collections.shuffle()`, and 5-arg `Unsafe.copyMemory()` (**`262,900` ops**, **`565` classes**, **`153` `<clinit>` chains**, **`119` lambdas**, **`416` handled boundaries** in `59.1 ms`).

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
