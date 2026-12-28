#!/usr/bin/env bun
/**
 * Every wrong 8x8 spot of every scene at once, what stands there, and which spots share a cause.
 * Only screens and the HUD are scored by pictures; the world is scored by numbers (`truth-pack/score.ts --family blocks`),
 * and its scenes are here to look at.
 *
 *   bun tools/wrong-spots.ts                     # draw what changed, score it, group every wrong spot
 *   bun tools/wrong-spots.ts --scene nether,end_ # each wrong spot of the scenes so named
 *
 * One wrong spot fails a scene (`fine_1x1_cell_min`), so the scenes with one or two are the nearest
 * points, and a block wrong in twenty scenes is one cause worth twenty. Spots are in GUI pixels / 8:
 * times 16 gives the pixel in a 1280x720 frame.
 *
 * What stands there: from each wrong point the recorded camera's ray runs through the recorded chunks
 * and entities. `oak_leaves>stone 31m` is leaves with stone behind them, the first 31 blocks away.
 * `sky` met nothing: a cloud, a particle, the sun, or a thing no packet places. HUD, hand and screens
 * lie over all of it.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import zlib from "node:zlib";

const ROOT = path.resolve(import.meta.dir, "..");
// The scorer's own: how close a pixel must be, and how many of a spot's.
const NEAR = 0.14;
const ENOUGH = 0.45;

// The scorer's own too: how sharp an edge the client must have beside the point.
const EDGE = 16;
const FRAMES = path.join(ROOT, ".scratch/frames");
const REC = path.join(ROOT, "truth-pack/recordings");

type Rgb = [number, number, number];
type Vec = [number, number, number];
interface Spot { x: number; y: number; truth: Rgb; ours: Rgb; there: string; first: string; blank: boolean }
interface Cell { x: number; y: number; points: Uint8Array }

/** Where each scene starts in the unpacked file. */
const starts = new Map<string, number>();

function recorded(): Map<string, Cell[]> {
  const b = packed("stock_1_21_1_fine.pack.gz.b64");
  const scenes = new Map<string, Cell[]>();
  let at = 4;
  for (let i = b.readUInt32LE(0); i > 0; i--) {
    const nameLength = b.readUInt16LE(at);
    const size = b.readUInt32LE(at + 2);
    const name = b.toString("utf8", at + 6, at + 6 + nameLength);
    at += 6 + nameLength;
    starts.set(name, at);
    const end = at + size;
    const cells: Cell[] = [];
    at += 2;
    while (at + 3 <= end) {
      const n = b[at + 2]!;
      cells.push({ x: b[at]!, y: b[at + 1]!, points: b.subarray(at + 3, at + 3 + 4 * n) });
      at += 3 + 4 * n;
    }
    at = end;
    scenes.set(name, cells);
  }
  return scenes;
}

function png(file: string) {
  const d = fs.readFileSync(file);
  const parts: Buffer[] = [];
  let width = 0, height = 0, channels = 0;
  for (let at = 8; at < d.length; ) {
    const n = d.readUInt32BE(at);
    const kind = d.toString("latin1", at + 4, at + 8);
    if (kind === "IHDR") {
      width = d.readUInt32BE(at + 8);
      height = d.readUInt32BE(at + 12);
      channels = d[at + 17] === 6 ? 4 : 3;
    }
    if (kind === "IDAT") parts.push(d.subarray(at + 8, at + 8 + n));
    at += 12 + n;
  }
  const raw = zlib.inflateSync(Buffer.concat(parts));
  const stride = width * channels;
  const out = new Uint8Array(stride * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)]!;
    const from = y * (stride + 1) + 1;
    const to = y * stride;
    for (let i = 0; i < stride; i++) {
      const a = i >= channels ? out[to + i - channels]! : 0;
      const u = y > 0 ? out[to + i - stride]! : 0;
      let p = 0;
      if (filter === 1) p = a;
      else if (filter === 2) p = u;
      else if (filter === 3) p = (a + u) >> 1;
      else if (filter === 4) {
        const g = i >= channels && y > 0 ? out[to + i - stride - channels]! : 0;
        const pa = Math.abs(u - g), pb = Math.abs(a - g), pc = Math.abs(a + u - 2 * g);
        p = pa <= pb && pa <= pc ? a : pb <= pc ? u : g;
      }
      out[to + i] = raw[from + i]! + p;
    }
  }
  return { out, stride, channels };
}

/** The picture as the scorer sees it: 640x360, each pixel the mean of four, with its brightness. */
function gui(file: string) {
  const { out, stride, channels } = png(file);
  const rgb = new Uint8Array(640 * 360 * 3), luma = new Uint8Array(640 * 360);
  for (let i = 0; i < luma.length; i++) {
    const at = Math.floor(i / 640) * 2 * stride + (i % 640) * 2 * channels;
    for (let c = 0; c < 3; c++) rgb[i * 3 + c] = (out[at + c]! + out[at + channels + c]! + out[at + stride + c]! + out[at + stride + channels + c]!) >> 2;
    luma[i] = (rgb[i * 3]! * 77 + rgb[i * 3 + 1]! * 150 + rgb[i * 3 + 2]! * 29) >> 8;
  }
  const edge = (x: number, y: number) => {
    let most = 0;
    for (let v = Math.max(0, y - 1); v <= Math.min(358, y + 1); v++)
      for (let u = Math.max(0, x - 1); u <= Math.min(638, x + 1); u++) {
        const i = v * 640 + u;
        most = Math.max(most, Math.abs(luma[i]! - luma[i + 1]!), Math.abs(luma[i]! - luma[i + 640]!));
      }
    return most;
  };
  return { rgb, edge };
}

function wrong(scene: string, cells: Cell[], look: (x: number, y: number) => string): Spot[] {
  const { rgb, edge } = gui(path.join(FRAMES, `${scene}.png`));
  // The client's own depth: how much of each spot it drew anything on.
  const drawn = fs.existsSync(path.join(FRAMES, `${scene}.depth`)) ? fs.readFileSync(path.join(FRAMES, `${scene}.depth`)) : undefined;
  const bad: Spot[] = [];
  for (const { x, y, points } of cells) {
    const n = points.length / 4;
    const truth: Rgb = [0, 0, 0], ours: Rgb = [0, 0, 0];
    const missed: string[] = [];
    let hit = 0;
    for (let k = 0; k < points.length; k += 4) {
      const px = x * 8 + (points[k]! & 7), py = y * 8 + ((points[k]! >> 4) & 7);
      let off = 0;
      for (let c = 0; c < 3; c++) {
        const mine = rgb[(py * 640 + px) * 3 + c]!;
        truth[c]! += points[k + 1 + c]! / n;
        ours[c]! += mine / n;
        off += Math.abs(points[k + 1 + c]! - mine);
      }
      if (off / 765 <= NEAR && edge(px, py) >= EDGE) hit++;
      else missed.push(look(px, py));
    }
    if (n === 0 || hit / n >= ENOUGH) continue;
    const there = tally(missed);
    bad.push({ x, y, truth, ours, there: there.slice(0, 2).map(([w, c]) => `${w} x${c}`).join(", "), first: tally(missed.map((m) => m.split(/[> ]/)[0]!))[0]?.[0] ?? "", blank: !!drawn && drawn[y * 80 + x]! < 64 });
  }
  return bad;
}

function tally(words: string[]): [string, number][] {
  const n = new Map<string, number>();
  for (const w of words) n.set(w, (n.get(w) ?? 0) + 1);
  return [...n].sort((a, b) => b[1] - a[1]);
}

/** A packet's bytes, read in order. */
class Bytes {
  at = 0;
  constructor(readonly b: Buffer) {}
  u8() { return this.b[this.at++]!; }
  skip(n: number) { this.at += n; }
  i16() { this.at += 2; return this.b.readInt16BE(this.at - 2); }
  i32() { this.at += 4; return this.b.readInt32BE(this.at - 4); }
  u64() { this.at += 8; return this.b.readBigUInt64BE(this.at - 8); }
  f64() { this.at += 8; return this.b.readDoubleBE(this.at - 8); }
  long() { // a VarLong
    let v = 0n, shift = 0n, b: number;
    do { b = this.u8(); v |= BigInt(b & 127) << shift; shift += 7n; } while (b & 128);
    return v;
  }
  int() { return Number(BigInt.asIntN(32, this.long())); }
  nbt(kind = this.u8()): void {
    if (kind === 1) this.skip(1);
    else if (kind === 2) this.skip(2);
    else if (kind === 3 || kind === 5) this.skip(4);
    else if (kind === 4 || kind === 6) this.skip(8);
    else if (kind === 7) this.skip(this.i32());
    else if (kind === 8) this.skip(this.i16() & 0xffff);
    else if (kind === 9) { const of = this.u8(); for (let n = this.i32(); n > 0; n--) this.nbt(of); }
    else if (kind === 10) for (let k = this.u8(); k !== 0; k = this.u8()) { this.skip(this.i16() & 0xffff); this.nbt(k); }
    else if (kind === 11) this.skip(4 * this.i32());
    else if (kind === 12) this.skip(8 * this.i32());
  }
  /** A paletted container's first `size` entries, reading past all of it; `direct` is the most bits a palette may use. */
  palette(size: number, direct: number): Uint16Array {
    const out = new Uint16Array(size);
    const bits = this.u8();
    if (bits === 0) { out.fill(this.int()); this.skip(8 * this.int()); return out; }
    const names = bits <= direct ? Array.from({ length: this.int() }, () => this.int()) : undefined;
    const longs = this.int(), per = Math.floor(64 / bits), mask = 2 ** bits - 1, start = this.at;
    this.skip(8 * longs);
    for (let i = 0; i < size; i++) {
      const word = start + 8 * Math.floor(i / per), shift = (i % per) * bits;
      const high = this.b.readUInt32BE(word), low = this.b.readUInt32BE(word + 4);
      const v = (shift >= 32 ? high >>> (shift - 32) : (low >>> shift) | (shift + bits > 32 ? high << (32 - shift) : 0)) & mask;
      out[i] = names ? names[v]! : v;
    }
    return out;
  }
}

const packed = (file: string) => zlib.gunzipSync(Buffer.from(fs.readFileSync(path.join(REC, file), "utf8"), "base64"));

function* wire(b: Buffer) {
  for (let at = 0; at + 4 <= b.length; at += 4 + b.readUInt32LE(at)) yield b.subarray(at + 4, at + 4 + b.readUInt32LE(at));
}

const blocks = fs.readFileSync(path.join(import.meta.dir, "block_states_1_21_1.txt"), "utf8").split("\n").filter((l) => /^\d/.test(l))
  .map((l) => { const [first, name, clear] = l.split(" "); return { first: Number(first), name: name!, clear: !!clear }; });
const blockOf: { name: string; clear: boolean }[] = [];
blocks.forEach((b, i) => { for (let s = b.first; s < (blocks[i + 1]?.first ?? 26_684); s++) blockOf.push(b); });
const AIR = new Set(["air", "cave_air", "void_air"]);

// The client's own table of names and sizes, one line for each entity type.
const kinds = new Map([...fs.readFileSync(path.join(ROOT, "blood-client/client/entity_types.blood"), "utf8").matchAll(/^\s+(\d+) => \(([\d.]+)f32, ([\d.]+)f32\), \/\/ (\w+)/gm)]
  .map((m) => [Number(m[1]), { half: Number(m[2]), tall: Number(m[3]), name: m[4]! }]));

let chunks: Map<string, Buffer> | undefined;

/** The scene as its packets leave it, seen from its camera: what the ray through a GUI pixel meets. */
function world(sc: any): (x: number, y: number) => string {
  if (!chunks) {
    chunks = new Map();
    const b = packed("stock_1_21_1_chunks.pack.gz.b64");
    for (let at = 0; at + 28 <= b.length; at += 28 + b.readUInt32LE(at + 24)) chunks.set(b.toString("latin1", at, at + 24), b.subarray(at + 28, at + 28 + b.readUInt32LE(at + 24)));
  }
  const rest = [...wire(packed(sc.wire.file))];
  const head = sc.wire.header_count ?? 1;
  const all = [...rest.slice(0, head), ...(sc.wire.chunk_hashes ?? []).map((h: string) => chunks!.get(h)!), ...rest.slice(head)];
  const floor = sc.level?.dimension && sc.level.dimension !== "minecraft:overworld" ? 0 : -64;
  let sections = new Map<string, Uint16Array>();
  let things = new Map<number, { kind: number; at: Vec }>();
  const put = (x: number, y: number, z: number, state: number) => {
    const s = sections.get(`${x >> 4},${y >> 4},${z >> 4}`);
    if (s) s[((y & 15) << 8) | ((z & 15) << 4) | (x & 15)] = state;
  };
  const sign = (v: bigint, bits: number) => Number(BigInt.asIntN(bits, v));
  for (const frame of all) {
    const r = new Bytes(frame);
    r.int();
    const id = r.int();
    if (id === 0x47) { // respawn: another world
      sections = new Map();
      things = new Map();
    } else if (id === 0x27) { // chunk
      const cx = r.i32(), cz = r.i32();
      r.nbt();
      const size = r.int(), end = r.at + size;
      for (let sy = floor >> 4; r.at < end; sy++) {
        r.i16();
        sections.set(`${cx},${sy},${cz}`, r.palette(4096, 8));
        r.palette(0, 3); // biomes
      }
    } else if (id === 0x09) { // one block
      const p = r.u64();
      put(sign(p >> 38n, 26), sign(p, 12), sign(p >> 12n, 26), r.int());
    } else if (id === 0x49) { // blocks of one section
      const p = r.u64();
      const [x, y, z] = [sign(p >> 42n, 22) * 16, sign(p, 20) * 16, sign(p >> 20n, 22) * 16];
      for (let n = r.int(); n > 0; n--) {
        const e = r.long();
        put(x + Number((e >> 8n) & 15n), y + Number(e & 15n), z + Number((e >> 4n) & 15n), Number(e >> 12n));
      }
    } else if (id === 0x01) { // entity
      const who = r.int();
      r.skip(16);
      things.set(who, { kind: r.int(), at: [r.f64(), r.f64(), r.f64()] });
    } else if (id === 0x2e || id === 0x2f) { // entity moved
      const at = things.get(r.int())?.at;
      if (at) for (let c = 0; c < 3; c++) at[c]! += r.i16() / 4096;
    } else if (id === 0x70) { // entity put elsewhere
      const t = things.get(r.int());
      if (t) t.at = [r.f64(), r.f64(), r.f64()];
    } else if (id === 0x42) for (let n = r.int(); n > 0; n--) things.delete(r.int()); // entities gone
  }

  const eye = sc.camera.pos as Vec, f = sc.camera.look as Vec;
  const yaw = (sc.camera.yaw_deg * Math.PI) / 180;
  const right: Vec = [-Math.cos(yaw), 0, -Math.sin(yaw)];
  const up: Vec = [right[1] * f[2] - right[2] * f[1], right[2] * f[0] - right[0] * f[2], right[0] * f[1] - right[1] * f[0]];
  const [wide, high] = sc.gpu.proj_mat_diag as number[];
  return (px, py) => {
    const u = ((px + 0.5) / 320 - 1) / wide!, v = (1 - (py + 0.5) / 180) / high!;
    const d = f.map((c, i) => c + right[i]! * u + up[i]! * v) as Vec;
    const long = Math.hypot(...d);
    for (let c = 0; c < 3; c++) d[c]! /= long;
    const met: { name: string; far: number }[] = [];
    for (const { kind, at } of things.values()) {
      const k = kinds.get(kind);
      if (!k) continue;
      let near = 0, far = 160;
      for (let c = 0; c < 3; c++) {
        const lo = at[c]! - (c === 1 ? 0 : Math.max(k.half, 0.15)), hi = at[c]! + (c === 1 ? Math.max(k.tall, 0.3) : Math.max(k.half, 0.15));
        const a = (lo - eye[c]!) / d[c]!, b = (hi - eye[c]!) / d[c]!;
        near = Math.max(near, Math.min(a, b));
        far = Math.min(far, Math.max(a, b));
      }
      if (near < far && near > 0) met.push({ name: `[${k.name}]`, far: near });
    }
    const at = eye.map(Math.floor) as Vec;
    const next = d.map((c, i) => ((c > 0 ? at[i]! + 1 : at[i]!) - eye[i]!) / c);
    let last = "";
    for (let far = 0; far < 160; ) {
      const state = sections.get(`${at[0] >> 4},${at[1] >> 4},${at[2] >> 4}`)?.[((at[1] & 15) << 8) | ((at[2] & 15) << 4) | (at[0] & 15)] ?? 0;
      const b = blockOf[state]!;
      if (!AIR.has(b.name) && b.name !== last) {
        met.push({ name: b.name, far });
        if (!b.clear) break;
      }
      last = b.name;
      const c = next[0]! < next[1]! ? (next[0]! < next[2]! ? 0 : 2) : next[1]! < next[2]! ? 1 : 2;
      far = next[c]!;
      at[c]! += Math.sign(d[c]!);
      next[c]! += Math.abs(1 / d[c]!);
    }
    if (met.length === 0) return "sky";
    met.sort((a, b) => a.far - b.far);
    return `${met.slice(0, 3).map((m) => m.name).join(">")} ${Math.round(met[0]!.far)}m`;
  };
}

/**
 * Draws the scenes with the client as it is now, by the scorer, whose client here is a script that runs the real one and
 * keeps the frame and depth. Scenes already drawn by this same client are left alone.
 */
function draw(names: string[]) {
  const env = { WGPU_BACKEND: "vulkan", HORIZON_NO_AUDIO: "1", LP_NUM_THREADS: "1", ...process.env };
  const score = (args: string[]) => {
    const r = spawnSync("bun", [path.join(ROOT, "truth-pack/score.ts"), "--json", ...args], { env, encoding: "utf8", maxBuffer: 1 << 28 });
    if (!r.stdout.startsWith("{")) { console.error(r.stderr || r.stdout); process.exit(1); }
    return JSON.parse(r.stdout);
  };
  score(["--scene", "title_menu"]); // compiles the client when it changed, and marks its folder the newest
  const bins = path.join(os.homedir(), ".cache/truth-pack-build/bins");
  const client = fs.readdirSync(bins).map((d) => path.join(bins, d)).sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs)[0]!;
  const mark = path.join(FRAMES, "drawn-by");
  if (!fs.existsSync(mark) || fs.readFileSync(mark, "utf8") !== client) fs.rmSync(FRAMES, { recursive: true, force: true });
  fs.mkdirSync(FRAMES, { recursive: true });
  fs.writeFileSync(mark, client);
  const missing = names.filter((n) => !fs.existsSync(path.join(FRAMES, `${n}.png`)));
  if (missing.length === 0) return;
  // Only where its truth starts in the scorer's file tells one run of the client from another.
  const cases = [...starts].map(([name, at]) => `${at}) n=${name};;`).join("\n");
  const keeper = path.join(FRAMES, "client.sh");
  fs.writeFileSync(keeper, `#!/bin/bash
"${client}/mc-client" "$@"; rc=$?
case "$WGPU_SPY_FINE_OFF" in
${cases}
*) exit $rc;; esac
while [ $# -gt 1 ]; do [ "$1" = --out ] && cp "$2" "${FRAMES}/$n.png"; shift; done
cp "$WGPU_SPY_DEPTH_BIN" "${FRAMES}/$n.depth" 2>/dev/null
exit $rc
`, { mode: 0o755 });
  // By name, because the scorer on its own draws only the screens and the HUD.
  const r = score(["--probe-exe", keeper, ...missing.flatMap((n) => ["--scene", n])]);
  console.log(`${r.matched} of ${r.total} checks pass in the scenes drawn now`);
  const undrawn = names.filter((n) => !fs.existsSync(path.join(FRAMES, `${n}.png`)));
  if (undrawn.length > 0) { console.error(`the client left no picture of ${undrawn.join(", ")}: run this again`); process.exit(1); }
}

const only = process.argv.flatMap((a, i) => (process.argv[i - 1] === "--scene" ? a.split(",") : []));
const rgb = (v: Rgb) => v.map(Math.round).join("/");
const show = (s: Spot) => `${s.x},${s.y} ${s.there}${s.blank ? ", ours blank" : ""}  true ${rgb(s.truth)} ours ${rgb(s.ours)}`;

const truth = JSON.parse(fs.readFileSync(path.join(REC, "stock_1_21_1_truth.json"), "utf8")).scenes;
// The client saves no picture of the title and options menus, so the score alone speaks for those two.
const wanted = [...recorded()].filter(([name]) => truth[name].is_world && (only.length === 0 || only.some((o) => name.includes(o))));
if (wanted.length === 0) { console.error(`no world scene is named like ${only.join(" or ")}`); process.exit(1); }
draw(wanted.map(([name]) => name));
const found: { name: string; total: number; bad: Spot[] }[] = [];
for (const [name, cells] of wanted) {
  const bad = wrong(name, cells, world(truth[name]));
  if (bad.length > 0) found.push({ name, total: cells.length, bad });
}
console.log(`${found.length} of ${wanted.length} scenes have a wrong spot`);
found.sort((a, b) => a.bad.length - b.bad.length);
const group = (title: string, key: (s: Spot) => string, least: number, most: number) => {
  const shared = new Map<string, { spot: Spot; n: number; blank: number; scenes: Set<string> }>();
  for (const { name, bad } of found)
    for (const spot of bad) {
      const at = shared.get(key(spot)) ?? { spot, n: 0, blank: 0, scenes: new Set<string>() };
      at.n++;
      if (spot.blank) at.blank++;
      at.scenes.add(name);
      shared.set(key(spot), at);
    }
  console.log(`\n${title}:`);
  for (const [k, { n, blank, scenes }] of [...shared].filter(([, s]) => s.scenes.size >= least).sort((a, b) => b[1].scenes.size - a[1].scenes.size || b[1].n - a[1].n).slice(0, most))
    console.log(`  ${String(scenes.size).padStart(3)} scenes ${String(n).padStart(4)} spots ${String(blank).padStart(4)} blank  ${k}  ${[...scenes].slice(0, 4).join(", ")}`);
};
group("What stands there", (s) => s.first, 1, only.length ? 12 : 40);
if (only.length) {
  for (const { name, total, bad } of found) console.log(`\n${name}: ${bad.length} of ${total}\n  ${bad.map(show).join("\n  ")}`);
} else {
  group("One spot, many scenes", (s) => `${s.x},${s.y} ${s.there.replace(/ x\d+/g, "")}`, 3, 25);
  console.log("\nScenes, nearest first:");
  for (const { name, total, bad } of found)
    console.log(`  ${String(bad.length).padStart(3)} of ${String(total).padStart(4)}  ${name}: ${bad.slice(0, 2).map(show).join("; ")}`);
}
