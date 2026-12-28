/** What lies over the world: lines and pieces are the same ones when their corners are, whatever comes first. */
import { Reader } from "./reader";
import type { Report } from "./report";

const NEAR = 1e-3;
type Piece = number[][]; // its corners
const near = (a: number[], b: number[]) => a.every((v, i) => Math.abs(v - b[i]!) < NEAR);
const same = (a: Piece, b: Piece) => a.length === b.length && [a, [...a].reverse()].some((way) => way.some((_, by) => way.every((_, i) => near(way[(i + by) % way.length]!, b[i]!))));
/** A picture that repeats looks the same a whole picture further on. */
const inPicture = (p: Piece): Piece => { const by = [3, 4].map((k) => Math.floor(Math.min(...p.map((c) => c[k]!)) + NEAR)); return p.map((c) => [c[0]!, c[1]!, c[2]!, c[3]! - by[0]!, c[4]! - by[1]!]); };
const show = (p?: Piece) => (p ? p.map((c) => c.map((v) => +v.toFixed(3)).join(" ")).join(" to ") : "nothing");

/** Each upright wall as one piece from end to end: vanilla draws it in strips a block wide, which nobody can see. */
function walls(corners: number[][]): Map<string, Piece> {
  const by = new Map<string, number[][]>();
  for (let i = 0; i + 3 < corners.length; i += 4) {
    const p = corners.slice(i, i + 4), k = p.every((c) => Math.abs(c[0]! - p[0]![0]!) < NEAR) ? 0 : 2, at = `${k === 0 ? "x" : "z"} ${p[0]![k]!.toFixed(2)}`;
    by.set(at, [...(by.get(at) ?? []), ...p]);
  }
  return new Map([...by].map(([at, all]) => {
    const k = at.startsWith("x") ? 2 : 0, ends = [Math.min, Math.max].map((f) => f(...all.map((c) => c[k]!))), high = [Math.min, Math.max].map((f) => f(...all.map((c) => c[1]!)));
    return [at, [[0, 0], [1, 0], [1, 1], [0, 1]].map(([e, h]) => all.find((c) => Math.abs(c[k]! - ends[e!]!) < NEAR && Math.abs(c[1]! - high[h!]!) < NEAR) ?? [NaN, NaN, NaN, NaN, NaN])];
  }));
}

export function compareOverlays(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const theirs = (n: number) => Array.from({ length: s.u16() }, () => Array.from({ length: n }, () => s.f32()));
  const numbers = () => Array.from({ length: o.u32() }, () => o.f32());
  const inFours = (v: number[], n: number, each: number) => Array.from({ length: Math.floor(v.length / n / each) }, (_, i) => Array.from({ length: each }, (_, k) => v.slice((i * each + k) * n, (i * each + k + 1) * n)));
  for (const [part, n, each, by] of [["outline", 3, 2, "LevelRenderer.renderHitOutline"], ["cracks", 5, 4, "BlockRenderDispatcher.renderBreakingTexture"]] as const) {
    for (let cases = s.i32(); cases > 0; cases--) {
      const block = s.utf(), state = s.utf(), check = `${block}/${part}`, tidy = (p: Piece) => (n === 5 ? inPicture(p) : p);
      const want = inFours(theirs(n).flat(), n, each).map(tidy), v = numbers(), left = inFours(v, n, each).map(tidy);
      report.asked(check);
      if (v.length === 0) { report.wrong(check, `our client has no answer yet (${by})`, block, `${state || "as it is"}: ${want.length} ${part === "outline" ? "lines" : "pieces"}, the first ${show(want[0])}`); continue; }
      const missing = want.filter((p) => { const i = left.findIndex((q) => same(p, q)); if (i >= 0) left.splice(i, 1); return i < 0; });
      if (missing.length || left.length) report.wrong(check, `${missing.length === 0 ? "too much is drawn" : left.length === 0 ? "some of it is not drawn" : "it is drawn otherwise"} (${by})`, block, `${state || "as it is"}: ${missing.length} of ${want.length} not there, ${left.length} too many; true ${show(missing[0])}, ours ${show(left[0])}`);
    }
  }
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), colour = [s.f32(), s.f32(), s.f32(), s.f32()], want = walls(theirs(5)), v = numbers(), have = walls(inFours(v.slice(4), 5, 1).flat());
    const by = "(LevelRenderer.renderWorldBorder)", wrong = (what: string, why: string, detail: string) => report.wrong(`the border, ${thing}/${what}`, `${why} ${by}`, "the world's border", `${thing}: ${detail}`);
    for (const what of want.size ? ["walls", "picture", "colour"] : ["walls"]) report.asked(`the border, ${thing}/${what}`);
    if (want.size === 0) { if (have.size) wrong("walls", "a border is drawn where vanilla draws none", `${[...have.keys()].join(", ")}`); continue; }
    if (v.length === 0) { for (const what of ["walls", "picture", "colour"]) wrong(what, "our client has no answer yet", `walls at ${[...want.keys()].join(", ")} from the eye, colour ${colour.map((c) => +c.toFixed(4)).join(" ")}`); continue; }
    if (!near(colour, v.slice(0, 4))) wrong("colour", "another colour", `true ${colour.map((c) => +c.toFixed(4)).join(" ")}, ours ${v.slice(0, 4).map((c) => +c.toFixed(4)).join(" ")}`);
    for (const at of new Set([...want.keys(), ...have.keys()])) {
      const a = want.get(at), b = have.get(at);
      if (!a || !b || !a.every((c, i) => near(c.slice(0, 3), b[i]!.slice(0, 3)))) { wrong("walls", "a wall stands otherwise", `at ${at}: true ${show(a)}, ours ${show(b)}`); continue; }
      if (!a.every((c, i) => [3, 4].every((k) => { const d = c[k]! - b[i]![k]!; return Math.abs(d - Math.round(d)) < NEAR; }))) wrong("picture", "its picture lies otherwise", `at ${at}: true ${show(a)}, ours ${show(b)}`);
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { overlays: compareOverlays };
