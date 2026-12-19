# Build Windows executables on Compute. Keep all object files outside the checkout.
set -eu
target=x86_64-pc-windows-gnu
export CARGO_TARGET_DIR="$HOME/.cache/mc-client-hyper/windows"
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_DEV_INCREMENTAL=false
# The worker's system Rust installation is read-only.
export RUSTUP_HOME="$HOME/.cache/mc-client-hyper/windows-rustup"
export RUSTUP_TOOLCHAIN=1.100.1
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --target "$target" --no-self-update
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
cargo build --locked --target "$target" -p horizon-mmt-bin -p horizon-ctl -p horizon-prepare
dest=.tmp/windows
mkdir -p "$dest"
for bin in mcclient-hyper-game horizon-ctl horizon-prepare; do
  cp "$CARGO_TARGET_DIR/$target/debug/$bin.exe" "$dest/"
  x86_64-w64-mingw32-objdump -p "$dest/$bin.exe" | grep 'DLL Name'
done
sha256sum "$dest"/*.exe
