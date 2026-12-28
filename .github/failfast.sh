#!/usr/bin/env bash
# Temporary: break the client in each way and see what the scorer says, then compare old and new scores.
cd /tmp/score-mc-client-hyper
export PATH="$HOME/.blood/bin:$PATH" WGPU_BACKEND=vulkan HORIZON_NO_AUDIO=1 LP_NUM_THREADS=1
exe=$(ls -t ~/.cache/truth-pack-build/bins/*/mc-client | head -1)
cp truth-pack/score.ts /tmp/score.new.ts
git show origin/main:truth-pack/score.ts > truth-pack/score_old.ts
say() { echo "@@@ $1"; shift; local s=$(date +%s); "$@" 2>&1 | head -60; echo "@@@ exit ${PIPESTATUS[0]} after $(($(date +%s)-s)) s"; }
# The real broken merge of the open changes.
git checkout -q truth-pack/score.ts
git checkout -q 7dc83b00b8b90a3419b7ed8408eafb93504a2a1e -- blood-client blood-client-runtime 
(cd blood-client/client && blood pkg fetch >/dev/null 2>&1)
say "real-broken-merge" bun truth-pack/score.ts --base HEAD
