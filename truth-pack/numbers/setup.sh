#!/usr/bin/env bash
# Java and vanilla 1.21.1 with its real names, for asking vanilla's own code (truth-pack/numbers/ask.sh). One command on a
# fresh Linux box; everything lands outside Git in ~/.mmt/game/1.21.1, and a second run only checks it is there.
set -euo pipefail
game=${MC_GAME:-$HOME/.mmt/game/1.21.1}
mkdir -p "$game/libs"
get() { # url file sha1
  [ -f "$2" ] || { curl -fsSL --retry 6 --retry-all-errors "$1" -o "$2.part"; echo "$3  $2.part" | sha1sum -c --quiet; mv "$2.part" "$2"; }
}

if ! { command -v javac >/dev/null && [ "$(javac -version 2>&1 | grep -o '[0-9]*' | head -1)" -ge 21 ]; } && [ ! -x "$game/jdk/bin/javac" ]; then
  mkdir -p "$game/jdk"
  arch=$(uname -m | sed 's/x86_64/x64/')
  curl -fsSL --retry 6 --retry-all-errors "https://api.adoptium.net/v3/binary/latest/21/ga/linux/$arch/jdk/hotspot/normal/eclipse" | tar xz -C "$game/jdk" --strip-components=1
fi
[ -x "$game/jdk/bin/javac" ] && PATH="$game/jdk/bin:$PATH"

get https://piston-meta.mojang.com/v1/packages/467f556e32880aa59b8eb2d209e83d96202cf94a/1.21.1.json "$game/version.json" 467f556e32880aa59b8eb2d209e83d96202cf94a
get https://piston-data.mojang.com/v1/objects/30c73b1c5da787909b2f73340419fdf13b9def88/client.jar "$game/client.jar" 30c73b1c5da787909b2f73340419fdf13b9def88
get https://piston-data.mojang.com/v1/objects/2244b6f072256667bcd9a73df124d6c58de77992/client.txt "$game/client.txt" 2244b6f072256667bcd9a73df124d6c58de77992
# Which sounds there are, and the names of all the game's files that are not in its jar.
get https://piston-meta.mojang.com/v1/packages/c1feca4b523888876f22164a64feb377e463085f/17.json "$game/assets.json" c1feca4b523888876f22164a64feb377e463085f
get https://resources.download.minecraft.net/09/09eab141cce7550f9a74c65db0e9abbb342cf50f "$game/sounds.json" 09eab141cce7550f9a74c65db0e9abbb342cf50f
python3 -I - "$game/version.json" <<'P' | while read -r url file sha; do get "$url" "$game/libs/$file" "$sha"; done
import json, sys
for lib in json.load(open(sys.argv[1]))["libraries"]:
    art = lib["downloads"].get("artifact")
    rules = lib.get("rules")
    if art and (not rules or any(r.get("os", {}).get("name") == "linux" for r in rules)) and "aarch_64" not in lib["name"]:
        print(art["url"], art["path"].rsplit("/", 1)[1], art["sha1"])
P
if [ ! -f "$game/client-named.jar" ]; then
  get https://maven.neoforged.net/releases/net/neoforged/AutoRenamingTool/2.0.4/AutoRenamingTool-2.0.4-all.jar "$game/rename.jar" "$(curl -fsSL https://maven.neoforged.net/releases/net/neoforged/AutoRenamingTool/2.0.4/AutoRenamingTool-2.0.4-all.jar.sha1)"
  java -jar "$game/rename.jar" --input "$game/client.jar" --output "$game/named.part.jar" --map "$game/client.txt" --reverse > "$game/rename.log" 2>&1 || { tail -20 "$game/rename.log"; exit 1; }
  python3 -I - "$game/named.part.jar" "$game/named.part2.jar" <<'P' # renamed classes no longer match the jar's signature
import sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as old, zipfile.ZipFile(sys.argv[2], "w", zipfile.ZIP_DEFLATED, compresslevel=1) as new:
    for item in old.infolist():
        if not item.filename.startswith("META-INF/"): new.writestr(item, old.read(item))
P
  rm "$game/named.part.jar"
  mv "$game/named.part2.jar" "$game/client-named.jar"
fi
echo "vanilla 1.21.1 is ready in $game"
