#!/usr/bin/env bash
# Temporary: break the client in each way and see what the scorer says, then compare old and new scores.
cd /tmp/score-mc-client-hyper
export PATH="$HOME/.blood/bin:$PATH" WGPU_BACKEND=vulkan HORIZON_NO_AUDIO=1 LP_NUM_THREADS=1
exe=$(ls -t ~/.cache/truth-pack-build/bins/*/mc-client | head -1)
cp truth-pack/score.ts /tmp/score.new.ts
git show origin/main:truth-pack/score.ts > truth-pack/score_old.ts
say() { echo "@@@ $1"; shift; local s=$(date +%s); "$@" 2>&1 | head -60; echo "@@@ exit ${PIPESTATUS[0]} after $(($(date +%s)-s)) s"; }
say "identity-new" bash -c "bun truth-pack/score.ts --json > /tmp/new.json; head -c 0 /tmp/new.json"
say "identity-old" bash -c "bun truth-pack/score_old.ts --json > /tmp/old.json"
say "identity-diff" bun -e 'const r=(f)=>JSON.parse(require("fs").readFileSync(f,"utf8").trim().split("\n").at(-1));const a=r("/tmp/old.json"),b=r("/tmp/new.json");const m=new Map(a.features.map(f=>[f.id,f.pass]));console.log("old",a.matched,a.total,"new",b.matched,b.total,"differ",b.features.filter(f=>m.get(f.id)!==f.pass).length+Math.abs(a.features.length-b.features.length))'
say "healthy-base" bun truth-pack/score.ts --base HEAD
sed -i 's|const built = buildClientBinary(CLIENT_PKG_DIR, "cur");|const built = process.env.T_EXE ? { exe: process.env.T_EXE, cached: true, cleanup: () => {} } : buildClientBinary(CLIENT_PKG_DIR, "cur");|' truth-pack/score.ts
printf '#!/bin/sh\necho "error: wgpu_host_init failed with code -3"\nexit 2\n' > /tmp/t_exit
printf '#!/bin/sh\necho "thread panicked: surface lost, no frame"\nexec sleep 1000\n' > /tmp/t_hang
printf '#!/bin/bash\necho x >> /tmp/n\nif [ $(wc -l < /tmp/n) -le 40 ]; then exec %s "$@"; fi\necho "error: wgpu_host_render_frame failed with code 7"\nexit 6\n' "$exe" > /tmp/t_stops
chmod +x /tmp/t_exit /tmp/t_hang /tmp/t_stops
for t in exit hang stops; do : > /tmp/n; say "$t" env T_EXE=/tmp/t_$t bun truth-pack/score.ts --base HEAD; done
say "machine-broken" env VK_ICD_FILENAMES=/nonexistent VK_DRIVER_FILES=/nonexistent bun truth-pack/score.ts --base HEAD
# The real broken merge of the open changes.
git checkout -q truth-pack/score.ts
git checkout -q 64618aec937f -- blood-client blood-client-runtime || git fetch -q origin 64618aec937f
git checkout -q 64618aec937f -- blood-client blood-client-runtime
(cd blood-client/client && blood pkg fetch >/dev/null 2>&1)
say "real-broken-merge" bun truth-pack/score.ts --base HEAD
