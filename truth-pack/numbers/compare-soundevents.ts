/** Every sound event played through vanilla's engine and ours: which file luck picks, and what the sound card is told of it. */
import { Reader } from "./reader";
import type { Report } from "./report";

const CHECKS = [
  ["which file", "luck picks another file (WeighedSoundEvents.getSound)"],
  ["read as it plays", "a file is read whole or as it plays (Sound.shouldStream)"],
  ["loudness", "how loud it is (SoundEngine.calculateVolume)"],
  ["pitch", "how high it is (SoundEngine.calculatePitch)"],
  ["how far it carries", "how far it carries (SoundEngine.play)"],
] as const;

export function compareSoundEvents(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const events = s.u16(), tries = s.u16();
  for (let e = 0; e < events; e++) {
    const name = s.utf(), first = CHECKS.map(() => ""), wrong = CHECKS.map(() => 0);
    let heard = false;
    for (let i = 0; i < tries; i++) {
      const cue = `asked at volume ${+s.f32().toFixed(2)} and pitch ${+s.f32().toFixed(2)}`;
      const read = (r: Reader) => (r.u8() ? [r.utf(), r.u8() === 1, r.f32(), r.f32(), r.f32()] as const : null);
      const t = read(s), q = read(o);
      if (t) heard = true;
      for (let k = 0; k < CHECKS.length; k++) {
        const a = t?.[k], b = q?.[k];
        // Another file is louder or higher by its own right: that is told once, by the first check.
        if (k > 0 && (!t || !q || t[0] !== q[0])) continue;
        if (typeof a === "number" && typeof b === "number" ? Math.abs(a - b) <= 1e-5 * Math.max(1, Math.abs(a)) : a === b) continue;
        if (!wrong[k]++) first[k] = `${cue}: true ${t ? a : "silence"} ours ${q ? b : "silence"}`;
      }
    }
    CHECKS.forEach(([what, cause], k) => {
      if (k > 0 && !heard) return;
      report.asked(`${name}/${what}`);
      if (wrong[k]) report.wrong(`${name}/${what}`, cause, name, `${wrong[k]} of ${tries} times, first ${first[k]}`);
      else if (k > 0 && wrong[0] === tries) report.wrong(`${name}/${what}`, CHECKS[0]![1], name, "cannot be told: never the right file");
    });
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "soundevents": compareSoundEvents };
