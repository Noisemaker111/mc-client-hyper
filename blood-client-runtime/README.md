# `blood-client-runtime` — Pure-Blood Real Minecraft `client.jar` + Modpack Bytecode Runtime

Executes **unmodified Minecraft Java Edition `client.jar`** (`net.minecraft.client.main.Main` from any MC version) plus **any Fabric/NeoForge modpack JARs** (e.g., ATM10) directly in pure Blood (`v0.0.19`), where Blood owns **ONLY the thin native bottom boundary** (`org.lwjgl.glfw.*`, `org.lwjgl.opengl.*`, `org.lwjgl.openal.*`, `org.lwjgl.stb.*`, `org.lwjgl.system.MemoryUtil`/`MemoryStack`, `sun.misc.Unsafe`, `java.nio.ByteBuffer`, sockets, and filesystem I/O) — **zero hand-written Minecraft game logic, HUD, items, entities, or worldgen**.

## Modules

- `jar_zip.blood` — Tolerant pure-Blood ZIP/JAR/JMOD (`JM\x01\x00`) archive reader + lazy `ClasspathIndex` (on-demand `.class` and resource extraction across `mods/*.jar` → `client.jar` → `libraries/**/*.jar` → `jmods/*.jmod`).
- `classfile.blood` — Complete JVMS §4 classfile parser (Java 1.1–25 / major 69, all 17 constant pool tags, MUTF-8, `Code` + `exception_table`, `BootstrapMethods`, annotations).
- `discovery.blood` — Version-agnostic client install, library, modpack (`--pack`), and OpenJDK JMOD discovery (reads `META-INF/MANIFEST.MF` `Main-Class`; zero hardcoded MC version constants).
- `census.blood` — Static external-boundary census scanning every `.class` constant pool across `client.jar`, client libraries, and modpack JARs to separate pure Java bytecode from the exact thin native boundary surface.
- `native_boundary.blood` — First real thin native bottom boundary derived straight from LWJGL3 JNI & `Unsafe` specs: byte-addressable off-heap `NativeMemHeap` (`MemoryUtil`, `MemoryStack`, `sun.misc.Unsafe`), `GlfwState` (`org/lwjgl/glfw/GLFW`), `GlState` (`org/lwjgl/opengl/GL*`), `OpenAlState` (`org/lwjgl/openal/ALC10`/`AL10`), and live `BoundaryTrace`.
- `jdk_boundary.blood` — Managed JVM heap, descriptor parser, and thin JDK/LWJGL3/Unsafe/SLF4J boundary dispatch (zero Minecraft game stubs).
- `runtime_vm.blood` — Lazy-loading JVMS §5–§6 bytecode execution engine with topological superclass linking, Java 8+ interface `default` method resolution, automatic `<clinit>` chains, `invokedynamic` (`LambdaMetafactory`, `StringConcatFactory`), and cross-frame `try/catch` exception unwinding.
- `main.blood` — CLI (`census`, `probe`, `verify-boundary`).
- `runtime_tests.blood` — Deterministic unit tests (`BLOOD_RT_SCRUB=1 blood test --release`).

## Verified Slice 1 Measurements (Real Unmodified Assets)

### 1. Static External-Boundary Census (`1.21.1/client.jar` + 46 Libraries + 494 ATM10 Mods)

| Scope | Archives | Classes | Methods (Concrete) | `ACC_NATIVE` | Bytecode | Scan Time |
|---|---:|---:|---:|---:|---:|---:|
| Unmodified `1.21.1/client.jar` | 1 | **8,269** | **73,432** (71,190) | **0** | 3.19 MB | — |
| `1.21.1/client.jar` + 46 client libraries | 47 (+24 native) | **34,574** | **392,144** (371,790) | **4,750** (4,490 LWJGL3) | 13.20 MB | **1.88 s** |
| Full ATM10 (`1.21.1/client.jar` + 46 libs + **494 ATM10 mods**) | **541** (+24 native) | **171,300** (136,726 mods) | **1,542,812** (1,478,727) | **4,755** (only **5** in 494 mods!) | **63.72 MB** | **14.07 s** |

**`client.jar` Call Surface (`170,224` total constant-pool method refs across all 8,269 classes):**
- **Pure Java bytecode (Blood AOT executes directly):** **`163,900` (`96.28%`)**
- **Thin external boundary:** **`6,324` (`3.72%`)** — **`874` unique methods total**, of which **ALL of LWJGL3 is only `290` unique methods**:
  - `lwjgl-glfw`: 10 classes, **73** unique methods
  - `lwjgl-opengl`: 15 classes, **112** unique methods
  - `lwjgl-openal`: 9 classes, **34** unique methods
  - `lwjgl-stb`: 4 classes, **6** unique methods
  - `lwjgl-system` (`MemoryUtil`, `MemoryStack`, `Pointer`): 4 classes, **31** unique methods
  - `lwjgl-other` (`BufferUtils`, `PointerBuffer`, `FreeType`, `TinyFileDialogs`): 9 classes, **34** unique methods
  - `java-nio`: 43 classes, 189 unique methods
  - `java-lang-invoke`: 6 classes, 10 unique methods (`4,300` CP refs — `LambdaMetafactory` + `StringConcatFactory`)
  - `java-io`: 29 classes, 153 unique methods | `java-net`: 18 classes, 98 unique methods | `java-sys-runtime`: 6 classes, 71 unique methods | `java-reflect`: 6 classes, 15 unique methods | `jna-oshi`: 19 classes, 48 unique methods

### 2. Live `net.minecraft.client.main.Main.main(String[])` Bytecode Probe (Zero MC Stubs)

Driven directly on unmodified `1.21.1/client.jar` + 46 real libraries + real JDK `jmods` (`118` archives, `61,258` indexed classes, `20,221` indexed resources in `276 ms`):
- **Executed `114,681` real JVM bytecode ops in `40.5 ms`**, lazily loading **`179` real classes** across 7 archive layers (`10` `client.jar`, `48` `DataFixerUpper`, `21` `JOpt-Simple`, `12` `Guava`, `5` `FastUtil`, `2` `MojangLibs`, `81` `jmods`), firing **`51` `<clinit>` chains**, **`160` `invokedynamic` sites**, **`5` lambda closures**, and **`109` handled thin boundary calls (`30` unique)**.
- **Milestones cleared live on unmodified bytecode:**
  1. `Main.<clinit>()` (`System.setProperty("java.awt.headless", "true")`)
  2. Complete real `joptsimple/OptionParser` registration of all 35+ Minecraft CLI flags + real `OptionParser.parse(args)` with reflection-based `File` & `Integer` value converters
  3. Real Guava `Ticker` + `Stopwatch.createStarted(...)`
  4. Real obfuscated `client.jar` telemetry & codec initialization (`gvu`/`GameLoadTimesEvent`, `gvq`/`TelemetryProperty`, `kg`/`UUIDUtil`, `axw`/`ExtraCodecs`), `com/mojang/logging/LogUtils`, `DataFixerUpper` `Codec`/`JsonOps`/`JavaOps`, `FastUtil` `ObjectArrays`, and `java.time.format.DateTimeFormatter`
- **Next real Slice 2 blocker:** `java/lang/ref/Reference.<clinit>()` (`java/lang/Thread.group` daemon thread startup) → `SharedConstants.tryDetectVersion()` (`/version.json`) → `Bootstrap.bootStrap()` → `RenderSystem.initRenderer()` (`GLFW` + `GL` live window bridge).

## Commands

```sh
cd blood-client-runtime
blood check --all-errors
blood lint jar_zip.blood classfile.blood discovery.blood census.blood native_boundary.blood jdk_boundary.blood runtime_vm.blood main.blood runtime_tests.blood
BLOOD_RT_SCRUB=1 blood test --release
blood build client_runtime.main -o build/blood-client-runtime

./build/blood-client-runtime verify-boundary
./build/blood-client-runtime census --client-dir /path/to/mc-version-dir [--pack /path/to/modpack]
./build/blood-client-runtime probe --client-dir /path/to/mc-version-dir --jmods /path/to/jdk/jmods
```
