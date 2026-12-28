#!/usr/bin/env bash
# Asks vanilla 1.21.1's own code how a player moves among blocks: the table the client moves by, or what its real player did.
#   bash tools/dump-movement/run.sh facts                                      # blood-client/client/movement_facts.blood
#   bash tools/dump-movement/run.sh compare [seed] [every nth state] [places] [ticks]   # both players through all of it, told tick by tick
#   bash tools/dump-movement/run.sh answers                                    # blood-client/client/movement_answers.blood, for `blood test`
#   bash tools/dump-movement/run.sh answers <file> <every nth state> <places> <ticks> <seed> <whole|hashes>
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
bash "$root/truth-pack/numbers/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$(mktemp -d /var/tmp/dump.XXXXXX); trap 'rm -rf "$classes"' EXIT
compare=
if [ "$1" = compare ]; then
  compare=$classes/asked.bin
  set -- answers "$compare" "${3:-1}" "${4:-12000}" "${5:-60}" "${2:-$RANDOM}" whole
fi
[ "$1" = facts ] && set -- facts "$root/blood-client/client/movement_facts.blood"
[ "$1" = answers ] && [ $# = 1 ] && set -- answers "$root/blood-client/client/movement_answers.blood" 200 200 40 3 hashes
javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$root/tools/dump-movement/DumpMovement.java"
# From the scratch folder: Minecraft's logger writes a logs/ folder wherever it is started.
(cd "$classes" && java -Xmx3g -cp "$classes:$game/client-named.jar:$game/libs/*" DumpMovement "$@" 2>&1) | grep -v '^WARNING\|^$'
[ -n "$compare" ] || exit 0
# The client's own test, in a copy of it that reads all of what was asked.
cp -r "$root/blood-client" "$classes/"
cat >> "$classes/blood-client/client/movement_tests.blood" <<BLOOD

test "every place asked for" {
    provide { std.sys.Host } {
        let bytes = std.sys.Fs.read("$compare") catch { std.sys.IoError { .. } => [] }
        let s = Said { bytes: move bytes, at: 0u64 }
        let told = ""
        let (places, ticks, wrong) = replay(mut s, 6u64, mut told)
        std.sys.Stdio.eprintln("\$told\$wrong of \$places places differ, \$ticks ticks")
        assert wrong == 0u64
    }
}
BLOOD
(cd "$classes/blood-client" && blood test --release -k "every place asked for")
