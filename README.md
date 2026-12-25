# MC Client Hyper

Running real, unmodified Minecraft (`client.jar` and mod JARs) on a Java bytecode runtime written in [Blood](https://github.com/anomalyco/blood), with no JVM.

> [!IMPORTANT]
> **Early work. You cannot really play Minecraft with this yet.** On Windows, 1.21.1 enters a 3D world on the Blood server and walks, places and breaks blocks, at 1-2 frames per second.

## The repositories

| Repository | What it is |
| --- | --- |
| **[mc-client-hyper](https://github.com/Noisemaker111/mc-client-hyper)** (this one, `main`) | The client |
| [mc-hyper](https://github.com/Noisemaker111/mc-hyper) | The server, and `blood-jvm`, the Java runtime both use (public, MIT) |
| [minecraft-modding-tools](https://github.com/Noisemaker111/minecraft-modding-tools) | Minecraft Modding Tools (MMT): a tool for mod authors and pack owners, and the shared version knowledge and Java comparison suite |

Full measurements and gaps are tracked in: **[blood-client-runtime/README.md](blood-client-runtime/README.md)**. `ROADMAP.md`, `PERF.md` and most of `docs/` come from the frozen Rust fork or prototype and do not describe this client.

## Where the client is now

Measured 2026-12-25, real Mojang `client.jar` and libraries, Linux with a virtual display (Xvfb, software OpenGL). On Windows 1.21.1 draws the first menu on an RTX 3070 about 2.5 minutes after launch, and Continue reaches the title screen, which matches real Java 21 except the splash text (2026-12-24: the `(Modded)` label is gone on 1.21.1 and 26.3) ([details](blood-client-runtime/README.md#speed)).

| Check | 1.21.1 | 26.3 |
|---|---|---|
| The game's own LWJGL opens a window, draws, reads the pixel back | **Works**, same line as real Java (GLFW) | **Works**, same line as real Java (SDL) |
| First menu ("Welcome to Minecraft!") | **Works**, about 12 minutes on a loaded host | **Works**, about 6 minutes on a loaded host |
| Title screen | **Works** with real assets: same pixels as real Java outside the random splash (counted before the `(Modded)` fix) | **Works**, also on Windows (RTX 3070) with the panorama |
| Singleplayer | Create New World starts the server; world generation did not finish in the 6 minutes it was given | Create New World starts the server; world generation did not finish in 30 minutes |
| Multiplayer | **Joins the Blood server** on Windows (RTX 3070): walking, placing, breaking and the debug readout match real Java 21. The stock Java server drops it while it loads the server's registries | Not tried |
| Sound, gameplay | Windows: the sound engine starts (not listened to); only walking and one block tried | Windows: the sound engine starts and the title screen draws; no world entered |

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
- Far too slow to use: 1-2 frames per second in a flat world where real Java does 60, and about 2.5 minutes from launch to a server connection on Windows. Process memory in-world is about 3.0 GB against Java's 1.1 GB. Java threads all share one core.
- Online services fail on 1.21.1 because of speed: the first encryption key takes about 12 seconds, and the server hangs up before the VM sends its greeting.
- OSHI/JNA system probes fail; sound cannot open on the Linux test host.
- The results above were measured on VMs slightly older than the one now locked.

**Not built or not tried yet:** gameplay beyond walking and one block, hearing the sound, mods running in-game.

Full detail is in [`blood-client-runtime/README.md`](blood-client-runtime/README.md).

## Quickstart

You need [Blood](https://github.com/anomalyco/blood) `v0.0.19`. To run the game probe you also need your own copy of Minecraft: Java Edition and the JDK the version needs.

```sh
# the history is large, so fetch file contents on demand
git clone --filter=blob:none https://github.com/Noisemaker111/mc-client-hyper
cd mc-client-hyper/blood-client-runtime

blood check
./build.sh <version folder>                          # optimized build -> build/blood-client-runtime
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
