# MC Client Hyper

**The goal:** a Blood client that looks exactly like real Minecraft and beats Java on real FPS. Take the largest failing family first and carry on until the score reaches its goal. Fix what a player would see, never only what the scorer reads.

Pure-Blood 3D Minecraft 1.21.1 client in `blood-client/` with real Mojang `1.21.1/client.jar` assets, Protocol 767 multiplayer (both `blood-server` and real stock 1.21.1 `server.jar`), and only a thin dumb `wgpu-native` + Win32 C FFI boundary (`blood-client/client/c/`). Never add net C lines; all game, shader, meshing, protocol, and UI logic lives in `.blood`. `blood-client-runtime/` and legacy Rust `crates/` are inactive reference.

## Build, check, and land

- **Record once, replay in milliseconds:** Record real HotSpot/Minecraft GL, LWJGL, native-call, or wire traces once and iterate offline in sub-second probes/replays — never repeatedly boot or eyeball a full graphical Minecraft client inside an edit-test loop.
- Build and test where your chat runs, with nothing to route and no other machine to look for: a cloud box of your own (4 cores, 8 GB), or Jon's PC, which every chat there shares, so one build or full score at a time. The edit loop is one `blood test` in `blood-client/`; `blood check --all-errors`, `blood lint` and `BLOOD_RT_SCRUB=1 blood test --release` are only for memory, FFI, or unsafe changes and releases. Put big files in `/var/tmp` (`/tmp` is memory). A command ends after five minutes, and nothing it started outlives it. The frozen Horizon Rust workspace has no after-land suite; only `launcher/` changes run one. Keep every production unit covered by `reference.json` with `@derived` provenance and 0 `derived-audit` smells; `python3 tools/check_blood_client_parity.py` is there to run by hand, and the pull request's checks run every Blood test and the Rust and Python tests beside a change.
- Keep Mojang JARs, extracted assets, player profiles, and saves read-only and out of Git, and never log or commit launcher credentials.
- One finished piece of work is one pull request: `gh pr create --fill`, then carry on with your next piece. The queue puts every green pull request on trunk together, scores that once and merges them all. Never rebase, wait for it or land again: only a real conflict, or a feature your change lost, comes back, as a comment.
