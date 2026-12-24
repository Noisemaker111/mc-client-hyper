# MC Client Hyper

Running real, unmodified Minecraft (`client.jar` and mod JARs) on a Java bytecode runtime written in [Blood](https://github.com/anomalyco/blood), with no JVM.

> [!IMPORTANT]
> **Early work. You cannot play Minecraft with this yet.** It gets part of the way through game startup and draws nothing of Minecraft's own.

## The goal

Drop into an existing install or modpack (Vanilla, Fabric, NeoForge, Forge, Quilt), run the real game and mod bytecode, and make it faster. The speed part is not proven: today this interpreter is not a faster way to run Minecraft than Java.

## How it works

```text
 client.jar + libraries + mods/*.jar          (your own files, never modified)
          │
          │  read JARs, parse classes, find what to load
          ▼
 runtime_vm                                   Blood bytecode interpreter
          │                                   classes, lambdas, exceptions
          │  only the native edge is replaced
          ▼
 LWJGL · Unsafe · NIO  ──►  OpenGL 3.3, files, sockets
```

No Minecraft logic, UI, items or world generation is rewritten by hand. If the game does something, its own bytecode does it.

## What works, what doesn't

Measured on 2026-12-24 with real Mojang files.

| Input | How far it gets |
|---|---|
| Vanilla 1.21.1 | 10 billion bytecode instructions with no unhandled native calls and no exceptions, still inside startup (block registration) when it hit the instruction cap |
| Vanilla 26.3 (Java 25) | 65.6 million instructions, then stops on a null reference during block setup |
| All The Mods 10 (494 mods) | First 50 million instructions in 1.65 s with no unhandled native calls |

- The short 1.21.1 probe runs about 30 million instructions per second in a release build. The long 10-billion run averaged about 20 million.
- GLFW, OpenGL, OpenAL and STB calls go to the real libraries. A test program draws a shaded triangle with the same pixels as Java on Linux; it is not a Minecraft frame.
- A scan of 1.21.1 `client.jar` found 96% of method references are plain Java. The native edge is 874 distinct methods.

**Not built yet:** main menu, a game window, input, sound, gameplay, mods running in-game, and any speed comparison against Java. Minecraft itself does not reach the window yet; a small real LWJGL program already opens a hidden one and draws the same pixels as Java (Linux).

Full measurement detail is in [`blood-client-runtime/README.md`](blood-client-runtime/README.md).

## Quickstart

You need [Blood](https://github.com/anomalyco/blood) `v0.0.19`. To run the game probe you also need your own copy of Minecraft: Java Edition and the JDK the version needs.

```sh
# the history is large, so fetch file contents on demand
git clone --filter=blob:none https://github.com/Noisemaker111/mc-client-hyper
cd mc-client-hyper/blood-client-runtime

blood check
blood build client_runtime.main -o build/blood-client-runtime
./build/blood-client-runtime verify-boundary        # no game files needed

./build/blood-client-runtime census --client-dir <version folder> [--pack <modpack folder>]
./build/blood-client-runtime probe  --client-dir <version folder> --jdk <java home>
```

## What's in this repository

| Path | What it is | State |
|---|---|---|
| [`blood-client-runtime/`](blood-client-runtime/) | The bytecode runtime described above | **Active** |
| [`blood-client/`](blood-client/) | An earlier hand-written voxel client in Blood | Frozen |
| Everything else (`crates/`, `launcher/`, …) | The Rust code of the Horizon fork | Frozen |

## Where this came from

This repository started as a fork of [**Horizon**](https://github.com/horizon-rust/horizon), a Minecraft client rewritten in Rust by Ludovic Marie, the Horizon team and contributors. The Rust code here is their work, plus a small mod-loading layer I added before moving to Blood. **If you want a Rust client you can actually play, use [Horizon](https://playhorizon.dev).**

The Blood runtime is separate, new code and does not use Horizon's.

[Minecraft Modding Tools](https://github.com/Noisemaker111/minecraft-modding-tools) is the companion project for mod-loader knowledge and Java comparison checks.

## Licence

[LGPL-3.0-or-later](LICENSE), with [third-party notices](THIRD_PARTY_NOTICES.md).

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. No game files are included, and none should ever be committed.
