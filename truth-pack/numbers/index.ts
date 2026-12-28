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
import { compareBlocks } from "./compare-blocks";
import { compareClouds } from "./compare-clouds";
import { compareRainfall } from "./compare-rainfall";
import { compareBlockEntities, compareDrawn, compareHands, compareMaps, compareFigures } from "./compare-drawn";
import { compareCamera } from "./compare-camera";
import { compareMovingSounds } from "./compare-moving-sounds";
import { compareMovement } from "./compare-movement";
import { compareLight } from "./compare-light";
import { compareSoundEvents } from "./compare-soundevents";
import { compareBlockSounds } from "./compare-block-sounds";
import { compareOptions } from "./compare-options";
import { compareSignIn } from "./compare-sign_in";
import { comparePacks } from "./compare-packs";
import { comparePistons } from "./compare-pistons";
import { comparePortals } from "./compare-portals";
import { compareTextures } from "./compare-textures";
import { compareParticles } from "./compare-particles";
import { compareSky } from "./compare-sky";
import { compareSlots } from "./compare-slots";
import { compareSounds } from "./compare-sounds";
import { compareUi } from "./compare-ui";
import { compareUses } from "./compare-uses";
import { compareWeather } from "./compare-weather";
import { Jar } from "./jar";
import { Report } from "./report";

const ANSWER_DIR = path.join(import.meta.dir, "answer");
const RECORDED = path.join(import.meta.dir, "..", "recordings", "numbers");
// A line each: two families added at once are not one change.
const COMPARE: Record<string, (said: Buffer, ours: Buffer, report: Report, jar: () => Jar, how?: Buffer) => void> = {
  blocks: compareBlocks,
  entities: compareDrawn,
  "block-entities": compareBlockEntities,
  sky: compareSky,
  hands: compareHands,
  slots: compareSlots,
  particles: compareParticles,
  weather: compareWeather,
  clouds: compareClouds,
  rainfall: compareRainfall,
  sounds: compareSounds,
  light: compareLight,
  movement: compareMovement,
  camera: compareCamera,
  "moving-sounds": compareMovingSounds,
  packs: comparePacks,
  portals: comparePortals,
  maps: compareMaps,
  figures: compareFigures,
  soundevents: compareSoundEvents,
  "block-sounds": compareBlockSounds,
  pistons: comparePistons,
  textures: compareTextures,
  ui: compareUi,
  options: compareOptions,
  uses: compareUses,
  sign_in: compareSignIn,
};
export const NUMBER_FAMILIES = Object.keys(COMPARE);

const filesUnder = (dir: string): string[] => fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))
  .flatMap((e) => (e.isDirectory() ? filesUnder(path.join(dir, e.name)) : [path.join(dir, e.name)]));
const hashOf = (files: string[]) => { const h = crypto.createHash("sha256"); for (const f of files) h.update(path.basename(f)).update("\0").update(fs.readFileSync(f)).update("\0"); return h.digest("hex"); };
/** Changes when a question, an answer or a comparison does. */
export const numbersHash = () => hashOf([...filesUnder(import.meta.dir), ...filesUnder(RECORDED)]);
export const answererHash = () => hashOf(filesUnder(ANSWER_DIR));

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
  // The line of every hook in the water, from the hook to the hand (`FishingHookRenderer.render`), point by point. `me` holds one's own
  // rod, seen by `eye` through the `fov` of the options, `swing` through its swing, in the main hand or the other.
  fishing_line_points: "(world: VoxelWorld, me: i32, eye: Camera, fov: f32, swing: f32, main_hand: bool, mut points: Vec<math.Vec3>)",
};

/** Puts the answering program into a copy of the client: its files, and one line at the top of `main` that calls it. */
export function addAnswerer(clientCopy: string) {
  for (const f of filesUnder(ANSWER_DIR)) fs.copyFileSync(f, path.join(clientCopy, "client", path.basename(f)));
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

/** `scoreNumbers` for several families at once: comparing is all processor, so each has a thread. In the order asked. */
export async function scoreAllNumbers(exe: string, jar: string, families: string[]): Promise<Report[]> {
  const reports = new Map<string, Report>(), todo = [...families];
  await Promise.all(Array.from({ length: Math.min(os.availableParallelism(), families.length) }, async () => {
    const worker = new Worker(import.meta.path);
    try {
      for (let family = todo.shift(); family; family = todo.shift()) {
        const said = await new Promise<Report>((done, failed) => {
          worker.onmessage = (e) => done(e.data);
          worker.onerror = (e) => failed(new Error(`comparing ${family}: ${e.message}`));
          worker.postMessage([exe, jar, family]);
        });
        reports.set(family, Object.assign(new Report(family), said));
      }
    } finally {
      worker.terminate();
    }
  }));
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
