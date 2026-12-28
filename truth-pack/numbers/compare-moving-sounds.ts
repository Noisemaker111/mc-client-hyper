/** The sounds that follow something, tick by tick: which can be heard, how loud and how high. */
import { Reader } from "./reader";
import type { Report } from "./report";

const BY: [RegExp, string][] = [[/minecart\.inside/, "RidingMinecartSoundInstance"], [/minecart/, "MinecartSoundInstance"], [/bee/, "BeeSoundInstance"], [/guardian/, "GuardianAttackSoundInstance"], [/sniffer/, "SnifferSoundInstance"], [/elytra/, "ElytraOnPlayerSoundInstance"]];
/** Recorded for two ears: a sound card gives these no place, whatever they are told. */
const TWO_EARS = /minecart\.inside|elytra/;
interface Heard { name: string; how: string; volume: number; pitch: number }

export function compareMovingSounds(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  // As `SoundEngine.calculateVolume` and `calculatePitch` hand them on. What cannot be heard is nobody's business.
  const read = (r: Reader, n: number): Heard[] => Array.from({ length: n }, () => ({ name: r.utf(), how: "", source: r.u8(), way: r.u8(), volume: Math.min(1, Math.max(0, r.f32())), pitch: Math.min(2, Math.max(0.5, r.f32())) }))
    .map((h) => ({ ...h, how: `source ${h.source}, ${TWO_EARS.test(h.name) || h.way & 1 ? "in the head" : "at its place"}, ${h.way & 2 ? "over and over" : "once"}` })).filter((h) => h.volume > 0).sort((a, b) => a.name.localeCompare(b.name) || a.volume - b.volume);
  const show = (h?: Heard) => (h ? `${h.name} ${h.volume.toFixed(4)} loud, ${h.pitch.toFixed(4)} high, ${h.how}` : "nothing");
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), ticks = s.u16(), wrong = new Map<string, string>(), names = new Set<string>();
    for (let tick = 0; tick < ticks; tick++) {
      const theirs = read(s, s.u8()), ours = read(o, o.u32());
      for (const name of new Set([...theirs, ...ours].map((h) => h.name))) {
        names.add(name);
        const a = theirs.find((h) => h.name === name), b = ours.find((h) => h.name === name);
        const cause = !a ? "heard where vanilla is silent" : !b ? "not heard" : a.how !== b.how ? "heard another way" : Math.abs(a.volume - b.volume) > 1e-4 ? "another loudness" : Math.abs(a.pitch - b.pitch) > 1e-4 ? "another height" : "";
        if (cause && !wrong.has(name)) wrong.set(name, `${cause}|tick ${tick}: true ${show(a)}; ours ${show(b)}`);
      }
    }
    if (names.size === 0) names.add("silence");
    for (const name of names) {
      report.asked(`${thing}/${name}`);
      const w = wrong.get(name);
      if (w) { const [cause, detail] = w.split("|"); report.wrong(`${thing}/${name}`, `${cause} (${BY.find(([r]) => r.test(name))?.[1]}.tick)`, thing, detail!); }
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "moving-sounds": compareMovingSounds };
