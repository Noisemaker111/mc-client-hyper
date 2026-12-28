/**
 * Names the first of vanilla's calculations that came out different, for boxes drawn in the wrong place.
 *
 * Vanilla puts a box where it is by a chain of moves, turns and scales, each made by a named function (ask/Steps.java).
 * Where our box is says how ours moved against vanilla's; undoing the chain around each step in turn says what that one
 * step would have had to be. Boxes that all moved the same way share a step, and a step a right box also used is innocent.
 */
import { Reader } from "./reader";

const MOVE = 0, TURN = 1, SCALE = 2, PART = 4;
interface Step { before: number; type: number; by: number[]; name: string }
interface How { steps: Step[]; under: number[] }
export interface Placed { pos: number[]; seen: boolean }
type M = number[]; // 3 rows of 4: turn and scale, then place
type V = number[];

export function readHow(b: Buffer): How[] {
  const r = new Reader(b), out: How[] = [];
  for (let n = r.i32(); n > 0; n--) {
    const steps: Step[] = [], under: number[] = [];
    for (let k = r.u16(); k > 0; k--) {
      const before = r.i16(), type = r.u8(), name = String(r.u16()), by: number[] = [];
      for (let f = r.u8(); f > 0; f--) by.push(r.f32());
      steps.push({ before, type, by, name });
    }
    for (let k = r.i32(); k > 0; k--) under.push(r.i16());
    out.push({ steps, under });
  }
  const names: string[] = [];
  for (let n = r.u16(); n > 0; n--) names.push(r.utf());
  for (const h of out) for (const s of h.steps) s.name = names[Number(s.name)]!;
  return out;
}

const ONE: M = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0];
const mul = (a: M, b: M): M => { const o: M = []; for (let r = 0; r < 3; r++) for (let c = 0; c < 4; c++) o.push(a[r * 4]! * b[c]! + a[r * 4 + 1]! * b[4 + c]! + a[r * 4 + 2]! * b[8 + c]! + (c === 3 ? a[r * 4 + 3]! : 0)); return o; };
const put = (m: M, p: V): V => [0, 1, 2].map((r) => m[r * 4]! * p[0]! + m[r * 4 + 1]! * p[1]! + m[r * 4 + 2]! * p[2]! + m[r * 4 + 3]!);
function undo(m: M): M {
  const [a, b, c, , d, e, f, , g, h, i] = m as [number, number, number, number, number, number, number, number, number, number, number];
  const D = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
  const n = [(e * i - f * h) / D, (c * h - b * i) / D, (b * f - c * e) / D, (f * g - d * i) / D, (a * i - c * g) / D, (c * d - a * f) / D, (d * h - e * g) / D, (b * g - a * h) / D, (a * e - b * d) / D];
  const t = [m[3]!, m[7]!, m[11]!], o: M = [];
  for (let r = 0; r < 3; r++) o.push(n[r * 3]!, n[r * 3 + 1]!, n[r * 3 + 2]!, -(n[r * 3]! * t[0]! + n[r * 3 + 1]! * t[1]! + n[r * 3 + 2]! * t[2]!));
  return o;
}
function turned(x: number, y: number, z: number, w: number): M {
  return [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w), 0, 2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w), 0, 2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y), 0];
}
function matrix(s: Step): M {
  const b = s.by;
  if (s.type === MOVE) return [1, 0, 0, b[0]!, 0, 1, 0, b[1]!, 0, 0, 1, b[2]!];
  if (s.type === TURN) return turned(b[0]!, b[1]!, b[2]!, b[3]!);
  if (s.type === SCALE) return [b[0]!, 0, 0, 0, 0, b[1]!, 0, 0, 0, 0, b[2]!, 0];
  if (s.type === PART) {
    const half = (a: number) => [Math.sin(a / 2), Math.cos(a / 2)] as const;
    const [sx, cx] = half(b[3]!), [sy, cy] = half(b[4]!), [sz, cz] = half(b[5]!);
    const turn = mul(mul(turned(0, 0, sz, cz), turned(0, sy, 0, cy)), turned(sx, 0, 0, cx));
    return mul([1, 0, 0, b[0]! / 16, 0, 1, 0, b[1]! / 16, 0, 0, 1, b[2]! / 16], mul(turn, [b[6]!, 0, 0, 0, 0, b[7]!, 0, 0, 0, 0, b[8]!, 0]));
  }
  return [b[0]!, b[4]!, b[8]!, b[12]!, b[1]!, b[5]!, b[9]!, b[13]!, b[2]!, b[6]!, b[10]!, b[14]!];
}

const minus = (a: V, b: V) => [a[0]! - b[0]!, a[1]! - b[1]!, a[2]! - b[2]!];
const long = (a: V) => Math.hypot(a[0]!, a[1]!, a[2]!);
const dot = (a: V, b: V) => a[0]! * b[0]! + a[1]! * b[1]! + a[2]! * b[2]!;
const cross = (a: V, b: V) => [a[1]! * b[2]! - a[2]! * b[1]!, a[2]! * b[0]! - a[0]! * b[2]!, a[0]! * b[1]! - a[1]! * b[0]!];
const by = (a: V, f: number) => [a[0]! * f, a[1]! * f, a[2]! * f];
const NEAR = 0.006;

interface Box { quads: number[]; middle: V; axes: V[] /* unit */; size: number[] }
/** Six quads in a row that close a box, however thin. */
function boxes(quads: Placed[], together: (i: number) => boolean): Box[] {
  const out: Box[] = [];
  for (let i = 0; i + 5 < quads.length; ) {
    const b = together(i) ? box(quads, i) : null;
    if (b) { out.push(b); i += 6; } else i++;
  }
  return out;
}
function box(quads: Placed[], from: number): Box | null {
  const all: V[] = [];
  for (let q = from; q < from + 6; q++) for (let k = 0; k < 4; k++) all.push(quads[q]!.pos.slice(k * 3, k * 3 + 3));
  // The biggest face gives two edges, whatever stands off it the third.
  let face = 0, size = 0;
  for (let q = 0; q < 6; q++) { const a = long(cross(minus(all[q * 4 + 1]!, all[q * 4]!), minus(all[q * 4 + 3]!, all[q * 4]!))); if (a > size) { size = a; face = q; } }
  if (size < 1e-5) return null;
  const o = all[face * 4]!, e1 = minus(all[face * 4 + 1]!, o), e2 = minus(all[face * 4 + 3]!, o), l1 = long(e1), l2 = long(e2);
  if (Math.abs(dot(e1, e2)) > 0.02 * l1 * l2 + 1e-4) return null;
  const x = by(e1, 1 / l1), z0 = cross(x, by(e2, 1 / l2)), z = by(z0, 1 / long(z0)), y = cross(z, x);
  let depth = 0;
  for (const p of all) { const d = dot(minus(p, o), z); if (Math.abs(d) > Math.abs(depth)) depth = d; }
  const corners: V[] = [];
  for (let k = 0; k < 8; k++) corners.push([0, 1, 2].map((c) => o[c]! + (k & 1 ? e1[c]! : 0) + (k & 2 ? e2[c]! : 0) + (k & 4 ? z[c]! * depth : 0)));
  const hit = new Set<number>();
  for (const p of all) { const k = corners.findIndex((c) => long(minus(c, p)) < NEAR); if (k < 0) return null; corners.forEach((c, j) => { if (long(minus(c, p)) < NEAR) hit.add(j); }); }
  if (hit.size < 8) return null;
  return { quads: [0, 1, 2, 3, 4, 5].map((k) => from + k), middle: [0, 1, 2].map((c) => (corners[0]![c]! + corners[7]![c]!) / 2), axes: [x, y, z], size: [l1, l2, Math.abs(depth)] };
}

const ORDERS = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
/** Every way to lay box a over box b without turning it inside out. */
function* ways(a: Box, b: Box): Generator<M> {
  for (const order of ORDERS) {
    const ratio = order.map((o, i) => [a.size[i]!, b.size[o]!] as const);
    const big = ratio.reduce((m, r) => (r[0] > m[0] ? r : m)), s = big[1] / big[0];
    if (!ratio.every(([p, q]) => Math.abs(p * s - q) < NEAR)) continue;
    const grow = Math.abs(big[1] - big[0]) < NEAR ? 1 : s;
    for (let signs = 0; signs < 8; signs++) {
      const to = order.map((o, i) => by(b.axes[o]!, signs & (1 << i) ? -1 : 1));
      if (dot(cross(to[0]!, to[1]!), to[2]!) * dot(cross(a.axes[0]!, a.axes[1]!), a.axes[2]!) < 0) continue;
      const m: M = [];
      for (let r = 0; r < 3; r++) { for (let c = 0; c < 3; c++) m.push((to[0]![r]! * a.axes[0]![c]! + to[1]![r]! * a.axes[1]![c]! + to[2]![r]! * a.axes[2]![c]!) * grow); m.push(0); }
      const at = put(m, a.middle);
      for (let r = 0; r < 3; r++) m[r * 4 + 3] = b.middle[r]! - at[r]!;
      yield m;
    }
  }
}
const angle = (m: M, s = 1) => Math.acos(Math.max(-1, Math.min(1, ((m[0]! + m[5]! + m[10]!) / s - 1) / 2)));

export interface Wrong { cause: string; detail: string }
const num = (v: number) => String(+v.toFixed(3));
const degrees = (a: number) => String(+((a * 180) / Math.PI).toFixed(1));
const FIELDS = ["x", "y", "z", "xRot", "yRot", "zRot"];

/** What the step would have been for the box to be where ours is, or null when no step of its kind could do that. */
function instead(s: Step, now: M): { fields: string[]; detail: string; skipped?: boolean } | null {
  const size = [0, 1, 2].map((c) => Math.hypot(now[c]!, now[4 + c]!, now[8 + c]!)), at = [now[3]!, now[7]!, now[11]!];
  const plain = (m: M) => [1, 2, 4, 6, 8, 9].every((k) => Math.abs(m[k]!) < 0.012);
  if (s.type === MOVE) return plain(now) && size.every((v) => Math.abs(v - 1) < 0.012) ? { fields: ["how far"], detail: `true ${s.by.map(num).join(" ")} ours ${at.map(num).join(" ")}`, skipped: long(at) < NEAR } : null;
  if (s.type === SCALE) return plain(now) && long(at) < NEAR ? { fields: ["how much"], detail: `true ${s.by.map(num).join(" ")} ours ${[now[0]!, now[5]!, now[10]!].map(num).join(" ")}`, skipped: size.every((v) => Math.abs(v - 1) < 0.012) } : null;
  if (s.type === TURN) {
    if (long(at) > NEAR || !size.every((v) => Math.abs(v - 1) < 0.012)) return null;
    const about = (m: M) => { const a = angle(m), v = [m[9]! - m[6]!, m[2]! - m[8]!, m[4]! - m[1]!], l = long(v); return a < 0.003 ? "none" : `${degrees(a)}° about ${l < 1e-6 ? "?" : v.map((c) => num(c / l)).join(" ")}`; };
    return { fields: ["how far round"], detail: `true ${about(matrix(s))} ours ${about(now)}`, skipped: angle(now) < 0.012 };
  }
  if (s.type !== PART) return null;
  const m = now.map((v, k) => (k % 4 === 3 ? v : v / size[k % 4]!));
  const ours = [at[0]! * 16, at[1]! * 16, at[2]! * 16, Math.atan2(m[9]!, m[10]!), Math.asin(Math.max(-1, Math.min(1, -m[8]!))), Math.atan2(m[4]!, m[0]!)];
  const back = mul(undo(matrix({ ...s, by: [0, 0, 0, s.by[3]!, s.by[4]!, s.by[5]!, 1, 1, 1] })), [m[0]!, m[1]!, m[2]!, 0, m[4]!, m[5]!, m[6]!, 0, m[8]!, m[9]!, m[10]!, 0]);
  const spun = angle(back) > 0.012, fields: string[] = [], told: string[] = [];
  for (let k = 0; k < 6; k++) {
    const d = ours[k]! - s.by[k]!, off = k < 3 ? Math.abs(d) > 0.08 : spun && Math.abs(Math.atan2(Math.sin(d), Math.cos(d))) > 0.012;
    if (off) { fields.push(FIELDS[k]!); told.push(`${FIELDS[k]} true ${num(s.by[k]!)} ours ${num(ours[k]!)}`); }
  }
  if (size.some((v, k) => Math.abs(v - s.by[6 + k]!) > 0.012)) { fields.push("scale"); told.push(`scale true ${s.by.slice(6).map(num).join(" ")} ours ${size.map(num).join(" ")}`); }
  return fields.length && fields.length <= 3 ? { // more, and it is not this part that is wrong
    fields, detail: told.join(", ") } : null;
}

/** Where each of a case's steps leaves what is drawn under it. */
export function chainOf(steps: Step[], change?: { step: number; to: number[] }): M[] {
  const placed: M[] = [];
  steps.forEach((s, i) => placed.push(mul(s.before < 0 ? ONE : placed[s.before]!, matrix(change?.step === i ? { ...s, by: change.to } : s))));
  return placed;
}
export { put, mul, undo };

/**
 * For each of vanilla's quads in a box that is in the wrong place: the first step that differs, and which of our quads the box is.
 * `alike` says how different one of vanilla's quads, moved so, looks from one of ours; null when it does not lie on it.
 */
export function firstWrong(how: How, theirs: Placed[], ours: Placed[], right: (quad: number) => boolean, taken: (quad: number) => boolean, alike: (t: number, pos: number[], q: number) => number | null): Map<number, Wrong & { ours: number[] }> {
  const out = new Map<number, Wrong & { ours: number[] }>();
  if (how.under.length !== theirs.length) return out;
  const all = boxes(theirs, (i) => [1, 2, 3, 4, 5].every((k) => how.under[i + k] === how.under[i])).filter((b) => how.under[b.quads[0]!]! >= 0 && b.quads.some((q) => theirs[q]!.seen));
  const good = all.filter((b) => b.quads.every((q) => !theirs[q]!.seen || right(q))), bad = all.filter((b) => !good.includes(b));
  if (bad.length === 0) return out;
  const free = boxes(ours, () => true).filter((b) => b.quads.some((q) => ours[q]!.seen && !taken(q)));

  const chain = (b: Box) => { const c: number[] = []; for (let s = how.under[b.quads[0]!]!; s >= 0; s = how.steps[s]!.before) c.unshift(s); return c; };
  // Which of ours each box is: the one that looks like it, turned the least.
  const pairs: { b: Box; f: Box; m: M; cost: number }[] = [];
  for (const b of bad) for (const f of free) {
    let best: { m: M; cost: number } | null = null;
    for (const m of ways(b, f)) {
      let off = 0, n = 0;
      for (const q of b.quads) {
        if (!theirs[q]!.seen) continue;
        const pos: number[] = []; for (let k = 0; k < 4; k++) pos.push(...put(m, theirs[q]!.pos.slice(k * 3, k * 3 + 3)));
        let least = 255;
        for (const o of f.quads) { const d = ours[o]!.seen ? alike(q, pos, o) : null; if (d !== null && d < least) least = d; }
        off += least; n++;
      }
      const s = Math.hypot(m[0]!, m[4]!, m[8]!), cost = off / n + 3 * angle(m, s) + 4 * long(minus(f.middle, b.middle)) + (s === 1 ? 0 : 5);
      if (off / n < 60 && (!best || cost < best.cost)) best = { m, cost };
    }
    if (best) pairs.push({ b, f, ...best });
  }
  pairs.sort((a, b) => a.cost - b.cost);
  const met = new Map<Box, { f: Box; m: M }>(), used = new Set<Box>();
  for (const p of pairs) if (!met.has(p.b) && !used.has(p.f)) { met.set(p.b, p); used.add(p.f); }

  // Boxes moved alike share their cause.
  const groups: Box[][] = [];
  const same = (a: Box, b: Box) => [a, b].every((x) => x.quads.every((q) => [0, 1, 2, 3].every((k) => { const p = theirs[q]!.pos.slice(k * 3, k * 3 + 3); return long(minus(put(met.get(a)!.m, p), put(met.get(b)!.m, p))) < 2 * NEAR; })));
  for (const b of met.keys()) { const g = groups.find((g) => same(g[0]!, b)); if (g) g.push(b); else groups.push([b]); }
  groups.sort((a, b) => b.length - a.length);
  const innocent = new Set(good.flatMap(chain));
  const placed = chainOf(how.steps);
  const found: { step: number; wrong: Wrong }[] = [];
  const settle = (b: Box, w: Wrong) => { for (const q of b.quads) out.set(q, { ...w, ours: met.get(b)!.f.quads }); };
  for (const g of groups) {
    const chains = g.map(chain);
    const before = found.find((f) => chains.every((c) => c.includes(f.step)));
    if (before) { for (const b of g) settle(b, before.wrong); continue; }
    // Several steps can often explain one move. The one that is plainly skipped is likeliest, then the fewest numbers off; a
    // model's table is the same in every case, so it is blamed last; a whole model is moved early, a single part of it late.
    let best: { step: number; fields: string[]; detail: string; cost: number; or: Set<string> } | null = null;
    const whole = g.length === all.length && g.length > 1;
    for (const s of chains[0]!) {
      if (innocent.has(s) || !chains.every((c) => c.includes(s))) continue;
      const step = how.steps[s]!, p = step.before < 0 ? ONE : placed[step.before]!;
      const is = instead(step, mul(mul(undo(p), met.get(g[0]!)!.m), placed[s]!));
      if (!is || /^(BlockEntities|AskItems)\./.test(step.name)) continue; // the recorder's own
      const cost = is.fields.length + (step.name.endsWith("as its layer defines it") ? 0.5 : 0) - (is.skipped ? 0.25 : 0);
      // From where a box ends up, one move cannot be told from the next: name them all.
      const or = best && cost === best.cost && step.type === MOVE && how.steps[best.step]!.type === MOVE ? best.or.add(step.name) : new Set([step.name]);
      if (!best || cost < best.cost || (cost === best.cost && !whole)) best = { step: s, ...is, cost, or };
    }
    if (!best) continue;
    const step = how.steps[best.step]!, part = step.type === PART ? step.name.match(/^(.*) of ([^,]*), (posed|as its layer defines it)$/) : null;
    const cause = part ? (part[3] === "posed" ? `the model's setupAnim: ${part[1]}, ${best.fields.join(" ")}` : `the model's own table: ${part[1]} of ${part[2]}, ${best.fields.join(" ")}`)
      
      : `${[...best.or].join(" or ")}: ${step.type === MOVE ? "a move" : step.type === TURN ? "a turn" : "a scale"}`;
    const wrong = { cause: `first wrong step, ${cause}`, detail: `${part ? `${part[1]} of ${part[2]}` : step.name}: ${best.detail}` };
    if (g.length > 1) found.push({ step: best.step, wrong });
    for (const b of g) settle(b, wrong);
  }
  return out;
}
