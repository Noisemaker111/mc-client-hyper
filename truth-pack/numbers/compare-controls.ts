/** Keyboard and mouse input control state transitions against vanilla's KeyboardHandler and MouseHandler. */
import { Reader } from "./reader";
import type { Report } from "./report";

export function compareControls(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), label = s.utf();
    const theirs = Array.from({ length: s.u8() }, () => s.utf());
    const ours = Array.from({ length: o.u8() }, () => o.utf());
    for (let i = 0; i < Math.max(theirs.length, ours.length); i++) {
      const key = (theirs[i] ?? ours[i]!).split(" ")[0]!;
      const check = `${thing}, ${label}/${key}`;
      report.asked(check);
      if (ours[i] !== theirs[i]) {
        report.wrong(check, `control state differs (${thing})`, thing, `${label}: true "${theirs[i] ?? "nothing"}"; ours "${ours[i] ?? "nothing"}"`);
      }
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { controls: compareControls };
