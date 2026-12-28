#!/usr/bin/env bash
# Asks vanilla 1.21.1's own code everything the scorer compares, and records its answers. Recorder only; needs no game.
#   bash truth-pack/numbers/ask.sh            # every family
#   bash truth-pack/numbers/ask.sh Blocks     # one: the name of its Ask*.java
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bash "$here/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$(mktemp -d /var/tmp/ask.XXXXXX); trap 'rm -rf "$classes"' EXIT
# `FogRenderer.setupColor` clears the screen halfway through some of its branches: with no screen, that one call does nothing.
mkdir -p "$classes/src/org/lwjgl/opengl"
echo 'package org.lwjgl.opengl; public class GL11 { public static void glClearColor(float r, float g, float b, float a) {} }' > "$classes/src/org/lwjgl/opengl/GL11.java"
javac -d "$classes" "$classes/src/org/lwjgl/opengl/GL11.java"
javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$here"/ask/*.java
out=$here/../recordings/numbers; mkdir -p "$out"; out=$(cd "$out" && pwd)
for ask in ${*:-$(cd "$here/ask" && ls Ask*.java | sed 's/^Ask//; s/\.java$//')}; do
  # From the scratch folder: Minecraft's logger writes a logs/ folder wherever it is started.
  (cd "$classes" && java -Xmx3g --add-opens java.base/java.lang=ALL-UNNAMED -cp "$classes:$game/client-named.jar:$game/libs/*" "Ask$ask" "$out" 2>&1) | grep -v '^WARNING\|^$'
done
