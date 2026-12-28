#!/usr/bin/env bash
# Builds vanilla's client for the step runner into the folder given: the same stand-ins for a screen and a sound card
# that the recorded questions are asked with, the classes that furnish a windowless client, and `Drive`.
#   bash tools/playable/vanilla/build.sh <classes-dir>
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
numbers=$here/../../../truth-pack/numbers
bash "$numbers/setup.sh" >/dev/null
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"
classes=$1
rm -rf "$classes"; mkdir -p "$classes/src"
awk -v to="$classes/src/" '/^cat > "\$classes\/src\//{f=$3; sub(/.*src\//,"",f); sub(/".*/,"",f); on=1; next} on&&/^JAVA$/{on=0} on{print > (to f)}' "$numbers/ask.sh"
# A game that ticks also asks the time of it.
sed -i 's|public class GLFW {|&\n    public static double glfwGetTime() { return System.nanoTime() / 1e9; }|' "$classes/src/GLFW.java"
sed -i 's|public class GL11 {|&\n    public static int glGetInteger(int what) { return 16384; }\n    public static int glGetTexLevelParameteri(int a, int b, int c) { return 16384; }|' "$classes/src/GL11.java"
cp="$game/client-named.jar:$game/libs/*"
javac -nowarn -Xlint:none -d "$classes" -cp "$cp" "$classes"/src/*.java
javac -nowarn -Xlint:none -XDenableSunApiLintControl -d "$classes" -cp "$classes:$cp" "$numbers"/ask/*.java "$here"/*.java 2>&1 | grep -v '^Note:\|Unsafe\|^ *\^\|^import\|static final\|Field f\|warnings$' || true
test -f "$classes/Drive.class"
