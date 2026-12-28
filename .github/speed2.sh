#!/usr/bin/env bash
# Temporary: the whole pack under memory settings, each twice, compared feature by feature.
cd /tmp/score-mc-client-hyper
export PATH="$HOME/.blood/bin:$PATH" WGPU_BACKEND=vulkan HORIZON_NO_AUDIO=1 LP_NUM_THREADS=1
cat /sys/kernel/mm/transparent_hugepage/enabled /sys/kernel/mm/transparent_hugepage/defrag /sys/kernel/mm/transparent_hugepage/shmem_enabled; nproc; lscpu | grep 'Model name'
bun truth-pack/score.ts --family multiplayer_wire_actions | head -1
exe=$(ls -t ~/.cache/truth-pack-build/bins/*/mc-client | head -1)
run() { s=$(date +%s.%N); "$@" bun truth-pack/score.ts --probe-exe $exe --json > /tmp/$name.json; echo "$name $(echo "$(date +%s.%N) - $s" | bc) s"; }
for i in 1 2; do
  name=plain$i; run env
  name=hugetlb$i; run env GLIBC_TUNABLES=glibc.malloc.hugetlb=1
  name=arena$i; run env GLIBC_TUNABLES=glibc.malloc.hugetlb=1:glibc.malloc.top_pad=67108864:glibc.malloc.trim_threshold=134217728
done
echo always | sudo tee /sys/kernel/mm/transparent_hugepage/enabled >/dev/null
for i in 1 2; do name=thp$i; run env; done
bun -e 'const r=(n)=>JSON.parse(require("fs").readFileSync(`/tmp/${n}.json`,"utf8").trim().split("\n").at(-1));const a=r("plain1");for(const n of ["plain2","hugetlb1","hugetlb2","arena1","arena2","thp1","thp2"]){const b=r(n);const m=new Map(a.features.map(f=>[f.id,f.pass]));console.log(n,b.matched,"differ",b.features.filter(f=>m.get(f.id)!==f.pass).map(f=>f.id).slice(0,9))}'
