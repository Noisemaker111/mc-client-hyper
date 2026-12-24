#!/bin/sh
# The client binary to run: thin link-time optimization plus a profile of the client's own boot, about 1.3x as fast as a
# plain `blood build` in the interpreter. Builds, boots the first 300M bytecodes (no window opens that early), then
# builds again with that profile. Needs `llvm-profdata` (or LLVM_PROFDATA) from the LLVM `blood` links with.
# usage: ./build.sh <client dir> [extra probe arguments, e.g. --jdk <java home>]
set -eu
[ $# -ge 1 ] || { echo "usage: ./build.sh <client dir> [probe arguments]" >&2; exit 2; }
here() { pwd -W 2>/dev/null || pwd; }
client=$(cd "$1" && here)
shift
cd "$(dirname "$0")"
root=$(here)
case $(uname -s) in MINGW* | MSYS*) exe=.exe ;; *) exe= ;; esac
rm -rf build/pgo build/train
mkdir -p build/train
build() { blood build client_runtime.main --release --opt 3 --lto thin "$@"; }

build --pgo "generate=$root/build/pgo" -o "$root/build/train-bin$exe"
# The probe ends at the step limit, so its exit status says nothing; the limit line does.
(cd build/train && "../train-bin$exe" probe --client-dir "$client" --max-steps 300000000 "$@" >../train.log 2>&1) || true
grep -q StepLimitExceeded build/train.log || {
    echo "build.sh: the training boot stopped before its step limit:" >&2
    tail -n 30 build/train.log >&2
    exit 1
}
"${LLVM_PROFDATA:-llvm-profdata}" merge -o build/client.profdata build/pgo/*.profraw
build --pgo "use=$root/build/client.profdata" -o "$root/build/blood-client-runtime$exe"
rm -rf build/train "build/train-bin$exe"
