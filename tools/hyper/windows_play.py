"""Local, isolated Windows hardware check with a disposable instance and generated stock world."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile

from boot_inputs import fixture, inputs
from pair_play import play

ROOT = Path(__file__).resolve().parents[2]
SERVER = ROOT.parent / "mc-hyper"
MMT = Path(os.environ.get("MMT_ROOT", ROOT.parent / "modding-accelerator")).resolve()
CACHE = ROOT / ".tmp"
BIN = CACHE / "windows"
GAME = CACHE / "windows-game"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def snapshot(base):
    return {str(p.relative_to(base)): digest(p) for p in base.rglob("*") if p.is_file()}


def stage(work, source):
    pack = work / "pack"
    pack.mkdir()
    if source is None:
        (pack / "mods").mkdir()
        fixture(pack)
        return pack
    if not source.is_dir() or not (source / "mods").is_dir():
        raise ValueError("Expected a launcher instance with mods")
    for name in ("minecraftinstance.json", "options.txt", "mods", "config", "defaultconfigs",
                 "kubejs", "resourcepacks", "shaderpacks"):
        entry = source / name
        if entry.is_symlink() or (entry.exists() and getattr(entry, "is_junction", lambda: False)()):
            raise ValueError("linked input " + name)
        if entry.is_dir():
            for file in entry.rglob("*"):
                if file.is_symlink() or getattr(file, "is_junction", lambda: False)():
                    raise ValueError("linked pack entry")
            shutil.copytree(entry, pack / name)
        elif entry.is_file():
            shutil.copyfile(entry, pack / name)
    print("INSTANCE_JARS=" + str(len(list((pack / "mods").glob("*.jar")))), flush=True)
    return pack


def check_frames(work):
    from PIL import Image, ImageChops, ImageStat
    # The scripted camera faces the placement at the center of a 640x360 image.
    # Ignore HUD changes and compare the interior of the block.
    with Image.open(work / "before.png") as before, Image.open(work / "placement.png") as after:
        if before.size != (640, 360) or after.size != before.size:
            raise RuntimeError("Unexpected framebuffer size")
        area = (280, 130, 410, 238)
        a, b = [frame.convert("RGB").crop(area) for frame in (before, after)]
        delta = ImageStat.Stat(ImageChops.difference(a, b)).mean
        if max(delta) < 20 or max(ImageStat.Stat(b).stddev) < 5:
            raise RuntimeError("No textured placement in the center of the frame")
        print("FRAME_CHANGE=1", flush=True)


def check_registered_frames(work):
    """The fixture references emerald_block. Stone templates and missing textures must fail."""
    from PIL import Image

    def green(frame, area):
        pixels = frame.crop(area).convert("RGB")
        data = pixels.get_flattened_data() if hasattr(pixels, "get_flattened_data") else pixels.getdata()
        return sum(g > r + 22 and g > b + 8 for r, g, b in data) / (
            pixels.width * pixels.height)

    world = (182, 113, 314, 245)
    with Image.open(work / "custom-before.png") as before:
        if green(before, world) > .1:
            raise RuntimeError("Custom model already visible before placement")
    for tag in ("custom-after", "item_rejoin", "fabric_reopen"):
        with Image.open(work / (tag + ".png")) as frame:
            block = green(frame, world)
            # The correctly transformed item sits below the horizon, unlike
            # the large missing-model cube. Sample the interior below its top edge.
            held = green(frame, (434, 296, 605, 344))
            hotbar = green(frame, (292, 342, 307, 356))
            print(f"ART {tag} world={block:.3f} held={held:.3f} slot={hotbar:.3f}", flush=True)
            if block < .8 or held < .8 or hotbar < .4:
                raise RuntimeError("Jar model missing from world, hand or hotbar at " + tag)
    print("REGISTERED_ART=1", flush=True)


def active_reports(work, expected_sessions):
    # A cache copied from another profile can contain complete but unused tables.
    # Only the root reported by this launch is evidence of what the player loaded.
    reports = []
    cache = None
    for line in (work / "boot.log").read_text(errors="replace").splitlines():
        if line.startswith("mcclient-hyper: ["):
            if cache is not None:
                raise RuntimeError("Pack launch did not install content")
            cache = Path(line.rsplit(" | cache ", 1)[-1]).resolve()
            if not cache.is_relative_to((work / "cache").resolve()):
                raise RuntimeError("Content cache outside isolated run")
        match = re.fullmatch(r"Horizon: content from [1-9][0-9]* mod\(s\) in (.+)", line)
        if match and cache is not None:
            root = Path(match.group(1)).resolve()
            if root.parent != cache / "engine/mod-content" or root.name.endswith("-tables"):
                raise RuntimeError("Content root mismatch or incomplete staging")
            reports.append(root / "registries.json")
            cache = None
    if cache is not None or len(reports) != expected_sessions:
        raise RuntimeError(f"Expected {expected_sessions} completed engine launches, found {len(reports)}")
    return set(reports)


def check_registered_content(work, placeable=False):
    """Require the packaged initializer's declarations in each launched game's own tables."""
    reports = active_reports(work, 7 if placeable else 6)
    for report in reports:
        registry = json.loads(report.read_bytes())
        items = registry["minecraft:item"]["entries"]
        blocks = registry["minecraft:block"]["entries"]
        if ("probe:switch" not in blocks or "probe:switch" not in items
                or "probe:other" not in items or "probe:decoy" in items):
            raise RuntimeError("Active registry disagrees with the packaged initializer")
        if items["probe:switch"]["protocol_id"] == items["probe:other"]["protocol_id"]:
            raise RuntimeError("Registered item IDs collided")
    print("REGISTERED_CONTENT=1", flush=True)


def check_engine_content(report):
    """The pre-registration bake also succeeds on a vanilla fallback."""
    facts = json.loads((ROOT / "fixtures/golden/tier1/facts.json").read_text())
    registry = json.loads(report.read_bytes())
    items = json.loads(report.with_name("items.json").read_bytes())
    tabs = json.loads(report.with_name("creative-inventory.json").read_bytes())["tabs"]
    search, = [tab for tab in tabs if tab["type"] == "SEARCH"]
    catalog = {match.group(1) for stack in search["items"]
               if (match := re.search(r'id:"([^"]+)"', stack))}
    for label, expected, actual in [
            ("block registry", facts["blocks"], registry["minecraft:block"]["entries"]),
            ("item registry", facts["items"], registry["minecraft:item"]["entries"]),
            ("item definitions", facts["items"], items),
            ("creative search", facts["items"], catalog)]:
        missing = sorted(set(expected) - set(actual))
        if missing:
            raise RuntimeError(f"{label} missing {len(missing)} stock entries: {missing[:5]}")
    print("ENGINE_TIER1_CONTENT=1", flush=True)


def check_atm10(work):
    from check_baked_pack import check_pack
    pack = work / "pack"
    manifest = json.loads((ROOT / "fixtures/golden/tier1/manifest.json").read_text())
    for jar in manifest["jars"]:
        if digest(pack / "mods" / jar["file"]) != jar["sha256"]:
            raise RuntimeError("Tier one jar differs from reference")
    profile = json.loads((pack / "minecraftinstance.json").read_text(encoding="utf-8-sig"))
    if profile["baseModLoader"]["name"] != "neoforge-21.1.268":
        raise RuntimeError("Wrong loader")
    lines = (work / "boot.log").read_text(errors="replace").splitlines()
    sessions = [line for line in lines if line.startswith("mcclient-hyper: [")]
    if len(sessions) != 3 or any("[curseforge] neoforge 1.21.1" not in line
                                 or "| jars 494 |" not in line for line in sessions):
        raise RuntimeError("Expected the full pack on every launch")
    for report in active_reports(work, 3):
        bundle, = (report.parents[3] / "assets").glob("pack-*.json")
        check_pack(pack / "mods", bundle)
        check_engine_content(report)
    print("ATM10_PACK=1", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("baseline", type=Path)
    parser.add_argument("--instance", type=Path)
    parser.add_argument("--registered", type=Path, help="Trusted registry-calls Fabric evidence directory")
    parser.add_argument("--placeable", action="store_true", help="Place a real BlockItem and reopen its save in Fabric")
    parser.add_argument("--stage-only", action="store_true")
    parser.add_argument("--atm10", action="store_true")
    args = parser.parse_args()
    if args.placeable and not args.registered:
        parser.error("--placeable requires --registered")
    if args.registered and args.instance:
        parser.error("--registered supplies its own isolated instance")
    if args.atm10 and not args.instance:
        parser.error("--atm10 requires --instance")
    baseline = (SERVER / args.baseline).resolve()
    if baseline.parent != (SERVER / ".runs").resolve() or not baseline.name.startswith("registry-"):
        raise ValueError("Expected registry-proof --join --craft")
    receipt = json.loads((baseline / "receipt.json").read_text())
    if "inputs" in receipt:
        subprocess.run(["bun", str(MMT / "bench/oracle/run.ts"), "verify-inputs", str(baseline / "receipt.json")], check=True)
    else:
        print("Legacy stock receipt without contract pins. Only the registry fixture is verified.")
    if (receipt["client"] != receipt["server"] or receipt["server"]["protocol"] != 767
            or receipt["server"]["fixture"] != digest(MMT / "knowledge/registry-1.21.1.json")
            or receipt["rejected"] != 301 or not (baseline / "craft-setup.json").is_file()):
        raise ValueError("Unverified stock inputs")
    CACHE.mkdir(exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="desktop-", dir=CACHE))
    print("EVIDENCE=" + str(work), flush=True)
    if args.registered:
        run = args.registered.resolve()
        jar = run / "intermediary/full.jar"
        provider = run / "intermediary/reduced.jar"
        pins = run / "registry-contracts.json"
        if pins.is_file():
            subprocess.run(["bun", str(MMT / "bench/oracle/run.ts"), "verify-inputs", str(pins)], check=True)
        receipt = json.loads((run / "registry-replay.json").read_text())
        # Packaged full, reduced and throwing jars precede the four Java source pins.
        if [digest(jar), digest(provider)] != receipt[-7:-5]:
            raise ValueError("Packaged probe differs from the Java reference run")
        if args.placeable:
            jar = provider = run / "intermediary/placeable.jar"
            if digest(jar) != receipt[5]:
                raise ValueError("BlockItem jar differs from the registry reference run")
        pack = stage(work, None)
        shutil.copyfile(jar, pack / "mods/registry.jar")
        (pack / "minecraftinstance.json").write_text(json.dumps({
            "gameVersion": "1.21.1", "baseModLoader": {"name": "fabric", "minecraftVersion": "1.21.1"}
        }))
    else:
        pack = stage(work, args.instance)
    before = snapshot(pack)
    (work / "instance.json").write_text(json.dumps(before, sort_keys=True))
    if args.instance and any(digest(args.instance / name) != sha for name, sha in before.items()):
        raise ValueError("Source changed during staging")
    if args.stage_only:
        return
    host = work / "host"
    (host / "stock").mkdir(parents=True)
    (work / "player").mkdir()
    shutil.copytree(baseline / "stock/world", host / "stock/world")
    shutil.copyfile(baseline / "inline.bin", host / "1.21.1.registries")
    shutil.copyfile(baseline / "generated/reports/items.json", host / "1.21.1.items.json")
    shutil.copy2(MMT / "knowledge/crafting-remainders-1.21.1.json", host)
    shutil.copy2(SERVER / "target/debug/mchyper-server.exe", host)
    if args.registered:
        shutil.copyfile(provider, host / ("placeable.jar" if args.placeable else "provider.jar"))
    os.environ.update(HORIZON_HOME=str(work / "home"), HORIZON_HYPER_CACHE=str(work / "cache"),
                      HORIZON_NO_AUDIO="1", HYPER_GPU_PROOF="1", MMT_ROOT=str(MMT),
                      RECIPE_PROBE="1" if args.registered else "0")
    inputs(GAME)
    prep = BIN / "horizon-prepare.exe"
    subprocess.run([prep, "--prepare", "--minecraft-dir", GAME, "--server-jar", GAME / "server.jar",
                    "--output", work / "resources"], check=True, cwd=work)
    try:
        play(work, GAME, BIN / "horizon-ctl.exe", BIN / "mcclient-hyper-game.exe", pack)
        check_frames(work)
        if args.registered:
            check_registered_content(work, args.placeable)
        if args.placeable:
            check_registered_frames(work)
        if args.atm10:
            check_atm10(work)
    finally:
        if snapshot(pack) != before or (args.instance and any(
                digest(args.instance / name) != sha for name, sha in before.items())):
            raise RuntimeError("Instance contents changed")
        print("BOOT_READONLY_OK=1", flush=True)
    print("GPU_PAIR=1", flush=True)


if __name__ == "__main__":
    main()
