# `blood-client-runtime` — Pure-Blood Real Minecraft `client.jar` + Modpack Bytecode Runtime

Executes **unmodified Minecraft Java Edition `client.jar`** (`net.minecraft.client.main.Main` from any MC version) plus **any Fabric/NeoForge modpack JARs** (e.g., ATM10) directly in pure Blood (`v0.0.19`), where Blood owns **ONLY the thin native bottom boundary** (`org.lwjgl.glfw.*`, `org.lwjgl.opengl.*`, `org.lwjgl.openal.*`, `org.lwjgl.stb.*`, `org.lwjgl.system.MemoryUtil`/`MemoryStack`, `sun.misc.Unsafe`, `java.nio.ByteBuffer`, sockets, and filesystem I/O) — **zero hand-written Minecraft game logic, HUD, items, entities, or worldgen**.

## Modules

- `nio_boundary.blood` — `java.nio.file`, `java.io.File`, byte channels and buffer views over the host filesystem.
- `vfs.blood` & `vfs_boundary.blood` — One path model for the host filesystem and for files inside jars: `Path`, `Paths.get(URI)`, `FileSystems.newFileSystem`, `Files` walking/reading, and `Class`/`ClassLoader` `getResource`, `getResources`, `getResourceAsStream`. `URL` and `URI` are the JDK's own bytecode.
- **Not implemented:** sockets (an HTTP(S) connection throws `SocketException`, as with no network) and thread scheduling (a started thread never runs; the probe prints `THREADS_STARTED_NOT_RUN`, and waiting on one stops at `park_deadlock`).
- `jar_zip.blood` — Tolerant pure-Blood ZIP/JAR archive reader + lazy `ClasspathIndex` (on-demand `.class` and resource extraction across `mods/*.jar` → `client.jar` → `libraries/**/*.jar` → the JDK's modules).
- `classfile.blood` — Complete JVMS §4 classfile parser (Java 1.1–25 / major 69, all 17 constant pool tags, MUTF-8, `Code` + `exception_table`, `BootstrapMethods`, annotations).
- `discovery.blood` — Version-agnostic client install, library and modpack (`--pack`) discovery (reads `META-INF/MANIFEST.MF` `Main-Class`; zero hardcoded MC version constants).
- `jimage.blood` — reads a JDK's runtime image (`<java-home>/lib/modules`), so any installed JDK works; JDK 25 ships no `.jmod` files.
- `jdk_home.blood` — picks the JDK from the client's own data (`java_version` in `client.jar`'s `version.json`, else the main class's classfile major), searches `JAVA_HOME` and the usual install roots, and sets the `java.*` version properties from the JDK's `release` file. No match stops the probe and lists what it looked at.
- `census.blood` — Static external-boundary census scanning every `.class` constant pool across `client.jar`, client libraries, and modpack JARs to separate pure Java bytecode from the exact thin native boundary surface.
- `lwjgl_bridge.blood` — every `org/lwjgl` native method. LWJGL's own Java runs as bytecode down to the native boundary; there is no hand-written GLFW, GL, OpenAL, STB or `MemoryUtil` behaviour. A native the runtime cannot call stops the run.
- `lwjgl_native.blood` & `c/mmt_lwjgl.c` — **generated** table of LWJGL's native methods (GL entry points, JNI exports, function-pointer invokers), read from the `1.21.1` and `26.3` LWJGL classfiles. Do not edit; see [Native boundary](#native-boundary).
- `native_host.blood` & `c/native_host.c` — real off-heap memory, calls into that table, the `JNIEnv` array natives use, and upcalls (libffi callbacks into Java).
- `unsafe_raw.blood` — `sun.misc.Unsafe` on raw addresses.
- `native_boundary.blood` — boundary state and the `BoundaryTrace` of every boundary call.
- `jdk_boundary.blood` & `jdk_boundary_ext.blood` — Managed JVM heap, descriptor parser, and modular thin JDK/Unsafe/Security(`MessageDigest` MD5/SHA-1/SHA-256/SHA-512)/NIO(`Files`/`FileSystemProvider`/`FileStore`)/SLF4J boundary dispatch (zero Minecraft game stubs). `java.nio` buffers are the JDK's own bytecode over real memory.
- `runtime_vm.blood` — Lazy-loading JVMS §5–§6 bytecode execution engine with symbolic owner+descriptor field layout (ProGuard field-shadowing safe), superinterface static field resolution, Java 8+ interface `default` method resolution, automatic `<clinit>` chains, `invokedynamic` (`LambdaMetafactory` + `REF_newInvokeSpecial` + `ObjectMethods` + `StringConcatFactory`), `VarHandle` (`static`/`instance`/`array`), `multianewarray`, and cross-frame `try/catch` exception unwinding. Also record `equals`/`hashCode`/`toString` (`ObjectMethods`) and `switch` patterns (`SwitchBootstraps`). Collections, `String.format` and integer parsing are the JDK's own bytecode, not host copies.
- `main.blood` — CLI (`census`, `probe`, `verify-boundary`).
- `runtime_tests.blood` — Deterministic unit tests (`BLOOD_RT_SCRUB=1 blood test --release`).

## Native boundary

Mojang's LWJGL calls run against the real libraries: GLFW, OpenGL, OpenAL, STB, jemalloc and SDL3 from the natives jars and the system. There is no pretend window and no `--gpu` switch.

- **Off-heap memory is real memory.** `Unsafe`, `MemoryUtil`, `MemoryStack` and direct `ByteBuffer`s share addresses with C.
- **Callbacks are synchronous.** When a library calls back, the native call runs on its own stack, the interpreter runs the Java callback, then the call resumes. A callback on another thread aborts.
- **Arrays** passed to natives are copied to native memory and back. Other objects, and natives that need other `JNIEnv` functions, stop the run.
- **To run a window** you need the LWJGL `.so` files on `org.lwjgl.librarypath` (LWJGL unpacking them from the classpath does not work yet) and an X display (`xvfb-run` when there is none).

Regenerate the table from a `modding-accelerator` checkout; `--check` fails if the checked-in files are stale:

```sh
./mmt gen-bindings --version 1.21.1 --version 26.3 --no-boot --no-verify --emit-runtime /path/to/blood-client-runtime [--check]
```

A real Java program (hidden window, GLSL 1.50 shaders, VAO/VBO through an `int[]`/`float[]` overload, a GLFW error callback, `glReadPixels`) on Linux with Mesa llvmpipe gives the same 64x64 pixel hash and callback count as HotSpot, and `mmt diff-trace` sees no difference in its off-heap/`ByteBuffer`/`MemoryStack` half.

## Slice 10: each client on its own JDK

`probe` now runs `1.21.1` on the Java 21 class library and `26.3` on Java 25 (`--jmods` is gone). Pass a large `--max-steps` for a real boot; the default is 250,000.

| `probe` | JDK | bytecode ops | classes / `<clinit>`s | stops at |
|---|---|---:|---:|---|
| `1.21.1` | 21.0.13 | `890,256,556` | `1,425` / `334` | `java/io/UnixFileSystem.getNameMax0` (JNA unpacking its own native library) |
| `26.3` | 25.0.5 | `132,910,735` | `779` / `224` | the same, while building the crash report for `cannot load liblwjgl.so` |

`System.load`/`loadLibrary` now really load, so these stops are earlier in the game than when loading only pretended to succeed. The probe leaves the `-natives` jars off the classpath and sets no `org.lwjgl.librarypath`, and unpacking them from the classpath needs a real `java/lang/Package`, which the runtime does not have (`Class.getPackage` answers null). So a real client does not load LWJGL yet. JNA's natives are not in the generated table.

Known differences from HotSpot: `java.lang.reflect` answers are made up by the boundary (for example `Field.getModifiers()` is always public), and `MethodHandle` invocation is not implemented.

## Handoff: merging into the shared `blood-jvm`

This VM is to be merged with `../mc-hyper`'s `blood-jvm` into one package. Add no new JDK stand-ins here.

- **Client-only native code:** `native_boundary.blood` (off-heap memory, call trace), `native_host.blood` + `c/native_host.c` (memory, array-only `JNIEnv`, callbacks), the generated `lwjgl_native.blood` + `c/mmt_lwjgl.c` (regenerate, never edit), `lwjgl_bridge.blood`, `unsafe_raw.blood`, and the `nh_*`/`mmt_*` entries in `package.blood`.
- **What they need from the VM:** dispatch of `org/lwjgl` natives, `System.load`/`loadLibrary` and raw-address `Unsafe`; class loading, object fields, strings and arrays; calling Java methods and throwing Java exceptions; `boundary.lwjgl_env` and `boundary.trace`; `java.nio` buffers as real JDK bytecode; `getDeclaredFields`/`getDeclaredMethod` on ordinary classes.
- **General, worth carrying over:** the execution engine in `runtime_vm.blood` (pre-decoded flat instructions, shared eval stack, inline caches), `jimage.blood` + `jdk_home.blood` (the client's own JDK), and `vfs.blood` + `vfs_boundary.blood` (jar paths and resources). The engine's `8.87x` speedup was measured against this runtime's own earlier version, not against `blood-jvm`; measure that before choosing.
- **Build cost:** an edit inside `ClientVm.exec_frame` takes 180-305 s to build (measured by another thread); split it by opcode family.

## Verified Slice 9 (Linux, no GPU: Mesa llvmpipe)

History: the EGL backend, `verify-gl` and `--gpu` described here were removed by the native boundary above.

**Not yet:** `new Minecraft(gameConfig)` has not been reached and no Minecraft frame has been drawn. The title screen does not render.

What is new:
- **Real OpenGL on Linux.** `c/gl_host.c` opens an EGL surfaceless 3.3 Core context (WGL on Windows, unchanged). The POSIX stubs are gone. `verify-gl` draws the same pixels as the Windows/RTX 3070 run: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`.
- **Real files.** `nio_boundary.blood` backs `Files`, `java.io.File`, `FileSystemProvider.newByteChannel` and `SeekableByteChannel` with the host filesystem, relative to the working directory. A missing file throws the JDK's `NoSuchFileException`. No child processes are started (`Runtime.exec` throws `IOException`).
- **Real `ServiceLoader`** (`META-INF/services` plus `module-info` `provides`), which fixes the empty CLDR providers `mmt diff-trace` caught, and **real generic supertypes** (Guava `TypeToken`, DataFixerUpper).
- **The runtime reports itself as Linux**, so LWJGL and oshi take their Linux paths. Off-heap allocation (`LibCStdlib`, jemalloc) and `ByteBuffer` views are real.
- **Primitive arrays behave like Java's.** `Unsafe` get, put, CAS and `copyMemory` read and write the real array bytes, `arrayIndexScale` is the element size, and `long[]`/`float[]`/`double[]`/`short[]` `.clone()` copy. Before this, LWJGL dropped the last character of native strings, and `BitSet.clone()` shared its words, so every `VoxelShape.toAabbs()` after the first came back empty. The latter is the exception that sent `26.3` into its crash report.
- **Indirect native calls are named** by the symbol behind the address. An unimplemented one now stops the run instead of returning zero.
- **The probe logs** the first and latest 32 exceptions, every exception caught in the entry class (`MAIN_CLASS_CAUGHT`), and the program's standard output.

| `probe --gpu`, `temurin-17` jmods | Slice 8 | Slice 9 |
|---|---:|---:|
| `1.21.1` bytecode ops | `2,354,682,595` | `4,412,003,505` |
| `1.21.1` classes / `<clinit>`s | `3,758` / `1,674` | `3,757` / `1,683` |
| `26.3` bytecode ops | `147,443,243` | `4,343,115,997` |
| `26.3` classes / `<clinit>`s | `2,209` / `642` | `2,400` / `771` |

The op counts are not like for like: the runtime now takes Linux paths where Slice 8 took Windows ones, and cloned `BitSet`s now do their real work.

Next gaps:
1. `1.21.1`: past `RenderSystem.<clinit>`, stops at `Class.getResource` (called from `asv.c()`).
2. `26.3`: past `Bootstrap`, stops at `Math.clamp(long, int, int)`, which the Java 17 modules do not have. Measuring it properly needs item 3's Java 25 gap closed.
3. `1.21.1` targets Java 21 but is measured on the Java 17 modules; on Java 21 it stops at `Unsafe.staticFieldBase0`. `26.3` targets Java 25, which ships no `.jmod` files; packaged Java 25 modules stop at `MethodHandles.Lookup.lookupClass`.
4. The probe takes minutes per run (about 3.5 min for `1.21.1` on an idle 8-core server).

## Slice 8 measurements (Windows) (Real Unmodified Assets + Live RTX 3070 GPU)

### 1. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe Progression (Zero MC Stubs)

| Metric (`1.21.1/client.jar`) | Slice 1 (`ad06b5e1`) | Slice 5 (`2fd329e2`) | Slice 6 (`fbc11d73`) | Slice 7 (`fd066e07`) | Slice 8 | Gain (vs S7 / S1) |
|---|---:|---:|---:|---:|---:|---:|
| Real JVM bytecode ops executed | `114,681` | `3,794,595,643` | `3,801,612,231` | `10,000,000,001` (stuck in `Blocks.<clinit>`) | **`2,354,682,595`** (**past `Bootstrap` + `DataFixer.optimize()`!**) | **Cleared in 124.7s!** |
| Real classes lazily loaded | `179` (`10` `client.jar`) | `2,117` | `2,185` | `2,495` | **`3,758`** | **+1,263 / 21.0x** |
| `<clinit>` chains completed | `51` | `750` | `770` | `913` | **`1,674`** | **+761 / 32.8x** |
| `invokedynamic` / lambda closures | `160` / `5` | `396,575` / `1,502,365` | `396,623` / `1,502,394` | `740,259` / `2,676,310` | **`734,534`** / **`2,470,470`** | **past `Bootstrap`!** |
| Handled thin boundary calls | `109` (`30` unique) | `38,421,097` (`0` unhandled) | `20,234,514` (`1` unhandled) | `72,964,805` (`0` unhandled) | **`2,041,569`** (`1` unhandled) | **35.7x fewer (no drain storm!)** |
| `50M`-op speed (release) | — | `2.00 s` (`24.96M ops/s`) | `1.82 s` (`27.49M ops/s`) | `1.65 s` (`30.38M ops/s`) | **`1.88 s` (`26.54M ops/s`)** | **10.8x vs S4 (`17.77 s`)** |

**What Slice 8 delivered on unmodified `1.21.1/client.jar`, `26.3-client.jar`, and ATM10:**
1. **Crushed the `1.21.1` `Blocks.<clinit>()` `O(N²)` storm via `--profile-methods` and cleared ALL of `Blocks.<clinit>()`, `Items.<clinit>()`, `Bootstrap.bootStrap()`, `wrapStreams()`, `validate()`, `CompletableFuture.join()`, and real `DataFixerBuilder$Result.optimize()` bytecode in `2.35B` ops (`124.7 s`):**
   - **Added `--profile-methods` CLI flag** (samples self ops every 4,096 ops + exact per-method call counts, prints sorted top-25 hot methods, boundary calls, and `slow_inv` samples).
   - **Root cause found (`Reference.get()` -> `this.referent`):** `temurin-17`'s `Reference.get()` executes `getfield this.referent`, whereas `WeakReference.<init>` only wrote to Blood's `weak_referents` side-map. Every Guava `LocalCache$WeakEntry.getKey()` returned `null`, causing zero cache hits, 28k+ duplicate entries in a 512-entry cache, and 2M+ `tryDrainReferenceQueues()` → `tryLock()` → `Unsafe.compareAndSetInt` → `ReferenceQueue.poll()` storms. Populating the real `referent` field on `.Instance` subclasses dropped `ReferenceQueue.poll()` **224x** (`2,037,626` -> `9,082`) and `Unsafe.compareAndSetInt` **213x** (`2,037,835` -> `9,581`), clearing `Blocks.<clinit>()` + `Items.<clinit>()` + `Bootstrap.bootStrap()` in `2.36B` ops (`109.9 s`).
   - **Added `System.{setOut,setErr,setIn}`** backed by real `JvmHeap` singleton refs (clearing `Bootstrap.wrapStreams()` / `akt.d()`).
   - **Added single-threaded cooperative `execute(Runnable)`** for JDK `{ThreadPoolExecutor,ScheduledThreadPoolExecutor,ForkJoinPool,Executors$DelegatedExecutorService,Executors$FinalizableDelegatedExecutorService}` + a loud **`park_deadlock` guard** after 10,000 `LockSupport.park` calls (replacing silent infinite spinning inside `CompletableFuture.join()`). `Main.main()` now executes real `DataFixerBuilder$Result.optimize()` bytecode (`3,758` classes, `1,674` `<clinit>` chains, `734,534` indy, `2,470,470` lambdas in `124.7 s`), stopping cleanly at `MethodNotFound(java/nio/file/spi/FileSystemProvider.newByteChannel(...))`!
   - **Added `java/util/{Map,SequencedMap,AbstractMap,AbstractSet,BitSet}` + `java/lang/Comparable`** to `classify_inst_ic_eligible`, plus `fast_jdk_op` `33–35` (`Boolean.booleanValue`, `Class.cast`, `BitSet.wordIndex`).
2. **`26.3-client.jar` (Java 25, unobfuscated) jumped 2.25x deeper (`65.58M` -> `147,443,243` ops) and cleared `StateHolder.valueIndex`:**
   - **Root cause fixed:** `heap_val_hash`/`heap_val_equals` fell through to object ID for `.ArrayListObj` keys (breaking `StateDefinition$StateCollection.statesByValues.get(mutableArrayList)` against `List.copyOf(values)`), and `Objects.requireNonNull` silently returned `null`. Implemented depth-bounded value hashing/equality + virtual `jval_hashcode_virtual`/`jval_equals_virtual` for `.ArrayListObj` keys, real `NullPointerException` in `Objects.requireNonNull(null)`, real `IndexOutOfBoundsException` on out-of-bounds `ArrayList.get`, and `capture_error_stack()` on `NullPointer`.
   - `26.3` hit **`147,443,243` ops, `2,209` classes (+333 vs S7), `642` `<clinit>`s (+136 vs S7), `387,046` indy, `662,067` lambdas, `141,454` handled boundaries in `11.33 s`**, clearing `StateHolder.valueIndex`, `Fluids.<clinit>()`, `BedBlock.<clinit>()`, `OctahedralGroup.<clinit>()`, and `MemUtil.<clinit>()`, stopping cleanly at `MethodNotFound(com/sun/jna/platform/win32/Ole32.CoInitializeEx(...))` inside `CrashReport.forThrowable` → `oshi`.
3. **ATM10 (`1.21.1` + 494 real NeoForge mods):**
   - `614` archives, `196,846` classes, `646,184` resources; **`50,000,001` real ops (`811` classes, `187` `<clinit>`s, `0` unhandled boundaries) in `1.73 s` (`28.95M ops/s`)**, `slow_inv` `175,677`.
- **Next Slice 9 targets:**
  1. `1.21.1`: Implement real `FileSystemProvider.newByteChannel` (`SeekableByteChannel`) and advance straight into `Main.main()` line 1498 (`new Minecraft(gameConfig)` / `fgo.<init>`) → live Mojang `GLFW`/`GL` draw calls on RTX 3070!
  2. `26.3`: Log the root `Throwable` passed to `CrashReport.forThrowable` so we clear the pre-`oshi` exception instead of stopping inside `oshi`/`Ole32.CoInitializeEx`.

### 2. Live Win32/WGL OpenGL 3.3 Core Native Backend (`verify-gl` on RTX 3070)

Verified offscreen 1920x1080 hardware render driven through `try_dispatch_live_lwjgl` (`27` live LWJGL3 calls, hidden RGBA8+Depth24 FBO, zero interactive window popups):
- Driver: `vendor="NVIDIA Corporation"`, `renderer="NVIDIA GeForce RTX 3070/PCIe/SSE2"`, `version="3.3.0 NVIDIA 610.88"`, `max_tex=32768`, `gl_err=0`
- Framebuffer readback: `bg_rgb=(20,36,61)`, `center_rgb=(146,182,110)`, `read_ok=1`, `draw_calls=2`.

### 3. Version-Agnostic Multi-Version & Modpack Verification

- **ATM10 (`1.21.1` + 494 real NeoForge mods):** `50,000,001` real ops (`811` classes, `187` `<clinit>`, `0` unhandled boundaries) in `1.73 s` (`28.95M ops/s`).
- **MC `26.3-client.jar` (Java 25 `major=69`, unobfuscated, zero version constants):** `72,549` classes indexed (with `temurin-17` jmods); live `Main.main()` probe cleared `StateHolder.valueIndex`, `Fluids.<clinit>()`, `BedBlock.<clinit>()`, `OctahedralGroup.<clinit>()`, and `MemUtil.<clinit>()` (**`147,443,243` ops**, **`2,209` classes**, **`642` `<clinit>` chains**, **`387,046` indy**, **`662,067` lambdas**, **`141,454` handled boundaries**, **`1` unhandled** in `11.33 s`).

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
blood lint jar_zip.blood classfile.blood discovery.blood census.blood native_boundary.blood nio_boundary.blood gl_backend.blood jdk_boundary.blood jdk_boundary_ext.blood runtime_vm.blood main.blood runtime_tests.blood
BLOOD_RT_SCRUB=1 blood test --release
blood build client_runtime.main -o build/blood-client-runtime

# First call where this runtime differs from HotSpot (run from the modding-accelerator checkout):
#   mmt diff-trace [--call Class.method --jar x.jar]   (calls to java/lang/MmtTrace are its observations, on stderr)
./build/blood-client-runtime verify-boundary
./build/blood-client-runtime census --client-dir /path/to/mc-version-dir [--pack /path/to/modpack]
./build/blood-client-runtime probe --client-dir /path/to/mc-version-dir [--jdk /path/to/java-home] [--max-steps N] [--profile-methods]
```
