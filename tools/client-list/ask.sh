#!/usr/bin/env bash
# Writes tools/client-list/list.tsv.gz: everything vanilla 1.21.1's client does, asked of its own classes. Needs no game.
# It borrows the stage the scorer's questions are asked on (truth-pack/numbers/ask), so renderers are built as they are there.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
bash "$root/truth-pack/numbers/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$(mktemp -d /var/tmp/list.XXXXXX); trap 'rm -rf "$classes"' EXIT
# The stand-ins for a screen are the recorder's own, taken from its script so that the two never differ.
eval "$(sed -n '/^mkdir -p "\$classes\/src"$/,/^javac -d "\$classes" -cp/p' "$root/truth-pack/numbers/ask.sh")"
javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$classes:$game/client-named.jar:$game/libs/*" "$root"/truth-pack/numbers/ask/*.java "$here/AskList.java"
(cd "$classes" && java -Xmx3g --add-opens java.base/java.lang=ALL-UNNAMED -cp "$classes:$game/client-named.jar:$game/libs/*" AskList "$here/list.tsv.gz" "$game/client-named.jar" 2>&1) | grep -v '^WARNING\|^$'
