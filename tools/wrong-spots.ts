#!/usr/bin/env bun
/**
 * Every wrong 8x8 spot of every scene at once, grouped by what they share.
 *
 *   bun tools/wrong-spots.ts                     # draws every scene as the scorer does (about 70 s), then lists
 *   bun tools/wrong-spots.ts --scene nether      # only the scenes so named, with each of their wrong spots
 *   bun tools/wrong-spots.ts --again             # lists the last drawn frames without drawing
 *
 * The frames stay in .scratch/frames, one <scene>.png each, and the score itself in .scratch/score.json.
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

function wrong(file: string, cells: Cell[]): Spot[] {
  const { out, stride, channels } = png(file);
  const bad: Spot[] = [];
  for (const { x, y, points } of cells) {
    const n = points.length / 4;
    const truth: Rgb = [0, 0, 0], ours: Rgb = [0, 0, 0];
    let hit = 0;
    for (let k = 0; k < points.length; k += 4) {
      const at = (y * 8 + (points[k]! >> 4)) * 2 * stride + (x * 8 + (points[k]! & 15)) * 2 * channels;
      let off = 0;
      for (let c = 0; c < 3; c++) {
        truth[c]! += points[k + 1 + c]! / n;
        ours[c]! += out[at + c]! / n;
        off += Math.abs(points[k + 1 + c]! - out[at + c]!);
      }
      if (off / 765 <= NEAR) hit++;
    }
    if (n > 0 && hit / n < ENOUGH) bad.push({ x, y, truth, ours });
  }
  return bad;
}

const flag = (name: string) => {
  const at = process.argv.indexOf(name);
  return at < 0 ? undefined : process.argv[at + 1];
};
const frames = flag("--frames") ?? path.join(ROOT, ".scratch/frames");
const only = flag("--scene");

/** The scorer throws its frames away, so it runs here from a copy in memory that keeps each one. */
const KEEP = `
import fs from "node:fs";
Bun.plugin({ name: "keep-frames", setup(build) {
  build.onLoad({ filter: /truth-pack.score\\.ts$/ }, ({ path }) => {
    let kept = 0;
    const contents = fs.readFileSync(path, "utf8").replace(/const res = await runHeadless(?:Scene|Screen|Menu)?\\([^\\n]*wDir[^\\n]*\\);/g, (call) => {
      kept++;
      return call + 'for (const f of ["frame.png", "menu.png"]) { const at = path.join(wDir, f); if (fs.existsSync(at)) { fs.copyFileSync(at, path.join(process.env.KEEP_FRAMES, job.name + ".png")); fs.rmSync(at); } }';
    });
    if (kept === 0) throw new Error("score.ts draws its scenes another way now: fix KEEP in tools/wrong-spots.ts");
    return { contents, loader: "ts" };
  });
} });`;
if (!flag("--frames") && !process.argv.includes("--again")) {
  fs.mkdirSync(frames, { recursive: true });
  const preload = path.join(ROOT, ".scratch/keep-frames.ts");
  fs.writeFileSync(preload, KEEP);
  const known: string[] = [...recorded().keys()].filter((name) => only && name.includes(only));
  for (const name of only ? known : [...recorded().keys()]) fs.rmSync(path.join(frames, `${name}.png`), { force: true });
  const run = Bun.spawnSync(["bun", "--preload", preload, "truth-pack/score.ts", "--json", ...known.flatMap((name) => ["--scene", name])], {
    cwd: ROOT,
    env: { WGPU_BACKEND: "vulkan", HORIZON_NO_AUDIO: "1", LP_NUM_THREADS: "1", ...process.env, KEEP_FRAMES: frames },
    stdout: Bun.file(path.join(ROOT, ".scratch/score.json")),
    stderr: "inherit",
  });
  // It ends with 1 when anything is missed, so what it wrote says whether it ran.
  const score = JSON.parse(fs.readFileSync(path.join(ROOT, ".scratch/score.json"), "utf8") || "null");
  if (!score) process.exit(run.exitCode || 1);
  console.log(`${score.matched} features match`);
}
const rgb = (v: Rgb) => v.map(Math.round).join("/");
const show = (s: Spot) => `${s.x},${s.y} true ${rgb(s.truth)} ours ${rgb(s.ours)}`;

const found: { name: string; total: number; bad: Spot[] }[] = [];
let seen = 0;
for (const [name, cells] of recorded()) {
  const file = path.join(frames, `${name}.png`);
  if ((only && !name.includes(only)) || !fs.existsSync(file)) continue;
  seen++;
  const bad = wrong(file, cells);
  if (bad.length > 0) found.push({ name, total: cells.length, bad });
}
if (seen === 0) {
  console.error(`no such frames in ${frames}: run it without --again first`);
  process.exit(1);
}
console.log(`${found.length} of ${seen} scenes have a wrong spot`);
found.sort((a, b) => a.bad.length - b.bad.length);
if (only) {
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
