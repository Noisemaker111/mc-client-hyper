#!/usr/bin/env bash
# Blood tests for checks.yml and warm.yml. Reuses compiler/package state and scopes runtime tests cleanly.
# The client is checked whole first: no test reaches its window loop.
set -uo pipefail
: "${RUNNER_TEMP:=/var/tmp}"
script_dir=$(cd "$(dirname "$0")" && pwd)

# The workflow marks affected packages. A direct run and the warm job cover both.
run_client=${BLOOD_CLIENT:-}
run_runtime=${BLOOD_RUNTIME:-}
if [ -z "$run_client$run_runtime" ]; then
  run_client=true
  run_runtime=true
fi

gpu=
if [ "$run_client" = "true" ]; then
  bash "$script_dir/gpu-setup.sh" & gpu=$! # one test starts the client and draws a frame
fi
command -v ld.lld >/dev/null || sudo ln -s "$(ls /usr/bin/ld.lld-* | tail -1)" /usr/local/bin/ld.lld
if [ ! -x ~/.blood/bin/blood ]; then
  curl -fsSL --retry 6 --retry-all-errors https://raw.githubusercontent.com/anomalyco/blood/v0.0.19/tools/install/install.sh -o "$RUNNER_TEMP/blood.sh"
  sh "$RUNNER_TEMP/blood.sh" --version 0.0.19
fi
export PATH="$HOME/.blood/bin:$PATH"

# Blood resolves the workspace lockfile and verifies its packages in 0.04s warm.
run_pkg() {
  local dir=$1
  local do_check=$2
  (
    cd "$dir" &&
    blood pkg fetch &&
    if [ "$do_check" = "true" ]; then blood check; fi &&
    BLOOD_TEST_TIMEOUT_MS=120000 blood test
  )
}

status=0
if [ "$run_client" = "true" ]; then
  wait $gpu && run_pkg blood-client/client true || status=1
fi
if [ "$run_runtime" = "true" ]; then
  run_pkg blood-client-runtime false || status=1
fi
exit $status
