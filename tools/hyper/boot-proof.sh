# Sourced by the disposable Compute proof, with WORK, PACK, BIN and CTL set.
GAME="$HOME/.cache/mc-client-hyper/boot-inputs"
export HORIZON_HOME="$HH" HORIZON_HYPER_CACHE="$CACHE"
if [ "$PAIR" = 1 ]; then source tools/hyper/build-pair.sh; fi
java -version
javac -version
python3 tools/hyper/boot_inputs.py inputs "$GAME" &&
  "$CARGO_TARGET_DIR/debug/horizon-prepare" --prepare --minecraft-dir "$GAME" --server-jar "$GAME/server.jar" --output "$WORK/resources" >"$WORK/prepare.log" 2>&1
ready=$?
echo "PREPARE_EXIT=$ready"
tail -n 12 "$WORK/prepare.log"
if [ "$ready" = 0 ]; then
  mkdir -p "$WORK/player"
  display=()
  if [ -z "$DISPLAY" ] && [ -z "$WAYLAND_DISPLAY" ]; then
    if command -v xvfb-run >/dev/null && command -v xauth >/dev/null; then
      display=(xvfb-run -a)
    else
      echo "No Xvfb wrapper available"
      command -v Xvfb || true
      ls /usr/share/vulkan/icd.d || true
      apt-cache policy xvfb xauth mesa-vulkan-drivers | head -24
    fi
  fi
  if [ "$PAIR" = 1 ]; then
    python3 tools/hyper/pair_play.py "$WORK" "$GAME" "$CTL" "$BIN" "$PACK" "${display[@]}"
  elif [ "$STOCK_PLAY" = 1 ]; then
    if [ "$FABRIC_REFERENCE" = 1 ]; then
      # 0.16.7's ASM cannot read Java 25 JDK classes during resource-loader mixins.
      jre=zulu21.54.201-ca-jre21.0.13.1-linux_x64
      curl -fsSL --retry 2 "https://cdn.azul.com/zulu/bin/$jre.tar.gz" -o "$WORK/java.tar.gz" &&
        echo "f38eaca721b30cf779c745999b8320aa4ac5660c261a6b87bd7b953d1b59f63b  $WORK/java.tar.gz" | sha256sum -c - &&
        tar -xzf "$WORK/java.tar.gz" -C "$WORK" || exit 1
      export PATH="$WORK/$jre/bin:$PATH"
      java -version
    fi
    python3 tools/hyper/stock_play.py "$WORK" "$GAME" "$CTL" "$BIN" "$PACK" "${display[@]}"
  else
  timeout 90 "${display[@]}" "$BIN" --player-dir "$WORK/player" --name HorizonProbe --resources "$WORK/resources" --game-dir "$PACK" --offscreen --control --control-socket "$WORK/game.sock" >"$WORK/boot.log" 2>&1 &
  pid=$!
  while kill -0 "$pid" 2>/dev/null; do
    if [ -S "$WORK/game.sock" ] && "$CTL" --socket "$WORK/game.sock" state >"$WORK/state" 2>&1; then
      echo CONTROL_READY=1
      head -c 800 "$WORK/state"
      echo
      "$CTL" --socket "$WORK/game.sock" quit
      break
    fi
    sleep 1 # watch-run: ok (waiting for the isolated control socket)
  done
  wait "$pid"
  fi
else
  echo "Preparation failed" >"$WORK/boot.log"
  false
fi
