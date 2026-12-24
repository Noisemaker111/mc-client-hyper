# MC Client Hyper

Running real, unmodified Minecraft (`client.jar` and mod JARs) on a Java bytecode runtime written in [Blood](https://github.com/anomalyco/blood), with no JVM.

> [!IMPORTANT]
> **Early work. You cannot play Minecraft with this yet.** It gets part of the way through game startup and draws nothing of Minecraft's own.

## The repositories

| Repository | What it is |
| --- | --- |
| **[mc-client-hyper](https://github.com/Noisemaker111/mc-client-hyper)** (this one, `main`) | The client |
| [mc-hyper](https://github.com/Noisemaker111/mc-hyper) | The server, and `blood-jvm`, the Java runtime both use. Private for now, so that link does not open yet |
| [minecraft-modding-tools](https://github.com/Noisemaker111/minecraft-modding-tools) | Minecraft Modding Tools (MMT): a tool for mod authors and pack owners, and the shared version knowledge and Java comparison suite |

Full measurements and gaps are tracked in: **[blood-client-runtime/README.md](blood-client-runtime/README.md)**. `ROADMAP.md`, `PERF.md` and most of `docs/` come from the frozen Rust fork or prototype and do not describe this client.

## Where the client is now

Measured 2026-12-24, real Mojang `client.jar` and libraries, Linux with a virtual display (Xvfb, software OpenGL). On Windows 1.21.1 gets as far as creating its OpenGL context on an RTX 3070 and compiling shaders; no frame has been seen there ([details](blood-client-runtime/README.md#windows)).

| Check | 1.21.1 | 26.3 |
|---|---|---|
| The game's own LWJGL opens a window, draws, reads the pixel back | **Works**, same line as real Java (GLFW) | **Works**, same line as real Java (SDL) |
| `net.minecraft.client.main.Main`, how far it gets | Resource reload and texture atlases on the render thread (by the game's own log), 20-30 minutes in. An earlier run of the same code path counted 14,957 classes and 9.65 G bytecode ops | Block setup in `Bootstrap`: 6,684 classes, 2.4 G bytecode ops, 337 s. The stop it hit there is fixed and not yet re-run |
| A frame of Minecraft's own seen on screen, menu, input, sound | Not yet | Not reached |

## The goal

Drop into an existing install or modpack (Vanilla, Fabric, NeoForge, Forge, Quilt), run the real game and mod bytecode, and make it faster. The speed part is not proven: today this interpreter is not a faster way to run Minecraft than Java.

## How it works

```text
 client.jar + libraries + mods/*.jar          (your own files, never modified)
          │
          │  read JARs, parse classes, find what to load
          ▼
 blood-jvm  (from ../mc-hyper)               the one Blood JVM, shared with the server
          │                                   classes, lambdas, exceptions, the JDK
          │  org/lwjgl natives come here
          ▼
 lwjgl_bridge  ──►  the real GLFW, OpenGL, OpenAL, STB
```

No Minecraft logic, UI, items or world generation is rewritten by hand. If the game does something, its own bytecode does it.

## What works, what doesn't

- LWJGL's Java runs as bytecode and its natives go to the real libraries. `blood-client-runtime/probe/gl-window.sh` proves it against real Java.
- Before the client moved onto the shared VM its own engine ran further into 1.21.1 startup (block registration). That engine is gone; `blood-jvm`, which the server shares, has to get there.
- Boot is far too slow to use: 20-30 minutes to the texture atlases on 1.21.1, on a shared host; Java takes seconds.
- The game's console output is dropped (its `logs/latest.log` is written), OSHI/JNA system probes fail, sound cannot open on the test host, and Mojang's online services refuse the VM's TLS connection.

**Not built yet:** main menu, a Minecraft frame on screen, input, sound, gameplay, mods running in-game, and any speed comparison against Java.

Full detail is in [`blood-client-runtime/README.md`](blood-client-runtime/README.md).

## Quickstart

You need [Blood](https://github.com/anomalyco/blood) `v0.0.19`. To run the game probe you also need your own copy of Minecraft: Java Edition and the JDK the version needs.

```sh
# the history is large, so fetch file contents on demand
git clone --filter=blob:none https://github.com/Noisemaker111/mc-client-hyper
cd mc-client-hyper/blood-client-runtime

blood check
blood build client_runtime.main -o build/blood-client-runtime
./build/blood-client-runtime verify-boundary        # no game files needed

probe/gl-window.sh build/blood-client-runtime <version folder> <java home>   # real window, checked against Java

./build/blood-client-runtime probe  --client-dir <version folder> --jdk <java home>
```

## What's in this repository

| Path | What it is | State |
|---|---|---|
| [`blood-client-runtime/`](blood-client-runtime/) | Client install discovery and the LWJGL boundary, on the shared VM | **Active** |
| [`blood-client/`](blood-client/) | An earlier hand-written voxel client in Blood | Frozen |
| Everything else (`crates/`, `launcher/`, …) | The Rust code of the Horizon fork | Frozen |

## Where this came from

This repository started as a fork of [**Horizon**](https://github.com/horizon-rust/horizon), a Minecraft client rewritten in Rust by Ludovic Marie, the Horizon team and contributors. The Rust code here is their work, plus a small mod-loading layer I added before moving to Blood. **If you want a Rust client you can actually play, use [Horizon](https://playhorizon.dev).**

The Blood runtime is separate, new code and does not use Horizon's.

## Licence

[LGPL-3.0-or-later](LICENSE), with [third-party notices](THIRD_PARTY_NOTICES.md).

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. No game files are included, and none should ever be committed.
