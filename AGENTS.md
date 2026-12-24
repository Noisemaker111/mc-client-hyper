# MC Client Hyper

Drop into any existing Minecraft install or modpack across versions and loaders, and run unmodified `client.jar` and mod JARs directly in Blood (`blood-client-runtime/`) for real speedups with 1:1 visuals and mechanics. Blood owns only the thin native bottom boundary (LWJGL3, `Unsafe`, NIO, sockets, filesystem). Put all active work in `blood-client-runtime/`; legacy `blood-client/` and the upstream Horizon Rust crates are frozen reference, so do not add hand-written game or UI code there.

## Shared architecture

- `../mc-hyper` shares the JVM, JDK, Mixin, and AOT execution model for the server; keep shared bytecode semantics in step rather than diverging per repo.
- `../modding-accelerator` (MMT) is the single home for loader knowledge and Java-vs-Blood oracles. Run `mmt.cmd dev oracle blood-compat --all-known` and `mmt.cmd dev oracle check --blood` to batch whole subsystems instead of chasing missing methods one by one.

## Build, check, and land

- In `blood-client-runtime/`, the whole edit loop is one `blood test` (use `blood-t3` for heavy Linux runs); add `BLOOD_RT_SCRUB=1 blood test --release` only for memory, FFI, or unsafe changes and releases. The frozen Horizon Rust workspace has no after-land suite; only `launcher/` changes run one. Keep every production unit covered by `reference.json` with `@derived` provenance and 0 `derived-audit` smells; `python3 tools/check_blood_client_parity.py` also runs on land, and `door` runs `blood test` on the changed Blood packages.
- Keep Mojang JARs, extracted assets, player profiles, and saves read-only and out of Git, and never log or commit launcher credentials.
- Land via `door` on `main`, and checkpoint and land slices every 20-30 minutes so work stays close to trunk.
