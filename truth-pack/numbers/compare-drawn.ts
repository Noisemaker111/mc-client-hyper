/** What vanilla's entity, block entity and item renderers draw against what the client draws: where, in what colour, how lit. */
import type { Jar, Picture } from "./jar";
import { Reader } from "./reader";
import { firstWrong, readHow } from "./how";
import type { Report } from "./report";

const POSITION = 0.004 /* blocks */, COLOUR = 6, LIGHT = 5; // 0..255, 0..240 (16 a level)
const ACROSS = [0.08, 0.31, 0.69, 0.92]; // as answer.blood samples a quad
const MIDDLE = [8.5, 65, 8.5]; // where the asked entity stands
const PLAIN = /^(standing|on [0-4] layers$|in the main hand$|forked by|thrown to|one's own)/; // how a thing is asked first: what is wrong here is wrong in every other case too
const UNLIT = /^(text_(background_)?see_through|eyes|energy_swirl|entity_translucent_emissive|beacon_beam|lightning|dragon_|end_portal|end_gateway)/;
export const SHADED = /^(entity_(?!alpha|shadow|glint)|item_entity|armor_cutout|breeze_wind)/; // the shaders that mix two lights by the normal
const BLENDED = /translucent|entity_no_outline|^text|breeze_wind|energy_swirl|eyes|beacon_beam|shadow|lightning/;

interface Quad { pos: number[]; look: Float32Array /* 16 points of r g b a, before light */; sky: number; blk: number; seen: boolean; blended: boolean; from: string; texture: string; known: boolean; shade?: number /* how much light its normal takes */; used?: boolean; pieces?: Quad[] }

const L0 = unit([0.2, 1, -0.7]), L1 = unit([-0.2, 1, 0.7]);
function unit(v: number[]) { const n = Math.hypot(v[0]!, v[1]!, v[2]!); return v.map((x) => x / n); }
const levelOf = (v: number) => { const b = v / 255; return (240 * 4 * b) / (1 + 3 * b); };

/** Block entities, whose quads may come from the client's section mesh as well as from its entity meshes. */
export const compareBlockEntities = (said: Buffer, ours: Buffer, report: Report, jar: () => Jar, how?: Buffer) => compareDrawn(said, ours, report, jar, how, 5);

/** The viewer's own hands: one mesh, where the eye is. */
export const compareHands = (said: Buffer, ours: Buffer, report: Report, jar: () => Jar, how?: Buffer) => compareDrawn(said, ours, report, jar, how, 1);

/** Maps in the hand: as hands, with the pictures vanilla made of them put first. */
export function compareMaps(said: Buffer, ours: Buffer, report: Report, openJar: () => Jar, how?: Buffer) {
  const s = new Reader(said), jar = openJar();
  for (let n = s.u16(); n > 0; n--) { const path = s.utf(), w = s.u16(), h = s.u16(); jar.keep(path, { w, h, rgba: said.subarray(s.at, (s.at += w * h * 4)) }); }
  compareDrawn(said.subarray(s.at), ours, report, () => jar, how, 1);
}

/** Writing in the air, lightning and fishing lines: each line point by point, then quads as with maps, a bolt's in a third mesh. */
export function compareFigures(said: Buffer, ours: Buffer, report: Report, openJar: () => Jar, how?: Buffer) {
  const s = new Reader(said), o = new Reader(ours, true), lines: [number[], number[]][] = [];
  for (let n = s.i32(); n > 0; n--) {
    const theirs = Array.from({ length: s.u8() * 3 }, () => s.f32());
    lines.push([theirs, Array.from({ length: o.u32() * 3 }, (_, i) => o.f32() - MIDDLE[i % 3]!)]);
  }
  const jar = openJar();
  for (let n = s.u16(); n > 0; n--) { const path = s.utf(), w = s.u16(), h = s.u16(); jar.keep(path, { w, h, rgba: said.subarray(s.at, (s.at += w * h * 4)) }); }
  const names = new Reader(said.subarray(s.at));
  names.i32();
  for (const [theirs, own] of lines) {
    const thing = names.utf(), kind = names.utf(); names.utf(); skip(names);
    if (theirs.length === 0 && own.length === 0) continue;
    report.asked(`${thing} ${kind}/line`);
    const off = theirs.findIndex((v, i) => !(Math.abs(v - own[i]!) < POSITION)), at = Math.floor(off / 3);
    if (own.length === 0) report.wrong(`${thing} ${kind}/line`, "its line is not drawn (FishingHookRenderer.render)", thing, `${kind}: from ${show(theirs.slice(-3))} to ${show(theirs.slice(0, 3))} in ${theirs.length / 3 - 1} pieces`);
    else if (off >= 0 || own.length !== theirs.length) report.wrong(`${thing} ${kind}/line`, "its line runs elsewhere (FishingHookRenderer.getPlayerHandPos)", thing, `${kind}: point ${Math.max(0, at)} of ${theirs.length / 3} ${show(theirs.slice(at * 3, at * 3 + 3))}, ours ${show(own.slice(at * 3, at * 3 + 3))} of ${own.length / 3}`);
  }
  compareDrawn(said.subarray(s.at), ours.subarray(o.at), report, () => jar, how, 3);
}

/** Skips one case's quads, so the names at the end can be read first. */
function skip(r: Reader) { for (let n = r.i32(); n > 0; n--) { r.at += 9; const looks = r.u8(); r.at += looks * 8 + 80; } }

export function compareDrawn(said: Buffer, ours: Buffer, report: Report, openJar: () => Jar, how?: Buffer, meshes = 2) {
  const steps = how ? readHow(how) : null;
  let nthCase = -1;
  const jar = openJar();
  const end = new Reader(said);
  for (let n = end.i32(); n > 0; n--) { end.utf(); end.utf(); end.utf(); skip(end); }
  const words: string[] = [];
  for (let n = end.u16(); n > 0; n--) words.push(end.utf());

  const o = new Reader(ours, true);
  for (let n = o.u32(); n > 0; n--) { o.at += 4; const len = o.u32(); o.at += len; }
  for (let n = o.u32(); n > 0; n--) o.at += 4;

  const s = new Reader(said);
  const atRest = new Map<string, Set<string>>(); // what was already wrong with a thing standing still
  const asked = new Map<string, number>();
  for (let cases = s.i32(); cases > 0; cases--) {
    nthCase++;
    const thing = s.utf(), kind = s.utf(), renderer = s.utf();
    const theirs = vanillaQuads(s, words, jar, renderer);
    const own: Quad[] = [];
    for (let i = 0; i < meshes; i++) own.push(...clientQuads(o));
    const nth = (asked.get(`${thing} ${kind}`) ?? 0) + 1;
    asked.set(`${thing} ${kind}`, nth);
    const name = nth === 1 ? `${thing} ${kind}` : `${thing} ${kind} (${nth})`;
    for (const check of ["shape", "colour", "light"]) report.asked(`${name}/${check}`);
    if (!atRest.has(thing)) atRest.set(thing, new Set());
    const known = atRest.get(thing)!;
    const wrong = (check: string, what: string, detail: string) => {
      if (PLAIN.test(kind)) known.add(what);
      report.wrong(`${name}/${check}`, PLAIN.test(kind) || known.has(what) ? what : `${kind}: ${what}`, thing, `${kind}: ${detail}`);
    };
    const drawn = piled(own.filter((q) => q.seen)), whole = new Map<Quad, Quad>(), there = new ByHeight(drawn), all = new ByHeight(own.filter((q) => q.seen));
    // A texture that repeats along one quad is right too as several quads, cut where it starts over: an atlas cannot repeat.
    // A long quad whose sixteen points all fall in holes may still show in one of the runs its texture repeats in.
    const visible = piled(theirs.filter((q) => (q.seen || q.pieces?.some((p) => p.seen)) && shimmers(q, theirs)).flatMap((q) => {
      if (!q.pieces || there.near(q.pos).some((o) => corners(q.pos, o.pos))) return [q];
      for (const p of q.pieces) whole.set(p, q);
      return q.pieces.filter((p) => p.seen);
    }));
    if (visible.length > 0 && drawn.length === 0) {
      for (const check of ["shape", "colour", "light"]) wrong(check, `not drawn at all (${renderer})`, `${visible.length} quads, ours none`);
      continue;
    }
    const left: Quad[] = [];
    for (const t of visible) {
      let best: { q: Quad; off: number } | null = null;
      for (const q of there.near(t.pos)) {
        const map = corners(t.pos, q.pos);
        if (!map) continue;
        const off = difference(t, q, map) + (q.used ? 1000 : 0);
        if (!best || off < best.off) best = { q, off };
      }
      if (!best) { left.push(t); continue; }
      const { q } = best;
      // Two of vanilla's quads in one place, seen from either side, can be one of ours.
      const again = q.used;
      q.used = true;
      if (t.known) {
        const d = difference(t, q, corners(t.pos, q.pos)!);
        if (d > COLOUR && !again) { const [step, by] = paint(t, q, corners(t.pos, q.pos)!); wrong("colour", `${step} (${t.from})`, `${t.texture} ${by}${shown(t)}, ours ${shown(q)}`); }
      }
      if (!again && (Math.abs(t.sky - q.sky) > LIGHT || Math.abs(t.blk - q.blk) > LIGHT)) wrong("light", `light differs (${t.from})`, `sky ${t.sky} block ${t.blk}, ours sky ${Math.round(q.sky)} block ${Math.round(q.blk)}`);
    }
    // A beam starts over thousands of times and stands on one step: there is no first wrong one to look for.
    const at = steps && left.length > 0 && !theirs.some((t) => (t.pieces?.length ?? 0) > 100) ? firstWrong(steps[nthCase]!, theirs, own,
      (i) => (theirs[i]!.pieces ?? [theirs[i]!]).every((t) => all.near(t.pos).some((q) => corners(t.pos, q.pos))) || all.near(theirs[i]!.pos).some((q) => corners(theirs[i]!.pos, q.pos)), (i) => own[i]!.used === true,
      (i, pos, k) => { const map = corners(pos, own[k]!.pos, 0.012); return map && difference(theirs[i]!, own[k]!, map); }) : null;
    const spare = drawn.filter((q) => !q.used);
    // A quad that is not where vanilla's is has no colour and no light to praise: those wait for the same cause.
    const untold = new Set(["colour", "light"]);
    const lost = (t: Quad, what: string, detail: string) => { wrong("shape", what, detail); for (const check of untold) if (check === "light" || t.known) { untold.delete(check); wrong(check, what, `cannot be told: ${detail}`); } };
    for (const t of left) {
      const first = at?.get(theirs.indexOf(whole.get(t) ?? t));
      if (first) { for (const k of first.ours) own[k]!.used = true; lost(t, first.cause, first.detail); continue; }
      let near: Quad | null = null, by = 1.2;
      for (const q of spare) { if (q.used) continue; const d = apart(t, q); if (d < by) { by = d; near = q; } }
      if (near) { near.used = true; lost(t, `quad in the wrong place (${t.from})`, `${t.texture} ${show(t.pos)}, ours ${show(near.pos)}`); }
      else lost(t, `quad missing (${t.from})`, `${t.texture} ${show(t.pos)}`);
    }
    // What a block's own model draws is asked with the blocks.
    if (!renderer.endsWith("beside its model")) for (const q of spare) if (!q.used) wrong("shape", `quad vanilla does not draw (${renderer})`, `${show(q.pos)} ${shown(q)}`);
  }
}

function vanillaQuads(s: Reader, words: string[], jar: Jar, renderer: string): Quad[] {
  const out: Quad[] = [];
  for (let n = s.i32(); n > 0; n--) {
    const texture = words[s.u16()]!, type = words[s.u16()]!, source = words[s.u16()]!;
    const normal = unit([s.i8(), s.i8(), s.i8()]);
    const looks: { rgba: number; ou: number; ov: number; blk: number; sky: number }[] = [];
    for (let k = s.u8(); k > 0; k--) looks.push({ rgba: s.u32(), ou: s.u8(), ov: s.u8(), blk: s.u8(), sky: s.u8() });
    const pos: number[] = [], uv: number[] = [];
    for (let k = 0; k < 4; k++) { for (let c = 0; c < 3; c++) pos.push(s.i32() / 1024); uv.push(s.i32() / 8192, s.i32() / 8192); }
    const from = /^(LivingEntityRenderer\.render|\?)$/.test(source) ? renderer : source;
    const path = texture.startsWith("sprite:") ? `textures/${texture.slice(7)}.png` : texture;
    const picture = (path && (jar.picture(path) ?? jar.picture(path.replace("textures/", "textures/painting/")) ?? jar.picture(path.replace("textures/", "textures/map/decorations/")))) || null;
    const l = looks[0]!, unlit = UNLIT.test(type);
    const colours = [0, 1, 2, 3].map((k) => [24, 16, 8, 0].map((b) => ((looks[k] ?? l).rgba >>> b) & 255));
    const make = (pos: number[], uv: number[], tint = colours) => {
      const quad: Quad = { pos, look: new Float32Array(64), sky: unlit ? 240 : l.sky, blk: unlit ? 240 : l.blk, seen: false, blended: BLENDED.test(type), from: /glint/.test(type) ? `enchantment glint, ${from}` : from, texture: `${path || "no texture"} (${type})`, known: !/glint/.test(type) && (picture !== null || /^(leash|lightning|dragon_rays)/.test(type)) /* a glint moves with the clock, from wherever its sprite sits in vanilla's atlas */ };
      const shade = SHADED.test(type) ? Math.min(1, (Math.max(0, dot(L0, normal)) + Math.max(0, dot(L1, normal))) * 0.6 + 0.4) : 1;
      // OverlayTexture: rows under 8 are the red of being hurt, the others whiten by their column.
      if (SHADED.test(type)) quad.shade = shade;
      const red = l.ov < 8, keep = red ? 0.698 : 1 - (l.ou / 15) * 0.75, over = red ? [255, 0, 0] : [255, 255, 255];
      for (let j = 0; j < 4; j++) for (let i = 0; i < 4; i++) {
        const a = ACROSS[i]!, b = ACROSS[j]!, w = [(1 - a) * (1 - b), a * (1 - b), a * b, (1 - a) * b];
        let u = 0, v = 0;
        const c = [0, 0, 0, 0];
        for (let k = 0; k < 4; k++) {
          u += uv[k * 2]! * w[k]!; v += uv[k * 2 + 1]! * w[k]!;
          for (let m = 0; m < 4; m++) c[m]! += tint[k]![m]! * w[k]!;
        }
        // A recorded corner is within 1/16384 of its place: a point on the line between two pixels must not fall to either side by that.
        if (picture) { u = Math.round(u * picture.w * 32) / 32 / picture.w; v = Math.round(v * picture.h * 32) / 32 / picture.h; }
        const t = texel(picture, u, v), at = (j * 4 + i) * 4;
        for (let m = 0; m < 3; m++) quad.look[at + m] = ((t[m]! * c[m]! * shade) / 255) * keep + over[m]! * (1 - keep);
        quad.look[at + 3] = (t[3]! * c[3]!) / 255;
      }
      finish(quad, 0.1);
      return quad;
    };
    const quad = make(pos, uv), cut = !picture ? null : /^dynamic\/map\//.test(path) ? squares(pos, uv, 8) : repeats(pos, uv);
    if (cut) quad.pieces = cut.map(([p, t, mix]) => make(p, t, mix.map(([near, far, f]) => colours[near]!.map((x, m) => x + (colours[far]![m]! - x) * f))));
    out.push(quad);
  }
  return out;
}

/** The parts of a quad along which its texture starts over, each within one run of it. */
/** A map's own picture in so many squares each way: an atlas has no room for it in one piece. */
function squares(pos: number[], uv: number[], n: number): ReturnType<typeof repeats> {
  const at = (v: number[], size: number, a: number, b: number) => Array.from({ length: size }, (_, i) => (v[i]! * (1 - a) + v[size + i]! * a) * (1 - b) + (v[3 * size + i]! * (1 - a) + v[2 * size + i]! * a) * b);
  return Array.from({ length: n * n }, (_, k) => {
    const x = k % n, y = Math.floor(k / n), corners = [[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1]] as const;
    return [corners.flatMap(([a, b]) => at(pos, 3, a / n, b / n)), corners.flatMap(([a, b]) => at(uv, 2, a / n, b / n)), corners.map((_, i) => [i, i, 0] as [number, number, number])];
  });
}

/** Its pieces, and between which two of its corners, how far along, each corner of a piece lies. */
function repeats(pos: number[], uv: number[]): [number[], number[], [number, number, number][]][] | null {
  for (const axis of [0, 1]) for (const [a, b, c, d] of [[0, 1, 2, 3], [1, 2, 3, 0]] as const) { // it runs from side a-d to side b-c
    const at = (k: number) => uv[k * 2 + axis]!, from = at(a), to = at(b), low = Math.min(from, to), high = Math.max(from, to);
    if (Math.abs(at(d) - from) > 1e-3 || Math.abs(at(c) - to) > 1e-3) continue;
    const marks = [low];
    for (let m = Math.floor(low + 1e-3) + 1; m < high - 1e-3; m++) marks.push(m);
    marks.push(high);
    if (marks.length === 2) continue;
    if (marks.length > 4000) return null;
    return marks.slice(1).map((end, i) => {
      const p = [...pos], t = [...uv], mix: [number, number, number][] = [];
      for (const [k, near, far, v] of [[a, a, b, marks[i]!], [d, d, c, marks[i]!], [b, a, b, end], [c, d, c, end]] as const) {
        const share = (v - low) / (high - low), f = to > from ? share : 1 - share;
        mix[k] = [near, far, f];
        for (let n = 0; n < 3; n++) p[k * 3 + n] = pos[near * 3 + n]! + (pos[far * 3 + n]! - pos[near * 3 + n]!) * f;
        t[k * 2 + axis] = v - marks[i]! + (marks[i]! - Math.floor(marks[i]! + 1e-3)); // within the one run
        const other = 1 - axis; t[k * 2 + other] = uv[near * 2 + other]! + (uv[far * 2 + other]! - uv[near * 2 + other]!) * f;
      }
      return [p, t, mix];
    });
  }
  return null;
}

function texel(p: Picture | null, u: number, v: number): ArrayLike<number> {
  if (!p) return [255, 255, 255, 255];
  const x = Math.min(p.w - 1, Math.floor((u - Math.floor(u)) * p.w)), y = Math.min(p.h - 1, Math.floor((v - Math.floor(v)) * p.h)), at = (y * p.w + x) * 4;
  return p.rgba.subarray(at, at + 4);
}

function* clientQuads(o: Reader): Generator<Quad> {
  for (let n = o.u32(); n > 0; n--) {
    const pos: number[] = [], colour: number[] = [];
    let meta = 0;
    for (let k = 0; k < 4; k++) { for (let c = 0; c < 3; c++) pos.push(Math.round((o.f32() - MIDDLE[c]!) * 1024) / 1024); /* as vanilla's are written, or two layers a hair apart are one pile there and two here */ colour.push(o.u32()); const m = o.u32(); if (k === 0) meta = m; }
    const pass = (meta >> 3) & 3, white = (meta >>> 27) & 7;
    const quad: Quad = { pos, look: new Float32Array(64), sky: levelOf((meta >> 8) & 255), blk: levelOf((meta >> 16) & 255), seen: false, blended: pass === 3, from: "", texture: "", known: true };
    for (let j = 0; j < 4; j++) for (let i = 0; i < 4; i++) {
      const a = ACROSS[i]!, b = ACROSS[j]!, w = [(1 - a) * (1 - b), a * (1 - b), a * b, (1 - a) * b], at = (j * 4 + i) * 4;
      const c = [0, 0, 0, 0];
      for (let k = 0; k < 4; k++) for (let m = 0; m < 4; m++) c[m]! += ((colour[k]! >>> (m * 8)) & 255) * w[k]!;
      for (let m = 0; m < 3; m++) quad.look[at + m] = (o.b[o.at + at + m]! * c[m]! * c[3]!) / 65025;
      quad.look[at + 3] = o.b[o.at + at + 3]!;
      if ((meta >>> 25) & 1) { // hurt or dying: the red the client's shader lays over it
        quad.look[at] = (quad.look[at]! * 178) / 255 + 77;
        quad.look[at + 1]! *= 178 / 255;
        quad.look[at + 2]! *= 178 / 255;
      } else if (white) for (let m = 0; m < 3; m++) quad.look[at + m]! += (255 - quad.look[at + m]!) * (0.35 + (white - 1) / 15); // about to go off: whitened in seven steps
    }
    o.at += 64;
    finish(quad, 0.5);
    yield quad;
  }
}

/** A cutout pixel is there or it is not; only a blended one keeps its alpha. */
function finish(q: Quad, least: number) {
  const p = q.pos;
  // The sides of a wing or a fin with no thickness: corners are written to 1/1024 of a block, so they can come out one step wide.
  const longest = Math.max(...[[0, 1], [1, 2], [2, 3], [3, 0], [0, 2], [1, 3]].map(([a, b]) => Math.hypot(...sub(p, a!, b!))));
  const flat = Math.hypot(...cross(sub(p, 1, 0), sub(p, 2, 0))) + Math.hypot(...cross(sub(p, 2, 0), sub(p, 3, 0))) < Math.max(1e-6, (2 * 1.8 * longest) / 1024);
  for (let i = 3; i < 64; i += 4) {
    if (!q.blended) q.look[i] = q.look[i]! / 255 < least ? 0 : 255;
    if (q.look[i]! > 3 && !flat) q.seen = true;
  }
}
const sub = (p: number[], a: number, b: number) => [p[a * 3]! - p[b * 3]!, p[a * 3 + 1]! - p[b * 3 + 1]!, p[a * 3 + 2]! - p[b * 3 + 2]!];
const cross = (a: number[], b: number[]) => [a[1]! * b[2]! - a[2]! * b[1]!, a[2]! * b[0]! - a[0]! * b[2]!, a[0]! * b[1]! - a[1]! * b[0]!];
const dot = (a: number[], b: number[]) => a[0]! * b[0]! + a[1]! * b[1]! + a[2]! * b[2]!;

/** Which corner of `b` each corner of `a` is, or null when they are different quads. */
function corners(a: number[], b: number[], by = POSITION): number[] | null {
  const map: number[] = [];
  let taken = 0;
  for (let i = 0; i < 4; i++) {
    let hit = -1;
    for (let k = 0; k < 4; k++) if (!(taken & (1 << k)) && Math.abs(a[i * 3]! - b[k * 3]!) < by && Math.abs(a[i * 3 + 1]! - b[k * 3 + 1]!) < by && Math.abs(a[i * 3 + 2]! - b[k * 3 + 2]!) < by) { hit = k; break; }
    if (hit < 0) return null;
    taken |= 1 << hit;
    map.push(hit);
  }
  return map;
}

/** Which of the things multiplied into a colour came out different: the light by the normal, the tint, or the picture itself. */
function paint(t: Quad, q: Quad, map: number[]): [string, string] {
  const place = places(map), rate: number[][] = [[], [], []];
  let holes = 0, off = 0;
  for (let i = 0; i < 16; i++) {
    const a = i * 4, b = place[i]! * 4;
    if (t.look[a + 3]! < 3 !== q.look[b + 3]! < 3) holes++;
    if ([0, 1, 2, 3].some((m) => Math.abs(t.look[a + m]! - q.look[b + m]!) > COLOUR)) off++;
    if (t.look[a + 3]! < 3 || q.look[b + 3]! < 3) continue;
    for (let m = 0; m < 3; m++) if (t.look[a + m]! > 24 && q.look[b + m]! < 250) rate[m]!.push(q.look[b + m]! / t.look[a + m]!);
  }
  const spread = (v: number[]) => (v.length ? Math.max(...v) - Math.min(...v) : 0), mean = (v: number[]) => v.reduce((x, y) => x + y, 0) / v.length;
  const all = rate.flat();
  if (holes > 0 || all.length < 4 || rate.some((v) => spread(v) > 0.06 * Math.max(1, mean(v)))) return ["another picture, or another place on it", `${off} of 16 points differ: `];
  if (spread(all) < 0.08 * mean(all)) return t.shade === undefined ? ["brightness differs", `${mean(all).toFixed(2)} times as bright: `] : ["light by the normal differs", `takes ${t.shade.toFixed(2)} of the light, ours ${(t.shade * mean(all)).toFixed(2)}: `];
  return ["tint differs", `red green blue ${rate.map((v) => (v.length ? mean(v).toFixed(2) : "?")).join(" ")} times vanilla's: `];
}

/** The mean difference of colour over the sixteen points, each compared where it lies on the other quad. */
function difference(t: Quad, q: Quad, map: number[]) {
  const place = places(map);
  let sum = 0, points = 0;
  for (let i = 0; i < 16; i++) {
    const at = i * 4, other = place[i]! * 4;
    const ta = t.look[at + 3]!, qa = q.look[other + 3]!;
    if (ta < 3 && qa < 3) continue;
    points++;
    if (ta < 3 !== qa < 3) { sum += 255; continue; }
    let worst = t.blended && q.blended ? Math.abs(ta - qa) : t.blended !== q.blended ? Math.abs(ta - qa) : 0;
    for (let m = 0; m < 3; m++) worst = Math.max(worst, Math.abs(t.look[at + m]! - q.look[other + m]!));
    sum += worst;
  }
  return points ? sum / points : 0;
}

const isGlint = (q: Quad) => q.from.startsWith("enchantment glint");
/** Vanilla's shimmer lands only at the depth of what is drawn already: over a quad that shows nothing it shows nothing. */
function shimmers(q: Quad, all: Quad[]) {
  if (!isGlint(q)) return true;
  const under = all.filter((u) => !isGlint(u) && corners(u.pos, q.pos));
  return under.length === 0 || under.some((u) => u.seen);
}

/** Quads by how high their middles are: what is in one place is found without looking at a beam's ten thousand others. */
class ByHeight {
  private readonly at = new Map<number, Quad[]>();
  constructor(quads: Quad[]) { for (const q of quads) this.add(q); }
  private static height(p: number[]) { return p[1]! + p[4]! + p[7]! + p[10]!; }
  add(q: Quad) { const k = Math.floor(ByHeight.height(q.pos)), held = this.at.get(k); if (held) held.push(q); else this.at.set(k, [q]); }
  near(p: number[]): Quad[] {
    const h = ByHeight.height(p), low = Math.floor(h - 8 * POSITION), high = Math.floor(h + 8 * POSITION);
    return low === high ? this.at.get(low) ?? [] : [...(this.at.get(low) ?? []), ...(this.at.get(high) ?? [])];
  }
}

/** Quads drawn in one place, later ones over earlier: a banner's colours over its cloth, a villager's coat over the villager. */
function piled(quads: Quad[]): Quad[] {
  const out: Quad[] = [], below = new ByHeight([]);
  for (const q of quads) {
    const under = isGlint(q) ? undefined : below.near(q.pos).find((u) => !isGlint(u) && Math.abs(u.pos[0]! + u.pos[3]! + u.pos[6]! + u.pos[9]! - q.pos[0]! - q.pos[3]! - q.pos[6]! - q.pos[9]!) < 4 * POSITION && corners(u.pos, q.pos));
    if (!under) { out.push(q); below.add(q); continue; }
    const at = places(corners(under.pos, q.pos)!);
    let shows = 0;
    for (let i = 0; i < 16; i++) {
      const u = i * 4, v = at[i]! * 4, a = q.look[v + 3]! / 255;
      if (a <= 0.01) continue;
      shows++;
      for (let m = 0; m < 3; m++) under.look[u + m] = q.look[v + m]! * a + under.look[u + m]! * (1 - a);
      under.look[u + 3] = Math.max(under.look[u + 3]!, q.look[v + 3]!);
    }
    under.known &&= q.known;
    under.blended &&= q.blended;
    if (shows > 0) { under.from = q.from; under.texture = q.texture; under.sky = q.sky; under.blk = q.blk; }
  }
  return out;
}

/** For each of a quad's sixteen points, the point of the other quad that lies there. */
function places(map: number[]): number[] {
  const S = [0, 1, 1, 0], T = [0, 0, 1, 1], near = (v: number) => (v < 0.2 ? 0 : v < 0.5 ? 1 : v < 0.8 ? 2 : 3), out: number[] = [];
  for (let j = 0; j < 4; j++) for (let i = 0; i < 4; i++) {
    const a = ACROSS[i]!, b = ACROSS[j]!, w = [(1 - a) * (1 - b), a * (1 - b), a * b, (1 - a) * b];
    let x = 0, y = 0;
    for (let k = 0; k < 4; k++) { x += w[k]! * S[map[k]!]!; y += w[k]! * T[map[k]!]!; }
    out.push(near(y) * 4 + near(x));
  }
  return out;
}

/** Mean distance between two quads' corners, each to its nearest. */
function apart(a: Quad, b: Quad) {
  let sum = 0;
  for (let i = 0; i < 4; i++) {
    let best = Infinity;
    for (let k = 0; k < 4; k++) best = Math.min(best, Math.hypot(a.pos[i * 3]! - b.pos[k * 3]!, a.pos[i * 3 + 1]! - b.pos[k * 3 + 1]!, a.pos[i * 3 + 2]! - b.pos[k * 3 + 2]!));
    sum += best / 4;
  }
  return sum;
}
const show = (v: number[]) => v.map((n) => +n.toFixed(3)).join(" ");
/** A quad's mean colour where it shows, for reading. */
function shown(q: Quad) {
  const c = [0, 0, 0, 0];
  let n = 0;
  for (let i = 0; i < 64; i += 4) if (q.look[i + 3]! > 3) { n++; for (let m = 0; m < 4; m++) c[m]! += q.look[i + m]!; }
  return n ? `rgba ${c.map((v) => Math.round(v / n)).join(",")} on ${n} of 16` : "clear";
}

export const families = { "entities": compareDrawn, "block-entities": compareBlockEntities, "hands": compareHands, "maps": compareMaps, "figures": compareFigures };
