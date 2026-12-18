# Build only committed server inputs and run on a fresh copy of the generated world.
mkdir -p "$WORK/rust" "$WORK/host" || exit 1
tar xzf "$PAIR_INPUT/server.tgz" -C "$WORK/rust" || exit 1
tar xzf "$PAIR_INPUT/base.tgz" -C "$WORK/host" || exit 1
(
  cd "$WORK/rust" || exit 1
  export CARGO_TARGET_DIR="$HOME/.cache/mc-client-hyper/paired-server"
  cargo build --locked -q -p mchyper-server &&
  cp "$CARGO_TARGET_DIR/debug/mchyper-server" "$WORK/host/"
) || exit 1
cp "$WORK/host/inline.bin" "$WORK/host/1.21.1.registries" || exit 1
cp "$WORK/host/generated/reports/items.json" "$WORK/host/1.21.1.items.json" || exit 1
cp "$PAIR_INPUT/crafting-remainders-1.21.1.json" "$WORK/host/" || exit 1
echo SERVER_BUILT=1
