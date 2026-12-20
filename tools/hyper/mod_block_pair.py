"""Desktop acceptance harness for an original mod block on Rust host + stock Fabric.

Modes (in order):
  place         - start Rust host with pinned original mods discovered from
                  world/mods (no --mod-jar path), connect Horizon, run setup
                  (/setblock) and /give <item> 3 via Horizon chat only, require
                  air at target and non-air support below, place through the
                  desktop client, verify exact block state (including facing)
                  and exact inventory decrement 3 -> 2, and /save-all via chat
                  requiring [MC Hyper] save counts (including block_entities
                  when declared).
  rejoin        - restart Rust host on the same world/mods (jar discovery, no
                  --save-world), reconnect, verify exact position, inventory,
                  and block state (including facing) persisted.
  stock_reopen  - copy the saved Rust world into a disposable stock Fabric
                  server with the same pinned original mods, reconnect Horizon,
                  verify exact position, inventory, and block state, and via
                  stock stdin only confirm exact block state, parsed block
                  entity NBT, and stock inventory via stock_inventory.

  With HYPER_SECOND_PLAYER=1, keep a second Horizon desktop connected in all
  three phases. It observes placement and carries a distinct inventory across
  recovery.

Stock-only smoke (no Rust, no desktop client): --smoke-stock
  Copies smoke_world into a disposable stock Fabric instance using pinned JDK
  21, verifies exact block state and parsed block entity NBT via stdin only.

Manifest (JSON, MOD_BLOCK_MANIFEST env or <work>/mod-block-manifest.json):
  mods_dir          directory containing the original mod jars (read-only)
  mods              pinned list of {"file", "size", "sha256"} entries
  loader            {"name": "fabric", "version": "...", "game_version": "..."}
  stock_template    stock Fabric server template dir (read-only)
  fabric_launcher   launcher jar filename inside stock_template (or path)
  fabric_launcher_sha256  expected sha256 of fabric_launcher
  fabric_loader_sha256    expected sha256 of the installed Fabric Loader library
  baseline_world    clean baseline Anvil world for place mode (read-only)
  smoke_world       saved world for --smoke-stock (read-only)
  smoke_pos         [x, y, z] position checked in --smoke-stock (default: pos)
  block_id          expected block id, e.g. disenchanting_table:disenchanting_table
  item_id           item to give/place (default: block_id)
  block_entity_id   expected block entity id (requires /save-all block_entities>=1)
  pos               [x, y, z] placement/check position (distinct from spawn)
  support_pos       [x, y, z] support block required non-air (default: [x, y-1, z])
  facing            expected facing property value (merged with expected_state_properties)
  expected_state_properties  dict of exact block state property name -> value
  give_count        exact stack count given before placement (default: 3)
  expected_after_place_count  exact stack count remaining after placement (default: give_count - 1)
  expected_item_count  expected len(Items) inside block entity NBT (optional)
  expected_be_nbt   dict of exact top-level block entity NBT key -> value checks
  require_items_key bool; if true, fail when Items list key is absent in block entity NBT
  expected_initial_player_pos  [x, y, z] checked on initial spawn (optional)
  expected_initial_inventory   dict of item counts checked before /give (optional)
  before_place_commands  list of /setblock commands sent via Horizon chat on Rust
  give_command      override for Rust chat /give command (must not name a player)
  player_goto       optional [x, y, z] before placement
  player_look       optional [yaw, pitch] before placement
  java              pinned JDK 21 java executable path
  expected_java_major  expected Java major version (default: 21)
  host_dir          optional dir with mchyper-server(.exe), 1.21.1.registries,
                    1.21.1.items.json, crafting-remainders-1.21.1.json
                    (can also be supplied via MCHYPER_HOST_DIR env)
  server_properties_extra dict of extra server.properties entries
"""
from __future__ import annotations

import hashlib
import json
import math
import os
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
import zipfile
from pathlib import Path
from typing import Any, Callable

from boot_inputs import download
from stock_inventory import check_inventory

MOJANG_1_21_1_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c"
HOST_SIDECARS = (
    "1.21.1.registries",
    "1.21.1.items.json",
    "crafting-remainders-1.21.1.json",
)
STOCK_IGNORE_NAMES = (
    "world",
    "logs",
    "*.log",
    "usercache.json",
    "usernamecache.json",
    "session.lock",
)
POS_TOLERANCE = 0.05
CHAT_LOG_LIMIT = 50


def is_link(path: Path) -> bool:
    return path.is_symlink() or (
        path.exists() and getattr(path, "is_junction", lambda: False)()
    )


def reject_tree_links(root: Path) -> None:
    if is_link(root):
        raise RuntimeError(f"Refusing symlink/junction input: {root}")
    if root.is_dir():
        for entry in root.rglob("*"):
            if is_link(entry):
                raise RuntimeError(f"Refusing symlink/junction inside {root}: {entry}")


def file_sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest().lower()


def file_sha1(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha1").hexdigest().lower()


def tree_snapshot(base: Path, *, ignore_names: tuple[str, ...] = ()) -> dict[str, tuple[int, str]]:
    reject_tree_links(base)
    ignored = set(ignore_names)
    snap: dict[str, tuple[int, str]] = {}
    for p in sorted(base.rglob("*")):
        if not p.is_file():
            continue
        if p.name in ignored:
            continue
        rel = p.relative_to(base).as_posix()
        snap[rel] = (p.stat().st_size, file_sha256(p))
    return snap


def ensure_disjoint(work: Path, label_paths: dict[str, Path]) -> None:
    w = work.resolve()
    for label, src in label_paths.items():
        s = src.resolve()
        if w == s or w.is_relative_to(s) or s.is_relative_to(w):
            raise RuntimeError(f"work dir {w} overlaps {label} {s}")


def safe_copytree(src: Path, dst: Path, *, work: Path, ignore_names: tuple[str, ...] = ("session.lock",)) -> None:
    reject_tree_links(src)
    if not src.is_dir():
        raise RuntimeError(f"Expected directory: {src}")
    d = dst.resolve()
    if not d.is_relative_to(work.resolve()) or d == work.resolve():
        raise RuntimeError(f"Refusing to overwrite outside work dir: {dst}")
    if d.exists():
        shutil.rmtree(d)
    ignore = shutil.ignore_patterns(*ignore_names) if ignore_names else None
    shutil.copytree(src, d, ignore=ignore)


def load_manifest(work: Path) -> dict[str, Any]:
    path = os.environ.get("MOD_BLOCK_MANIFEST")
    manifest = Path(path) if path else work / "mod-block-manifest.json"
    if not manifest.is_file():
        raise RuntimeError(f"Manifest not found: {manifest}")
    data = json.loads(manifest.read_text(encoding="utf-8-sig"))
    data["_manifest_path"] = str(manifest.resolve())
    return data


def check_java_version(java: str, expected_major: int = 21) -> str:
    java_path = Path(java)
    if java_path.is_absolute() and not java_path.is_file():
        raise RuntimeError(f"Pinned JDK java binary not found: {java}")
    res = subprocess.run([java, "-version"], capture_output=True, text=True, timeout=15)
    output = (res.stderr or "") + "\n" + (res.stdout or "")
    if res.returncode != 0:
        raise RuntimeError(f"java -version failed ({res.returncode}) for {java}: {output.strip()}")
    match = re.search(r'version\s+"(\d+)(?:\.\d+)*[^"]*"', output)
    if not match:
        raise RuntimeError(f"Could not parse Java version from {java}: {output.strip()}")
    major = int(match.group(1))
    if major != expected_major:
        raise RuntimeError(
            f"Expected JDK {expected_major}, got Java {major} from {java}: {output.strip().splitlines()[0]}"
        )
    print(f"JAVA_OK=major:{major} path:{java}", flush=True)
    return java


def mod_pins(manifest: dict[str, Any]) -> list[dict[str, Any]]:
    raw = manifest.get("mods")
    if not isinstance(raw, list) or not raw:
        raise RuntimeError("Manifest must declare a non-empty pinned 'mods' list")
    pins: list[dict[str, Any]] = []
    seen: set[str] = set()
    for entry in raw:
        if not isinstance(entry, dict):
            raise RuntimeError(
                "Manifest 'mods' entries must be pinned objects with file, size, sha256; got: "
                + repr(entry)
            )
        name = entry.get("file")
        size = entry.get("size")
        sha = entry.get("sha256")
        if not isinstance(name, str) or not name or Path(name).name != name:
            raise RuntimeError(f"Invalid mod filename in manifest: {entry!r}")
        if name in seen:
            raise RuntimeError(f"Duplicate mod entry in manifest: {name}")
        if not isinstance(size, int) or isinstance(size, bool) or size <= 0:
            raise RuntimeError(f"Invalid pinned byte size for {name}: {size!r}")
        if not isinstance(sha, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", sha):
            raise RuntimeError(f"Invalid pinned sha256 for {name}: {sha!r}")
        seen.add(name)
        pins.append({"file": name, "size": size, "sha256": sha.lower()})
    return pins


def verify_installed_mods(mods_dir: Path, pins: list[dict[str, Any]], label: str) -> None:
    reject_tree_links(mods_dir)
    if not mods_dir.is_dir():
        raise RuntimeError(f"Missing mods directory for {label}: {mods_dir}")
    actual_jars = {p.name for p in mods_dir.glob("*.jar")}
    expected_jars = {p["file"] for p in pins}
    if actual_jars != expected_jars:
        raise RuntimeError(
            f"Mod jar set mismatch for {label} ({mods_dir}): "
            f"missing={sorted(expected_jars - actual_jars)} extra={sorted(actual_jars - expected_jars)}"
        )
    for pin in pins:
        path = mods_dir / pin["file"]
        if not path.is_file():
            raise RuntimeError(f"Missing pinned jar for {label}: {path}")
        size = path.stat().st_size
        sha = file_sha256(path)
        if size != pin["size"] or sha != pin["sha256"]:
            raise RuntimeError(
                f"Jar integrity mismatch for {label} ({pin['file']}): "
                f"size={size} (expected {pin['size']}), sha256={sha} (expected {pin['sha256']})"
            )
    print(f"MODS_OK={label} count={len(pins)}", flush=True)


def copy_pinned_mods(source_dir: Path, dest_dir: Path, pins: list[dict[str, Any]], label: str) -> None:
    verify_installed_mods(source_dir, pins, f"source:{label}")
    if dest_dir.exists():
        shutil.rmtree(dest_dir)
    dest_dir.mkdir(parents=True, exist_ok=True)
    for pin in pins:
        shutil.copyfile(source_dir / pin["file"], dest_dir / pin["file"])
    verify_installed_mods(dest_dir, pins, label)


def verify_fabric_profile(pack: Path, pins: list[dict[str, Any]], manifest: dict[str, Any]) -> None:
    reject_tree_links(pack)
    profile_path = pack / "minecraftinstance.json"
    if not profile_path.is_file():
        raise RuntimeError(f"Missing Fabric profile manifest in client pack: {profile_path}")
    profile = json.loads(profile_path.read_text(encoding="utf-8-sig"))
    loader_spec = manifest.get("loader") or {"name": "fabric", "game_version": "1.21.1"}
    expected_loader = str(loader_spec.get("name", "fabric")).lower()
    expected_version = str(loader_spec.get("version", ""))
    expected_game = str(loader_spec.get("game_version", "1.21.1"))
    game_version = str(profile.get("gameVersion", ""))
    base = profile.get("baseModLoader") or {}
    loader_name = str(base.get("name", "")).lower()
    loader_mc = str(base.get("minecraftVersion", ""))
    if game_version != expected_game or loader_mc != expected_game:
        raise RuntimeError(
            f"Client pack game version mismatch: gameVersion={game_version!r} "
            f"minecraftVersion={loader_mc!r}, expected {expected_game!r}"
        )
    allowed_names = {expected_loader}
    if expected_version:
        allowed_names.add(f"{expected_loader}-{expected_version}".lower())
    if loader_name not in allowed_names:
        raise RuntimeError(
            f"Client pack loader mismatch: {loader_name!r}, expected one of {sorted(allowed_names)}"
        )
    verify_installed_mods(pack / "mods", pins, "client_pack")
    print(f"CLIENT_PROFILE_OK=loader:{loader_name} game:{game_version}", flush=True)


def install_stock_template(
    template: Path,
    dest: Path,
    source_mods: Path,
    pins: list[dict[str, Any]],
    port: int,
    manifest: dict[str, Any],
    *,
    work: Path,
) -> Path:
    """Copy a stock Fabric server template into dest and install pinned original mods."""
    safe_copytree(template, dest, work=work, ignore_names=STOCK_IGNORE_NAMES)
    for name in ("world", "logs"):
        p = dest / name
        if p.exists():
            shutil.rmtree(p)
    (dest / "eula.txt").write_text("eula=true\n", encoding="utf-8")
    props = {
        "server-ip": "127.0.0.1",
        "server-port": str(port),
        "online-mode": "false",
        "level-seed": str(manifest.get("level_seed", "4242")),
        "view-distance": "4",
        "simulation-distance": "4",
        "spawn-protection": "0",
        "level-name": "world",
        "enforce-secure-profile": "false",
        "max-tick-time": "-1",
    }
    props.update({str(k): str(v) for k, v in manifest.get("server_properties_extra", {}).items()})
    (dest / "server.properties").write_text(
        "".join(f"{k}={v}\n" for k, v in props.items()), encoding="utf-8"
    )
    copy_pinned_mods(source_mods, dest / "mods", pins, f"stock:{dest.name}")
    launcher_spec = manifest.get("fabric_launcher")
    if launcher_spec:
        lp = Path(launcher_spec)
        launcher = lp if lp.is_absolute() else dest / lp
    else:
        candidates = sorted(dest.glob("fabric-*.jar")) or sorted(dest.glob("fabric-server-launch.jar"))
        if not candidates:
            raise RuntimeError("No Fabric launcher jar found in " + str(dest))
        launcher = candidates[0]
    if is_link(launcher) or not launcher.is_file():
        raise RuntimeError(f"Fabric launcher jar missing or linked: {launcher}")
    expected_sha = manifest.get("fabric_launcher_sha256")
    if expected_sha:
        actual_sha = file_sha256(launcher)
        if actual_sha != str(expected_sha).lower():
            raise RuntimeError(
                f"Fabric launcher sha256 mismatch ({launcher.name}): "
                f"{actual_sha} != {expected_sha}"
            )
    print(f"STOCK_LAUNCHER_OK={launcher.name}", flush=True)
    return launcher.resolve()


class Server:
    def __init__(self, proc: subprocess.Popen[str], log: Path, *, allow_stdin: bool):
        self.proc = proc
        self.log = log
        self.allow_stdin = allow_stdin
        self._all: list[str] = []
        self._lock = threading.Lock()
        self._cond = threading.Condition(self._lock)
        self._eof = False
        self._thread = threading.Thread(target=self._drain, daemon=True)
        self._thread.start()

    def _drain(self) -> None:
        assert self.proc.stdout is not None
        with self.log.open("w", encoding="utf-8", errors="replace") as out:
            for line in self.proc.stdout:
                out.write(line)
                out.flush()
                with self._cond:
                    self._all.append(line)
                    self._cond.notify_all()
        with self._cond:
            self._eof = True
            self._cond.notify_all()

    def mark(self) -> int:
        with self._lock:
            return len(self._all)

    def lines_since(self, since: int) -> list[str]:
        with self._lock:
            return list(self._all[since:])

    def text(self, since: int = 0) -> str:
        with self._lock:
            return "".join(self._all[since:])

    def wait_for_predicate(
        self,
        pred: Callable[[str], bool],
        desc: str,
        seconds: int = 180,
        *,
        since: int = 0,
    ) -> str:
        end = time.monotonic() + seconds
        cursor = since
        while True:
            with self._cond:
                while cursor < len(self._all):
                    line = self._all[cursor]
                    cursor += 1
                    if pred(line):
                        return line
                if self._eof or self.proc.poll() is not None:
                    if cursor < len(self._all):
                        continue
                    raise RuntimeError(
                        f"Process exited {self.proc.returncode} while waiting for {desc}: "
                        + "".join(self._all[since:])[-2000:]
                    )
                remaining = end - time.monotonic()
                if remaining <= 0:
                    raise RuntimeError(
                        f"Timeout waiting for {desc}: " + "".join(self._all[since:])[-2000:]
                    )
                self._cond.wait(timeout=min(1.0, remaining))

    def wait_for(self, needle: str, seconds: int = 180, *, since: int = 0) -> str:
        return self.wait_for_predicate(lambda line: needle in line, repr(needle), seconds, since=since)

    def command(self, text: str) -> None:
        if not self.allow_stdin:
            raise RuntimeError(f"Refusing to write to stdin of non-stdin server (Rust host): {text!r}")
        assert self.proc.stdin is not None
        self.proc.stdin.write(text + "\n")
        self.proc.stdin.flush()

    def stop(self) -> None:
        if self.proc.poll() is None:
            if self.allow_stdin:
                try:
                    self.command("stop")
                except Exception:
                    self.proc.terminate()
            else:
                self.proc.terminate()
        try:
            self.proc.wait(timeout=45)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=10)
        self._thread.join(timeout=5)


def start_stock_server(world: Path, java: str, launcher: Path, server_log: Path,
                       env: dict[str, str] | None = None) -> Server:
    proc = subprocess.Popen(
        [java, "-Xmx2G", "-jar", str(launcher.resolve()), "nogui"],
        cwd=str(world.resolve()),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        env=env,
    )
    return Server(proc, server_log, allow_stdin=True)


def query(ctl: Path, control: Path, *args: str) -> dict[str, Any]:
    reply = subprocess.run(
        [str(ctl), "--socket", str(control), *args],
        capture_output=True,
        text=True,
        timeout=65,
    )
    if reply.returncode:
        raise RuntimeError(f"{args}: {reply.stdout} {reply.stderr}")
    return json.loads(reply.stdout)


def new_chat_lines_newest_first(before: list[str], after: list[str]) -> list[str]:
    """Extract newly arrived lines from a newest-first chat-log ring buffer."""
    if not before:
        return list(after)
    if after == before:
        return []
    max_overlap = min(len(before), len(after))
    for k in range(max_overlap, -1, -1):
        if k == 0 or after[len(after) - k:] == before[:k]:
            return after[:len(after) - k]
    return list(after)


def chat_snapshot(q: Callable[..., dict[str, Any]]) -> list[str]:
    return list(q("chat-log", str(CHAT_LOG_LIMIT))["chat"])


def send_chat_and_wait(
    q: Callable[..., dict[str, Any]],
    command: str,
    match_fn: Callable[[str], bool],
    fail_fn: Callable[[str], bool],
    desc: str,
    timeout: int = 15,
) -> str:
    if not command.startswith("/"):
        raise RuntimeError(f"Rust chat command must start with '/': {command!r}")
    before = chat_snapshot(q)
    q("chat", command)
    end = time.monotonic() + timeout
    last_new: list[str] = []
    while time.monotonic() < end:
        after = chat_snapshot(q)
        added = new_chat_lines_newest_first(before, after)
        last_new = added
        # Process oldest-first so the earliest failure or reply wins deterministically.
        for line in reversed(added):
            if fail_fn(line):
                raise RuntimeError(f"Command {command!r} failed: {line}")
            if match_fn(line):
                return line
        q("wait", "2")
    raise RuntimeError(
        f"Timeout waiting for {desc} after {command!r}; new={last_new!r} recent={chat_snapshot(q)[:8]!r}"
    )


def parse_state_string(state: str) -> tuple[str, dict[str, str]]:
    text = state.strip()
    if "[" not in text:
        if "]" in text:
            raise RuntimeError(f"Malformed block state string: {state!r}")
        return text, {}
    if not text.endswith("]"):
        raise RuntimeError(f"Malformed block state string: {state!r}")
    name, rest = text.split("[", 1)
    inner = rest[:-1].strip()
    props: dict[str, str] = {}
    if inner:
        for pair in inner.split(","):
            key, sep, val = pair.partition("=")
            key, val = key.strip(), val.strip()
            if not sep or not key or not val or key in props:
                raise RuntimeError(f"Malformed block state property {pair!r} in {state!r}")
            props[key] = val
    return name.strip(), props


def expected_properties(manifest: dict[str, Any]) -> dict[str, str]:
    props = {str(k): str(v) for k, v in (manifest.get("expected_state_properties") or {}).items()}
    facing = manifest.get("facing")
    if facing is not None:
        facing_s = str(facing)
        if "facing" in props and props["facing"] != facing_s:
            raise RuntimeError(
                f"Manifest conflict: facing={facing_s!r} vs expected_state_properties['facing']={props['facing']!r}"
            )
        props["facing"] = facing_s
    return props


def format_block_predicate(block_id: str, props: dict[str, str]) -> str:
    if not props:
        return block_id
    return f"{block_id}[{','.join(f'{k}={v}' for k, v in sorted(props.items()))}]"


def check_block(block: dict[str, Any], manifest: dict[str, Any], pos: list[int]) -> None:
    if not block.get("loaded"):
        raise RuntimeError(f"Block at {pos} not loaded: {block}")
    if "pos" in block and block["pos"] != pos:
        raise RuntimeError(f"Block pos mismatch: got {block['pos']}, expected {pos}")
    expected_id = manifest["block_id"]
    actual_id = str(block.get("block") or "")
    state_str = str(block.get("state") or "")
    if actual_id != expected_id:
        raise RuntimeError(f"Expected block {expected_id} at {pos}, got {actual_id} ({state_str})")
    state_id, state_props = parse_state_string(state_str)
    if state_id != expected_id:
        raise RuntimeError(f"Expected state block {expected_id} at {pos}, got {state_str!r}")
    extra_props = block.get("properties")
    if isinstance(extra_props, dict):
        for k, v in extra_props.items():
            if k in state_props and str(state_props[k]) != str(v):
                raise RuntimeError(
                    f"Conflicting state vs properties for {k}: {state_props[k]!r} vs {v!r}"
                )
            state_props.setdefault(str(k), str(v))
    for k, expected_val in expected_properties(manifest).items():
        actual_val = state_props.get(k)
        if actual_val != expected_val:
            raise RuntimeError(
                f"Expected {k}={expected_val} at {pos}, got {k}={actual_val!r} in state={state_str!r}"
            )
    print(
        "BLOCK_OK=" + json.dumps({"pos": pos, "block": actual_id, "state": state_str, "properties": state_props}),
        flush=True,
    )


def check_air(block: dict[str, Any], pos: list[int]) -> None:
    if not block.get("loaded"):
        raise RuntimeError(f"Target position {pos} is not loaded: {block}")
    actual = str(block.get("block") or "")
    if actual != "minecraft:air":
        raise RuntimeError(f"Target position {pos} must be minecraft:air before placement, got {block}")
    print("TARGET_AIR_OK=" + json.dumps(pos), flush=True)


def check_support(block: dict[str, Any], pos: list[int]) -> None:
    if not block.get("loaded"):
        raise RuntimeError(f"Support position {pos} is not loaded: {block}")
    actual = str(block.get("block") or "")
    if actual == "minecraft:air" or not actual:
        raise RuntimeError(f"Support position {pos} must be non-air before placement, got {block}")
    print("SUPPORT_OK=" + json.dumps({"pos": pos, "block": actual}), flush=True)


class _SnbtParser:
    """Minimal strict parser for Minecraft 1.21.1 SNBT emitted by `data get block`."""

    _NUM_RE = re.compile(r"[-+]?(?:\d+\.\d*|\.\d+|\d+)(?:[eE][-+]?\d+)?[bBsSlLfFdD]?")
    _UNQUOTED_RE = re.compile(r"[A-Za-z0-9_.+-]+")

    def __init__(self, text: str):
        self.text = text
        self.i = 0
        self.n = len(text)

    def _ws(self) -> None:
        while self.i < self.n and self.text[self.i].isspace():
            self.i += 1

    def _expect(self, ch: str) -> None:
        self._ws()
        if self.i >= self.n or self.text[self.i] != ch:
            raise RuntimeError(f"SNBT expected {ch!r} at {self.i} in {self.text!r}")
        self.i += 1

    def parse(self) -> Any:
        val = self._value()
        self._ws()
        if self.i != self.n:
            raise RuntimeError(f"SNBT trailing data at {self.i}: {self.text[self.i:]!r}")
        return val

    def _string(self) -> str:
        quote = self.text[self.i]
        self.i += 1
        out: list[str] = []
        while self.i < self.n:
            ch = self.text[self.i]
            self.i += 1
            if ch == "\\":
                if self.i >= self.n:
                    raise RuntimeError(f"SNBT unterminated escape in {self.text!r}")
                out.append(self.text[self.i])
                self.i += 1
            elif ch == quote:
                return "".join(out)
            else:
                out.append(ch)
        raise RuntimeError(f"SNBT unterminated string in {self.text!r}")

    def _key(self) -> str:
        self._ws()
        if self.i < self.n and self.text[self.i] in ('"', "'"):
            return self._string()
        m = self._UNQUOTED_RE.match(self.text, self.i)
        if not m:
            raise RuntimeError(f"SNBT expected key at {self.i} in {self.text!r}")
        self.i = m.end()
        return m.group(0)

    def _compound(self) -> dict[str, Any]:
        self._expect("{")
        out: dict[str, Any] = {}
        self._ws()
        if self.i < self.n and self.text[self.i] == "}":
            self.i += 1
            return out
        while True:
            key = self._key()
            if key in out:
                raise RuntimeError(f"SNBT duplicate key {key!r} in {self.text!r}")
            self._expect(":")
            out[key] = self._value()
            self._ws()
            if self.i < self.n and self.text[self.i] == ",":
                self.i += 1
                self._ws()
                if self.i < self.n and self.text[self.i] == "}":
                    self.i += 1
                    return out
                continue
            self._expect("}")
            return out

    def _list(self) -> list[Any]:
        self._expect("[")
        self._ws()
        if self.i < self.n and self.text[self.i] == "]":
            self.i += 1
            return []
        if self.i + 1 < self.n and self.text[self.i] in "BIL" and self.text[self.i + 1] == ";":
            self.i += 2
            self._ws()
            if self.i < self.n and self.text[self.i] == "]":
                self.i += 1
                return []
        items: list[Any] = []
        while True:
            items.append(self._value())
            self._ws()
            if self.i < self.n and self.text[self.i] == ",":
                self.i += 1
                self._ws()
                if self.i < self.n and self.text[self.i] == "]":
                    self.i += 1
                    return items
                continue
            self._expect("]")
            return items

    def _value(self) -> Any:
        self._ws()
        if self.i >= self.n:
            raise RuntimeError(f"SNBT unexpected EOF in {self.text!r}")
        ch = self.text[self.i]
        if ch == "{":
            return self._compound()
        if ch == "[":
            return self._list()
        if ch in ('"', "'"):
            return self._string()
        m = self._NUM_RE.match(self.text, self.i)
        if m and (m.end() == self.n or self.text[m.end()] in ",}] \t\r\n"):
            tok = m.group(0)
            self.i = m.end()
            suffix = tok[-1].lower() if tok[-1].isalpha() else ""
            body = tok[:-1] if suffix else tok
            if suffix in ("f", "d") or "." in body or "e" in body.lower():
                return float(body)
            return int(body)
        m = self._UNQUOTED_RE.match(self.text, self.i)
        if not m:
            raise RuntimeError(f"SNBT unexpected token at {self.i} in {self.text!r}")
        tok = m.group(0)
        self.i = m.end()
        if tok == "true":
            return True
        if tok == "false":
            return False
        return tok


def parse_snbt(payload: str) -> Any:
    return _SnbtParser(payload).parse()


def parse_save_all_reply(line: str) -> dict[str, int]:
    if "read-only mode" in line or "failed:" in line:
        raise RuntimeError(f"/save-all did not persist world: {line}")
    m = re.search(
        r"\[MC Hyper\]\s*/save-all:\s*saved\s+chunks=(\d+)\s+blocks=(\d+)"
        r"\s*\(regions=(\d+),\s*preserved=(\d+),\s*block_entities=(\d+),\s*players=(\d+),\s*elapsed_ms=(\d+)\)",
        line,
    )
    if not m:
        raise RuntimeError(f"Unrecognized [MC Hyper] /save-all reply: {line}")
    return {
        "chunks": int(m.group(1)),
        "blocks": int(m.group(2)),
        "regions": int(m.group(3)),
        "preserved": int(m.group(4)),
        "block_entities": int(m.group(5)),
        "players": int(m.group(6)),
        "elapsed_ms": int(m.group(7)),
    }


def make_nonce(tag: str) -> str:
    return f"{tag}_{time.monotonic_ns()}_{os.getpid()}"


def stock_confirm_state(server: Server, pos: list[int], manifest: dict[str, Any]) -> None:
    block_id = manifest["block_id"]
    props = expected_properties(manifest)
    predicate = format_block_predicate(block_id, props)
    ok_tok = make_nonce("MOD_STATE_OK")
    end_tok = ok_tok + "_END"
    since = server.mark()
    server.command(f"execute if block {pos[0]} {pos[1]} {pos[2]} {predicate} run say {ok_tok}")
    server.command(f"say {end_tok}")
    server.wait_for_predicate(
        lambda line: line.rstrip().endswith(f"[Server] {end_tok}"),
        end_tok,
        15,
        since=since,
    )
    lines = server.lines_since(since)
    if not any(line.rstrip().endswith(f"[Server] {ok_tok}") for line in lines):
        raise RuntimeError(
            f"Stock Fabric did not confirm exact block state {predicate} at {pos}; lines={lines!r}"
        )
    print(f"STOCK_STATE_OK={predicate}@{pos}", flush=True)


def _nbt_matches(actual: Any, expected: Any) -> bool:
    if isinstance(expected, dict):
        return (
            isinstance(actual, dict)
            and all(k in actual and _nbt_matches(actual[k], v) for k, v in expected.items())
        )
    if isinstance(expected, list):
        return (
            isinstance(actual, list)
            and len(actual) == len(expected)
            and all(_nbt_matches(a, e) for a, e in zip(actual, expected))
        )
    return type(actual) is type(expected) and actual == expected


def stock_confirm_block_entity(server: Server, pos: list[int], manifest: dict[str, Any]) -> dict[str, Any]:
    prefix = f"{pos[0]}, {pos[1]}, {pos[2]} has the following block data: "
    end_tok = make_nonce("MOD_BE_END")
    since = server.mark()
    server.command(f"data get block {pos[0]} {pos[1]} {pos[2]}")
    server.command(f"say {end_tok}")
    server.wait_for_predicate(
        lambda line: line.rstrip().endswith(f"[Server] {end_tok}"),
        end_tok,
        15,
        since=since,
    )
    lines = server.lines_since(since)
    data_lines = [line.strip() for line in lines if prefix in line]
    if not data_lines:
        raise RuntimeError(f"Stock Fabric returned no block entity NBT at {pos}; lines={lines!r}")
    payload = data_lines[-1].split(prefix, 1)[1].strip()
    nbt = parse_snbt(payload)
    if not isinstance(nbt, dict):
        raise RuntimeError(f"Expected compound block entity NBT at {pos}, got: {payload}")
    for axis, expected_coord in zip(("x", "y", "z"), pos):
        if axis in nbt and (type(nbt[axis]) is not int or nbt[axis] != expected_coord):
            raise RuntimeError(
                f"Block entity coordinate mismatch for {axis} at {pos}: got {nbt[axis]!r} in {nbt}"
            )
    expected_be_id = manifest.get("block_entity_id")
    if expected_be_id and nbt.get("id") != expected_be_id:
        raise RuntimeError(
            f"Block entity id mismatch at {pos}: got {nbt.get('id')!r}, expected {expected_be_id!r}"
        )
    expected_fields = manifest.get("expected_be_nbt") or {}
    for key, expected_val in expected_fields.items():
        if key not in nbt or not _nbt_matches(nbt[key], expected_val):
            raise RuntimeError(
                f"Block entity NBT mismatch for {key!r} at {pos}: "
                f"got {nbt.get(key)!r}, expected {expected_val!r} (full={nbt})"
            )
    expected_count = manifest.get("expected_item_count")
    if expected_count is not None:
        require_items_key = bool(manifest.get("require_items_key", True))
        if "Items" not in nbt:
            if require_items_key:
                raise RuntimeError(f"Block entity NBT at {pos} missing required 'Items' key: {nbt}")
            actual_count = 0
        else:
            if not isinstance(nbt["Items"], list):
                raise RuntimeError(f"Block entity 'Items' at {pos} is not a list: {nbt}")
            actual_count = len(nbt["Items"])
        if actual_count != int(expected_count):
            raise RuntimeError(
                f"Block entity item count mismatch at {pos}: got {actual_count}, expected {expected_count} ({nbt})"
            )
        print(f"STOCK_BE_ITEMS_OK={actual_count}", flush=True)
    print("STOCK_BE_NBT_OK=" + json.dumps({"pos": pos, "nbt": nbt}, sort_keys=True), flush=True)
    return nbt


def stock_confirm_inventory(server: Server, expected: dict[str, int], player: str = "HorizonProbe") -> str:
    marker = f"{player} has the following entity data: "
    end_tok = make_nonce("MOD_INV_END")
    since = server.mark()
    server.command(f"data get entity {player} Inventory")
    server.command(f"say {end_tok}")
    server.wait_for_predicate(
        lambda line: line.rstrip().endswith(f"[Server] {end_tok}"),
        end_tok,
        15,
        since=since,
    )
    lines = server.lines_since(since)
    inv_lines = [line.strip() for line in lines if marker in line]
    if not inv_lines:
        raise RuntimeError(f"Stock Fabric returned no {player} inventory data; lines={lines!r}")
    line = inv_lines[-1]
    check_inventory(line, expected, player=player)
    print("STOCK_INVENTORY_OK=" + json.dumps(expected, sort_keys=True), flush=True)
    return line


def smoke_stock(manifest: dict[str, Any], work: Path) -> None:
    """Stock-only verification: boot stock Fabric with smoke_world and verify via stdin."""
    pins = mod_pins(manifest)
    source_mods = Path(manifest["mods_dir"])
    template = Path(manifest["stock_template"])
    source_world = Path(manifest["smoke_world"])
    java = check_java_version(manifest.get("java", "java"), int(manifest.get("expected_java_major", 21)))
    pos = [int(v) for v in manifest.get("smoke_pos", manifest["pos"])]
    work.mkdir(parents=True, exist_ok=True)
    ensure_disjoint(work, {
        "mods_dir": source_mods,
        "stock_template": template,
        "smoke_world": source_world,
    })
    mods_before = tree_snapshot(source_mods)
    world_before = tree_snapshot(source_world, ignore_names=("session.lock",))
    world = work / "stock-smoke"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    launcher = install_stock_template(template, world, source_mods, pins, port, manifest, work=work)
    safe_copytree(source_world, world / "world", work=work)
    server = start_stock_server(world, java, launcher, work / "stock-smoke.log")
    try:
        server.wait_for("Done (", 180)
        print("STOCK_SMOKE_READY=1", flush=True)
        stock_confirm_state(server, pos, manifest)
        stock_confirm_block_entity(server, pos, manifest)
        print("STOCK_SMOKE_OK=1", flush=True)
    finally:
        server.stop()
        verify_installed_mods(world / "mods", pins, "stock_smoke_after")
        if tree_snapshot(source_mods) != mods_before:
            raise RuntimeError("Source mods_dir mutated during smoke_stock")
        if tree_snapshot(source_world, ignore_names=("session.lock",)) != world_before:
            raise RuntimeError("Source smoke_world mutated during smoke_stock")
        print("SMOKE_READONLY_OK=1", flush=True)


def stage_host_binary(host: Path, manifest: dict[str, Any]) -> Path:
    bin_name = "mchyper-server.exe" if os.name == "nt" else "mchyper-server"
    host_dir_raw = os.environ.get("MCHYPER_HOST_DIR") or manifest.get("host_dir")
    if host_dir_raw:
        src_dir = Path(host_dir_raw)
        if not src_dir.is_dir():
            raise RuntimeError(f"host_dir not found: {src_dir}")
        host.mkdir(parents=True, exist_ok=True)
        for name in (bin_name, *HOST_SIDECARS):
            src = src_dir / name
            if not src.is_file():
                raise RuntimeError(f"Missing required Rust host artifact: {src}")
            shutil.copyfile(src, host / name)
        if os.name != "nt":
            (host / bin_name).chmod(0o755)
    host_bin = host / bin_name
    if not host_bin.is_file():
        raise RuntimeError(
            f"Missing Rust host binary {host_bin}; set MCHYPER_HOST_DIR or manifest host_dir "
            "or pre-stage host binary + sidecars"
        )
    for name in HOST_SIDECARS:
        sidecar = host / name
        if not sidecar.is_file():
            raise RuntimeError(f"Missing Rust host sidecar {sidecar}")
    return host_bin


def ensure_server_mojang_jar(game: Path, template: Path, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    cached_inner = template / "versions" / "1.21.1" / "server-1.21.1.jar"
    if cached_inner.is_file():
        shutil.copyfile(cached_inner, dest)
        return
    jar = download(
        f"https://piston-data.mojang.com/v1/objects/{MOJANG_1_21_1_SHA1}/server.jar",
        game / "stock-1.21.1.jar",
        MOJANG_1_21_1_SHA1,
    )
    if file_sha1(jar) != MOJANG_1_21_1_SHA1:
        raise RuntimeError(f"Mojang server jar sha1 mismatch: {jar}")
    with zipfile.ZipFile(jar) as bundle:
        dest.write_bytes(bundle.read("META-INF/versions/1.21.1/server-1.21.1.jar"))


def check_no_stale_outputs(work: Path, *, allow_existing_host: bool) -> None:
    stale = [
        work / "place.sock",
        work / "rejoin.sock",
        work / "stock_reopen.sock",
        work / "placement-before.png",
        work / "placement.png",
        work / "rejoin.png",
        work / "stock_reopen.png",
        work / "client-profile",
        work / "host" / "world",
        work / "host" / "stock-reopen",
    ]
    if not allow_existing_host:
        stale.append(work / "host")
    found = [str(p) for p in stale if p.exists()]
    if found:
        raise RuntimeError(
            "Refusing to reuse stale work artifacts (use a fresh disposable work dir): "
            + ", ".join(found)
        )


def parse_setblock_command(cmd: str) -> tuple[int, int, int, str] | None:
    parts = cmd.strip().split()
    if len(parts) == 5 and parts[0] == "/setblock":
        try:
            bx, by, bz = int(parts[1]), int(parts[2]), int(parts[3])
        except ValueError:
            return None
        block = parts[4].lower()
        if ":" not in block:
            block = "minecraft:" + block
        return bx, by, bz, block
    return None


def resolve_give_command(manifest: dict[str, Any], item_id: str, give_count: int) -> str:
    cmd = manifest.get("give_command")
    if cmd is None:
        return f"/give {item_id} {give_count}"
    cmd_s = str(cmd).strip()
    if not cmd_s.startswith("/"):
        cmd_s = "/" + cmd_s
    parts = cmd_s.split()
    if len(parts) != 3 or parts[0] != "/give" or parts[1] != item_id or parts[2] != str(give_count):
        raise RuntimeError(
            f"Invalid Rust chat give_command {cmd!r}; expected '/give {item_id} {give_count}' (no player name)"
        )
    return cmd_s


def play(work: Path, game: Path, ctl: Path, binary: Path, pack: str, *display: str) -> None:
    manifest = load_manifest(work)
    pins = mod_pins(manifest)
    source_mods = Path(manifest["mods_dir"])
    template = Path(manifest["stock_template"])
    baseline_world = Path(manifest["baseline_world"])
    pack_dir = Path(pack)
    java = check_java_version(manifest.get("java", "java"), int(manifest.get("expected_java_major", 21)))
    java_home = str(Path(shutil.which(java) or java).resolve().parent.parent)
    pos = [int(v) for v in manifest["pos"]]
    support_pos = [int(v) for v in manifest.get("support_pos", [pos[0], pos[1] - 1, pos[2]])]
    item_id = str(manifest.get("item_id", manifest["block_id"]))
    block_entity_id = manifest.get("block_entity_id")
    give_count = int(manifest.get("give_count", 3))
    after_place_count = int(manifest.get("expected_after_place_count", give_count - 1))
    if give_count < 2 or after_place_count != give_count - 1:
        raise RuntimeError(
            f"Expected single-block placement decrement: give_count={give_count}, "
            f"expected_after_place_count={after_place_count}"
        )
    gpu = os.environ.get("HYPER_GPU_PROOF") == "1"
    two_players = os.environ.get("HYPER_SECOND_PLAYER") == "1"
    observer_name = "HorizonObserver"

    ensure_disjoint(work, {
        "mods_dir": source_mods,
        "stock_template": template,
        "baseline_world": baseline_world,
        "client_pack": pack_dir,
    })
    allow_existing_host = not (os.environ.get("MCHYPER_HOST_DIR") or manifest.get("host_dir"))
    check_no_stale_outputs(work, allow_existing_host=allow_existing_host)

    # Read-only input verification & snapshots before touching work/.
    verify_installed_mods(source_mods, pins, "source_mods")
    verify_fabric_profile(pack_dir, pins, manifest)
    mods_before = tree_snapshot(source_mods)
    baseline_before = tree_snapshot(baseline_world, ignore_names=("session.lock",))
    pack_before = tree_snapshot(pack_dir)
    client_profile = work / "client-profile"
    safe_copytree(pack_dir, client_profile, work=work)

    host = work / "host"
    host_bin = stage_host_binary(host, manifest)
    original = host / "world"
    original.mkdir(parents=True, exist_ok=True)
    # The same installed loader selection must reach the Rust pack discovery.
    # A merged jar alone can expose several incompatible loader descriptors.
    shutil.copyfile(client_profile / "minecraftinstance.json", original / "minecraftinstance.json")
    if (client_profile / "config").is_dir():
        safe_copytree(client_profile / "config", original / "config", work=work)
    libraries = template / "libraries"
    if manifest.get("fabric_loader_sha256"):
        loader_version = str(manifest["loader"]["version"])
        loader = libraries / "net" / "fabricmc" / "fabric-loader" / loader_version / f"fabric-loader-{loader_version}.jar"
        if not loader.is_file() or file_sha256(loader) != manifest["fabric_loader_sha256"]:
            raise RuntimeError(f"Installed Fabric Loader failed its SHA-256 pin: {loader}")
    if libraries.is_dir():
        safe_copytree(libraries, original / "libraries", work=work)
    ensure_server_mojang_jar(game, template, original / "libraries" / "server-mojang.jar")
    (original / "eula.txt").write_text("eula=true\n", encoding="utf-8")
    (work / "player").mkdir(parents=True, exist_ok=True)
    (work / "player" / "options.txt").write_text("onboardAccessibility:false\nrenderDistance:4\n", encoding="utf-8")
    if two_players:
        (work / "observer").mkdir()
        shutil.copyfile(work / "player" / "options.txt", work / "observer" / "options.txt")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    address = f"127.0.0.1:{port}"
    (original / "server.properties").write_text(
        f"server-ip=127.0.0.1\nserver-port={port}\nonline-mode=false\n"
        f"level-seed={manifest.get('level_seed', '4242')}\n"
        "view-distance=4\nsimulation-distance=4\nspawn-protection=0\nlevel-name=world\n"
        "enforce-secure-profile=false\nmax-tick-time=-1\n",
        encoding="utf-8",
    )

    # Disposable copy of clean baseline world + pinned original mods for Rust jar discovery.
    safe_copytree(baseline_world, original / "world", work=work)
    copy_pinned_mods(source_mods, original / "mods", pins, "rust_initial")

    give_cmd = resolve_give_command(manifest, item_id, give_count)
    saved_pos: list[float] | None = None
    expected_saved_items: dict[str, int] | None = None
    observer_saved_pos: list[float] | None = None
    observer_saved_items: dict[str, int] | None = None
    modes = ["place", "rejoin", "stock_reopen"]

    try:
        for mode in modes:
            print("PHASE=" + mode, flush=True)
            control = work / (mode + ".sock")
            server_log = work / (mode + ".log")
            stock = mode == "stock_reopen"
            if stock:
                world = host / "stock-reopen"
                launcher = install_stock_template(template, world, source_mods, pins, port, manifest, work=work)
                safe_copytree(original / "world", world / "world", work=work)
                command = [java, "-Xmx2G", "-jar", str(launcher), "nogui"]
                cwd = world
                env = None
            else:
                world = original
                verify_installed_mods(world / "mods", pins, f"rust_before_{mode}")
                command = [
                    str(host_bin), "--serve", "--pack", ".", "--vanilla",
                    "--multiplayer", "--aot-cache", str(work / "aot"), "--bind", address,
                ]
                if mode == "place":
                    command.append("--save-world")
                cwd = world
                env = dict(os.environ, MCHYPER_TRACE_WIRE="1", JAVA_HOME=java_home)

            proc = subprocess.Popen(
                command,
                cwd=cwd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                env=env,
            )
            server = Server(proc, server_log, allow_stdin=stock)
            clients: list[tuple[Path, subprocess.Popen[bytes]]] = []

            def q(*args: str) -> dict[str, Any]:
                return query(ctl, control, *args)

            observer_control = work / f"{mode}-observer.sock"

            def observe(*args: str) -> dict[str, Any]:
                return query(ctl, observer_control, *args)

            def start_client(name: str, endpoint: Path, player: str, log: str) -> None:
                client_env = dict(os.environ, JAVA_HOME=java_home)
                client_env.setdefault("HORIZON_NO_AUDIO", "1")
                if player == "observer":
                    client_env["HORIZON_HOME"] = str(work / "observer-home")
                popen_kwargs: dict[str, Any] = {}
                if os.name != "nt":
                    popen_kwargs["start_new_session"] = True
                with (work / log).open("a", encoding="utf-8") as boot:
                    client = subprocess.Popen(
                        [
                            *display, str(binary),
                            "--player-dir", str(work / player),
                            "--resources", str(work / "resources"),
                            "--game-dir", str(client_profile),
                            "--offscreen",
                            "--width", "640", "--height", "360",
                            "--control-socket", str(endpoint),
                            "--server", address,
                            "--name", name,
                        ],
                        stdout=boot,
                        stderr=subprocess.STDOUT,
                        env=client_env,
                        **popen_kwargs,
                    )
                clients.append((endpoint, client))
                end = time.monotonic() + (2400 if gpu else 120)
                while time.monotonic() < end:
                    if endpoint.exists():
                        query(ctl, endpoint, "wait-ready", "45")
                        return
                    if client.poll() is not None:
                        raise RuntimeError(f"{name} exited {client.returncode}; see {work / log}")
                    if server.proc.poll() is not None:
                        raise RuntimeError(f"server exited {server.proc.returncode}: {server.text()[-1200:]}")
                    time.sleep(0.25)  # watch-run: ok — waiting for control socket file created by desktop client process
                raise RuntimeError(f"{name} control socket not ready: " + server.text()[-1200:])

            try:
                needle = "Done (" if stock else "listening on"
                server.wait_for(needle, 180)
                start_client("HorizonProbe", control, "player", "boot.log")
                if two_players:
                    start_client(observer_name, observer_control, "observer", "observer-boot.log")
                    print("OBSERVER_READY=" + mode, flush=True)
                print("CONTROL_READY=1", flush=True)
                pos_s = [str(v) for v in pos]
                sup_s = [str(v) for v in support_pos]

                position = q("state")["player"]["position"]
                print("POSITION=" + json.dumps(position), flush=True)

                if mode == "place":
                    expected_start = manifest.get("expected_initial_player_pos")
                    if expected_start is not None and math.dist(position, expected_start) > POS_TOLERANCE:
                        raise RuntimeError(
                            f"Unexpected initial position {position}, expected {expected_start}"
                        )
                    initial_counts = dict(q("inventory")["counts"])
                    print("INITIAL_INVENTORY=" + json.dumps(initial_counts, sort_keys=True), flush=True)
                    expected_init_inv = manifest.get("expected_initial_inventory")
                    if expected_init_inv is not None and initial_counts != expected_init_inv:
                        raise RuntimeError(
                            f"Initial inventory mismatch: got {initial_counts}, expected {expected_init_inv}"
                        )
                    if initial_counts.get(item_id, 0) != 0:
                        raise RuntimeError(
                            f"Stale {item_id} already present in initial inventory: {initial_counts}"
                        )

                    # Setup via Horizon chat only (Rust ignores stdin).
                    for raw_cmd in manifest.get(
                        "before_place_commands",
                        [
                            f"/setblock {support_pos[0]} {support_pos[1]} {support_pos[2]} minecraft:stone",
                            f"/setblock {pos[0]} {pos[1]} {pos[2]} minecraft:air",
                        ],
                    ):
                        cmd = raw_cmd if str(raw_cmd).startswith("/") else "/" + str(raw_cmd)
                        parsed = parse_setblock_command(cmd)
                        if parsed is None:
                            raise RuntimeError(f"Unsupported Rust chat setup command: {cmd!r}")
                        bx, by, bz, expected_block = parsed
                        reply = send_chat_and_wait(
                            q,
                            cmd,
                            lambda line, b=expected_block, x=bx, y=by, z=bz: (
                                f"[MC Hyper] /setblock: placed {b} " in line
                                and line.rstrip().endswith(f" at {x},{y},{z}")
                            ),
                            lambda line: "[MC Hyper] /setblock failed:" in line or "/setblock usage:" in line,
                            f"[MC Hyper] /setblock {expected_block} at {bx},{by},{bz}",
                            timeout=15,
                        )
                        print("SETUP_REPLY=" + reply, flush=True)

                    check_support(q("block", *sup_s), support_pos)
                    check_air(q("block", *pos_s), pos)

                    if two_players:
                        check_air(observe("block", *pos_s), pos)
                        observer_initial = dict(observe("inventory")["counts"])
                        send_chat_and_wait(
                            observe, "/give minecraft:torch 2",
                            lambda line: "[MC Hyper] /give: gave 2xminecraft:torch " in line,
                            lambda line: "[MC Hyper] /give failed:" in line,
                            "observer inventory setup", timeout=15,
                        )
                        observe("wait", "10")
                        observer_saved_items = {**observer_initial, "minecraft:torch": observer_initial.get("minecraft:torch", 0) + 2}
                        if dict(observe("inventory")["counts"]) != observer_saved_items:
                            raise RuntimeError("Observer inventory did not receive its own two torches")

                    goto = manifest.get("player_goto")
                    if goto:
                        q("goto", *[str(v) for v in goto], "--near", str(manifest.get("player_goto_near", "0.5")), "--timeout", "15")
                        q("wait", "10")
                        moved = q("state")["player"]["position"]
                        print("MOVED=" + json.dumps(moved), flush=True)
                        if math.dist(moved, goto) > float(manifest.get("player_goto_tol", 0.5)):
                            raise RuntimeError(f"player_goto failed: got {moved}, target {goto}")
                    look = manifest.get("player_look")
                    if look:
                        q("look", *[str(v) for v in look])
                        q("wait", "4")

                    give_reply = send_chat_and_wait(
                        q,
                        give_cmd,
                        lambda line: f"[MC Hyper] /give: gave {give_count}x{item_id} " in line,
                        lambda line: "[MC Hyper] /give failed:" in line,
                        f"[MC Hyper] /give {give_count}x{item_id} reply",
                        timeout=15,
                    )
                    print("GIVE_REPLY=" + give_reply, flush=True)

                    expected_before_place = {**initial_counts, item_id: give_count}
                    end = time.monotonic() + 30
                    got_inv: dict[str, int] = {}
                    while time.monotonic() < end:
                        got_inv = dict(q("inventory")["counts"])
                        if got_inv == expected_before_place:
                            break
                        q("wait", "2")
                    print("GAVE_INVENTORY=" + json.dumps(got_inv, sort_keys=True), flush=True)
                    if got_inv != expected_before_place:
                        raise RuntimeError(
                            f"Inventory after /give mismatch: got {got_inv}, expected {expected_before_place}"
                        )

                    q("screenshot", str(work / "placement-before.png"))
                    place_res = q("place", pos_s[0], pos_s[1], pos_s[2], "--item", item_id)
                    print("PLACE_RESULT=" + json.dumps(place_res), flush=True)
                    q("wait", "10")
                    q("screenshot", str(work / "placement.png"))
                    block = q("block", *pos_s)
                    print("PLACED_BLOCK=" + json.dumps(block), flush=True)
                    check_block(block, manifest, pos)

                    expected_saved_items = {**initial_counts, item_id: after_place_count}
                    after_place_inv = dict(q("inventory")["counts"])
                    print("AFTER_PLACE_INVENTORY=" + json.dumps(after_place_inv, sort_keys=True), flush=True)
                    if after_place_inv != expected_saved_items:
                        raise RuntimeError(
                            f"Inventory decrement mismatch ({give_count}->{after_place_count}): "
                            f"got {after_place_inv}, expected {expected_saved_items}"
                        )
                    saved_pos = q("state")["player"]["position"]
                    print("SAVED_POSITION=" + json.dumps(saved_pos), flush=True)
                    if two_players:
                        observer_block = observe("block", *pos_s)
                        check_block(observer_block, manifest, pos)
                        observer_saved_pos = observe("state")["player"]["position"]
                        print("OBSERVER_SAVED=" + json.dumps({"block": observer_block, "position": observer_saved_pos,
                                                               "inventory": observer_saved_items}), flush=True)

                    save_reply = send_chat_and_wait(
                        q,
                        "/save-all",
                        lambda line: "[MC Hyper] /save-all: saved " in line,
                        lambda line: "[MC Hyper] /save-all failed:" in line or "read-only mode" in line,
                        "[MC Hyper] /save-all reply",
                        timeout=30,
                    )
                    print("SAVE_REPLY=" + save_reply, flush=True)
                    save_stats = parse_save_all_reply(save_reply)
                    print("SAVE_STATS=" + json.dumps(save_stats, sort_keys=True), flush=True)
                    if save_stats["chunks"] < 1 or save_stats["blocks"] < 1 or save_stats["players"] < len(clients):
                        raise RuntimeError(f"Insufficient /save-all counts: {save_stats}")
                    if block_entity_id and save_stats["block_entities"] < 1:
                        raise RuntimeError(
                            f"Expected block_entities >= 1 for {block_entity_id} in /save-all reply: {save_stats}"
                        )
                    print("SAVE_OK=1", flush=True)

                elif mode == "rejoin":
                    assert saved_pos is not None and expected_saved_items is not None
                    if math.dist(saved_pos, position) > POS_TOLERANCE:
                        raise RuntimeError(
                            f"Position diverged across Rust restart: saved={saved_pos} rejoin={position}"
                        )
                    inv = dict(q("inventory")["counts"])
                    print("REJOIN_INVENTORY=" + json.dumps(inv, sort_keys=True), flush=True)
                    if inv != expected_saved_items:
                        raise RuntimeError(
                            f"Inventory diverged across Rust restart: got {inv}, expected {expected_saved_items}"
                        )
                    block = q("block", *pos_s)
                    print("REJOIN_BLOCK=" + json.dumps(block), flush=True)
                    check_block(block, manifest, pos)
                    q("screenshot", str(work / "rejoin.png"))
                    print("RUST_REJOIN_OK=1", flush=True)

                elif mode == "stock_reopen":
                    assert saved_pos is not None and expected_saved_items is not None
                    if math.dist(saved_pos, position) > POS_TOLERANCE:
                        raise RuntimeError(
                            f"Position diverged on stock Fabric reopen: saved={saved_pos} stock={position}"
                        )
                    inv = dict(q("inventory")["counts"])
                    print("STOCK_REOPEN_CLIENT_INVENTORY=" + json.dumps(inv, sort_keys=True), flush=True)
                    if inv != expected_saved_items:
                        raise RuntimeError(
                            f"Client inventory diverged on stock Fabric reopen: got {inv}, expected {expected_saved_items}"
                        )
                    block = q("block", *pos_s)
                    print("STOCK_REOPEN_BLOCK=" + json.dumps(block), flush=True)
                    check_block(block, manifest, pos)
                    # Independent stock Fabric server-side verification via stdin only.
                    stock_confirm_state(server, pos, manifest)
                    stock_confirm_block_entity(server, pos, manifest)
                    stock_confirm_inventory(server, expected_saved_items)
                    q("screenshot", str(work / "stock_reopen.png"))
                    print("STOCK_REOPEN_OK=1", flush=True)

                if two_players and mode != "place":
                    assert observer_saved_pos is not None and observer_saved_items is not None
                    observer_block = observe("block", *pos_s)
                    check_block(observer_block, manifest, pos)
                    observer_pos = observe("state")["player"]["position"]
                    observer_items = dict(observe("inventory")["counts"])
                    if math.dist(observer_saved_pos, observer_pos) > POS_TOLERANCE or observer_items != observer_saved_items:
                        raise RuntimeError(f"Observer state diverged at {mode}: position={observer_pos}, inventory={observer_items}")
                    if stock:
                        stock_confirm_inventory(server, observer_saved_items, observer_name)
                    print("OBSERVER_RECOVERED=" + json.dumps({"phase": mode, "block": observer_block,
                                                               "position": observer_pos, "inventory": observer_items}), flush=True)

                for endpoint, client in reversed(clients):
                    query(ctl, endpoint, "quit")
                    if client.wait(timeout=25):
                        raise RuntimeError(f"Horizon exit failed at {endpoint.name}")
                print(
                    {
                        "place": "MOD_BLOCK_PLACE_OK=1",
                        "rejoin": "MOD_BLOCK_REJOIN_OK=1",
                        "stock_reopen": "MOD_BLOCK_STOCK_REOPEN_OK=1",
                    }[mode],
                    flush=True,
                )
            finally:
                for _, client in reversed(clients):
                    if client.poll() is not None:
                        continue
                    if os.name == "nt":
                        client.terminate()
                    else:
                        os.killpg(client.pid, 15)
                    try:
                        client.wait(timeout=20)
                    except Exception:
                        client.kill()
                server.stop()
                verify_installed_mods(world / "mods", pins, f"{mode}_after")
    finally:
        if tree_snapshot(source_mods) != mods_before:
            raise RuntimeError("Source mods_dir mutated during run")
        if tree_snapshot(baseline_world, ignore_names=("session.lock",)) != baseline_before:
            raise RuntimeError("Source baseline_world mutated during run")
        if tree_snapshot(pack_dir) != pack_before:
            raise RuntimeError("Client pack mutated during run")
        print("SOURCE_READONLY_OK=1", flush=True)


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--smoke-stock":
        work = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(".")
        smoke_stock(load_manifest(work), work)
    else:
        play(Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), Path(sys.argv[4]), sys.argv[5], *sys.argv[6:])
