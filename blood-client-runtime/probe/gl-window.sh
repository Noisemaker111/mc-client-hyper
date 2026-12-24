#!/bin/sh
# Run probe/GlWindow.java (SdlWindow.java for a client that ships SDL instead of GLFW) on real Java and on the Blood client with the same LWJGL jars; the result lines must match.
# usage: probe/gl-window.sh <blood-client-runtime binary> <client dir with client.jar and libraries/> <JDK home>
# Without $DISPLAY it runs under xvfb-run (software OpenGL).
set -eu
bin=$(realpath "$1") client=$(realpath "$2") jdk=$3 here=$(dirname "$(realpath "$0")") work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
x=""
[ -n "${DISPLAY:-}" ] || x="xvfb-run -a"
cp=$(find "$client/libraries/" -path '*lwjgl*' -name '*.jar' | tr '\n' ':')
mkdir "$work/classes"
case "$cp" in *lwjgl-glfw*) main=GlWindow ;; *) main=SdlWindow ;; esac
"$jdk/bin/javac" -d "$work/classes" -cp "$cp" "$here/$main.java"
"$jdk/bin/jar" cf "$work/glwindow.jar" -C "$work/classes" .
cd "$work"
$x "$jdk/bin/java" -cp "$cp$work/glwindow.jar" $main 2>/dev/null | grep '^R:' > expected || true
$x "$bin" probe --client-dir "$client" --jar "$work/glwindow.jar" --main-class $main --jdk "$jdk" > out 2>&1 || true
sed -n 's/^PACK_BLOCKER .*RuntimeException: \(R:.*\) at pc=[0-9]*)$/\1/p' out > got
if [ -s expected ] && cmp -s expected got; then
    echo "gl-window: match: $(cat got)"
else
    echo "gl-window: MISMATCH"; echo "java:"; cat expected; echo "blood:"; grep -a -A12 '^PACK_' out || tail -20 out
    exit 1
fi
