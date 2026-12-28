#!/usr/bin/env bun
/**
 * Every wrong 8x8 spot of every scene at once, grouped by what they share.
 *
 *   bun tools/wrong-spots.ts --score             # score every scene, keep the frames, then list
 *   bun tools/wrong-spots.ts                     # list again from the kept frames
 *   bun tools/wrong-spots.ts --scene nether      # each wrong spot of the scenes so named
 *   bun tools/wrong-spots.ts --frames DIR        # other frames, one <scene>.png each
 *
 * One wrong spot fails a scene (`fine_1x1_cell_min`), so the scenes with one or two are the nearest
 * points, and a spot wrong in twenty scenes is one cause worth twenty. Spots are in GUI pixels / 8:
 * times 16 gives the pixel in a 1280x720 frame.
 */
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

const ROOT = path.resolve(import.meta.dir, "..");
const PACK = path.join(ROOT, "truth-pack/recordings/stock_1_21_1_fine.pack.gz.b64");
// The scorer's own: how close a pixel must be, and how many of a spot's.
const NEAR = 0.14;
const ENOUGH = 0.45;
const EDGE = 16;

type Rgb = [number, number, number];
interface Spot { x: number; y: number; truth: Rgb; ours: Rgb }
interface Cell { x: number; y: number; points: Uint8Array }

function recorded(): Map<string, Cell[]> {
  const b = zlib.gunzipSync(Buffer.from(fs.readFileSync(PACK, "utf8"), "base64"));
  const scenes = new Map<string, Cell[]>();
  let at = 4;
  for (let i = b.readUInt32LE(0); i > 0; i--) {
    const nameLength = b.readUInt16LE(at);
    const size = b.readUInt32LE(at + 2);
    const name = b.toString("utf8", at + 6, at + 6 + nameLength);
    at += 6 + nameLength;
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

/** The frame as the scorer compares it: 640x360 GUI pixels, each the mean of its 2x2. */
function guiPixels(file: string) {
  const { out, stride, channels } = png(file);
  const rgbs = new Uint8Array(640 * 360 * 3), lum = new Uint8Array(640 * 360);
  for (let y = 0; y < 360; y++)
    for (let x = 0; x < 640; x++) {
      const at = y * 2 * stride + x * 2 * channels, o = (y * 640 + x) * 3;
      for (let c = 0; c < 3; c++)
        rgbs[o + c] = (out[at + c]! + out[at + channels + c]! + out[at + stride + c]! + out[at + stride + channels + c]!) >> 2;
      lum[y * 640 + x] = (rgbs[o]! * 77 + rgbs[o + 1]! * 150 + rgbs[o + 2]! * 29) >> 8;
    }
  return { rgbs, lum };
}

/** The scorer also wants detail where the recording has it: an edge within one GUI pixel. */
function edge(lum: Uint8Array, gx: number, gy: number) {
  for (let y = Math.max(0, gy - 1); y <= Math.min(358, gy + 1); y++)
    for (let x = Math.max(0, gx - 1); x <= Math.min(638, gx + 1); x++) {
      const i = y * 640 + x;
      if (Math.abs(lum[i]! - lum[i + 1]!) >= EDGE || Math.abs(lum[i]! - lum[i + 640]!) >= EDGE) return true;
    }
  return false;
}

function wrong(file: string, cells: Cell[]): Spot[] {
  const { rgbs, lum } = guiPixels(file);
  const bad: Spot[] = [];
  for (const { x, y, points } of cells) {
    const n = points.length / 4;
    const truth: Rgb = [0, 0, 0], ours: Rgb = [0, 0, 0];
    let hit = 0;
    for (let k = 0; k < points.length; k += 4) {
      const gx = x * 8 + (points[k]! & 7), gy = y * 8 + ((points[k]! >> 4) & 7);
      const at = (gy * 640 + gx) * 3;
      let off = 0;
      for (let c = 0; c < 3; c++) {
        truth[c]! += points[k + 1 + c]! / n;
        ours[c]! += rgbs[at + c]! / n;
        off += Math.abs(points[k + 1 + c]! - rgbs[at + c]!);
      }
      if (off / 765 <= NEAR && edge(lum, gx, gy)) hit++;
    }
    if (n > 0 && hit / n < ENOUGH) bad.push({ x, y, truth, ours });
  }
  return bad;
}

/** The locked scorer throws its frames away, so score with a passing copy of it that keeps them. */
function keepFrames() {
  const copy = path.join(ROOT, "truth-pack/.keep-score.ts");
  const source = fs.readFileSync(path.join(ROOT, "truth-pack/score.ts"), "utf8");
  const start = "const runJob = async (job: Job, wDir: string) => {";
  const from = source.indexOf(start);
  const to = source.indexOf("\n      };", from);
  if (from < 0 || to < 0) throw new Error("truth-pack/score.ts no longer has the runJob this keeps frames from");
  const body = source.slice(from + start.length, to);
  fs.rmSync(frames, { recursive: true, force: true });
  fs.mkdirSync(frames, { recursive: true });
  fs.writeFileSync(copy, `${source.slice(0, from)}${start}
        const shots = ["frame.png", "menu.png"].map((f) => path.join(wDir, f));
        for (const f of shots) fs.rmSync(f, { force: true });
        try {${body}
        } finally {
          for (const f of shots) if (fs.existsSync(f)) fs.copyFileSync(f, path.join(${JSON.stringify(frames)}, job.name + ".png"));
        }${source.slice(to)}`);
  try {
    const passed = process.argv.slice(process.argv.indexOf("--score") + 1);
    const run = Bun.spawnSync(["bun", copy, ...passed], { cwd: ROOT, stdout: "pipe", stderr: "inherit" });
    console.log(run.stdout.toString().split("\n")[0]!.slice(0, 200));
  } finally {
    fs.rmSync(copy, { force: true });
  }
}

const flag = (name: string) => {
  const at = process.argv.indexOf(name);
  return at < 0 ? undefined : process.argv[at + 1];
};
const frames = flag("--frames") ?? path.join(ROOT, ".scratch/frames");
if (process.argv.includes("--score")) keepFrames();
const only = process.argv.flatMap((a, i) => (process.argv[i - 1] === "--scene" ? [a] : []));
const rgb = (v: Rgb) => v.map(Math.round).join("/");
const show = (s: Spot) => `${s.x},${s.y} true ${rgb(s.truth)} ours ${rgb(s.ours)}`;

const found: { name: string; total: number; bad: Spot[] }[] = [];
let seen = 0;
for (const [name, cells] of recorded()) {
  const file = path.join(frames, `${name}.png`);
  if ((only.length > 0 && !only.some((o) => name.includes(o))) || !fs.existsSync(file)) continue;
  seen++;
  const bad = wrong(file, cells);
  if (bad.length > 0) found.push({ name, total: cells.length, bad });
}
if (seen === 0) {
  console.error(`no such frames in ${frames}: run bun truth-pack/score.ts first`);
  process.exit(1);
}
console.log(`${found.length} of ${seen} scenes have a wrong spot`);
found.sort((a, b) => a.bad.length - b.bad.length);
if (only.length > 0) {
  for (const { name, total, bad } of found) console.log(`\n${name}: ${bad.length} of ${total}\n  ${bad.map(show).join("\n  ")}`);
} else {
  const shared = new Map<string, { spot: Spot; scenes: Set<string> }>();
  for (const { name, bad } of found)
    for (const spot of bad) {
      const key = [spot.x, spot.y, ...spot.truth.map((v) => v >> 4)].join();
      const at = shared.get(key) ?? { spot, scenes: new Set<string>() };
      at.scenes.add(name);
      shared.set(key, at);
    }
  console.log("\nOne spot, many scenes:");
  for (const { spot, scenes } of [...shared.values()].filter((s) => s.scenes.size > 2).sort((a, b) => b.scenes.size - a.scenes.size).slice(0, 25))
    console.log(`  ${String(scenes.size).padStart(3)} scenes  ${show(spot)}  ${[...scenes].slice(0, 4).join(", ")}`);
  console.log("\nScenes, nearest first:");
  for (const { name, total, bad } of found)
    console.log(`  ${String(bad.length).padStart(3)} of ${String(total).padStart(4)}  ${name}: ${bad.slice(0, 2).map(show).join("; ")}`);
}
