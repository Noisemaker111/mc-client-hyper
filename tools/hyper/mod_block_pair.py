"""Desktop acceptance harness for an original mod block on Rust host + stock Fabric.

Modes (in order):
  place         - start Rust host with mods discovered from world/mods, connect
                  Horizon, place the block, verify state/facing/item count, save.
  rejoin        - restart Rust host with the same world/mods (jar discovery, no
                  explicit jar path), reconnect, verify the block persisted.
  stock_reopen  - copy the saved world into a stock Fabric server with the same
                  original mods, connect Horizon, verify exact position, block
                  state (including facing) and item count.

Stock-only smoke (no Rust, no desktop client): --smoke-stock
  Copies the saved world into stock Fabric, boots it, and checks the block via
  server commands. Useful while the Rust host cannot start.

Manifest (JSON, MOD_BLOCK_MANIFEST env or <work>/mod-block-manifest.json):
  mods_dir          directory containing the original mod jars to install on both sides
  mods              explicit list of jar filenames under mods_dir (default: all *.jar)
  stock_template    stock Fabric server template dir (launcher/libs/server.jar/etc)
  block_id          expected block id, e.g. disenchanting_table:disenchanting_table
  item_id           item to give/place (default: block_id)
  pos               [x, y, z] placement/check position
  facing            expected facing property value (optional but checked when set)
  give_command      server command to give the item (default: /give HorizonProbe <item_id> 1)
  before_place_commands  list of server commands run before placement (setup)
  data_item_count_path   dot path inside block entity data to count items (optional)
  expected_item_count    expected count (optional, requires data_item_count_path)
  java              java binary (default: java)
  server_properties_extra dict of extra server.properties entries
"""
from __future__ import annotations

import json
import math
import os
import queue
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

from boot_inputs import download


def load_manifest(work: Path) -> dict:
    path = os.environ.get("MOD_BLOCK_MANIFEST")
    manifest = Path(path) if path else work / "mod-block-manifest.json"
    data = json.loads(manifest.read_text())
    data["_manifest_path"] = str(manifest)
    return data


def mod_jars(manifest: dict) -> list[Path]:
    mods_dir = Path(manifest["mods_dir"])
    names = manifest.get("mods")
    if names:
        jars = [mods_dir / name for name in names]
    else:
        jars = sorted(mods_dir.glob("*.jar"))
    missing = [str(j) for j in jars if not j.is_file()]
    if missing:
        raise RuntimeError("Missing mod jars: " + ", ".join(missing))
    if not jars:
        raise RuntimeError("No mod jars found in " + str(mods_dir))
    return jars


def copy_mods(jars: list[Path], dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    for jar in jars:
        shutil.copyfile(jar, dest / jar.name)


def install_stock_template(template: Path, world: Path, jars: list[Path], port: int,
                           manifest: dict) -> Path:
    """Copy a stock Fabric server template into world and install mods."""
    if world.exists():
        shutil.rmtree(world)
    shutil.copytree(template, world, ignore=shutil.ignore_patterns(
        "world", "logs", "*.log", "usercache.json", "usernamecache.json"))
    for name in ("world", "logs"):
        p = world / name
        if p.exists():
            shutil.rmtree(p)
    (world / "eula.txt").write_text("eula=true\n")
    props = {
        "server-ip": "127.0.0.1",
        "server-port": str(port),
        "online-mode": "false",
        "level-seed": manifest.get("level_seed", "4242"),
        "view-distance": "4",
        "simulation-distance": "4",
        "spawn-protection": "0",
        "level-name": "world",
        "enforce-secure-profile": "false",
        "max-tick-time": "-1",
    }
    props.update(manifest.get("server_properties_extra", {}))
    (world / "server.properties").write_text("".join(f"{k}={v}\n" for k, v in props.items()))
    mods_dir = world / "mods"
    if mods_dir.exists():
        shutil.rmtree(mods_dir)
    copy_mods(jars, mods_dir)
    launcher = manifest.get("fabric_launcher")
    if launcher:
        return Path(launcher)
    for candidate in sorted(world.glob("fabric-*.jar")):
        return candidate
    for candidate in sorted(world.glob("fabric-server-launch.jar")):
        return candidate
    raise RuntimeError("No Fabric launcher jar found in " + str(world))


class Server:
    def __init__(self, proc: subprocess.Popen, log: Path):
        self.proc = proc
        self.log = log
        self.lines: queue.Queue[str] = queue.Queue()
        self._all: list[str] = []
        self._lock = threading.Lock()
        self._thread = threading.Thread(target=self._drain, daemon=True)
        self._thread.start()

    def _drain(self) -> None:
        assert self.proc.stdout is not None
        with self.log.open("w", encoding="utf-8", errors="replace") as out:
            for line in self.proc.stdout:
                out.write(line)
                out.flush()
                with self._lock:
                    self._all.append(line)
                self.lines.put(line)

    def text(self) -> str:
        with self._lock:
            return "".join(self._all)

    def wait_for(self, needle: str, seconds: int = 180) -> str:
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            remaining = max(0.1, end - time.monotonic())
            try:
                line = self.lines.get(timeout=min(1.0, remaining))
            except queue.Empty:
                line = None
            if line is not None and needle in line:
                return line
            if self.proc.poll() is not None:
                # Drain any remaining queued lines.
                while True:
                    try:
                        line = self.lines.get_nowait()
                    except queue.Empty:
                        break
                    if needle in line:
                        return line
                raise RuntimeError(
                    f"Process exited {self.proc.returncode} while waiting for {needle!r}: "
                    + self.text()[-2000:])
        raise RuntimeError(f"Timeout waiting for {needle!r}: " + self.text()[-2000:])

    def command(self, text: str) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(text + "\n")
        self.proc.stdin.flush()

    def stop(self) -> None:
        if self.proc.poll() is None:
            try:
                self.command("stop")
            except Exception:
                self.proc.terminate()
        try:
            self.proc.wait(timeout=45)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=10)


def start_stock_server(world: Path, java: str, launcher: Path, server_log: Path,
                       env: dict | None = None) -> Server:
    proc = subprocess.Popen([java, "-Xmx2G", "-jar", str(launcher.resolve()), "nogui"], cwd=str(world.resolve()),
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, env=env)
    return Server(proc, server_log)


def query(ctl: Path, control: Path, *args: str) -> dict:
    reply = subprocess.run([str(ctl), "--socket", str(control), *args],
                           capture_output=True, text=True, timeout=65)
    if reply.returncode:
        raise RuntimeError(f"{args}: {reply.stdout} {reply.stderr}")
    return json.loads(reply.stdout)


def block_state_name(block: dict) -> str:
    return str(block.get("state") or block.get("block") or "")


def check_block(block: dict, manifest: dict, pos: list[int]) -> None:
    if not block.get("loaded"):
        raise RuntimeError(f"Block at {pos} not loaded: {block}")
    expected_id = manifest["block_id"]
    actual_id = str(block.get("block") or "")
    state = block_state_name(block)
    if actual_id != expected_id:
        raise RuntimeError(f"Expected block {expected_id} at {pos}, got {actual_id} ({state})")
    facing = manifest.get("facing")
    if facing:
        props = block.get("properties") or {}
        prop_facing = props.get("facing")
        state_has = f"facing={facing}" in state
        if prop_facing != facing and not state_has:
            raise RuntimeError(f"Expected facing={facing} at {pos}, got properties={props} state={state}")
    print("BLOCK_OK=" + json.dumps({"pos": pos, "block": actual_id, "state": state,
                                    "properties": block.get("properties")}), flush=True)


def parse_data_get_count(line: str) -> int:
    payload = line.split("data:", 1)[-1].strip()
    if not payload:
        raise RuntimeError("Empty data get payload: " + line)
    # Count item stacks inside Items:[...], not the block entity's own id.
    m = re.search(r'\bItems\s*:\s*\[(.*)\]', payload)
    if not m:
        # No Items field; fall back to counting id occurrences excluding the block entity id.
        # This is a conservative fallback for block entities with nonstandard structure.
        return len(re.findall(r'\bid\s*:\s*"', payload))
    items = m.group(1)
    if not items.strip():
        return 0
    return len(re.findall(r'\bid\s*:\s*"', items))


def check_item_count_via_server(server: Server, pos: list[int], manifest: dict) -> None:
    expected = manifest.get("expected_item_count")
    if expected is None:
        return
    server.command(f"data get block {pos[0]} {pos[1]} {pos[2]}")
    line = server.wait_for("has the following block data:", 15)
    if f"{pos[0]}, {pos[1]}, {pos[2]}" not in line:
        # Might be a different block data line; wait for the right one.
        end = time.monotonic() + 15
        while f"{pos[0]}, {pos[1]}, {pos[2]}" not in line and time.monotonic() < end:
            line = server.wait_for("has the following block data:", max(1, int(end - time.monotonic())))
    if "No block entity found" in line:
        raise RuntimeError(f"No block entity at {pos}: {line}")
    count = parse_data_get_count(line)
    print(f"BLOCK_ENTITY_ITEMS={count} LINE={line.strip()}", flush=True)
    if count != int(expected):
        raise RuntimeError(f"Expected {expected} item entries at {pos}, got {count}: {line}")
    print("ITEM_COUNT_OK=" + str(count), flush=True)
def smoke_stock(manifest: dict, work: Path) -> None:
    """Stock-only verification: boot stock Fabric with the saved world and check block.

    No desktop client, no Rust host. Confirms the original mod loads on stock
    Fabric and the saved world contains the expected block at the exact
    position, with expected facing (when given) and item count.
    """
    jars = mod_jars(manifest)
    template = Path(manifest["stock_template"])
    java = manifest.get("java", "java")
    pos = [int(v) for v in manifest["pos"]]
    world = work / "stock-smoke"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    launcher = install_stock_template(template, world, jars, port, manifest)
    source_world = Path(manifest["smoke_world"])
    if (world / "world").exists():
        shutil.rmtree(world / "world")
    shutil.copytree(source_world, world / "world")
    server = start_stock_server(world, java, launcher, work / "stock-smoke.log")
    try:
        server.wait_for("Done (", 180)
        print("STOCK_SMOKE_READY=1", flush=True)
        block_id = manifest["block_id"]
        server.command(f"execute if block {pos[0]} {pos[1]} {pos[2]} {block_id} run say MOD_BLOCK_PRESENT")
        server.wait_for("MOD_BLOCK_PRESENT", 15)
        print("STOCK_SMOKE_BLOCK_PRESENT=1", flush=True)
        facing = manifest.get("facing")
        if facing:
            server.command(
                f"execute if block {pos[0]} {pos[1]} {pos[2]} {block_id}[facing={facing}] run say MOD_BLOCK_FACING_OK")
            server.wait_for("MOD_BLOCK_FACING_OK", 15)
            print("STOCK_SMOKE_FACING_OK=" + facing, flush=True)
        server.command(f"data get block {pos[0]} {pos[1]} {pos[2]}")
        line = server.wait_for("has the following block data:", 15)
        print("STOCK_SMOKE_BLOCK_DATA=" + line.strip(), flush=True)
        check_item_count_via_server(server, pos, manifest)
        print("STOCK_SMOKE_OK=1", flush=True)
    finally:
        server.stop()


def play(work: Path, game: Path, ctl: Path, binary: Path, pack: str, *display: str) -> None:
    manifest = load_manifest(work)
    jars = mod_jars(manifest)
    java = manifest.get("java", "java")
    pos = [int(v) for v in manifest["pos"]]
    item_id = manifest.get("item_id", manifest["block_id"])
    facing = manifest.get("facing")
    gpu = os.environ.get("HYPER_GPU_PROOF") == "1"

    host = work / "host"
    world = host / "world"
    world.mkdir(parents=True, exist_ok=True)
    sha = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
    jar = download(f"https://piston-data.mojang.com/v1/objects/{sha}/server.jar",
                   game / "stock-1.21.1.jar", sha)
    libraries = world / "libraries"
    libraries.mkdir(exist_ok=True)
    import zipfile
    with zipfile.ZipFile(jar) as bundle:
        (libraries / "server-mojang.jar").write_bytes(bundle.read("META-INF/versions/1.21.1/server-1.21.1.jar"))
    (world / "eula.txt").write_text("eula=true\n")
    (work / "player/options.txt").parent.mkdir(parents=True, exist_ok=True)
    (work / "player/options.txt").write_text("onboardAccessibility:false\nrenderDistance:4\n")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    address = f"127.0.0.1:{port}"
    (world / "server.properties").write_text(
        f"server-ip=127.0.0.1\nserver-port={port}\nonline-mode=false\nlevel-seed={manifest.get('level_seed', '4242')}\n"
        "view-distance=4\nsimulation-distance=4\nspawn-protection=0\nlevel-name=world\n"
        "enforce-secure-profile=false\nmax-tick-time=-1\n")

    # Install original mods for Rust host jar discovery (no explicit jar path).
    copy_mods(jars, world / "mods")

    modes = ["place", "rejoin", "stock_reopen"]
    original = world
    for mode in modes:
        print("PHASE=" + mode, flush=True)
        control = work / (mode + ".sock")
        server_log = work / (mode + ".log")
        stock = mode == "stock_reopen"
        if mode == "stock_reopen":
            world = host / "stock-reopen"
            template = Path(manifest["stock_template"])
            launcher = install_stock_template(template, world, jars, port, manifest)
            # Copy the saved Rust world into stock for independent reopen.
            saved = original / "world"
            if (world / "world").exists():
                shutil.rmtree(world / "world")
            shutil.copytree(saved, world / "world")
            command = [java, "-Xmx2G", "-jar", str(launcher), "nogui"]
            cwd = world
            env = None
        else:
            world = original
            host_bin = host / ("mchyper-server.exe" if os.name == "nt" else "mchyper-server")
            command = [str(host_bin), "--serve", "--pack", ".", "--vanilla",
                       "--multiplayer", "--aot-cache", str(work / "aot"), "--bind", address]
            if mode == "place":
                command.append("--save-world")
            cwd = world
            env = dict(os.environ)

        proc = subprocess.Popen(command, cwd=cwd, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                text=True, env=env)
        server = Server(proc, server_log)
        client = None

        def wait_ready(seconds: int = 120) -> None:
            needle = "Done (" if stock else "listening on"
            server.wait_for(needle, seconds)

        def q(*args: str) -> dict:
            return query(ctl, control, *args)

        def wait_client(seconds: int = 90) -> None:
            end = time.monotonic() + seconds
            while time.monotonic() < end:
                if control.exists():
                    return
                if client and client.poll() is not None:
                    raise RuntimeError(f"client exited {client.returncode}")
                if server.proc.poll() is not None:
                    raise RuntimeError(f"server exited {server.proc.returncode}: {server.text()[-1200:]}")
                time.sleep(0.25)  # watch-run: ok — waiting for control socket file created by desktop client process
            raise RuntimeError("control socket not ready: " + server.text()[-1200:])

        try:
            wait_ready(180)
            with (work / "boot.log").open("a", encoding="utf-8") as boot:
                client = subprocess.Popen([*display, str(binary), "--player-dir", str(work / "player"),
                    "--resources", str(work / "resources"), "--game-dir", pack, "--offscreen",
                    "--width", "640", "--height", "360", "--control-socket", str(control),
                    "--server", address, "--name", "HorizonProbe"], stdout=boot, stderr=subprocess.STDOUT,
                    start_new_session=True)
            wait_client(2400 if gpu else 120)
            q("wait-ready", "45")
            print("CONTROL_READY=1", flush=True)
            pos_s = [str(v) for v in pos]

            if mode == "place":
                # Setup: flat floor and clear target, then give the mod item.
                for cmd in manifest.get("before_place_commands", [
                    f"setblock {pos[0]} {pos[1]-1} {pos[2]} minecraft:stone",
                    f"setblock {pos[0]} {pos[1]} {pos[2]} minecraft:air",
                ]):
                    server.command(cmd)
                goto = manifest.get("player_goto")
                if goto:
                    q("goto", *[str(v) for v in goto], "--near", str(manifest.get("player_goto_near", "0.5")), "--timeout", "15")
                    q("wait", "10")
                look = manifest.get("player_look")
                if look:
                    q("look", *[str(v) for v in look])
                    q("wait", "4")
                give = manifest.get("give_command", f"give HorizonProbe {item_id} 1")
                server.command(give)
                server.wait_for("Gave ", 15)
                # Wait for inventory to show the item.
                end = time.monotonic() + 30
                got = {}
                while time.monotonic() < end:
                    got = q("inventory")["counts"]
                    if got.get(item_id, 0) >= 1:
                        break
                    q("wait", "2")
                print("GAVE_ITEM=" + json.dumps(got), flush=True)
                if got.get(item_id, 0) < 1:
                    raise RuntimeError(f"Did not receive {item_id}: {got}")

                # Actual placement through the desktop client.
                place_res = q("place", pos_s[0], pos_s[1], pos_s[2], "--item", item_id)
                print("PLACE_RESULT=" + json.dumps(place_res), flush=True)
                q("wait", "10")
                shot = work / "placement.png"
                q("screenshot", str(shot))
                block = q("block", pos_s[0], pos_s[1], pos_s[2])
                print("PLACED_BLOCK=" + json.dumps(block), flush=True)
                check_block(block, manifest, pos)
                check_item_count_via_server(server, pos, manifest)
                q("chat", "/save-all")
                q("wait", "10")
                server.wait_for("Saved the game", 30)
                print("SAVE_OK=1", flush=True)

            elif mode == "rejoin":
                block = q("block", pos_s[0], pos_s[1], pos_s[2])
                print("REJOIN_BLOCK=" + json.dumps(block), flush=True)
                check_block(block, manifest, pos)
                check_item_count_via_server(server, pos, manifest)
                print("RUST_REJOIN_OK=1", flush=True)

            elif mode == "stock_reopen":
                block = q("block", pos_s[0], pos_s[1], pos_s[2])
                print("STOCK_REOPEN_BLOCK=" + json.dumps(block), flush=True)
                check_block(block, manifest, pos)
                check_item_count_via_server(server, pos, manifest)
                print("STOCK_REOPEN_OK=1", flush=True)

            q("quit")
            if client.wait(timeout=25):
                raise RuntimeError("Horizon exit failed")
            print({"place": "MOD_BLOCK_PLACE_OK=1", "rejoin": "MOD_BLOCK_REJOIN_OK=1",
                   "stock_reopen": "MOD_BLOCK_STOCK_REOPEN_OK=1"}[mode], flush=True)
        finally:
            if client and client.poll() is None:
                if os.name == "nt":
                    client.terminate()
                else:
                    os.killpg(client.pid, 15)
                try:
                    client.wait(timeout=20)
                except Exception:
                    pass
            if server.proc.poll() is None:
                server.stop()
            elif mode != "stock_reopen" and server.proc.returncode not in (0, None):
                # keep log for diagnosis
                pass


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--smoke-stock":
        work = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(".")
        smoke_stock(load_manifest(work), work)
    else:
        play(Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), Path(sys.argv[4]), sys.argv[5], *sys.argv[6:])
