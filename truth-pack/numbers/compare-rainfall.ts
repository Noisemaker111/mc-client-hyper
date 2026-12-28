/** What rain throws up where it lands, and when and how it is heard: each tick of vanilla's against the same tick of ours. */
import { Reader } from "./reader";
import type { Report } from "./report";

const PLACE = 0.002; // blocks
interface Drop { smoke: boolean; at: number[] }
interface Sound { name: string; at: number[]; volume: number; pitch: number }

export function compareRainfall(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const place = (r: Reader) => [0, 1, 2].map(() => { r.at += 8; return r.view.getFloat64(r.at - 8, r.little); });
  const show = (p: number[]) => p.map((c) => c.toFixed(2)).join(" ");
  for (let cases = s.i32(); cases > 0; cases--) {
    const about = s.utf(), biome = s.utf(), floor = s.utf(), ground = s.i32(), eye = [s.f32(), s.f32(), s.f32()], rain = s.f32(), fancy = s.u8() === 1, particles = s.utf(), from = s.i32(), ticks = s.u8();
    const name = `${about}: ${floor} at ${ground}, ${biome}, eye at ${show(eye)}, rain ${rain.toFixed(2)}, ${fancy ? "fancy" : "fast"}, ${particles} particles, tick ${from}`;
    for (const check of ["where drops land", "what they throw up", "sound"]) report.asked(`${name}/${check}`);
    const wrong = (check: string, cause: string, tick: number, detail: string) => report.wrong(`${name}/${check}`, `${cause} (LevelRenderer.tickRain)`, about, `tick ${tick}: ${detail} (${name})`);
    for (let t = from; t < from + ticks; t++) {
      const theirs: Drop[] = Array.from({ length: s.u16() }, () => ({ smoke: s.u8() === 1, at: place(s) }));
      const heard: Sound[] = Array.from({ length: s.u8() }, () => ({ name: s.utf(), at: place(s), volume: s.f32(), pitch: s.f32() }));
      const ours: Drop[] = Array.from({ length: o.u32() }, () => ({ smoke: o.u8() === 1, at: place(o) }));
      const own: Sound[] = Array.from({ length: o.u8() }, () => ({ name: o.u8() === 1 ? "weather.rain.above" : "weather.rain", at: place(o), volume: o.f32(), pitch: o.f32() }));
      if (theirs.length !== ours.length) wrong("where drops land", "another number of drops lands", t, `true ${theirs.length} ours ${ours.length}`);
      const off = theirs.findIndex((d, i) => ours[i] && d.at.some((c, k) => Math.abs(c - ours[i]!.at[k]!) > PLACE));
      if (off >= 0) {
        const [a, b] = [theirs[off]!.at, ours[off]!.at];
        wrong("where drops land", Math.abs(a[0]! - b[0]!) > PLACE || Math.abs(a[2]! - b[2]!) > PLACE ? "drops land in another place" : "drops land at another height", t, `drop ${off} true ${show(a)} ours ${show(b)}`);
      }
      const other = theirs.findIndex((d, i) => (ours[i]?.smoke ?? !d.smoke) !== d.smoke);
      if (other >= 0) wrong("what they throw up", "smoke where it is a splash, or a splash where it is smoke", t, `drop ${other} true ${theirs[other]!.smoke ? "smoke" : "a splash"}, ours ${!ours[other] ? "nothing" : ours[other]!.smoke ? "smoke" : "a splash"}`);
      const say = (l: Sound[]) => l.map((h) => `${h.name} at ${show(h.at)}, volume ${h.volume.toFixed(2)}, pitch ${h.pitch.toFixed(2)}`).join("; ") || "silence";
      if (heard.length !== own.length || heard.some((h, i) => h.name !== own[i]!.name || Math.abs(h.volume - own[i]!.volume) > 1e-3 || Math.abs(h.pitch - own[i]!.pitch) > 1e-3 || h.at.some((c, k) => Math.abs(c - own[i]!.at[k]!) > PLACE))) wrong("sound", heard.length !== own.length ? "rain is heard at other times" : "rain sounds otherwise", t, `true ${say(heard)}, ours ${say(own)}`);
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "rainfall": compareRainfall };
