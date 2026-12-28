#!/usr/bin/env bash
# Every Blood test, for checks.yml and warm.yml alike. The client is checked whole first: no test reaches its window loop.
set -uo pipefail
: "${RUNNER_TEMP:=/var/tmp}"
bash "$(dirname "$0")/gpu-setup.sh" & gpu=$! # one test starts the client and draws a frame
command -v ld.lld || sudo ln -s "$(ls /usr/bin/ld.lld-* | tail -1)" /usr/local/bin/ld.lld
if [ ! -x ~/.blood/bin/blood ]; then
  curl -fsSL --retry 6 --retry-all-errors https://raw.githubusercontent.com/anomalyco/blood/v0.0.19/tools/install/install.sh -o "$RUNNER_TEMP/blood.sh"
  sh "$RUNNER_TEMP/blood.sh" --version 0.0.19
fi
export PATH="$HOME/.blood/bin:$PATH"
wait $gpu && (cd blood-client/client && blood pkg fetch && blood check && BLOOD_TEST_TIMEOUT_MS=120000 blood test) &&
  (cd blood-client-runtime && blood pkg fetch && BLOOD_TEST_TIMEOUT_MS=120000 blood test)
