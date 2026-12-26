# MC Client Hyper

Pure-Blood 3D Minecraft 1.21.1 client in `blood-client/` with real Mojang `1.21.1/client.jar` assets, Protocol 767 multiplayer (both `blood-server` and real stock 1.21.1 `server.jar`), and only a thin dumb `wgpu-native` + Win32 C FFI boundary (`blood-client/client/c/`). Never add net C lines; all game, shader, meshing, protocol, and UI logic lives in `.blood`. `blood-client-runtime/` and legacy Rust `crates/` are inactive reference.

## Build, check, and land

- **Record once, replay in milliseconds:** Record real HotSpot/Minecraft GL, LWJGL, native-call, or wire traces once and iterate offline in sub-second probes/replays — never repeatedly boot or eyeball a full graphical Minecraft client inside an edit-test loop.
- In `blood-client/`, the whole edit loop is one `blood test` (use `blood-t3` for heavy Linux runs); add `BLOOD_RT_SCRUB=1 blood test --release` only for memory, FFI, or unsafe changes and releases. The frozen Horizon Rust workspace has no after-land suite; only `launcher/` changes run one. Keep every production unit covered by `reference.json` with `@derived` provenance and 0 `derived-audit` smells; `python3 tools/check_blood_client_parity.py` is there to run by hand, and the pull request's checks run every Blood test and the Rust and Python tests beside a change.
- Keep Mojang JARs, extracted assets, player profiles, and saves read-only and out of Git, and never log or commit launcher credentials.
- One finished piece of work is one pull request: `gh pr create --fill`, then carry on with your next piece. The queue puts every green pull request on trunk together, scores that once and merges them all. Never rebase, wait for it or land again: only a real conflict, or a feature your change lost, comes back, as a comment.
