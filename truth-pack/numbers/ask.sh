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
# There is no screen: the few calls to one that stand in the middle of what is asked do nothing, and what would be drawn is kept.
mkdir -p "$classes/src"
cat > "$classes/src/GL11.java" <<'JAVA'
package org.lwjgl.opengl;
public class GL11 {
    public static void glClearColor(float r, float g, float b, float a) {}
    public static void glEnable(int what) {}
    public static void glDisable(int what) {}
    public static void glDepthMask(boolean on) {}
}
JAVA
cat > "$classes/src/BufferUploader.java" <<'JAVA'
package com.mojang.blaze3d.vertex;
public class BufferUploader {
    /** Each mesh and the number of the texture it would be drawn with. */
    public static final java.util.List<Object[]> KEPT = new java.util.ArrayList<>();
    public static void drawWithShader(MeshData mesh) { KEPT.add(new Object[] { mesh, com.mojang.blaze3d.systems.RenderSystem.getShaderTexture(0) }); }
}
JAVA
javac -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$classes"/src/*.java
javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$here"/ask/*.java
out=$here/../recordings/numbers; mkdir -p "$out"; out=$(cd "$out" && pwd)
for ask in ${*:-$(cd "$here/ask" && ls Ask*.java | sed 's/^Ask//; s/\.java$//')}; do
  # From the scratch folder: Minecraft's logger writes a logs/ folder wherever it is started.
  (cd "$classes" && java -Xmx3g --add-opens java.base/java.lang=ALL-UNNAMED -cp "$classes:$game/client-named.jar:$game/libs/*" "Ask$ask" "$out" 2>&1) | grep -v '^WARNING\|^$'
done
