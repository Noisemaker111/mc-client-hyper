"""Test-only inputs for the isolated Compute boot. Never shipped with the client."""
import concurrent.futures
import json
import sys
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from lab import LOCK, client_library_artifacts, download


def inputs(root):
    pin = json.loads(LOCK.read_text())["minecraft"]
    version = pin["version"]
    sha = pin["manifest_sha1"]
    base = root / "versions" / version / version
    manifest = json.loads(download(
        f"https://piston-meta.mojang.com/v1/packages/{sha}/{version}.json",
        Path(str(base) + ".json"), sha).read_text())
    jobs = []
    for key, target in [("client", Path(str(base) + ".jar")), ("server", root / "server.jar")]:
        entry = manifest["downloads"][key]
        if entry["sha1"] != pin[key + "_sha1"]:
            raise ValueError("unexpected " + key + " hash")
        jobs.append((entry["url"], target, entry["sha1"]))
    for lib in client_library_artifacts(manifest):
        jobs.append((lib["url"], root / "libraries" / lib["path"], lib["sha1"]))
    index = manifest["assetIndex"]
    assets = json.loads(download(index["url"], root / "assets/indexes" / (index["id"] + ".json"),
                                 index["sha1"]).read_text())
    for name, obj in assets["objects"].items():
        if name == "pack.mcmeta" or name.startswith(("minecraft/lang/", "minecraft/resourcepacks/",
                                                     "minecraft/textures/gui/title/", "minecraft/font/")):
            digest = obj["hash"]
            path = digest[:2] + "/" + digest
            jobs.append(("https://resources.download.minecraft.net/" + path, root / "assets/objects" / path, digest))
    with concurrent.futures.ThreadPoolExecutor(max_workers=6) as pool:
        list(pool.map(lambda args: download(*args), {job[1]: job for job in jobs}.values()))


def fixture(pack):
    (pack / "options.txt").write_text("onboardAccessibility:false\nrenderDistance:4\n")
    (pack / "command_history.txt").write_text("/help\n")
    with zipfile.ZipFile(pack / "mods/hyperprobe.jar", "w") as jar:
        jar.writestr("META-INF/neoforge.mods.toml", 'modLoader="lowcodefml"\nloaderVersion="[1,)"\nlicense="MIT"\n'
                     '[[mods]]\nmodId="hyperprobe"\nversion="1.0"\ndisplayName="Hyper probe"\n')
        jar.writestr("fabric.mod.json", json.dumps({
            "schemaVersion": 1, "id": "hyperprobe", "version": "1.0.0", "name": "Hyper probe",
            "environment": "*", "depends": {"minecraft": "1.21.1"},
        }))
        jar.writestr("data/hyperprobe/recipe/diagonal.json", json.dumps({
            "type": "minecraft:crafting_shaped", "pattern": ["P ", " P"],
            "key": {"P": {"item": "minecraft:oak_planks"}},
            "result": {"id": "minecraft:diamond", "count": 1},
        }))
        jar.writestr("data/hyperprobe/recipe/bottles.json", json.dumps({
            "type": "minecraft:crafting_shapeless",
            "ingredients": [{"item": "minecraft:diamond"}, {"item": "minecraft:oak_planks"}],
            "result": {"id": "minecraft:honey_bottle", "count": 2},
        }))
        jar.writestr("assets/hyperprobe/lang/en_us.json", '{"hyperprobe.name":"Hyper probe"}')


if __name__ == "__main__":
    {"inputs": inputs, "fixture": fixture}[sys.argv[1]](Path(sys.argv[2]))
