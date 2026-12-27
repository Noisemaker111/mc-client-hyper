#!/usr/bin/env bash
# Same inputs in a different merge commit still describe the same build. Include the
# runner setup and compiler pins. The locked scorer checks its own inputs on replay.
set -euo pipefail
git ls-tree -z HEAD -- blood-client blood-client-runtime truth-pack .github/score-setup.sh .github/score-key.sh .github/workflows/{warm,queue}.yml | git hash-object --stdin
