"""Compare jar resource paths with registry declarations before boot."""
import collections
import json
from pathlib import Path
import sys
from zipfile import ZipFile


def census(pack, report):
    regs = json.loads(report.read_text(encoding="utf-8"))
    for kind, folder in [("block","blockstates/"), ("item","models/item/")]:
        paths = collections.defaultdict(list)
        for path in sorted((pack / "mods").glob("*.jar")):
            with ZipFile(path) as jar:
                for name in jar.namelist():
                    parts = name.split("/", 2)
                    if len(parts) != 3 or parts[0] != "assets" or not parts[2].startswith(folder) or not name.endswith(".json"):
                        continue
                    key = parts[1] + ":" + parts[2][len(folder):-5]
                    paths[key].append(path.name)
        existing = regs["minecraft:" + kind]["entries"]
        collisions = {k: files for k, files in paths.items() if k in existing}
        multiple = {k: files for k, files in paths.items() if k not in existing and len(files)>1}
        print(kind, len(paths), "paths", len(collisions), "already registered", len(multiple), "multiple sources")
        print("sample", list(collisions.items())[:2],list(multiple.items())[:2])
        yield kind, dict(overrides=collisions, overlapping=multiple)


if __name__ == "__main__":
    work = Path(sys.argv[1])
    data = dict(census(work/"pack", work/"resources/registries.json"))
    (work/"resource-overlap.json").write_text(json.dumps(data,indent=2))
