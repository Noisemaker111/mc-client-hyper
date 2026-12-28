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
    /** The part of the window drawn in, from its lower left, while drawing is held to one. */
    public static int[] only;
    public static void glScissor(int x, int y, int wide, int high) { only = new int[] { x, y, wide, high }; }
    public static void glEnable(int what) {}
    public static void glDisable(int what) { if (what == 3089) only = null; }
    public static void glDepthMask(boolean on) {}
    public static void glDepthFunc(int what) {}
    public static void glBlendFunc(int from, int to) {}
    public static void glPolygonOffset(float a, float b) {}
    public static void glColorMask(boolean r, boolean g, boolean b, boolean a) {}
    public static void glClear(int what) {}
    public static void glBindTexture(int kind, int which) {}
    public static void glTexParameteri(int kind, int what, int to) {}
}
JAVA
cat > "$classes/src/GL13.java" <<'JAVA'
package org.lwjgl.opengl;
public class GL13 { public static void glActiveTexture(int which) {} }
JAVA
cat > "$classes/src/GL14.java" <<'JAVA'
package org.lwjgl.opengl;
public class GL14 extends GL11 {
    public static void glBlendFuncSeparate(int a, int b, int c, int d) {}
    public static void glBlendEquation(int how) {}
}
JAVA
cat > "$classes/src/GLFW.java" <<'JAVA'
package org.lwjgl.glfw;
public class GLFW { /** No key is down. */ public static int glfwGetKey(long window, int key) { return 0; } }
JAVA
cat > "$classes/src/VertexBuffer.java" <<'JAVA'
package com.mojang.blaze3d.vertex;
public class VertexBuffer implements AutoCloseable {
    public enum Usage { STATIC, DYNAMIC }
    /** The mesh last put on the card, and each place it was drawn at since. */
    public static MeshData mesh;
    public static final java.util.List<org.joml.Matrix4f> DRAWN = new java.util.ArrayList<>();
    public VertexBuffer(Usage how) {}
    public void upload(MeshData what) { mesh = what; }
    public void bind() {}
    public static void unbind() {}
    public void drawWithShader(org.joml.Matrix4f where, org.joml.Matrix4f lens, net.minecraft.client.renderer.ShaderInstance with) { DRAWN.add(new org.joml.Matrix4f(where)); }
    public void close() {}
}
JAVA
cat > "$classes/src/BufferUploader.java" <<'JAVA'
package com.mojang.blaze3d.vertex;
public class BufferUploader {
    /** Each mesh, the number of the texture it would be drawn with, the colour over the whole of it, and the part of the window it is held to. */
    public static final java.util.List<Object[]> KEPT = new java.util.ArrayList<>();
    public static void drawWithShader(MeshData mesh) { KEPT.add(new Object[] { mesh, com.mojang.blaze3d.systems.RenderSystem.getShaderTexture(0), com.mojang.blaze3d.systems.RenderSystem.getShaderColor().clone(), org.lwjgl.opengl.GL11.only }); }
    public static void reset() {}
}
JAVA
javac -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$classes"/src/*.java
javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$classes:$game/client-named.jar:$game/libs/*" "$here"/ask/*.java
out=$here/../recordings/numbers; mkdir -p "$out"; out=$(cd "$out" && pwd)
for ask in ${*:-$(cd "$here/ask" && ls Ask*.java | sed 's/^Ask//; s/\.java$//')}; do
  # From the scratch folder: Minecraft's logger writes a logs/ folder wherever it is started.
  (cd "$classes" && java -Xmx3g --add-opens java.base/java.lang=ALL-UNNAMED -cp "$classes:$game/client-named.jar:$game/libs/*" "Ask$ask" "$out" 2>&1) | grep -v '^WARNING\|^$'
done
