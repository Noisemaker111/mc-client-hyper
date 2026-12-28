#!/usr/bin/env bash
# What truth-pack/score.ts needs on a fresh machine: a chat's box, or GitHub's (queue.yml and warm.yml), where it also
# compiles trunk's client.
set -euo pipefail
: "${RUNNER_TEMP:=/var/tmp}" "${GITHUB_PATH:=/dev/null}"
need="mesa-vulkan-drivers libvulkan1 unzip" # Vulkan in software: these machines have no GPU
# shellcheck disable=SC2086
sudo apt-get install -y -qq $need >/dev/null 2>&1 || { sudo apt-get update -qq; sudo apt-get install -y -qq $need >/dev/null; }
command -v ld.lld >/dev/null || sudo ln -s "$(ls /usr/bin/ld.lld-* | tail -1)" /usr/local/bin/ld.lld
if [ ! -x ~/.blood/bin/blood ]; then
  curl -fsSL --retry 6 --retry-all-errors https://raw.githubusercontent.com/anomalyco/blood/v0.0.19/tools/install/install.sh -o "$RUNNER_TEMP/blood.sh"
  sh "$RUNNER_TEMP/blood.sh" --version 0.0.19
fi
echo "$HOME/.blood/bin" >> "$GITHUB_PATH"; export PATH="$HOME/.blood/bin:$PATH"

jar=~/.mmt/game/1.21.1/client.jar; mkdir -p "$(dirname $jar)"
[ -f $jar ] || curl -fsSL --retry 6 --retry-all-errors https://piston-data.mojang.com/v1/objects/30c73b1c5da787909b2f73340419fdf13b9def88/client.jar -o $jar
echo "30c73b1c5da787909b2f73340419fdf13b9def88  $jar" | sha1sum -c
wgpu=~/.cache/wgpu-native
if [ ! -f $wgpu/lib/libwgpu_native.so ]; then
  curl -fsSL --retry 6 --retry-all-errors https://github.com/gfx-rs/wgpu-native/releases/download/v29.0.1.1/wgpu-linux-x86_64-release.zip -o "$RUNNER_TEMP/wgpu.zip"
  mkdir -p $wgpu; unzip -q -o "$RUNNER_TEMP/wgpu.zip" -d $wgpu
fi
echo "be0d8270dd9d78e1039eeb413ee21be8a89776a752e56d6b0f57eefbbc2d749c  $wgpu/lib/libwgpu_native.so" | sha256sum -c
touch -d @1000000000 $jar $wgpu/lib/libwgpu_native.so # trunk's saved score is kept by these files' dates
[ -n "${GITHUB_ACTIONS:-}" ] || exit 0 # a chat scores in its own folder

# The queue scores in this folder, and a build is only quick in the folder it was last built in. Building trunk here, before
# the queue's five minutes for a score begin, leaves only the change itself to compile.
git worktree add -q --detach /tmp/score-mc-client-hyper HEAD
cd /tmp/score-mc-client-hyper
# Trunk's own score is made here too when the cache has none: inside those five minutes, trunk and the change together took
# 197 s of pure CPU on these four cores, and a slower machine ran over. The scorer keeps a score only of the trunk it
# compares with, so beside it goes a client that ends at once; it loses everything, and the exit code says nothing.
if [ "${SCORE_KEPT:-}" != true ]; then
  export WGPU_BACKEND=vulkan HORIZON_NO_AUDIO=1 LP_NUM_THREADS=1
  sed -i 's/^pub fn main() -> u8 {$/&\n    if true { return 1u8 }/' blood-client/client/main.blood
  bun truth-pack/score.ts --base HEAD > "$RUNNER_TEMP/score.log" 2>&1 || true
  # No trunk score made is a failed setup: warm.yml would cache that as made, and the queue would look no further.
  grep "recorded features match.*(trunk: " "$RUNNER_TEMP/score.log" || { tail -30 "$RUNNER_TEMP/score.log"; exit 1; }
  git checkout -q -- blood-client/client/main.blood
  # Made with no time limit, a trunk that hangs on this machine's CPU still gets a score (16 of 1,264 once), and beside 16
  # every change passes. Below the truth pack's own baseline it is no measure: fail here, keeping nothing.
  made=$(grep -om1 '(trunk: [0-9]*' "$RUNNER_TEMP/score.log" | grep -o '[0-9]*$')
  floor=$(python3 -c 'import json; print(json.load(open("truth-pack/baseline.json"))["matched"])')
  [ "$made" -ge "$floor" ] || { echo "::error::trunk's client scored $made on this machine, below the baseline's $floor"; lscpu | grep 'Model name'; exit 1; }
fi
bun truth-pack/score.ts --family multiplayer_wire_actions | head -1
