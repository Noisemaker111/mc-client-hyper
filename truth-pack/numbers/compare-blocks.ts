/** Vanilla's quads against the client's, vertex by vertex, for every asked block. */
import { Reader } from "./reader";
import type { Report } from "./report";

const POSITION = 0.003, UV = 0.006, SHADE = 2.6, TINT = 2, LIGHT = 5; // blocks, sprite, 0..255, 0..255, 0..240 (16 a level)
const LAYERS = ["solid", "cutout mipped", "cutout", "translucent", "tripwire"];
const FLUID = /^block\/(water|lava)_(still|flow|overlay)$/;

interface Quad { sprite: string; holes: boolean; layer: number; fluid: boolean; tint: number[]; pos: number[]; uv: number[]; shade: number[]; sky: number[]; blk: number[]; split: number; used?: boolean }

/** The names at the end of vanilla's file; found by walking it once. */
function names(said: Buffer) {
  const r = new Reader(said);
  for (let w = r.i32(); w > 0; w--) {
    r.utf(); r.utf(); r.at += 15;
    for (let n = r.i32(); n > 0; n--) { r.at += 9; const quads = r.u16(); r.at += quads * 59; }
  }
  const blockOf: number[] = [];
  for (let n = r.u16(); n > 0; n--) blockOf.push(r.u16());
  const blocks: string[] = [], sprites: { name: string; holes: boolean }[] = [];
  for (let n = r.u16(); n > 0; n--) blocks.push(r.utf());
  for (let n = r.u16(); n > 0; n--) sprites.push({ name: r.utf(), holes: r.u8() === 1 });
  return { blockOf, blocks, sprites };
}

const levelOf = (v: number) => { const b = v / 255; return (240 * 4 * b) / (1 + 3 * b); }; // the client's stored curve, undone
const near = (a: number, b: number, by: number) => Math.abs(a - b) <= by;

export function compareBlocks(said: Buffer, ours: Buffer, report: Report) {
  const { blockOf, blocks, sprites } = names(said);
  const o = new Reader(ours, true);
  const tiles = new Map<number, string>();
  for (let n = o.u32(); n > 0; n--) { const t = o.u32(), len = o.u32(); tiles.set(t, o.b.toString("latin1", o.at, (o.at += len))); }
  const models: { shape: number; pass: number; flags: number; glow: number }[] = [];
  for (let n = o.u32(); n > 0; n--) models.push({ shape: o.u8(), pass: o.u8(), flags: o.u8(), glow: o.u8() });

  const s = new Reader(said);
  for (let w = s.i32(); w > 0; w--) {
    const world = s.utf(), settings = s.utf();
    const cx = s.i32() * 16, sy = s.i32() * 16, cz = s.i32() * 16;
    s.at += 3;
    // The client's quads by the block they belong to: greedy runs cut back into single faces.
    const mine = new Map<number, Quad[]>();
    const cell = (x: number, y: number, z: number) => (y * 64 + z) * 64 + x;
    for (let n = o.u32() * 3, i = 0; i < n; i++) {
      const pass = (i % 3) + 1;
      for (let q = o.u32(); q > 0; q--) {
        const at = o.at;
        const f = (k: number, j: number) => o.view.getFloat32(at + k * 32 + j * 4, true);
        const u = (k: number, j: number) => o.view.getUint32(at + k * 32 + j * 4, true);
        o.at += 128;
        const split = o.u32() & 1;
        const meta = u(0, 7), dir = meta & 7;
        const tiled = (meta & 32) === 0;
        const nu = tiled ? Math.max(1, Math.round(Math.abs(f(3, 3) - f(0, 3)))) : 1, nv = tiled ? Math.max(1, Math.round(Math.abs(f(1, 4) - f(0, 4)))) : 1;
        const tile = u(0, 5);
        for (let iv = 0; iv < nv; iv++) for (let iu = 0; iu < nu; iu++) {
          const quad: Quad = { sprite: tiles.get(tile) ?? `tile ${tile}`, holes: false, layer: pass, fluid: false, tint: [u(0, 6) & 255, (u(0, 6) >> 8) & 255, (u(0, 6) >> 16) & 255], pos: [], uv: [], shade: [], sky: [], blk: [], split };
          const mid = [0, 0, 0];
          for (let k = 0; k < 4; k++) {
            const a = (iu + (k > 1 ? 1 : 0)) / nu, b = (iv + (k === 1 || k === 2 ? 1 : 0)) / nv;
            for (let c = 0; c < 3; c++) {
              const p = nu * nv === 1 ? f(k, c) : f(0, c) + (f(3, c) - f(0, c)) * a + (f(1, c) - f(0, c)) * b;
              quad.pos.push(p); mid[c]! += p / 4;
            }
            // One face of a run shows the whole sprite, from whichever corner the run starts at.
            quad.uv.push(nu * nv > 1 ? (f(k, 3) !== 0 ? 1 : 0) : f(k, 3), nu * nv > 1 ? (f(k, 4) !== 0 ? 1 : 0) : f(k, 4));
            quad.shade.push(u(k, 6) >>> 24);
            // Light past level 15, which a block's own glow reaches, is in eighths of a level; on an entity's quad those bits are something else.
            const m = u(k, 7), past = (m & 96) === 96 ? 0 : m >>> 25;
            quad.sky.push(levelOf((m >> 8) & 255) + (past & 7) * 2); quad.blk.push(levelOf((m >> 16) & 255) + ((past >> 3) & 7) * 2);
          }
          const inward = [[0, -1, 0], [0, 1, 0], [-1, 0, 0], [1, 0, 0], [0, 0, -1], [0, 0, 1], [0, 0, 0], [0, 0, 0]][dir]!;
          const b = [0, 1, 2].map((c) => {
            // Less than the smallest gap a model leaves: iron bars' caps stand 0.001 of a pixel off the block's edge.
            const v = mid[c]! + inward[c]! * 0.00002 - [cx, sy, cz][c]!;
            return world === "alone" ? Math.round((v - 1.5) / 3) * 3 + 1 : Math.floor(v);
          });
          if (flat(quad.pos)) continue;
          quad.fluid = FLUID.test(quad.sprite);
          for (let k = 0; k < 12; k++) quad.pos[k]! -= b[k % 3]! + [cx, sy, cz][k % 3]!;
          const id = cell(b[0]!, b[1]!, b[2]!);
          const list = mine.get(id);
          if (list) list.push(quad); else mine.set(id, [quad]);
        }
      }
    }

    // A torch on a wall or a lever reaches out of its own cell, and a quad on the cell's side may be either cell's: one of ours
    // belongs where vanilla has just that quad, facing the same way.
    const asked = s.at, placed = new Map<number, { sprite: string; pos: number[] }[]>();
    if (world !== "alone") {
      for (let n = s.i32(); n > 0; n--) {
        const x = s.u16(), y = s.u16(), z = s.u16(), list: { sprite: string; pos: number[] }[] = [];
        s.at += 3;
        for (let q = s.u16(); q > 0; q--) { const sprite = sprites[s.u16()]!.name; s.at += 5; const pos: number[] = []; for (let k = 0; k < 12; k++) pos.push(s.i16() / 2048); s.at += 28; list.push({ sprite, pos }); }
        placed.set(cell(x, y, z), list);
      }
      s.at = asked;
      const lies = (t: { sprite: string; pos: number[] }, q: Quad, dx = 0, dy = 0, dz = 0) => t.sprite === q.sprite && [0, 1, 2, 3].some((turn) => [0, 1, 2, 3].every((i) => { const k = (i + turn) % 4; return near(t.pos[i * 3]!, q.pos[k * 3]! + dx, POSITION) && near(t.pos[i * 3 + 1]!, q.pos[k * 3 + 1]! + dy, POSITION) && near(t.pos[i * 3 + 2]!, q.pos[k * 3 + 2]! + dz, POSITION); }));
      // Two plants shifted towards each other have the same quad on the side between them: a cell gives only what it has too many of.
      const spare = (from: number, list: Quad[], q: Quad) => list.filter((o) => lies(o, q)).length > (placed.get(from)?.filter((o) => lies(o, q)).length ?? 0);
      for (const [id, theirs] of placed) for (const t of theirs) {
        if (!t.pos.some((v) => v <= 0 || v >= 1) || mine.get(id)?.some((q) => lies(t, q))) continue;
        find: for (let dy = -1; dy <= 1; dy++) for (let dz = -1; dz <= 1; dz++) for (let dx = -1; dx <= 1; dx++) {
          const from = id + cell(dx, dy, dz), list = mine.get(from);
          const at = list ? list.findIndex((q) => lies(t, q, dx, dy, dz) && spare(from, list, q)) : -1;
          if (at < 0) continue;
          const [q] = list!.splice(at, 1);
          for (let k = 0; k < 12; k++) q!.pos[k]! += [dx, dy, dz][k % 3]!;
          const own = mine.get(id); if (own) own.push(q!); else mine.set(id, [q!]);
          break find;
        }
      }
    }

    for (let n = s.i32(); n > 0; n--) {
      const x = s.u16(), y = s.u16(), z = s.u16(), state = s.u16(), byRenderer = s.u8() === 1, count = s.u16();
      const theirs: Quad[] = [];
      for (let q = 0; q < count; q++) {
        const image = sprites[s.u16()]!;
        const quad: Quad = { sprite: image.name, holes: image.holes, layer: s.u8(), fluid: s.u8() === 1, tint: [s.u8(), s.u8(), s.u8()], pos: [], uv: [], shade: [], sky: [], blk: [], split: 0 };
        for (let k = 0; k < 12; k++) quad.pos.push(s.i16() / 2048);
        for (let k = 0; k < 8; k++) quad.uv.push(s.i16() / 4096);
        for (let k = 0; k < 4; k++) quad.shade.push(s.u8());
        for (let k = 0; k < 4; k++) { quad.sky.push(s.u8()); quad.blk.push(s.u8()); }
        if (!flat(quad.pos)) theirs.push(quad);
      }
      const block = blocks[blockOf[state]!]! + settings;
      const m = models[state]!;
      const own = mine.get(cell(x, y, z)) ?? [];
      // The water in a cauldron is its model's, with a fluid's sprite.
      if (!theirs.some((t) => t.fluid)) for (const q of own) q.fluid = false;
      const by = m.shape === 1 ? "cube faces" : m.shape === 2 ? "fluid faces" : m.shape === 3 ? "crossed plants" : m.shape === 4 ? "model elements" : m.shape === 5 ? "multipart elements" : "nothing drawn";
      const where = `${world} state ${state} at ${cx + x},${sy + y},${cz + z}`;
      const wrong = (check: string, cause: string, detail: string, fluid = false) => report.wrong(`${block}/${check}`, `${cause} (${fluid ? (m.shape === 2 ? by : "water around a waterlogged block") : by})`, block, `${where}: ${detail}`);
      for (const check of ["shape", "texture", "tint", "shade", "light", "layer"]) report.asked(`${block}/${check}`);

      const corner = (a: Quad, i: number, b: Quad) => { for (let k = 0; k < 4; k++) if (near(a.pos[i * 3]!, b.pos[k * 3]!, POSITION) && near(a.pos[i * 3 + 1]!, b.pos[k * 3 + 1]!, POSITION) && near(a.pos[i * 3 + 2]!, b.pos[k * 3 + 2]!, POSITION)) return k; return -1; };
      const match = (a: Quad, b: Quad) => { const map = [0, 1, 2, 3].map((i) => corner(a, i, b)); return map.includes(-1) ? null : map; };
      const left: Quad[] = [];
      for (const t of theirs) {
        let best: { q: Quad; map: number[]; score: number } | null = null;
        for (const q of own) {
          if (q.used || q.fluid !== t.fluid) continue;
          const map = match(t, q);
          if (!map) continue;
          // Opaque and see-through passes draw only the side a quad faces; the cutout pass draws both.
          const turned = (map[1]! - map[0]! + 4) % 4 !== 1;
          if (q.layer !== 2 && turned) continue;
          let score = (q.sprite === t.sprite ? 0 : 10) + (turned ? 5 : 0); // of two back to back, the one that faces as vanilla's
          for (let i = 0; i < 4; i++) score += Math.abs(t.uv[i * 2]! - q.uv[map[i]! * 2]!) + Math.abs(t.uv[i * 2 + 1]! - q.uv[map[i]! * 2 + 1]!);
          if (!best || score < best.score) best = { q, map, score };
        }
        if (!best) { left.push(t); continue; }
        const { q, map } = best;
        q.used = true;
        if (q.sprite !== t.sprite) wrong("texture", "texture differs", `${t.sprite}, ours ${q.sprite}`, t.fluid);
        else for (let i = 0; i < 4; i++) if (!near(t.uv[i * 2]!, q.uv[map[i]! * 2]!, UV) || !near(t.uv[i * 2 + 1]!, q.uv[map[i]! * 2 + 1]!, UV)) {
          wrong("texture", "texture coordinates differ", `${t.sprite} corners ${show(t.uv)}, ours ${show(map.flatMap((k) => [q.uv[k * 2]!, q.uv[k * 2 + 1]!]))}`, t.fluid);
          break;
        }
        const clear = t.layer > 2;
        if (clear !== (q.layer === 3) || (t.holes && !clear && (t.layer > 0) !== (q.layer === 2))) wrong("layer", "drawn in the wrong pass", `${LAYERS[t.layer]}, ours pass ${q.layer}`);
        if (t.fluid) {
          // Vanilla multiplies a fluid's shade into its colour, so the product is what can be compared.
          for (let i = 0; i < 4; i++) if (t.tint.some((c, j) => !near(c, (q.tint[j]! * q.shade[map[i]!]!) / 255, SHADE))) { wrong("tint", "fluid colour differs", `${t.tint}, ours ${q.tint.map((c) => Math.round((c * q.shade[map[i]!]!) / 255))}`, true); break; }
        } else {
          if (t.tint.some((c, j) => !near(c, q.tint[j]!, TINT))) wrong("tint", "tint differs", `${t.tint}, ours ${q.tint}`);
          for (let i = 0; i < 4; i++) if (!near(t.shade[i]!, q.shade[map[i]!]!, SHADE)) { wrong("shade", "shade differs", `${t.shade}, ours ${map.map((k) => q.shade[k])}`); break; }
          // A quad is two triangles, and which corners they share shows wherever its corners differ.
          const even = map[0]! % 2 === 0 ? q.split === 0 : q.split === 1;
          const bent = (v: number[]) => Math.abs(v[0]! + v[2]! - v[1]! - v[3]!) > 12;
          if (!even && (bent(t.shade) || bent(t.sky) || bent(t.blk))) wrong("shade", "triangles split along the other diagonal", `shade ${t.shade}`);
        }
        for (let i = 0; i < 4; i++) if (!near(t.sky[i]!, q.sky[map[i]!]!, LIGHT) || !near(t.blk[i]!, q.blk[map[i]!]!, LIGHT)) {
          wrong("light", "light differs", `sky ${t.sky} block ${t.blk}, ours sky ${map.map((k) => Math.round(q.sky[k]!))} block ${map.map((k) => Math.round(q.blk[k]!))}`, t.fluid);
          break;
        }
      }
      // What found no partner: the nearest of ours facing the same way is the same quad in the wrong place.
      const spare = own.filter((q) => !q.used);
      // Nor can anything else be said of it: the other checks wait for the same cause.
      const lost = (t: Quad, what: string, detail: string) => { for (const check of ["shape", "texture", "tint", "shade", "light", "layer"]) if (check !== "shade" || !t.fluid) wrong(check, what, check === "shape" ? detail : `cannot be told: ${detail}`, t.fluid); };
      for (const t of left) {
        const same = spare.filter((q) => !q.used && q.sprite === t.sprite).map((q) => ({ q, d: apart(t, q) })).sort((a, b) => a.d - b.d)[0];
        if (same && same.d < 0.5) { same.q.used = true; lost(t, "quad in the wrong place", `${t.sprite} ${show(t.pos)}, ours ${show(same.q.pos)}`); }
        else lost(t, "quad missing", `${t.sprite} ${show(t.pos)}`);
      }
      // A plant vanilla was not asked about, at the edge of the world asked, can leave a quad on the side between it and this one.
      // It stands shifted, so the quad also reaches past the cell; a face that should have been hidden does not, and stays wrong.
      const across = (q: Quad) => q.pos.some((v) => v < -POSITION || v > 1 + POSITION) && [0, 1, 2].some((c) => [0, 1].some((side) => {
        if (![0, 1, 2, 3].every((k) => near(q.pos[k * 3 + c]!, side, POSITION))) return false;
        const to = [x, y, z]; to[c]! += side ? 1 : -1;
        const id = cell(to[0]!, to[1]!, to[2]!);
        return !placed.has(id) && !!mine.get(id)?.some((o) => o.sprite === q.sprite);
      }));
      if (!byRenderer) for (const q of spare) if (!q.used && !(world !== "alone" && across(q))) wrong("shape", "quad vanilla does not draw", `${q.sprite} ${show(q.pos)}`, q.fluid);
    }
  }
}

/** A quad with no area, which nobody can see: some models have them. */
function flat(p: number[]) {
  const d = [0, 1, 2].map((c) => p[6 + c]! - p[c]!), e = [0, 1, 2].map((c) => p[9 + c]! - p[3 + c]!);
  return Math.hypot(d[1]! * e[2]! - d[2]! * e[1]!, d[2]! * e[0]! - d[0]! * e[2]!, d[0]! * e[1]! - d[1]! * e[0]!) / 2 < 1e-6;
}
const show = (v: number[]) => v.map((n) => +n.toFixed(3)).join(" ");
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

export const families = { "blocks": compareBlocks };
