#!/usr/bin/env bash
# Temporary: where a client's CPU goes, and what a release build or other settings change.
cd /tmp/score-mc-client-hyper
export PATH="$HOME/.blood/bin:$PATH" WGPU_BACKEND=vulkan HORIZON_NO_AUDIO=1 LP_NUM_THREADS=1
jar=$HOME/.mmt/game/1.21.1/client.jar
cd blood-client
blood build --help
for v in default "dev:--dev" "release:--release" "lto:--release --lto full"; do
  name=${v%%:*}; flags=${v#*:}; [ $name = default ] && flags=
  (cd client 2>/dev/null; true)
  s=$(date +%s); blood build voxel_client.main $flags --symbols -o /tmp/c-$name 2>&1 | tail -5
  echo "build $name $(($(date +%s)-s)) s $(stat -c %s /tmp/c-$name)"
done
cd ..
python3 - "$jar" <<'PY'
import sys, zipfile
a = zipfile.ZipFile(sys.argv[1]); b = zipfile.ZipFile('/tmp/stored.jar', 'w', zipfile.ZIP_STORED)
for n in a.namelist(): b.writestr(n, a.read(n))
PY
ls -l $jar /tmp/stored.jar
for name in default dev release lto; do
  [ -x /tmp/c-$name ] || continue
  for j in $jar /tmp/stored.jar; do
    echo "== one title run $name $j"
    for i in 1 2 3; do /usr/bin/time -f '%e s %U user %S sys %MkB %R faults' /tmp/c-$name --headless --screen title --assets $j --width 1280 --height 720 --out /tmp/x.png >/dev/null; done
  done
done
echo "== tunables"
for t in "glibc.malloc.hugetlb=1" "glibc.malloc.top_pad=536870912:glibc.malloc.mmap_threshold=1073741824:glibc.malloc.trim_threshold=1073741824"; do
  echo $t; for i in 1 2 3; do GLIBC_TUNABLES=$t /usr/bin/time -f '%e s %U user %S sys %MkB %R faults' /tmp/c-default --headless --screen title --assets $jar --width 1280 --height 720 --out /tmp/x.png >/dev/null; done
done
echo "== perf"
for name in default release; do
  perf record -q -F 1999 --call-graph dwarf -o /tmp/$name.perf -- /tmp/c-$name --headless --screen title --assets $jar --width 1280 --height 720 --out /tmp/x.png >/dev/null 2>&1
  echo "-- $name self"; perf report -i /tmp/$name.perf --no-children -g none --sort dso,sym 2>/dev/null | grep -v '^#' | head -40 | cut -c1-200
  echo "-- $name children"; perf report -i /tmp/$name.perf --children -g none --sort sym 2>/dev/null | grep -v '^#' | grep -v ' 0x0000' | head -45 | cut -c1-200
done
echo "== whole pack"
for name in default release lto; do
  [ -x /tmp/c-$name ] || continue
  s=$(date +%s); bun truth-pack/score.ts --probe-exe /tmp/c-$name --json > /tmp/$name.json; echo "$name $(($(date +%s)-s)) s"
done
bun -e 'const r=(n)=>{try{return JSON.parse(require("fs").readFileSync(`/tmp/${n}.json`,"utf8").trim().split("\n").at(-1))}catch{return null}};const a=r("default");for(const n of ["release","lto"]){const b=r(n);if(!b)continue;const m=new Map(a.features.map(f=>[f.id,f.pass]));console.log(n,a.matched,b.matched,"differ",b.features.filter(f=>m.get(f.id)!==f.pass).map(f=>f.id).slice(0,20))}'
