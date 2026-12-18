"""Play through Horizon controls against an isolated, loopback-only stock server."""
import json
import os
from pathlib import Path
import queue
import socket
import subprocess
import sys
import threading
import time

from boot_inputs import download


def run(work, game, ctl, binary, pack, *display, removed=False):
    server = work / ("removed" if removed else "stock")
    server.mkdir()
    sha = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
    jar = download(f"https://piston-data.mojang.com/v1/objects/{sha}/server.jar",
                   game / "stock-1.21.1.jar", sha)
    fabric = os.environ.get("FABRIC_REFERENCE") == "1"
    if fabric:
        from fabric_reference import install
        jar = install(server, game, jar, None if removed else Path(pack) / "mods/hyperprobe.jar")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    (server / "eula.txt").write_text("eula=true\n")
    (server / "server.properties").write_text(
        f"server-ip=127.0.0.1\nserver-port={port}\nonline-mode=false\nlevel-seed=4242\n"
        "view-distance=4\nsimulation-distance=4\nspawn-protection=0\n")
    stock = subprocess.Popen(["java", "-Xmx2G", "-jar", str(jar), "nogui"], cwd=server,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True)
    lines = queue.Queue()

    def drain():
        with (work / "stock.log").open("w") as log:
            for line in stock.stdout:
                log.write(line)
                if any(token in line for token in ("ERROR", "Exception", "Loaded ", "resource-loader", "Failed to")):
                    print("REFERENCE=" + line.strip(), flush=True)
                lines.put(line)

    threading.Thread(target=drain, daemon=True).start()

    def expect(message, seconds=30):
        end = time.monotonic() + seconds
        while stock.poll() is None and time.monotonic() < end:
            try:
                line = lines.get(timeout=1)
            except queue.Empty:
                continue
            if message in line:
                print(line.strip(), flush=True)
                return line
        raise RuntimeError("Stock did not confirm " + message)

    def command(text):
        stock.stdin.write(text + "\n")
        stock.stdin.flush()

    control = work / ("removed.sock" if removed else "game.sock")

    def query(*args):
        response = subprocess.run([ctl, "--socket", str(control), *args], capture_output=True,
                                  text=True, timeout=65)
        if response.returncode:
            raise RuntimeError(f"{args}: {response.stdout} {response.stderr}")
        return json.loads(response.stdout)

    client = None
    try:
        if fabric:
            expect("Fabric Loader 0.16.7", 90)
            if not removed:
                expect("hyperprobe 1.0.0")
        expect("Done (", 100)
        with (work / "boot.log").open("w") as boot:
            client = subprocess.Popen([*display, binary, "-Xmx2G", "-cp", "client.jar",
                "net.minecraft.client.main.Main", "--version", "1.21.1", "--accessToken", "0",
                "--resources", str(work / "resources"), "--gameDir", pack, "--offscreen",
                "--width", "640", "--height", "360", "--control-socket", str(control),
                "--quickPlayMultiplayer", f"127.0.0.1:{port}", "--username", "HorizonProbe"], stdout=boot,
                stderr=subprocess.STDOUT, start_new_session=True)
            expect("HorizonProbe joined the game", 100)
            query("wait-ready", "45")
            print("CONTROL_READY=1", flush=True)
            for action in ["fill -2 89 -2 2 89 4 minecraft:stone",
                           "fill -2 90 -2 2 94 4 minecraft:air",
                           "setblock 0 91 3 minecraft:stone", "tp HorizonProbe 0.5 90 0.5 0 0",
                           "give HorizonProbe minecraft:oak_log 1"]:
                command(action)
            expect("Gave 1")
            for _ in range(20):
                inv = query("inventory")
                if inv["counts"].get("minecraft:oak_log") == 1:
                    break
                query("wait", "2")
            else:
                raise RuntimeError("No log received: " + str(inv["counts"]))
            print("STOCK_INVENTORY=1", flush=True)
            query("open-inventory")
            for slot in ("0", "100", "200", "0"):
                print("click", slot, query("click-slot", slot), flush=True)
                query("wait", "4")
                print("counts", query("inventory")["counts"], flush=True)
            query("close")
            command("data get entity HorizonProbe Inventory")
            result = expect("HorizonProbe has the following entity data")
            if "oak_planks" not in result or "count: 4" not in result:
                raise RuntimeError("Stock rejected crafting")
            print("STOCK_CRAFT=1", flush=True)
            print(query("place", "0", "91", "2", "--item", "oak_planks"), flush=True)
            command("execute if block 0 91 2 minecraft:oak_planks run say placement-confirmed")
            expect("[Server] placement-confirmed")
            command("data get entity HorizonProbe Inventory")
            result = expect("HorizonProbe has the following entity data")
            if "oak_planks" not in result or "count: 3" not in result:
                raise RuntimeError("Stock inventory mismatch")
            print("STOCK_PLACE=1", flush=True)
            if fabric:
                command("recipe give HorizonProbe hyperprobe:diagonal")
                command("say registration-complete")
                registration = []
                while True:
                    line = lines.get(timeout=15)
                    if "[Server] registration-complete" in line:
                        break
                    registration.append(line.strip())
                print("REGISTRATION=" + json.dumps(registration), flush=True)
                unlocked = any("Unlocked 1 recipes for HorizonProbe" in line for line in registration)
                if unlocked == removed or (removed and not any("hyperprobe:diagonal" in line for line in registration)):
                    raise RuntimeError("Unexpected Fabric recipe registration")
                query("open-inventory")
                for action in [("0",), ("100", "right"), ("103", "right"), ("0",)]:
                    query("click-slot", *action)
                    query("wait", "5")
                slots = {s["slot"]: s for s in query("screen")["slots"]}
                print("GRID=" + json.dumps([slots[i] for i in (100, 103, 200)]), flush=True)
                if any(slots[i]["item"] != "minecraft:oak_planks" or slots[i]["count"] != 1 for i in (100, 103)):
                    raise RuntimeError("Invalid Fabric control grid")
                if slots[200]["item"] != (None if removed else "minecraft:diamond"):
                    raise RuntimeError("Fabric recipe missing")
                if removed:
                    query("close")
                    query("wait", "6")
                    if query("inventory")["counts"] != {"minecraft:oak_planks": 3}:
                        raise RuntimeError("Fabric failed to return ingredients")
                    print("FABRIC_REMOVED=1", flush=True)
                else:
                    query("click-slot", "200")
                    query("wait", "5")
                    query("click-slot", "1")
                    query("close")
                    query("wait", "6")
                    command("data get entity HorizonProbe Inventory")
                    inv = expect("HorizonProbe has the following entity data")
                    if "minecraft:diamond" not in inv or "minecraft:oak_planks" not in inv:
                        raise RuntimeError("Fabric did not accept result")
                    print("FABRIC_RECIPE=1", flush=True)
                    from sugar import sugar
                    sugar(query)
                    command("data get entity HorizonProbe Inventory")
                    result = expect("HorizonProbe has the following entity data")
                    if not all(token in result for token in ("count: 6", "minecraft:sugar", "count: 2", "minecraft:glass_bottle")):
                        raise RuntimeError("Fabric rejected sugar inventory")
            query("quit")
            if client.wait(timeout=20):
                raise RuntimeError("Game failed on shutdown")
    finally:
        if client and client.poll() is None:
            os.killpg(client.pid, 15)
            client.wait(timeout=15)
        if stock.poll() is None:
            command("stop")
            stock.wait(timeout=40)


if __name__ == "__main__":
    run(Path(sys.argv[1]), Path(sys.argv[2]), *sys.argv[3:])
    if os.environ.get("FABRIC_REFERENCE") == "1":
        run(Path(sys.argv[1]), Path(sys.argv[2]), *sys.argv[3:], removed=True)
