"""Run identical stock sugar recipe inputs on Fabric and the Rust host."""
import json


def sugar(query):
    def click(slot):
        query("click-slot", str(slot))
        query("wait", "5")

    def check(slot, item, count):
        observed = next(s for s in query("screen")["slots"] if s["slot"] == slot)
        print("SLOT=" + json.dumps(observed), flush=True)
        if observed["item"] != "minecraft:" + item or observed["count"] != count:
            raise RuntimeError(f"Expected {count} {item} in slot {slot}")

    query("open-inventory")
    # The probe supplies two honey bottles. The subsequent sugar craft is vanilla.
    for slot in (1, 100, 0, 101):
        click(slot)
    check(200, "honey_bottle", 2)
    click(200)
    click(103)
    for remaining in (1, 0):
        check(200, "sugar", 3)
        click(200)
        if remaining:
            check(103, "honey_bottle", 1)
        else:
            check(103, "glass_bottle", 1)
    click(2)
    query("close")
    query("wait", "8")
    counts = query("inventory")["counts"]
    print("RESIDUE=" + json.dumps(counts, sort_keys=True), flush=True)
    if counts != {"minecraft:sugar": 6, "minecraft:glass_bottle": 2}:
        raise RuntimeError("Sugar output or container return diverged")
    print("HONEY_RETURN=1", flush=True)
