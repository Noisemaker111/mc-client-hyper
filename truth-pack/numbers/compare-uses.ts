/** What the client changes by itself when a block is put down, against vanilla's own client. */
import { Reader } from "./reader";
import type { Report } from "./report";

export function compareUses(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const names = new Map<number, string>();
  const at = (r: Reader) => `${r.i8()},${r.i8()},${r.i8()}`;
  for (let cases = s.i32(); cases > 0; cases--) {
    const things = s.utf().split("+"), where = s.utf(), story = s.utf();
    const theirs = new Map<string, number>(), ours = new Map<string, number>();
    for (let n = s.u8(); n > 0; n--) { const cell = at(s), state = s.u16(); names.set(state, s.utf()); theirs.set(cell, state); }
    for (let n = o.u8(); n > 0; n--) { const cell = at(o); ours.set(cell, o.u32()); }
    const cell = [...new Set([...theirs.keys(), ...ours.keys()])].find((c) => theirs.get(c) !== ours.get(c));
    for (const thing of things) {
      const check = `${thing}, ${where}`;
      report.asked(check);
      if (cell === undefined) continue;
      const a = theirs.get(cell), b = ours.get(cell);
      const cause = a === undefined ? "the client changes a cell vanilla leaves" : b === undefined ? "a block is not put down" : "it lies another way";
      report.wrong(check, `${cause} (BlockItem.place)`, thing, `${story}: at ${cell} true ${a === undefined ? "unchanged" : names.get(a)}; ours ${b === undefined ? "unchanged" : (names.get(b) ?? `state ${b}`)}`);
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "uses": compareUses };
