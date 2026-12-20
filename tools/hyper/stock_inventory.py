"""Check the flat, component-free stacks in our controlled 1.21.1 sessions."""
import re


def check_inventory(line, expected, *, slot_zero=None, player="HorizonProbe"):
    # Only accept the simple stacks supplied by the fixtures. A nested tag
    # must never satisfy a check on the enclosing stack.
    header = rf"^(?:\[[^\]\n]+\] )*(?:\[[^\]\n]+\]: )?{re.escape(player)} has the following entity data: "
    match = re.match(header, line)
    payload = line[match.end():].strip() if match else ""
    if not re.fullmatch(r"\[\s*\{[^{}]+\}(?:\s*,\s*\{[^{}]+\})*\s*\]", payload):
        raise RuntimeError("Missing or unsupported stock inventory: " + line)
    slots = {}
    totals = {}
    for row in re.findall(r"\{([^{}]+)\}", payload):
        fields = {}
        for pair in row.split(","):
            key, _, value = pair.strip().partition(":")
            if key in fields or key not in {"id", "Slot", "count"}:
                raise RuntimeError("Unexpected stock inventory field: " + pair)
            fields[key] = value.strip()
        item = re.fullmatch(r'"([a-z0-9_.-]+:[a-z0-9_./-]+)"', fields.get("id", ""))
        slot = re.fullmatch(r"(\d+)b", fields.get("Slot", ""))
        count = fields.get("count", "1")  # ItemStack.CODEC defaults to a single item.
        if not item or not slot or not re.fullmatch(r"[1-9]\d*", count):
            raise RuntimeError("Invalid stock stack: " + row)
        index = int(slot[1])
        if index in slots:
            raise RuntimeError("Duplicate stock inventory slot: " + row)
        slots[index] = (item[1], int(count))
        totals[item[1]] = totals.get(item[1], 0) + int(count)
    if totals != expected or (slot_zero is not None and slots.get(0) != slot_zero):
        raise RuntimeError(f"Stock inventory mismatch: {slots}, expected {expected}, slot zero {slot_zero}")
