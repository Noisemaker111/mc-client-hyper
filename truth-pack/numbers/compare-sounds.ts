/** What a place sounds like: every sound vanilla starts, stops or fades, and in which tick, against ours. */
import { Reader } from "./reader";
import type { Report } from "./report";

interface Heard { tick: number; what: string; at?: number[]; loud: number[] }
const KINDS: Record<string, [name: string, by: string]> = {
  music: ["music", "MusicManager.tick & Minecraft.getSituationalMusic"],
  loops: ["loops", "BiomeAmbientSoundsHandler.tick & UnderwaterAmbientSoundInstance.tick"],
  water: ["water", "LocalPlayer.updateIsUnderwater & UnderwaterAmbientSoundHandler.tick"],
  bubbles: ["bubbles", "BubbleColumnAmbientSoundHandler.tick"],
  mood: ["mood", "BiomeAmbientSoundsHandler.tick"],
  additions: ["additions", "BiomeAmbientSoundsHandler.tick"],
};
const kindOf = (name: string) => /underwater/.test(name) ? "water" : /bubble_column/.test(name) ? "bubbles" : /additions/.test(name) ? "additions" : "mood";

export function compareSounds(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const double = (r: Reader) => { r.at += 8; return r.view.getFloat64(r.at - 8, r.little); };
  const read = (r: Reader) => {
    const by: Record<string, Heard[]> = Object.fromEntries(Object.keys(KINDS).map((k) => [k, []]));
    for (let n = r.i32(); n > 0; n--) {
      const tick = r.i32(), kind = r.u8();
      if (kind === 3) {
        const loops = Array.from({ length: r.u8() }, () => ({ name: r.utf(), loud: r.f32() })).sort((a, b) => a.name.localeCompare(b.name) || a.loud - b.loud);
        by.loops!.push({ tick, what: loops.map((l) => l.name).join(" and ") || "none", loud: loops.map((l) => l.loud) });
      } else if (kind > 0) by.music!.push({ tick, what: `${kind === 1 ? "stop" : "play"} ${r.utf()}`, loud: [] });
      else {
        const name = r.utf(), source = r.u8(), inHead = r.u8() === 1, at = [double(r), double(r), double(r)], loud = [r.f32(), r.f32()];
        by[kindOf(name)]!.push({ tick, what: `${name}, source ${source}${inHead ? ", in the head" : ""}`, at, loud });
      }
    }
    return by;
  };
  const show = (h?: Heard) => h ? `tick ${h.tick}: ${h.what}${h.at ? ` at ${h.at.map((c) => c.toFixed(2)).join(" ")}` : ""}${h.loud.length ? `, volume ${h.loud.map((v) => v.toFixed(3)).join(" ")}` : ""}` : "nothing more";
  const far = (a: number[] = [], b: number[] = [], by: number) => a.length !== b.length || a.some((x, i) => Math.abs(x - b[i]!) > by);
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), theirs = read(s), ours = read(o);
    for (const [kind, [name, by]] of Object.entries(KINDS)) {
      const t = theirs[kind]!, q = ours[kind]!;
      if (t.length === 0 && q.length === 0) continue;
      report.asked(`${thing}/${name}`);
      const i = Array.from({ length: Math.max(t.length, q.length) }, (_, k) => k).find((k) => !t[k] || !q[k] || t[k]!.tick !== q[k]!.tick || t[k]!.what !== q[k]!.what || far(t[k]!.at, q[k]!.at, 1e-3) || far(t[k]!.loud, q[k]!.loud, 1e-4));
      if (i === undefined) continue;
      const a = t[i], b = q[i];
      const cause = !a ? "a sound vanilla does not make" : !b ? "a sound is missing" : a.what !== b.what ? "another sound" : a.tick !== b.tick ? "at another time" : far(a.at, b.at, 1e-3) ? "from another place" : "another loudness";
      report.wrong(`${thing}/${name}`, `${name}: ${cause} (${by})`, thing, `the ${i + 1}. of ${t.length}: true ${show(a)}; ours ${show(b)}`);
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "sounds": compareSounds };
