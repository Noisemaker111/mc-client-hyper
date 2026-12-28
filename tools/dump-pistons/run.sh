#!/usr/bin/env bash
# Regenerates blood-client/client/piston_facts.blood from vanilla's own block states.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
bash "$root/truth-pack/numbers/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$(mktemp -d /var/tmp/dump.XXXXXX); trap 'rm -rf "$classes"' EXIT
javac -nowarn -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$root/tools/dump-pistons/DumpPistons.java"
java -cp "$classes:$game/client-named.jar:$game/libs/*" DumpPistons "$root/blood-client/client/piston_facts.blood"
