/** What is heard of every block and every level event: which sounds, how often, how loud and high, and where from. */
import { Reader } from "./reader";
import type { Report } from "./report";

const SOURCES = ["master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient", "voice"];
const CAUSE = ["a level event is heard wrong (LevelRenderer.levelEvent)", "what a block sounds like as it stands (Block.animateTick)", "the player's own footsteps (Player.playStepSound)", "landing on a block (LivingEntity.playBlockFallSound)",
  "placing a block (BlockItem.place)", "digging a block (MultiPlayerGameMode.continueDestroyBlock)", "the player's own footsteps (Player.playStepSound)"];
const WHAT = ["loudness", "pitch", "east", "up", "south"];
interface Heard { n: number; mean: number[]; spread: number[] }

export function compareBlockSounds(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), what = s.utf(), kind = s.u8(), tries = s.i32();
    const truth = new Map<string, Heard>();
    for (let k = s.u8(); k > 0; k--) {
      const key = s.utf(), h: Heard = { n: s.i32(), mean: [], spread: [] };
      for (let i = 0; i < 5; i++) { h.mean.push(s.f32()); h.spread.push(s.f32()); }
      truth.set(key, h);
    }
    const all = new Map<string, number[][]>();
    for (let k = o.u32(); k > 0; k--) {
      const name = o.utf(), key = `${name}|${o.u8()}|${o.u8()}`, v = [o.f32(), o.f32()], wobble = o.f32();
      for (let i = 0; i < 3; i++) { v.push(o.view.getFloat64(o.at, true) - (key.endsWith("|1") ? 0 : [8, 65, 8][i]!)); o.at += 8; }
      v.push(v[1]! * wobble); // chance moves the pitch this far either way, later
      if (!all.has(key)) all.set(key, []);
      all.get(key)!.push(v);
    }
    const told = (key: string) => { const [name, source, near] = key.split("|"); return `${name} (${SOURCES[+source!]}${near === "1" ? ", at the ears" : ""})`; };
    const silent = `${thing}/${what}, nothing more`;
    report.asked(silent);
    for (const [key, list] of all) if (!truth.has(key)) report.wrong(silent, CAUSE[kind]!, thing, `${what}: true no ${told(key)} ours ${list.length} in ${tries}`);
    for (const [key, t] of truth) {
      const check = `${thing}/${what}, ${key.split("|")[0]}`;
      report.asked(check);
      const mine = all.get(key) ?? [], n = mine.length;
      // Luck: as many as five deviations either way.
      const p = (t.n + n) / 2 / tries, off = Math.sqrt(2 * tries * Math.max(0, p * (1 - Math.min(1, p))));
      if (n === 0 || Math.abs(n - t.n) > 5 * off) { report.wrong(check, CAUSE[kind]!, thing, `${what}: ${told(key)} true ${t.n} in ${tries} ours ${n}${n === 0 && all.size ? `, but ${[...all.keys()].map(told).join(", ")}` : ""}`); continue; }
      for (let i = 0; i < 5; i++) {
        const mean = mine.reduce((a, v) => a + v[i]!, 0) / n;
        const spread = Math.sqrt(mine.reduce((a, v) => a + (v[i]! - mean) ** 2, 0) / n + (i === 1 ? mine.reduce((a, v) => a + v[5]! ** 2, 0) / n / 3 : 0));
        const luck = Math.max(t.spread[i]!, spread) * Math.sqrt(1 / n + 1 / t.n);
        if (Math.abs(mean - t.mean[i]!) > 5 * luck + 0.002 || Math.abs(spread - t.spread[i]!) > 5 * luck + 0.002) {
          report.wrong(check, CAUSE[kind]!, thing, `${what}: ${told(key)}, ${WHAT[i]} true ${t.mean[i]!.toFixed(3)} give or take ${t.spread[i]!.toFixed(3)} ours ${mean.toFixed(3)} give or take ${spread.toFixed(3)}`);
          break;
        }
      }
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "block-sounds": compareBlockSounds };
