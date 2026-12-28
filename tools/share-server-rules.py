#!/usr/bin/env python3
"""Writes blood-client/rules-placing/ from the server's block rules: python3 tools/share-server-rules.py <mc-hyper checkout>.

The server already holds vanilla's rules for where a block goes and how it lies there. The client predicts the same
before the server answers, so it runs the same functions: every definition those rules reach is copied, unchanged but
for package prefixes, into one package. The world they read is `blood-client/rules-placing/world.blood`, written by hand.
"""
import glob
import os
import re
import shutil
import sys

ROOTS = ["lands_at", "lies", "ways_tried", "supported_at", "can_go", "Placing", "PLACING_ITEM", "LightProps", "JavaRandom", "new",
         "put_down", "placing_row", "kind_of", "KIND_DOOR", "KIND_DOUBLE_PLANT", "waterlogged", "fluid_of", "WATER_STATE", "AIR_STATE",
         "updated_shape", "opposite", "fact", "FACT_HAND_OPENS", "KIND_BED", "DIM_OVERWORLD", "step", "short_name",
         "side_name", "shape_prop", "NORTH",
         "shaped_by_kind", "update_kind", "KIND_EMPTY_POT",
         "push_boxes", "any_meets", "Box"]
# What the rules read the world through: written by hand in rules/world.blood.
HAND = {"WorldHost", "ChunkCacheEntry", "get_block_in_dim", "get_block_or_air", "surface_y_at"}
SOURCES = ["blood-server/mc-proto", "blood-server/mc-world", "blood-server/mc-tick", "blood-worldgen"]
PREFIXES = re.compile(r"\b(mc_world|worldgen|mc_tick|mc_proto|overworld)\.(?=[A-Za-z_])")
HEAD = re.compile(r"^(?:pub )?(?:priv )?(?:(?:const )?fn (?:(\w+)\.)?(\w+)|const (\w+)|(?:linear )?struct (\w+)|enum (\w+))")


def definitions(root):
    """Every top-level item: (name, the type it is a method of, file, its lines with the comment above)."""
    found = []
    for source in SOURCES:
        for path in sorted(glob.glob(os.path.join(root, source, "*.blood"))):
            if "test" in os.path.basename(path) or os.path.basename(path) == "package.blood":
                continue
            lines = open(path).read().split("\n")
            i = 0
            while i < len(lines):
                head = HEAD.match(lines[i])
                if not head:
                    i += 1
                    continue
                of, method, const, struct, enum = head.groups()
                name = method or const or struct or enum
                end = i
                opens = lines[i].rstrip().endswith(("{", "(", "["))
                closed = lines[i].rstrip().endswith(("}", "]"))
                if opens or (not const and not closed):
                    end = i + 1
                    while end < len(lines) and not re.match(r"^[}\])]", lines[end]):
                        end += 1
                above = i
                while above > 0 and lines[above - 1].startswith(("///", "@")):
                    above -= 1
                found.append((name, of, path, "\n".join(lines[above:end + 1])))
                i = end + 1
    return found


def words(body):
    bare = re.sub(r'"(?:[^"\\]|\\.)*"', '""', re.sub(r"//.*", "", body))
    return set(re.findall(r"\b([a-z_]\w*)\s*\(", bare)) | set(re.findall(r"\b([A-Z]\w*)\b", bare))


def reached(defs):
    by_name = {}
    for d in defs:
        by_name.setdefault(d[0], []).append(d)
    taken, wanted = {}, set(ROOTS)
    while True:
        more = False
        types = {name for (name, of, _, _) in taken.values() if of is None and name[0].isupper()}
        for name in sorted(wanted - HAND):
            for d in by_name.get(name, []):
                key = (d[2], d[1], d[0])
                # A method comes only with its type.
                if key in taken or (d[1] is not None and d[1] not in types and d[1] not in HAND):
                    continue
                if d[1] in HAND:
                    continue
                taken[key] = d
                wanted |= words(d[3])
                more = True
        if not more:
            return list(taken.values())


def apart(taken):
    """One package has one of each name, where the server has one in each of its own. The server's protocol package
    keeps the name; another package's private definition is renamed throughout that package, and another's public
    one, the same thing told apart by package, is left out."""
    same = {}
    for d in taken:
        same.setdefault((d[1], d[0]), []).append(d)
    renames, dropped = {}, set()
    for (of, name), all_ in same.items():
        if len(all_) == 1:
            continue
        all_.sort(key=lambda d: [s for s in range(len(SOURCES)) if f"/{SOURCES[s]}/" in d[2]][0])
        for d in all_[1:]:
            if re.search(r"^priv ", d[3], re.M):
                package = os.path.basename(os.path.dirname(d[2]))
                new = f"{package.replace('-', '_')}_{name}"
                renames.setdefault(os.path.dirname(d[2]), {})[name] = new.upper() if name.isupper() else new
            else:
                dropped.add((d[2], d[1], d[0]))
    out = []
    for name, of, path, body in taken:
        if (path, of, name) in dropped:
            continue
        for old, new in renames.get(os.path.dirname(path), {}).items():
            body = re.sub(rf"(?<![\w.]){old}\b", new, body)
        out.append((name, of, path, body))
    return out


def main():
    root = os.path.abspath(sys.argv[1])
    out = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "blood-client", "rules-placing")
    files = {}
    for name, of, path, body in apart(reached(definitions(root))):
        files.setdefault(path, []).append(body)
    for old in glob.glob(os.path.join(out, "shared_*.blood")):
        os.remove(old)
    for path, bodies in files.items():
        short = os.path.relpath(path, root)
        flat = "shared_" + short.replace("blood-server/", "").replace("mc-", "").replace("blood-", "").replace("/", "_").replace("-", "_")
        text = PREFIXES.sub("", "\n\n".join(bodies))
        with open(os.path.join(out, flat), "w") as f:
            f.write(f"/// Copied by tools/share-server-rules.py from mc-hyper's {short}: change it there.\nnamespace mc_placing\n\n{text}\n")
    lines = sum(open(p).read().count("\n") for p in glob.glob(os.path.join(out, "shared_*.blood")))
    print(f"{len(files)} files, {lines} lines")


if __name__ == "__main__":
    main()
