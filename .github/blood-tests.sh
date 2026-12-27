#!/usr/bin/env bash
# Every Blood test, for checks.yml and warm.yml alike.
set -uo pipefail
command -v ld.lld || sudo ln -s "$(ls /usr/bin/ld.lld-* | tail -1)" /usr/local/bin/ld.lld
if [ ! -x ~/.blood/bin/blood ]; then
  curl -fsSL --retry 6 --retry-all-errors https://raw.githubusercontent.com/anomalyco/blood/v0.0.19/tools/install/install.sh -o "$RUNNER_TEMP/blood.sh"
  sh "$RUNNER_TEMP/blood.sh" --version 0.0.19
fi
export PATH="$HOME/.blood/bin:$PATH"
(cd blood-client/client && blood pkg fetch && BLOOD_TEST_TIMEOUT_MS=120000 blood test) &&
  (cd blood-client-runtime && blood pkg fetch && BLOOD_TEST_TIMEOUT_MS=120000 blood test)
