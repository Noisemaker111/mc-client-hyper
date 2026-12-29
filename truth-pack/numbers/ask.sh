#!/usr/bin/env bash
# Asks vanilla 1.21.1's own code everything the scorer compares, and records its answers. Recorder only; needs no game.
#   bash truth-pack/numbers/ask.sh            # every family
#   bash truth-pack/numbers/ask.sh Blocks     # one: the name of its Ask*.java
#   bash truth-pack/numbers/ask.sh --force Blocks # ignore stock hash cache
set -euo pipefail
force=false
if [ "${1:-}" = "--force" ]; then force=true; shift; fi
here=$(cd "$(dirname "$0")" && pwd)
bash "$here/setup.sh"
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
cache_root=${XDG_CACHE_HOME:-$HOME/.cache}/truth-pack-build
mkdir -p "$cache_root/ask-classes" "$cache_root/ask-stock"

# All askers compile together and call one another. Include the actual classpath,
# shared helpers and toolchain even when a replacement preserves size and mtime.
compile_hash=$({
  javac -version 2>&1
  java -version 2>&1
  sha256sum "$here/ask.sh" "$here"/ask/*.java "$game/client-named.jar" "$game"/libs/*.jar
} | sha256sum | cut -d' ' -f1)
classes_cache="$cache_root/ask-classes/$compile_hash"
work=$(mktemp -d /var/tmp/ask.XXXXXX)
run_dir=
part=
cleanup() {
  rm -rf -- "$work"
  if [ -n "$part" ]; then rm -rf -- "$part"; fi
  if [ -n "$run_dir" ]; then rm -rf -- "$run_dir"; fi
}
trap cleanup EXIT
# Keep only complete class trees in the cache. Never let another run prune one in use.
exec 9>"$cache_root/ask-classes.lock"
flock 9
if [ ! -f "$classes_cache/.compiled" ]; then
  part=$(mktemp -d "$cache_root/ask-classes/.build.XXXXXX")
  classes=$part
mkdir -p "$classes/src"
cat > "$classes/src/GL11.java" <<'JAVA'
package org.lwjgl.opengl;
public class GL11 {
    public static void glClearColor(float r, float g, float b, float a) {}
    /** The part of the window drawn in, from its lower left, while drawing is held to one. */
    public static int[] only;
    public static void glScissor(int x, int y, int wide, int high) { only = new int[] { x, y, wide, high }; }
    /** Whether what is drawn is mixed with what is there, and by which two rules. */
    public static boolean mixed;
    public static int from = 770, to = 771;
    public static void glEnable(int what) { if (what == 3042) mixed = true; }
    public static void glDisable(int what) { if (what == 3089) only = null; if (what == 3042) mixed = false; }
    public static void glDepthMask(boolean on) {}
    public static void glDepthFunc(int what) {}
    public static void glBlendFunc(int f, int t) { from = f; to = t; }
    public static void glPolygonOffset(float a, float b) {}
    public static void glColorMask(boolean r, boolean g, boolean b, boolean a) {}
    public static void glClear(int what) {}
    public static void glBindTexture(int kind, int which) {}
    public static void glTexParameteri(int kind, int what, int to) {}
    public static void glTexParameterf(int kind, int what, float to) {}
    public static int glGenTextures() { return 0; }
    /** Where in the picture handed over the next piece is read from: how wide it is, and the rows and pixels before the piece. */
    private static int wideFrom, rowsBefore, pixelsBefore;
    public static void glPixelStorei(int what, int to) { if (what == 3314) wideFrom = to; if (what == 3315) rowsBefore = to; if (what == 3316) pixelsBefore = to; }
    /** The texture on the card, level by level, for whoever wants to know: null when nobody does. */
    public static byte[][] card;
    public static int cardWide;
    public static void glTexImage2D(int kind, int level, int in, int wide, int high, int edge, int out, int type, java.nio.IntBuffer from) {}
    public static void glTexSubImage2D(int kind, int level, int x, int y, int wide, int high, int out, int type, long from) {
        if (card == null) return;
        for (int j = 0; j < high; j++) for (int i = 0; i < wide * 4; i++)
            card[level][((y + j) * (cardWide >> level) + x) * 4 + i] = org.lwjgl.system.MemoryUtil.memGetByte(from + ((long) (rowsBefore + j) * (wideFrom == 0 ? wide : wideFrom) + pixelsBefore) * 4 + i);
    }
}
JAVA
cat > "$classes/src/GL13.java" <<'JAVA'
package org.lwjgl.opengl;
public class GL13 { public static void glActiveTexture(int which) {} }
JAVA
cat > "$classes/src/GL14.java" <<'JAVA'
package org.lwjgl.opengl;
public class GL14 extends GL11 {
    public static void glBlendFuncSeparate(int a, int b, int c, int d) { from = a; to = b; }
    public static void glBlendEquation(int how) {}
}
JAVA
cat > "$classes/src/AL10.java" <<'JAVA'
package org.lwjgl.openal;
public class AL10 {
    /** What the sound card was last told of a sound, by OpenAL's numbers. */
    public static final java.util.Map<Integer, float[]> TOLD = new java.util.TreeMap<>();
    public static int alGetError() { return 0; }
    public static void alGenSources(int[] all) { java.util.Arrays.fill(all, 1); }
    public static void alSourcei(int which, int what, int to) { TOLD.put(what, new float[] { to }); }
    public static void alSourcef(int which, int what, float to) { TOLD.put(what, new float[] { to }); }
    public static void alSourcefv(int which, int what, float[] to) { TOLD.put(what, to.clone()); }
}
JAVA
cat > "$classes/src/GLFW.java" <<'JAVA'
package org.lwjgl.glfw;
public class GLFW {
    /** The keys held down. */
    public static final java.util.Set<Integer> DOWN = new java.util.HashSet<>();
    public static int glfwGetKey(long window, int key) { return DOWN.contains(key) ? 1 : 0; }
    public static boolean glfwWindowShouldClose(long window) { return false; }
    public static long glfwGetWindowMonitor(long window) { return 0; }
    public static long glfwGetPrimaryMonitor() { return 0; }
    /** A key's own letter, as a keyboard with American letters gives it. */
    public static String glfwGetKeyName(int key, int code) { return key > 32 && key < 97 ? String.valueOf((char) key).toLowerCase() : null; }
    public static void glfwSetWindowTitle(long window, CharSequence title) {}
}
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
    /** Each mesh, the number of the texture it would be drawn with, the colour over the whole of it, the part of the window it is held to, and the two rules it is mixed with what is there by. */
    public static final java.util.List<Object[]> KEPT = new java.util.ArrayList<>();
    /** Who draws it, for whoever wants to know. */
    public static java.util.function.Supplier<Object[]> WHO = () -> new Object[2];
    public static void drawWithShader(MeshData mesh) { Object[] who = WHO.get(); KEPT.add(new Object[] { mesh, com.mojang.blaze3d.systems.RenderSystem.getShaderTexture(0), com.mojang.blaze3d.systems.RenderSystem.getShaderColor().clone(), org.lwjgl.opengl.GL11.only, org.lwjgl.opengl.GL11.mixed ? org.lwjgl.opengl.GL11.from * 1000 + org.lwjgl.opengl.GL11.to : 0, who[0], who[1] }); }
    public static void reset() {}
}
JAVA
javac -d "$classes" -cp "$game/client-named.jar:$game/libs/*" "$classes"/src/*.java
  javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$classes:$game/client-named.jar:$game/libs/*" "$here"/ask/*.java
  touch "$classes/.compiled"
  mv -T "$part" "$classes_cache"
  part=
  find "$cache_root/ask-classes" -mindepth 1 -maxdepth 1 -type d ! -name "$compile_hash" -mtime +2 -exec rm -rf -- {} +
fi
# Java writes game data and logs. Only the compiled classes can be shared.
cp -al "$classes_cache/." "$work/" 2>/dev/null || cp -a "$classes_cache/." "$work/"
classes=$work
flock -u 9
out=$here/../recordings/numbers; mkdir -p "$out"; out=$(cd "$out" && pwd)
# Each Ask file has one entry point. Some also define helpers in the same source.
declare -A by=()
for source in "$here"/ask/Ask*.java; do
  ask=${source##*/Ask}
  main=$(awk '/^(public |final )*class / { for (i=1;i<NF;i++) if ($i=="class") name=$(i+1) }
              /public static void main\(/ { print name }' "$source")
  [[ $main =~ ^[a-zA-Z0-9_]+$ ]] || { echo "Expected one entry point in $source" >&2; exit 1; }
  by[${ask%.java}]=$main
done
if [ "$#" = 0 ]; then set -- "${!by[@]}"; fi
# A hit certifies the files already in this checkout. Never overwrite a recorder's
# changes from another run or trust a missing, partial or damaged set of answers.
inputs=$({
  echo "$compile_hash"
  sha256sum "$game/client.jar" "$game"/*.json
} | sha256sum | cut -d' ' -f1)
for ask in "$@"; do
  main=${by[$ask]:?unknown question family}
  stock_hash=$({
    echo "$inputs"
    case "$ask" in
      Items) sha256sum "$out"/../stock_* ;;
      Movement) sha256sum "$here"/../../tools/dump-movement/*.{java,sh} "$here/../../tools/client-list/list.tsv.gz" ;;
    esac
    if [ -f "$here/ask/Ask$ask.sh" ]; then sha256sum "$here/ask/Ask$ask.sh"; fi
  } | sha256sum | cut -d' ' -f1)
  stamp="$cache_root/ask-stock/$ask-$stock_hash.sha256"
  if [ "$force" = false ] && [ -s "$stamp" ] && (cd "$out" && sha256sum --check --strict --status "$stamp"); then
    echo "$ask: cached ($stock_hash)"
    continue
  fi
  if [ -f "$here/ask/Ask$ask.sh" ]; then source "$here/ask/Ask$ask.sh"; fi
  # AskItems reads the stock scenes from the output directory's parent.
  run_dir=$(mktemp -d "$out/../.ask.XXXXXX")
  (cd "$work" && java -Xmx3g --add-opens java.base/java.lang=ALL-UNNAMED -cp "$classes:$game/client-named.jar:$game/libs/*" "$main" "$run_dir" "$game" "$classes" 2>&1) | grep -v '^WARNING\|^$'
  (cd "$run_dir" && sha256sum -- *.gz) > "$run_dir/outputs"
  mv -f "$run_dir"/*.gz "$out/"
  cp "$run_dir/outputs" "$stamp.$$"
  mv -f "$stamp.$$" "$stamp"
  rm -rf -- "$run_dir"
  run_dir=
done
