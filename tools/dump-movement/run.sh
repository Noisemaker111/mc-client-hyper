#!/usr/bin/env bash
# Asks vanilla 1.21.1's own code how a player moves among blocks: the table the client moves by, or what its real player did.
#   bash tools/dump-movement/run.sh facts                                      # blood-client/client/movement_facts.blood
#   bash tools/dump-movement/run.sh compare [seed] [every nth state] [places] [ticks]   # both players through all of it, told tick by tick
#   bash tools/dump-movement/run.sh answers                                    # blood-client/client/movement_answers.blood, for `blood test`
#   bash tools/dump-movement/run.sh rides [seed] [places] [ticks]              # the same on every mount, and with others about
#   bash tools/dump-movement/run.sh rides-answers [<file> <places> <ticks> <seed> <whole|hashes>]   # blood-client/client/riding_answers.blood
#   bash tools/dump-movement/run.sh answers <file> <every nth state> <places> <ticks> <seed> <whole|hashes>
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
bash "$root/truth-pack/numbers/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$(mktemp -d /var/tmp/dump.XXXXXX); trap 'rm -rf "$classes"' EXIT
compare= asks=DumpMovement tests=movement_tests reads=replay
if [ "$1" = compare ]; then
  compare=$classes/asked.bin
  set -- answers "$compare" "${3:-1}" "${4:-12000}" "${5:-60}" "${2:-$RANDOM}" whole
fi
if [ "$1" = rides ]; then
  compare=$classes/asked.bin
  set -- rides-answers "$compare" "${3:-16000}" "${4:-60}" "${2:-$RANDOM}" whole
fi
if [ "$1" = rides-answers ]; then
  asks=DumpRiding tests=riding_tests reads=ride_again; shift
  [ $# = 0 ] && set -- "$root/blood-client/client/riding_answers.blood" 336 40 3 hashes
fi
[ "$1" = facts ] && set -- facts "$root/blood-client/client/movement_facts.blood"
[ "$1" = answers ] && [ $# = 1 ] && set -- answers "$root/blood-client/client/movement_answers.blood" 400 300 40 3 hashes
javac -nowarn -Xlint:none -XDignore.symbol.file -XDenableSunApiLintControl -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$root"/tools/dump-movement/*.java
printf 'Premain-Class: DumpMovement$Ran\n' > "$classes/agent.txt"
jar cfm "$classes/agent.jar" "$classes/agent.txt" -C "$classes" 'DumpMovement$Ran.class'
# From the scratch folder: Minecraft's logger writes a logs/ folder wherever it is started.
(cd "$classes" && java -Xmx3g -javaagent:"$classes/agent.jar=$root/tools/client-list/list.tsv.gz" -cp "$classes:$game/client-named.jar:$game/libs/*" "$asks" "$@" 2>&1) | grep -v '^WARNING\|^$'
[ -n "$compare" ] || exit 0
# The client's own test, in a copy of it that reads all of what was asked.
cp -r "$root/blood-client" "$classes/"
cat >> "$classes/blood-client/client/$tests.blood" <<BLOOD

test "every place asked for" {
    provide { std.sys.Host } {
        let bytes = std.sys.Fs.read("$compare") catch { std.sys.IoError { .. } => [] }
        let s = Said { bytes: move bytes, at: 0u64 }
        let told = ""
        let rules: Vec<Rule> = []
        let (places, ticks, wrong) = $reads(mut s, 6u64, mut told, mut rules)
        let proven = 0u64
        for i in 0u64..rules.len() {
            if rules[i].asked > 0u64 && rules[i].wrong == 0u64 { proven += 1u64 } else { told.push("\${rules[i].name}: \${rules[i].wrong} of \${rules[i].asked} places differ\n") }
        }
        let report = "\$told\$wrong of \$places places differ, \$ticks ticks; \$proven of \${rules.len()} rules ran and nothing differed\n"
        std.sys.Fs.write("$classes/report.txt", std.bytes.of_str(report)) catch { std.sys.IoError { .. } => {} }
        assert wrong == 0u64
    }
}
BLOOD
said=0; (cd "$classes/blood-client" && blood test --release -k "every place asked for") > "$classes/test.txt" 2>&1 || said=$?
cat "$classes/report.txt" 2>/dev/null || cat "$classes/test.txt"
exit $said
