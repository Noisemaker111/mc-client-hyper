# Contributing to MC Client Hyper

Thanks for looking. This is early work and moves quickly, so open an issue before starting anything large.

## Where to work

All active work is in [`blood-client-runtime/`](blood-client-runtime/). `blood-client/` and the Rust code inherited from Horizon are frozen. Improvements to the Rust client belong upstream at [horizon-rust/horizon](https://github.com/horizon-rust/horizon).

## Rules

1. **Run the real game.** Don't write Minecraft behaviour, UI or content by hand. Fill in the native edge (LWJGL, `Unsafe`, NIO, the JDK natives) so the game's own bytecode can run.
2. **Prove it on real files.** Use a real `client.jar` or real mod JARs. Stand-in worlds and mock screens don't count.
3. **Report only what you measured.** Include the command, the game version and the number.
4. **Never commit game files or personal data.** No Mojang JARs or assets, accounts, tokens, saves, or paths from your own machine.

## Checks

From `blood-client-runtime/`, with Blood `v0.0.19`:

```sh
blood check --all-errors
blood test
```

For changes to memory, FFI or unsafe code:

```sh
BLOOD_RT_SCRUB=1 blood test --release
```

Say which operating system you tested on. The live graphics backend only runs on Windows.

## Licence

Contributions are accepted under [LGPL-3.0-or-later](LICENSE), the licence of this repository.
