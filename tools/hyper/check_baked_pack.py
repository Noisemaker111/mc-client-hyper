"""Check baked model faces and shaped recipe metadata against three installed jars."""
import json
import mmap
from pathlib import Path
import sys
from zipfile import ZipFile


def entry(bundle, identifier):
    marker = ('{"id":"' + identifier + '",').encode()
    offset = bundle.find(marker)
    if offset < 0:
        raise ValueError("Missing " + identifier)
    return json.JSONDecoder().raw_decode(bundle[offset:offset + 65536].decode(errors="replace"))[0]


def ingredients(value):
    if isinstance(value, list):
        for item in value:
            yield from ingredients(item)
    elif "item" in value:
        yield value["item"]
    else:
        yield "#" + value["tag"]


def verify(bundle, jar, ns, model, recipe):
    key = ns + ":block/" + model
    textures = {}
    parent = key
    visited = set()
    while parent != "block/cube_all":
        if parent in visited:
            raise ValueError(parent)
        visited.add(parent)
        domain, name = parent.split(":")
        raw = json.loads(jar.read(f"assets/{domain}/models/{name}.json"))
        textures = {**raw.get("textures", {}), **textures}
        if "elements" in raw:
            faces = [(face.title(), data["texture"]) for elem in raw["elements"]
                     for face, data in elem["faces"].items()]
            break
        parent = raw["parent"]
    else:
        faces = [(face, "#all") for face in ("North", "South", "Up", "Down", "East", "West")]
    actual = [(q["dir"], q["texture_id"]) for q in entry(bundle, key)["quads"]]
    expected = [(face, textures[t[1:]] if t.startswith("#") else t) for face, t in faces]
    if not expected or sorted(actual) != sorted(expected):
        raise ValueError((key, actual[:3], expected[:3]))
    src = json.loads(jar.read(f"data/{ns}/recipe/{recipe}.json"))
    row = entry(bundle, ns + ":" + recipe)
    inputs = sorted(i for v in src["key"].values() for i in ingredients(v))
    if (row["recipe_type"], row["output_item"], sorted(row["inputs"])) != (
            src["type"], src["result"]["id"], inputs):
        raise ValueError((row, src))
    print(key, len(actual), "faces matched,", row["id"], "recipe metadata matched")


def check_pack(mods, cache):
    with cache.open("rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as bundle:
        for mod, ns, model, recipe in [
            ("elevator", "elevatorid", "elevator_black", "elevator_black"),
            ("pipez", "pipez", "energy_pipe_core", "advanced_upgrade"),
            ("torchmaster", "torchmaster", "dreadlamp", "frozen_pearl"),
        ]:
            path, = mods.glob(f"*{mod}*.jar")
            with ZipFile(path) as jar:
                verify(bundle, jar, ns, model, recipe)


if __name__ == "__main__":
    check_pack(Path(sys.argv[1]) / "mods", Path(sys.argv[2]))
