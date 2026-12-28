#!/usr/bin/env bash
# Regenerates blood-client/client/light_facts.blood and the answers its test holds the light engine to, from vanilla's own code.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
bash "$root/truth-pack/numbers/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$(mktemp -d /var/tmp/dump.XXXXXX); trap 'rm -rf "$classes"' EXIT
javac -nowarn -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$root/tools/dump-light/DumpLight.java"
java -cp "$classes:$game/client-named.jar:$game/libs/*" DumpLight "$root/blood-client/client/light_facts.blood" "$root/blood-client/client/light_answers.blood"
