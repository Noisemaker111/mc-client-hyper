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
blood build client_runtime.main -o build/blood-client-runtime
./build/blood-client-runtime verify-boundary
./build/blood-client-runtime probe --client-dir <dir with client.jar and libraries/> [--pack <modpack dir>] [--jdk <java home>] [--trace-exceptions] [--profile-ops]
```

To take a newer VM: `blood pkg update jvm && blood pkg update mixin`, then commit `package.lock`.

## Windows

Built and run natively on Windows x86-64 (2026-12-24, JDK 21, Mojang 1.21.1): `blood build` links and `verify-boundary` passes (5,096 LWJGL bindings). `probe` stops during JDK startup at the native `java/io/WinNTFileSystem.canonicalize0`, before any Minecraft class runs. The fix belongs in `blood-jvm`, which has only the Unix JDK's file natives. No window has been opened on Windows.

## Not done

- Minecraft does not reach its own window. Last full 1.21.1 run: 4,198 classes, 5.2 G ops, 907 s, to `RenderSystem`.
- `26.3` stops in log4j on `HashMap.forEach`; modpacks have not been run.
- A real GPU and display have not been tried; windows are checked under Xvfb with software OpenGL.
- Mods are on the class path but not woven (no loader boot).
