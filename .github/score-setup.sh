#!/usr/bin/env bash
# What truth-pack/score.ts needs on a fresh machine: a chat's box, or GitHub's (queue.yml and warm.yml).
set -euo pipefail
: "${RUNNER_TEMP:=/var/tmp}" "${GITHUB_PATH:=/dev/null}"
bash "$(dirname "$0")/gpu-setup.sh"
command -v ld.lld >/dev/null || sudo ln -s "$(ls /usr/bin/ld.lld-* | tail -1)" /usr/local/bin/ld.lld
if [ ! -x ~/.blood/bin/blood ]; then
  curl -fsSL --retry 6 --retry-all-errors https://raw.githubusercontent.com/anomalyco/blood/v0.0.19/tools/install/install.sh -o "$RUNNER_TEMP/blood.sh"
  sh "$RUNNER_TEMP/blood.sh" --version 0.0.19
fi
echo "$HOME/.blood/bin" >> "$GITHUB_PATH"; export PATH="$HOME/.blood/bin:$PATH"

jar=~/.mmt/game/1.21.1/client.jar; mkdir -p "$(dirname $jar)"
[ -f $jar ] || curl -fsSL --retry 6 --retry-all-errors https://piston-data.mojang.com/v1/objects/30c73b1c5da787909b2f73340419fdf13b9def88/client.jar -o $jar
echo "30c73b1c5da787909b2f73340419fdf13b9def88  $jar" | sha1sum -c
