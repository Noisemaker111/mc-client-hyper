#!/usr/bin/env bash
# A fresh game per provider. Only the prepared vanilla base is reusable.
set -euo pipefail
input=$1
export CARGO_PROFILE_DEV_DEBUG=0 HORIZON_NO_AUDIO=1 RUST_BACKTRACE=1
game="$HOME/.cache/mc-client-hyper/boot-inputs"
python3 tools/hyper/boot_inputs.py inputs "$game"
cargo build -p horizon-prepare
prepare="$CARGO_TARGET_DIR/debug/horizon-prepare"
key=$(sha256sum "$prepare" "$game/server.jar" "$game"/versions/*/*.jar tools/hyper/boot_inputs.py | cut -d' ' -f1 | sha256sum | cut -d' ' -f1)
base="$HOME/.cache/mc-client-hyper/inventory/$key"
mkdir -p "$base"
exec 9>"$base/prepare.lock"
flock 9
if [[ ! -e "$base/.ready" || ! -s "$base/resources/registries.json" ]]; then
    "$prepare" --prepare --minecraft-dir "$game" --server-jar "$game/server.jar" --output "$base/resources"
    test -s "$base/resources/registries.json"
    touch "$base/.ready"
fi
flock -u 9
export HORIZON_TEST_RESOURCES="$base/resources"
cargo build -p horizon-mmt-host --features inventory-probe --example fabric_stacks
for provider in full reduced; do
    mkdir -p "$input/$provider/home"
    (cd "$input/$provider" && HORIZON_HOME="$PWD/home" "$CARGO_TARGET_DIR/debug/examples/fabric_stacks" "$input" "$provider")
done
echo "Generated registry and hotbar replay passed"
