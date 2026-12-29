/**
 * The client against numbers from vanilla's own code.
 *
 * `ask.sh` puts questions to vanilla 1.21.1's classes in a plain Java process and records what they return. Here the same
 * questions go to the client's own functions (answer/answer.blood, compiled into the scorer's copy of the client) and every
 * number is compared. A miss names the block or mob, what is wrong with it, both numbers, and the part of the client at fault.
 */
import { execFile } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { Jar } from "./jar";
import { Report } from "./report";

const ANSWER_DIR = path.join(import.meta.dir, "answer");
const RECORDED = path.join(import.meta.dir, "..", "recordings", "numbers");
type Compare = (said: Buffer, ours: Buffer, report: Report, jar: () => Jar, how?: Buffer) => void;
const COMPARE: Record<string, Compare> = Object.create(null);
for (const file of fs.readdirSync(import.meta.dir).filter((f) => /^compare-.*\.ts$/.test(f)).sort()) {
  const { families } = require(path.join(import.meta.dir, file)) as { families: Record<string, Compare> };
  for (const [name, compare] of Object.entries(families)) {
    if (!/^[a-z][a-z0-9_-]*$/.test(name) || COMPARE[name] || typeof compare !== "function") throw new Error(`Bad or duplicate family ${name} in ${file}`);
    COMPARE[name] = compare;
  }
}
export const NUMBER_FAMILIES = Object.keys(COMPARE).sort();

const CACHE_ROOT = path.join(os.homedir(), ".cache", "truth-pack-build");
const FAMILY_SCORES_DIR = path.join(CACHE_ROOT, "family-scores");
const STOCK_HASH_CACHE = path.join(CACHE_ROOT, "stock-hashes.json");

type StockHashEntry = { size: number; mtimeMs: number; sha256: string };
let stockHashesLoaded: Record<string, StockHashEntry> | null = null;
let stockHashesDirty = false;

function loadStockHashes(): Record<string, StockHashEntry> {
  if (stockHashesLoaded) return stockHashesLoaded;
  try {
    if (fs.existsSync(STOCK_HASH_CACHE)) {
      const parsed = JSON.parse(fs.readFileSync(STOCK_HASH_CACHE, "utf8"));
      if (parsed && typeof parsed === "object") {
        stockHashesLoaded = parsed as Record<string, StockHashEntry>;
        return stockHashesLoaded;
      }
    }
  } catch {}
  stockHashesLoaded = Object.create(null);
  return stockHashesLoaded!;
}

function flushStockHashes() {
  if (!stockHashesDirty || !stockHashesLoaded) return;
  stockHashesDirty = false;
  try {
    fs.mkdirSync(CACHE_ROOT, { recursive: true });
    const tmp = `${STOCK_HASH_CACHE}.${process.pid}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify(stockHashesLoaded));
    fs.renameSync(tmp, STOCK_HASH_CACHE);
  } catch {}
}

function fileSha256Cached(file: string): string {
  const st = fs.statSync(file);
  const mtimeMs = Math.trunc(st.mtimeMs);
  const cache = loadStockHashes();
  const prev = cache[file];
  if (prev && prev.size === st.size && prev.mtimeMs === mtimeMs) return prev.sha256;
  const sha256 = crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
  cache[file] = { size: st.size, mtimeMs, sha256 };
  stockHashesDirty = true;
  return sha256;
}

const filesUnder = (dir: string): string[] => fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))
  .flatMap((e) => (e.isDirectory() ? filesUnder(path.join(dir, e.name)) : [path.join(dir, e.name)]));
const hashOf = (files: string[]) => {
  const h = crypto.createHash("sha256");
  for (const f of files) h.update(path.basename(f)).update("\0").update(fileSha256Cached(f)).update("\0");
  flushStockHashes();
  return h.digest("hex");
};
/** Changes when a question, an answer or a comparison does. */
export const numbersHash = () => hashOf([...filesUnder(import.meta.dir), ...filesUnder(RECORDED)]);
export const answererHash = () => hashOf([...filesUnder(ANSWER_DIR), import.meta.path]) + JSON.stringify(NUMBER_FAMILIES);

let cachedComparersHash: string | null = null;
function comparersHash(): string {
  if (cachedComparersHash) return cachedComparersHash;
  const tsFiles = fs.readdirSync(import.meta.dir).filter((f) => f.endsWith(".ts")).sort().map((f) => path.join(import.meta.dir, f));
  cachedComparersHash = hashOf(tsFiles);
  return cachedComparersHash;
}

/** Stock inputs hash for a single number family: its recorded `.gz` files + all comparer TypeScript sources. */
export function familyStockHash(family: string): string {
  const files = ["asked", "said", "how"]
    .map((k) => path.join(RECORDED, `${family}.${k}.gz`))
    .filter((p) => fs.existsSync(p));
  const h = crypto.createHash("sha256").update(comparersHash()).update("\0").update(family).update("\0");
  for (const f of files) h.update(path.basename(f)).update("\0").update(fileSha256Cached(f)).update("\0");
  flushStockHashes();
  return h.digest("hex").slice(0, 24);
}

/** What vanilla does and the client may not have written yet. Without it the client does nothing there, and that is its answer; once it has a function of this name and shape, that one answers. */
const NOT_YET: Record<string, string> = {
  // The player's own footsteps, over and through blocks (`Player.playStepSound`): the block stood on, and where the feet are.
  block_step_cues: "(world: VoxelWorld, x: i32, y: i32, z: i32, feet: (f64, f64, f64), mut cues: Vec<SoundCue>)",
  // Landing (`LivingEntity.playBlockFallSound`).
  block_fall_cues: "(world: VoxelWorld, feet: (f64, f64, f64), mut cues: Vec<SoundCue>)",
  // What a blow does to the view (`GameRenderer.bobHurt`), as sixteen numbers, a column after another: `left` of its `lasts` ticks to go
  // (less than none once it is over), from `side` in degrees, `strength` of the options' tilt, and dead for `dead` ticks, or -1.
  blow_tilt: "(left: f32, lasts: f32, side: f32, strength: f32, dead: f32, mut view: Vec<f32>)",
  // How many degrees high the view is after each tick (`GameRenderer.tickFov`, then `getFov` `part` on), by what
  // `AbstractClientPlayer.getFieldOfViewModifier` looks at in it: the speed attribute, the abilities' own, flying, ticks a bow has been drawn or -1,
  // and a spyglass. Then the option, how much of it effects may change, 1 with the eye in water and 2 in lava, and ticks dead or -1.
  view_widths: "(speed: Vec<f32>, walking: Vec<f32>, flying: Vec<bool>, drawn: Vec<i32>, scoping: Vec<bool>, option: f32, effects: f32, fluid: u8, dead: f32, part: f32, mut degrees: Vec<f32>)",
  // The green swimming of nausea over a view so many GUI pixels wide and high (`GameRenderer.renderConfusionOverlay`): red, green, blue and alpha
  // of `textures/misc/nausea.png`, added to what is there, then its left, top, right and bottom.
  nausea_overlay: "(strength: f32, width: f32, height: f32, mut said: Vec<f32>)",
  // What spectating through a kind of entity's eyes does (`GameRenderer.checkEntityPostEffect`): 0 nothing, 1 as a creeper, 2 as a spider, 3 inverted.
  seen_through: "(entity_type: i32, mut effect: Vec<f32>)",
  // The lines about the block that is looked at (`LevelRenderer.renderHitOutline`), from its corner: six numbers a line, one end after the other.
  outline_edges: "(world: VoxelWorld, reg: BakedRegistry, x: i32, y: i32, z: i32, mut edges: Vec<f32>)",
  // The cracks in a block being broken (`BlockRenderDispatcher.renderBreakingTexture`), from its corner: x y z u v for each corner, four a piece,
  // `u v` in the picture of the cracks (`SheetedDecalTextureGenerator` lays it by where the corner is, not by the model's own picture).
  crack_corners: "(world: VoxelWorld, reg: BakedRegistry, x: i32, y: i32, z: i32, mut corners: Vec<f32>)",
  // The walls of the world's border (`LevelRenderer.renderWorldBorder`): west, north, east and south side, the eye, how many chunks it sees, whether the
  // border grows (1), shrinks (-1) or stands, and the clock in milliseconds. First red, green, blue and alpha, then as with cracks, from the eye. Nothing where none is drawn.
  border_walls: "(sides: [f64; 4], eye: [f64; 3], chunks: i32, goes: i32, clock: i32, mut walls: Vec<f32>)",
  // The line of every hook in the water, from the hook to the hand (`FishingHookRenderer.render`), point by point. `me` holds one's own
  // rod, seen by `eye` through the `fov` of the options, `swing` through its swing, in the main hand or the other.
  fishing_line_points: "(world: VoxelWorld, me: i32, eye: Camera, fov: f32, swing: f32, main_hand: bool, mut points: Vec<math.Vec3>)",
};

/** Puts the answering program into a copy of the client: its files, and one line at the top of `main` that calls it. */
export function addAnswerer(clientCopy: string) {
  for (const f of filesUnder(ANSWER_DIR)) fs.copyFileSync(f, path.join(clientCopy, "client", path.basename(f)));
  // Only the build copy needs a dispatcher. An absent answer fails compilation.
  const routes = NUMBER_FAMILIES.map((name) => `    if args[2u64] == "${name}" { return route_${name.replaceAll("-", "_")}(args, raw, mut q, mut out, reg, packer) }`);
  fs.writeFileSync(path.join(clientCopy, "client", "answer_dispatch.blood"), `namespace voxel_client

fn answer_family(args: [str], raw: [u8], mut q: Question, mut out: std.bytes.Bytes, reg: BakedRegistry, packer: DynamicAtlasPacker) -> u8 needs { std.sys.Fs, std.sys.Net, std.sys.Poll } {
${routes.join("\n")}
    7u8
}
`);
  const sources = filesUnder(path.join(clientCopy, "client")).filter((f) => f.endsWith(".blood") && path.basename(f) !== "answer_not_yet.blood").map((f) => fs.readFileSync(f, "utf8")).join("\n");
  fs.writeFileSync(path.join(clientCopy, "client", "answer_not_yet.blood"), `namespace voxel_client\n${Object.entries(NOT_YET).filter(([name]) => !sources.includes(`fn ${name}(`)).map(([name, takes]) => `\npub fn ${name}${takes} {}\n`).join("")}`);
  const file = path.join(clientCopy, "client", "main.blood");
  const main = fs.readFileSync(file, "utf8");
  const hook = '        if args.len() == 5u64 && args[0u64] == "answer" { return answer_main(args.view_of()) }\n';
  if (main.includes(hook)) return;
  const line = "        let args = std.os.args()\n";
  const at = main.indexOf(line, main.indexOf("pub fn main() -> u8 {"));
  if (at < 0) throw new Error("the client's main no longer reads its arguments where truth-pack/numbers/index.ts expects");
  fs.writeFileSync(file, main.slice(0, at + line.length) + hook + main.slice(at + line.length));
}

type SerializedReport = {
  schema: "mc-tp-family-v1";
  family: string;
  checks: [string, number][];
  why: [string, string][];
  causes: [string, { count: number; checks: string[]; things: [string, number][]; first: string[] }][];
};

function serializeReport(r: Report): SerializedReport {
  return {
    schema: "mc-tp-family-v1",
    family: r.family,
    checks: [...r.checks.entries()],
    why: [...r.why.entries()],
    causes: [...r.causes.entries()].map(([k, c]) => [k, { count: c.count, checks: [...c.checks], things: [...c.things.entries()], first: c.first }]),
  };
}

function deserializeReport(s: SerializedReport): Report {
  const r = new Report(s.family);
  for (const [k, v] of s.checks) r.checks.set(k, v);
  for (const [k, v] of s.why) r.why.set(k, v);
  for (const [k, c] of s.causes) r.causes.set(k, { count: c.count, checks: new Set(c.checks), things: new Map(c.things), first: c.first });
  return r;
}

function pruneFamilyScores(family: string, keep = 4) {
  try {
    const prefix = `${family}-`;
    const entries = fs.readdirSync(FAMILY_SCORES_DIR)
      .filter((f) => f.startsWith(prefix) && f.endsWith(".json"))
      .map((f) => { const full = path.join(FAMILY_SCORES_DIR, f); return { full, mtime: fs.statSync(full).mtimeMs }; })
      .sort((a, b) => b.mtime - a.mtime);
    for (const old of entries.slice(keep)) try { fs.rmSync(old.full, { force: true }); } catch {}
  } catch {}
}

/** `scoreNumbers` for several families at once: comparing is all processor, so each has a thread. In the order asked. */
export async function scoreAllNumbers(exe: string, jar: string, families: string[], familyKeys?: Map<string, string>): Promise<Report[]> {
  const reports = new Map<string, Report>(), todo: string[] = [];
  const cacheFiles = new Map<string, string>();
  const jarSt = fs.existsSync(jar) ? fs.statSync(jar) : null;
  const jarSig = jarSt ? `${jarSt.size}:${Math.trunc(jarSt.mtimeMs)}` : "";
  for (const family of families) {
    const srcKey = familyKeys?.get(family);
    if (srcKey) {
      const fullKey = crypto.createHash("sha256").update(srcKey).update("\0").update(familyStockHash(family)).update("\0").update(jarSig).digest("hex").slice(0, 24);
      const cacheFile = path.join(FAMILY_SCORES_DIR, `${family}-${fullKey}.json`);
      cacheFiles.set(family, cacheFile);
      if (fs.existsSync(cacheFile)) {
        try {
          const parsed = JSON.parse(fs.readFileSync(cacheFile, "utf8")) as SerializedReport;
          if (parsed?.schema === "mc-tp-family-v1" && parsed.family === family && Array.isArray(parsed.checks) && parsed.checks.length > 0) {
            reports.set(family, deserializeReport(parsed));
            continue;
          }
        } catch {}
      }
    }
    todo.push(family);
  }
  if (todo.length > 0) {
    await Promise.all(Array.from({ length: Math.min(os.availableParallelism(), todo.length) }, async () => {
      const worker = new Worker(import.meta.path);
      try {
        for (let family = todo.shift(); family; family = todo.shift()) {
          const said = await new Promise<Report>((done, failed) => {
            worker.onmessage = (e) => done(e.data);
            worker.onerror = (e) => failed(new Error(`comparing ${family}: ${e.message}`));
            worker.postMessage([exe, jar, family]);
          });
          const rep = Object.assign(new Report(family), said);
          reports.set(family, rep);
          const cacheFile = cacheFiles.get(family);
          if (cacheFile && rep.checks.size > 0 && !rep.causes.has("no answer")) {
            try {
              fs.mkdirSync(FAMILY_SCORES_DIR, { recursive: true });
              const tmp = `${cacheFile}.${process.pid}.tmp`;
              fs.writeFileSync(tmp, JSON.stringify(serializeReport(rep)));
              fs.renameSync(tmp, cacheFile);
              pruneFamilyScores(family, 4);
            } catch {}
          }
        }
      } finally {
        worker.terminate();
      }
    }));
  }
  return families.map((f) => reports.get(f)!);
}

if (!Bun.isMainThread) {
  self.onmessage = async (e: MessageEvent<[string, string, string]>) => { postMessage({ ...(await scoreNumbers(...e.data)) }); };
}

/** Which sounds there are: a file of the game's that is not in its jar, fetched once from Mojang and kept beside the others. */
async function soundsJson(): Promise<Buffer> {
  const sha1 = "09eab141cce7550f9a74c65db0e9abbb342cf50f", at = path.join(process.env.MC_GAME ?? path.join(os.homedir(), ".mmt/game/1.21.1"), "sounds.json");
  const right = (b: Buffer) => crypto.createHash("sha1").update(b).digest("hex") === sha1;
  if (fs.existsSync(at)) { const kept = fs.readFileSync(at); if (right(kept)) return kept; }
  const got = Buffer.from(await (await fetch(`https://resources.download.minecraft.net/${sha1.slice(0, 2)}/${sha1}`)).arrayBuffer());
  if (!right(got)) throw new Error("Mojang's list of sounds did not arrive whole");
  fs.mkdirSync(path.dirname(at), { recursive: true });
  fs.writeFileSync(`${at}.${process.pid}`, got); fs.renameSync(`${at}.${process.pid}`, at);
  return got;
}

/** Asks the built client one family and compares. A client that gives no answer gets every check wrong. */
export async function scoreNumbers(exe: string, jar: string, family: string): Promise<Report> {
  const report = new Report(family);
  const read = (kind: string) => zlib.gunzipSync(fs.readFileSync(path.join(RECORDED, `${family}.${kind}.gz`)));
  const dir = fs.mkdtempSync(path.join(fs.existsSync("/var/tmp") ? "/var/tmp" : os.tmpdir(), "numbers-"));
  try {
    const asked = path.join(dir, "asked"), answered = path.join(dir, "answered");
    fs.writeFileSync(asked, read("asked"));
    if (family === "soundevents") fs.writeFileSync(`${asked}.sounds.json`, await soundsJson());
    const ran = await new Promise<{ failed: string | null; stderr: string }>((done) => {
      execFile(exe, ["answer", jar, family, asked, answered], { encoding: "utf8", timeout: 120_000, maxBuffer: 1 << 26, windowsHide: true }, (e, _out, stderr) => done({ failed: e ? String(e.code ?? e.signal) : null, stderr }));
    });
    const ours = ran.failed === null && fs.existsSync(answered) ? fs.readFileSync(answered) : null;
    if (ours) {
      try { COMPARE[family]!(read("said"), ours, report, () => new Jar(jar), fs.existsSync(path.join(RECORDED, `${family}.how.gz`)) ? read("how") : undefined); } catch (e: any) { report.wrong("no answer", "the client's answer cannot be read", family, String(e?.message ?? e)); }
    } else report.wrong("no answer", `the client gave no answer (exit ${ran.failed})`, family, (ran.stderr || "").trim().split("\n").slice(0, 3).join(" | "));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
  return report;
}
