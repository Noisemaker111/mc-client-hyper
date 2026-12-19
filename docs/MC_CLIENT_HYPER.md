# Running Java mods in Horizon

MC Hyper uses this fork as its playable Rust client. The goal is to let a player choose a different executable in an existing CurseForge, Prism, Modrinth or vanilla profile and keep playing with the same mods. Each launcher, version and loader combination needs a real launch and recovery check.

## From a launcher profile to a session

The [launcher adapter](../crates/horizon-mmt-bin/src/launcher.rs) receives Java-style arguments. Keep credentials out of diagnostics. The [client host](../crates/horizon-mmt-host/src/session.rs) prepares the selected jars, content and network state. Test on a disposable profile. Keep generated data in managed caches so switching back leaves the original installation intact.

The client and server need two kinds of agreement. The pinned MMT library and knowledge files describe the game version and loader. The actual registration messages describe what this server installed in this session. Reusing a cache for the right game version does not establish that the server still has the same providers.

## Running Java methods in Horizon

Inspection and cache planning execute no Java methods. Installation creates a fresh method dispatcher for the selected jars. The first call indexes their archives, loads classes on demand and uses one heap for both Cranelift JIT and Rust bytecode execution. The loader decides before entering each frame. A Java throw returns to the matching handler without replaying writes. A missing provider fails the call even under a Java catch-all. Cached object receipts remain a separate build artifact.

For Fabric, installation runs class-based default `main` initializers before `client` initializers. Server-only jars are excluded from that classpath. Unsupported adapters and method references in those phases fail launch before a world opens. Discovery order is the session's jar order within each phase. Full loader dependency resolution, other startup phases, NeoForge event dispatch and live world bindings remain unverified. A successful method replay does not establish gameplay compatibility.

Run `bun tools/hyper/sift.ts test --crate horizon-mmt-runtime` with a JDK to compare two compiled jars against Java. To reuse isolated Minecraft calls, run `bun tools/hyper/dispatch-proof.ts COMPILED_RUN` with one or more output directories from the server's `compiled-proof.ts`. The checker verifies the transcript digest and runs mutated result, exception, state and absent-provider controls. Only use trusted local probe output.

## Publishing registrations

For Fabric initializers in the supported named API, direct registry writes select which mounted block and item declarations reach the content provider. The host validates all required declarations before replacing the installed session. A model alone cannot publish an entry in a namespace with an executed initializer. A registered block can exist without its inventory item. Missing content declarations fail installation with the unresolved key. Discovery reports still describe available assets. A namespace outside this execution path retains the existing asset-based behavior.

For packaged Fabric 1.21.1 jars, provision the matching MMT VersionMap snapshot, including the version manifest, mappings and intermediary archive metadata. Exact references and descriptors can be translated. Treat inherited member lookup, mixins, reflective calls and deferred suppliers as separate cases. For a stock comparison, set `MMT_ROOT` to the knowledge checkout used for the desktop run and verify the three versioned inputs on the worker.

## What reaches the screen

The [asset code](../crates/horizon-mmt-assets/src/lib.rs) prepares models, atlas entries and recipe data. The [network code](../crates/horizon-mmt-net/src/lib.rs) negotiates loader channels and translates IDs for the connection. For a custom block, compare the decoded item in the hotbar, the placed block update and the streamed chunk after reconnect. They take different paths through the client.

The [client bindings](../crates/horizon-mmt-runtime/src/host_abi.rs) can record [drawing commands](../crates/horizon-mmt-render/src/lib.rs) for the world, hand and GUI. Inspecting those commands can isolate a bad texture or a missing callback. Check the resulting frame separately. The desktop block test uses artwork supplied by the jar and checks the hotbar, held item and world.

Horizon can render through Vulkan using wgpu. Ordinary model data can use that renderer directly. Mods that call LWJGL OpenGL functions, replace renderer internals or assume a particular shader pipeline require additional behavior. A successful Vulkan launch only identifies the backend. It says nothing about whether those mod calls ran correctly.

## Reproduce a block placement

Use [MMT's registration and desktop guide](https://github.com/Noisemaker111/minecraft-modding-tools/blob/main/bench/oracle/api-parity.md) for the exact Java versions, stock resources and crafting baseline. In a sibling checkout the guide lives under `modding-accelerator/bench/oracle`. Use trusted captures, current binaries and disposable saves throughout.

1. From this client checkout, generate a reference with `bun tools/hyper/oracle.ts registry-calls --fabric --horizon --server-session --discovery`. Keep the printed run directory. A throwing initializer should leave exactly one prior write.
2. Replay the same inputs with `bun tools/hyper/oracle.ts registry-calls --replay RUN --inventory`. Check the generated item table, two connections, the actual hotbar slot and the creative write. The reduced provider must fail before play.
3. From this client checkout on Windows, run `python -u tools/hyper/windows_play.py BASELINE --registered RUN --placeable` with absolute paths. Place one of three blocks and verify the remaining two. Restart the Rust server and reconnect. Reopen a copy in stock Fabric and verify the position and stack independently.
4. On a separate copy, remove the provider. A cached model must not keep its item or recipe available. Keep the original save unchanged.

For an independent stock comparison, pin the same MMT registry, crafting remainder and networking inputs on desktop and build workers. Regenerate stale captures. Full pack scanning, a headless boot and a successful model bake each cover smaller parts of this path.

## Update the shared execution code

Horizon builds the checked-in subset of MC Hyper under `third_party/mchyper`. [The sync tool](../tools/hyper/sync-dispatch.ts) reads an explicit revision from the sibling server repository. Review the revision and file list, regenerate with `bun tools/hyper/sync-dispatch.ts`, inspect the diff and verify with `bun tools/hyper/sync-dispatch.ts --check`. A clean check means the mirror matches that pin, which can differ from the server's newest commit.

The MMT dependency has a separate Cargo lock. `MMT_ROOT` selects the knowledge checkout for runtime reads. It leaves the compiled library revision unchanged. Use `bun tools/hyper/oracle.ts check` to compare the Java transcript across products, then repeat the relevant session check.

For the underlying engine, see [Horizon architecture](architecture.md). The fork's [tool list](../tools/hyper/list.ts) covers scoped tests, asset checks and the client evidence report.
