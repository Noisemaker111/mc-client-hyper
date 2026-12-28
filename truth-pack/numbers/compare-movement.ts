/**
 * The player among blocks. Each place was walked by vanilla's own player for sixty ticks, and every number and all it gave off
 * went into one; vanilla also told which listed rules it came by there. A rule is right when no place it had a part in differs.
 */
import { Reader } from "./reader";
import type { Report } from "./report";

export const compareMovement = (said: Buffer, answered: Buffer, report: Report) => comparePlaces(said, answered, report, "the player moves otherwise (tools/dump-movement/run.sh compare 3 shows it tick by tick)");
/** The same on every mount, with others about and beside pistons: the mount's own numbers are in it too. */
export const compareRiding = (said: Buffer, answered: Buffer, report: Report) => comparePlaces(said, answered, report, "the player or what they ride moves otherwise (tools/dump-movement/run.sh rides 3 shows it tick by tick)");

function comparePlaces(said: Buffer, answered: Buffer, report: Report, otherwise: string) {
  const s = new Reader(said), names: string[] = [];
  for (let n = s.u16(); n > 0; n--) names.push(s.utf());
  const asked = names.map(() => 0), wrong = names.map(() => 0), first = names.map(() => -1), row = Math.ceil(names.length / 8), places = s.i32();
  if (answered.length !== places * 8) throw new Error(`${answered.length / 8} places answered of ${places}`);
  for (let n = 0; n < places; n++) {
    const right = s.view.getBigUint64(s.at) === answered.readBigUInt64LE(n * 8);
    s.at += 8;
    for (let i = 0; i < names.length; i++) if ((said[s.at + (i >> 3)]! >> (i & 7)) & 1) { asked[i]!++; if (!right) { wrong[i]!++; if (first[i]! < 0) first[i] = n; } }
    s.at += row;
  }
  // The rule at fault differs in more of its places than those that only stood beside it.
  const share = (i: number) => wrong[i]! / asked[i]!;
  for (const i of names.map((_, i) => i).filter((i) => asked[i]! > 0).sort((a, b) => share(b) - share(a))) {
    const check = `${names[i]}/as vanilla's player`;
    report.asked(check);
    if (wrong[i]) report.wrong(check, otherwise, names[i]!, `${wrong[i]} of its ${asked[i]} places differ (${((100 * wrong[i]!) / asked[i]!).toFixed(1)}%), first place ${first[i]}`);
  }
}

export const families = { "movement": compareMovement, "riding": compareRiding };
