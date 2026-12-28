/** Pistons firing among every block there is: what moves, what breaks, and how each block on its way is drawn. */
import { Reader } from "./reader";
import type { Report } from "./report";

const LOW = -2, TOLD = ["pushes", "pulls back", "lets go"];

export function comparePistons(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said);
  const names = new Map(Array.from({ length: s.u16() }, () => [s.u16(), s.utf().replace(/^(weeping_vines|twisting_vines|cave_vines|kelp)\[age=\d+/, "$1[any age")] as const)), stateName = (n: number) => names.get(n) ?? `state ${n}`;
  let o = 0;
  const i32 = () => ((o += 4), answered.readInt32LE(o - 4)), u8 = () => answered[o++]!, f32 = () => ((o += 4), answered.readFloatLE(o - 4));
  const mineAt = () => { const x = u8() + LOW, y = i32(), z = u8() + LOW; return `${x - 8},${y},${z - 8}`; };
  const trueAt = () => { const x = s.u8() + LOW, y = s.i16(), z = s.u8() + LOW; return `${x - 8},${y},${z - 8}`; };
  const cells = (n: number, at: () => string, state: () => number) => new Map(Array.from({ length: n }, () => [at(), state()] as const));
  for (let yards = s.i32(); yards > 0; yards--) {
    const thing = s.utf(), story = s.utf();
    const moves = `${thing}: ${story}, what moves`, looks = `${thing}: ${story}, how it is drawn`;
    report.asked(moves); report.asked(looks);
    let moved = "", drawn = "", cause = "", fired = "", ticks = 0;
    for (let acts = s.u8(); acts > 0; acts--) {
      const act = s.u8();
      if (act === 3) ticks++; else { fired = TOLD[act]!; ticks = 0; }
      const when = `${ticks} ticks after it ${fired}`;
      const t = cells(s.u16(), trueAt, () => s.u16()), q = cells(i32(), mineAt, i32);
      const tb = cells(s.u16(), trueAt, () => s.u16()), qb = cells(i32(), mineAt, i32);
      const differ = (a: Map<string, number>, b: Map<string, number>, none: string) => {
        for (const at of new Set([...a.keys(), ...b.keys()])) if (a.get(at) !== b.get(at) && !(a.has(at) && b.has(at) && stateName(a.get(at)!) === stateName(b.get(at)!))) return `at ${at} true ${a.has(at) ? stateName(a.get(at)!) : none} ours ${b.has(at) ? stateName(b.get(at)!) : none}`;
        return "";
      };
      const wrong = differ(t, q, "as it was"), broke = differ(tb, qb, "nothing broken");
      if (!moved && (wrong || broke)) {
        moved = `${when}: ${wrong || broke}`;
        cause = !wrong ? "what a piston breaks (PistonBaseBlock.moveBlocks)" : ticks === 0 ? `what a piston moves when it ${fired} (PistonBaseBlock.triggerEvent)` : "a moving block as it arrives (PistonMovingBlockEntity.tick)";
      }
      const how = (n: number, at: () => string, one: () => string) => new Map(Array.from({ length: n }, () => [at(), [0, 0.5, 1].map(() => one())] as const));
      const round = (v: number) => Math.round(v * 64) / 64 + 0;
      const tm = how(s.u16(), trueAt, () => Array.from({ length: s.u8() }, () => `${stateName(s.u16())} carried ${[s.i8(), s.i8(), s.i8()].map((v) => v / 64)} lit from ${[s.i8(), s.i8(), s.i8()]}`).join(" and "));
      const qm = how(i32(), mineAt, () => Array.from({ length: u8() }, () => `${stateName(i32())} carried ${[f32(), f32(), f32()].map(round)} lit from ${[i32(), i32(), i32()]}`).join(" and "));
      // Once something else moves than should, how it looks cannot be told: the other check says so.
      if (!moved) for (const [at, a] of tm) { const b = qm.get(at); if (!drawn && b) a.forEach((v, k) => { if (!drawn && v !== b[k]) drawn = `${when} and ${k / 2}, at ${at}: true ${v || "nothing"} ours ${b[k] || "nothing"}`; }); }
      if (!drawn && !moved && tm.size !== qm.size) drawn = `${when}: true ${tm.size} on their way ours ${qm.size}`;
    }
    if (moved) report.wrong(moves, cause, thing, `${story}, ${moved}`);
    if (drawn) report.wrong(looks, "a moving block is drawn wrong (PistonHeadRenderer.render)", thing, `${story}, ${drawn}`);
  }
  if (o !== answered.length) throw new Error(`the client answered ${answered.length - o} bytes more than was asked`);
}

export const families = { "pistons": comparePistons };
