"""Desktop client, Rust host, Rust restart and independent stock reopen."""
import base64
import json
import math
from pathlib import Path
import os
import shutil
import socket
import subprocess
import sys
import time
import zipfile

from boot_inputs import download


def check_direct_sync(log):
    """The desktop reader must send its offer before the server's pong barrier."""
    events = (
        "config_custom_payload channel=minecraft:register len=27 ",
        "recv phase=AwaitKnownPacks id=0x05 len=4 ",
        "config_custom_payload channel=fabric:registry/sync/complete len=0 ",
        "phase AwaitKnownPacks -> AwaitFinishAck ",
        "phase AwaitFinishAck -> Play ",
    )
    trace = log.read_text()
    offset = 0
    for event in events:
        found = trace.find(event, offset)
        if found < 0:
            raise RuntimeError(f"Missing or out-of-order event in {log.name}: {event}")
        offset = found + len(event)


def play(work, game, ctl, binary, pack, *display):
    gpu = os.environ.get("HYPER_GPU_PROOF") == "1"
    host = work / "host"
    world = host / "stock"
    sha = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
    jar = download(f"https://piston-data.mojang.com/v1/objects/{sha}/server.jar",
                   game / "stock-1.21.1.jar", sha)
    libraries = world / "libraries"
    libraries.mkdir()
    with zipfile.ZipFile(jar) as bundle:
        (libraries / "server-mojang.jar").write_bytes(bundle.read("META-INF/versions/1.21.1/server-1.21.1.jar"))
    (world / "eula.txt").write_text("eula=true\n")
    (work / "player/options.txt").write_text("onboardAccessibility:false\nrenderDistance:4\n")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    address = f"127.0.0.1:{port}"
    (world / "server.properties").write_text(
        f"server-ip=127.0.0.1\nserver-port={port}\nonline-mode=false\nlevel-seed=4242\n"
        "view-distance=4\nsimulation-distance=4\nspawn-protection=0\nlevel-name=world\n"
        "enforce-secure-profile=false\n")
    modes = ["craft", "rejoin", "rollback"]
    if os.environ.get("RECIPE_PROBE") == "1":
        modes[2:2] = ["recipe", "removed"]
    placeable = (host / "placeable.jar").is_file()
    provider = host / ("placeable.jar" if placeable else "provider.jar")
    if provider.is_file() and "recipe" in modes:
        modes.insert(modes.index("recipe") + 1, "item_rejoin")
        if placeable:
            modes.insert(modes.index("item_rejoin") + 1, "fabric_reopen")
    original = world
    for mode in modes:
        world = original
        if mode == "item_rejoin":
            world = host / "recipe"
        if mode in ("recipe", "removed"):
            world = host / mode
            shutil.copytree(original, world)
            if mode == "recipe":
                (world / "mods").mkdir(exist_ok=True)
                shutil.copyfile(Path(pack) / "mods/hyperprobe.jar", world / "mods/hyperprobe.jar")
        print("PHASE=" + mode, flush=True)
        control = work / (mode + ".sock")
        server_log = work / (mode + ".log")
        vanilla = mode == "rollback"
        stock = vanilla or mode == "fabric_reopen"
        launch = jar
        java = "java"
        if mode == "fabric_reopen":
            from fabric_reference import install
            world = host / mode
            world.mkdir()
            for name in ("eula.txt", "server.properties"):
                shutil.copyfile(original / name, world / name)
            shutil.copytree(host / "recipe/world", world / "world")
            launch = install(world, game, jar, Path(pack) / "mods/hyperprobe.jar",
                             registry_api=Path.home() / ".mmt/mappings/fabric-api-0.116.18+1.21.1.jar")
            shutil.copyfile(provider, world / "mods/registered.jar")
            java = os.environ.get("FABRIC_JAVA", "java")
        command = ([java, "-Xmx2G", "-jar", str(launch), "nogui"] if stock else
                   [str(host / ("mchyper-server.exe" if os.name == "nt" else "mchyper-server")), "--serve", "--pack", ".", "--vanilla",
                    "--multiplayer", "--aot-cache", str(work / "aot"), "--bind", address] + (["--save-world"] if mode == "craft" else []))
        registered = provider.is_file() and mode in ("recipe", "item_rejoin", "removed")
        if registered and mode == "recipe":
            # Use the same ordinary server folder on both launches. Never
            # supply a jar path to the host, including on the warm restart.
            shutil.copyfile(provider, world / "mods" / "registered.jar")
            command.append("--save-world")
        with server_log.open("w") as stream:
            server = subprocess.Popen(command, cwd=world, stdin=subprocess.PIPE,
                                      env=dict(os.environ, MCHYPER_TRACE_WIRE="1") if registered else None,
                                      stdout=stream, stderr=subprocess.STDOUT, text=True)
        client = None

        def wait_for(test, seconds=90):
            end = time.monotonic() + seconds
            heartbeat = time.monotonic() + 60
            while server.poll() is None and time.monotonic() < end:
                if gpu and client and time.monotonic() >= heartbeat:
                    print(f"STARTUP phase={mode} pid={client.pid} remaining={int(end-time.monotonic())}s", flush=True)
                    heartbeat = time.monotonic() + 60
                if client and client.poll() is not None:
                    break
                if test():
                    return
                time.sleep(.25)
            if client and (work / "boot.log").is_file():
                print((work / "boot.log").read_text(errors="replace")[-1200:], flush=True)
            reason = f"deadline {seconds}s"
            if server.poll() is not None:
                reason = f"server exited {server.returncode}"
            elif client and client.poll() is not None:
                reason = f"client exited {client.returncode}"
            raise RuntimeError(f"{mode} {reason}: " + server_log.read_text()[-1200:])

        def query(*args):
            reply = subprocess.run([ctl, "--socket", str(control), *args], capture_output=True,
                                   text=True, timeout=65)
            if reply.returncode:
                raise RuntimeError(f"{args}: {reply.stdout} {reply.stderr}")
            return json.loads(reply.stdout)

        try:
            wait_for(lambda: ("Done (" if stock else "listening on") in server_log.read_text())
            with (work / "boot.log").open("a") as log:
                client = subprocess.Popen([*display, binary, "--player-dir", str(work / "player"),
                    "--resources", str(work / "resources"), "--game-dir", pack, "--offscreen",
                    "--width", "640", "--height", "360", "--control-socket", str(control),
                    "--server", address, "--name", "HorizonProbe"], stdout=log, stderr=subprocess.STDOUT,
                    start_new_session=True)
            wait_for(control.exists, 2400 if gpu else 90)
            query("wait-ready", "45")
            print("CONTROL_READY=1", flush=True)
            if gpu:
                renderer = query("status")["renderer"]
                print("RENDERER=" + json.dumps(renderer), flush=True)
                if renderer["device_type"] not in ("integrated", "discrete"):
                    raise RuntimeError("A physical graphics adapter is required")
                (work / (mode + "-renderer.json")).write_text(json.dumps(renderer))
            position = query("state")["player"]["position"]
            print("POSITION=" + json.dumps(position), flush=True)
            if mode == "craft":
                if math.dist(position, [.5, 90, .5]) > .05:
                    raise RuntimeError("Unexpected starting position")
                query("goto", "1.5", "90", "0.5", "--near", "0.3", "--timeout", "15")
                query("wait", "12")
                moved = query("state")["player"]["position"]
                print("MOVED=" + json.dumps(moved), flush=True)
                if math.dist(moved, [1.5, 90, .5]) > .5 or math.dist(moved, position) < .5:
                    raise RuntimeError("Walk failed")
            elif math.dist(moved, position) > .05:
                raise RuntimeError("Position diverged after restart")
            counts = query("inventory")["counts"]
            print("counts", counts, flush=True)
            if mode == "craft":
                if counts != {"minecraft:oak_log": 1}:
                    raise RuntimeError("Invalid initial inventory")
                print("RUST_INVENTORY=1", flush=True)
                query("open-inventory")
                for slot in ("0", "100", "200", "0"):
                    print("click", slot, query("click-slot", slot), flush=True)
                    query("wait", "4")
                    print("counts", query("inventory")["counts"], flush=True)
                query("close")
                query("wait", "5")
                if query("inventory")["counts"] != {"minecraft:oak_planks": 4}:
                    raise RuntimeError("Crafting diverged")
                print("RUST_CRAFT=1", flush=True)
                if gpu:
                    query("screenshot", str(work / "before.png"))
                print(query("place", "0", "91", "2", "--item", "oak_planks"), flush=True)
                query("wait", "5")
                frame = work / "placement.png"
                query("screenshot", str(frame))
                wait_for(lambda: frame.exists() and frame.stat().st_size > 1000)
                if not gpu:
                    print("FRAME=" + base64.b64encode(frame.read_bytes()).decode(), flush=True)
                print("PLACEMENT_STATE=", query("block", "0", "91", "2"), query("inventory")["counts"], flush=True)
                print("SAVE_COMMAND=", query("chat", "/save-all"), flush=True)
                query("wait", "10")
                print("SAVE_REPLY=", query("chat-log"), flush=True)
                wait_for(lambda: any("saved chunks=1 blocks=1" in line
                                     for line in query("chat-log")["chat"]), 15)
            block = query("block", "0", "91", "2")
            print("BLOCK=" + json.dumps(block), flush=True)
            expected = {"minecraft:oak_planks": 3}
            if mode in ("item_rejoin", "fabric_reopen"):
                expected = saved_items
                if mode == "item_rejoin":
                    check_direct_sync(server_log)
                if (world / "mods" / "registered.jar").read_bytes() != provider.read_bytes():
                    raise RuntimeError("The installed server provider changed across restart")
            if (not block["loaded"] or block["block"] != "minecraft:oak_planks"
                    or query("inventory")["counts"] != expected):
                raise RuntimeError("Block or inventory mismatch at " + mode)
            if placeable and mode in ("item_rejoin", "fabric_reopen"):
                restored = query("block", "1", "91", "2")
                print("RESTORED_BLOCK=", restored, flush=True)
                if not restored["loaded"] or restored["block"] != "probe:switch":
                    raise RuntimeError("Registered block lost across " + mode)
                query("screenshot", str(work / (mode + ".png")))
                if mode == "fabric_reopen":
                    server.stdin.write("data get entity HorizonProbe Inventory\n"
                                       "execute if block 1 91 2 probe:switch run say custom-confirmed\n")
                    server.stdin.flush()
                    wait_for(lambda: "[Server] custom-confirmed" in server_log.read_text(), 15)
                    inventory = next(line for line in server_log.read_text().splitlines()
                                     if "following entity data" in line)
                    if "probe:switch" not in inventory or "probe:other" not in inventory:
                        raise RuntimeError("Fabric rejected registered inventory")
                    print("FABRIC_SAVED_ITEMS=", inventory, flush=True)
                    # Place against the reopened block. This exercises the independent
                    # server's real BlockItem as well as its saved-state decoder.
                    target = ("1", "91", "1")
                    empty = query("block", *target)
                    if not empty["loaded"] or empty["block"] != "minecraft:air":
                        raise RuntimeError("Expected air in front of the restored block")
                    print("STOCK_BLOCK_USE=", query("place", *target, "--item", "probe:switch"), flush=True)
                    query("wait", "10")
                    server.stdin.write("execute if block 1 91 1 probe:switch run say second-confirmed\n")
                    server.stdin.flush()
                    wait_for(lambda: "[Server] second-confirmed" in server_log.read_text(), 15)
                    if (query("block", *target)["block"] != "probe:switch"
                            or query("inventory")["counts"] != {**saved_items, "probe:switch": 1}):
                        raise RuntimeError("Stock Fabric placement or item consumption diverged")
                    query("screenshot", str(work / "stock-placement.png"))
                    print("FABRIC_BLOCK_PLACE=1", flush=True)
            if mode in ("recipe", "removed"):
                query("open-inventory")
                for action in [("0",), ("100", "right"), ("103", "right"), ("0",)]:
                    query("click-slot", *action)
                    query("wait", "5")
                slots = {s["slot"]: s for s in query("screen")["slots"]}
                print("GRID=" + json.dumps([slots[i] for i in (100, 103, 200)]), flush=True)
                for i in (100, 103):
                    if slots[i]["item"] != "minecraft:oak_planks" or slots[i]["count"] != 1:
                        raise RuntimeError("Diagonal ingredients missing")
                expected = "minecraft:diamond" if mode == "recipe" else None
                if slots[200]["item"] != expected:
                    raise RuntimeError("Unexpected recipe output")
                if mode == "recipe":
                    query("click-slot", "200")
                    query("wait", "5")
                    query("click-slot", "1")
                query("close")
                query("wait", "6")
                expected_counts = ({"minecraft:oak_planks": 1, "minecraft:diamond": 1}
                                   if mode == "recipe" else {"minecraft:oak_planks": 3})
                actual = query("inventory")["counts"]
                if actual != expected_counts:
                    raise RuntimeError("Unexpected close inventory " + str(actual))
                if mode == "recipe":
                    from sugar import sugar
                    sugar(query)
                if registered:
                    before = query("inventory")["counts"]
                    query("chat", "/give probe:other 3")
                    wait_for(lambda: any("/give" in line for line in query("chat-log")["chat"]), 15)
                    reply = query("chat-log")["chat"]
                    counts = query("inventory")["counts"]
                    print("DIRECT_ITEM=", reply, counts, flush=True)
                    if mode == "recipe":
                        check_direct_sync(server_log)
                        if counts != {**before, "probe:other": 3}:
                            raise RuntimeError("Registered item did not reach the live inventory")
                        saved_items = counts
                        if placeable:
                            target = ("1", "91", "2")
                            empty = query("block", *target)
                            if not empty["loaded"] or empty["block"] != "minecraft:air":
                                raise RuntimeError("Block target was not empty")
                            query("chat", "/give probe:switch 3")
                            wait_for(lambda: query("inventory")["counts"] == {**counts, "probe:switch": 3}, 15)
                            query("screenshot", str(work / "custom-before.png"))
                            print("CUSTOM_PLACE=", query("place", *target, "--item", "probe:switch"), flush=True)
                            query("wait", "10")
                            placed = query("block", *target)
                            saved_items = {**counts, "probe:switch": 2}
                            actual = query("inventory")["counts"]
                            print("CUSTOM_AFTER=", placed, actual, flush=True)
                            query("screenshot", str(work / "custom-after.png"))
                            if not placed["loaded"] or placed["block"] != "probe:switch" or actual != saved_items:
                                raise RuntimeError("Registered placement or consumption failed")
                        query("chat", "/save-all")
                        wait_for(lambda: any("saved chunks=" in line and "players=1" in line
                                             and (not placeable or "blocks=1 " in line)
                                             for line in query("chat-log")["chat"]), 15)
                    elif ("channel=fabric:registry/sync/complete" in server_log.read_text()
                          or counts != before or not any("invalid item" in line for line in reply)):
                        raise RuntimeError("Missing server provider still supplied the item")
                    elif placeable:
                        query("chat", "/give probe:switch 3")
                        wait_for(lambda: any("invalid item 'probe:switch'" in line
                                             for line in query("chat-log")["chat"]), 15)
                        if (query("inventory")["counts"] != before
                                or query("block", "1", "91", "2")["block"] != "minecraft:air"):
                            raise RuntimeError("Block or item appeared without the provider")
                        print("BLOCK_REMOVED=1", flush=True)
            if vanilla:
                server.stdin.write("data get entity HorizonProbe Inventory\n"
                                   "execute if block 0 91 2 minecraft:oak_planks run say placement-confirmed\n")
                server.stdin.flush()
                wait_for(lambda: "[Server] placement-confirmed" in server_log.read_text())
                inv = next(line for line in server_log.read_text().splitlines() if "following entity data" in line)
                print(inv, flush=True)
                if not all(token in inv for token in ("Slot: 0b", "minecraft:oak_planks", "count: 3")):
                    raise RuntimeError("Stock rejected inventory")
            query("quit")
            if client.wait(timeout=25):
                raise RuntimeError("Horizon exit failed")
            print({"craft":"RUST_PLACE=1", "rejoin":"RUST_REJOIN=1", "rollback":"ROLLBACK=1",
                   "fabric_reopen":"FABRIC_BLOCK_REOPEN=1", "recipe":"MOD_RECIPE=1", "removed":"MOD_REMOVED=1", "item_rejoin":"ITEM_REJOIN=1"}[mode], flush=True)
        finally:
            if client and client.poll() is None:
                if os.name == "nt":
                    client.terminate()
                else:
                    os.killpg(client.pid, 15)
                client.wait(timeout=20)
            if server.poll() is None:
                if stock:
                    server.stdin.write("stop\n")
                    server.stdin.flush()
                else:
                    server.terminate()
                server.wait(timeout=45)


if __name__ == "__main__":
    play(Path(sys.argv[1]), Path(sys.argv[2]), *sys.argv[3:])
