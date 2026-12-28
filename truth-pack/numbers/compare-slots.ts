/**
 * An item in a slot. Vanilla stands its model up and lights it, the client may paint it flat, and both are right if the
 * same colours come out: so both are painted here, four points to a GUI pixel, and the points are compared.
 */
import { SHADED } from "./compare-drawn";
import type { Jar } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";

const SIDE = 128, COLOUR = 8, WRONG = 0.01; // points across 32 GUI pixels, 0..255, share of the item's points

const SORTED = /translucent/;

type Paint = (a: number, b: number, c: number) => ArrayLike<number>; // corner shares -> r g b a, 0..255
class Canvas {
  rgb = new Float32Array(SIDE * SIDE * 3); // over nothing, so already times its alpha
  a = new Float32Array(SIDE * SIDE);
  z = new Float32Array(SIDE * SIDE).fill(-1e9);
  triangle(p: number[][], paint: Paint) {
    const [a, b, c] = p as [number[], number[], number[]], area = (b[0]! - a[0]!) * (c[1]! - a[1]!) - (c[0]! - a[0]!) * (b[1]! - a[1]!);
    if (Math.abs(area) < 1e-6) return;
    const span = (k: number) => [Math.max(0, Math.floor(Math.min(a[k]!, b[k]!, c[k]!))), Math.min(SIDE - 1, Math.ceil(Math.max(a[k]!, b[k]!, c[k]!)))] as const;
    const [x0, x1] = span(0), [y0, y1] = span(1);
    for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) {
      const px = x + 0.5, py = y + 0.5;
      const wb = ((px - a[0]!) * (c[1]! - a[1]!) - (c[0]! - a[0]!) * (py - a[1]!)) / area, wc = ((b[0]! - a[0]!) * (py - a[1]!) - (px - a[0]!) * (b[1]! - a[1]!)) / area, wa = 1 - wb - wc;
      if (wa < 0 || wb < 0 || wc < 0) continue;
      const at = y * SIDE + x, z = wa * a[2]! + wb * b[2]! + wc * c[2]!;
      if (z < this.z[at]! - 1e-4) continue;
      const t = paint(wa, wb, wc), alpha = t[3]! / 255;
      if (alpha < 0.1) continue;
      this.z[at] = z;
      for (let i = 0; i < 3; i++) this.rgb[at * 3 + i] = this.rgb[at * 3 + i]! * (1 - alpha) + t[i]! * alpha;
      this.a[at] = this.a[at]! * (1 - alpha) + alpha;
    }
  }
}

export function compareSlots(said: Buffer, answered: Buffer, report: Report, openJar: () => Jar) {
  const jar = openJar(), s = new Reader(said), o = new Reader(answered, true), scale = SIDE / 32;
  const skip = new Reader(said), words: string[] = [];
  for (let n = skip.i32(); n > 0; n--) { skip.utf(); skip.at += 24; for (let k = skip.i32(); k > 0; k--) { skip.at += 9; const looks = skip.u8(); skip.at += looks * 8 + 80; } }
  for (let n = skip.u16(); n > 0; n--) words.push(skip.utf());
  const rows = o.u32(), atlas = answered.subarray(o.at, (o.at += rows * 4096));

  for (let items = s.i32(); items > 0; items--) {
    const item = s.utf(), lights = [0, 1].map(() => [s.f32(), s.f32(), s.f32()]), theirs = new Canvas(), ours = new Canvas();
    let special = "", unknown = "";
    const later: { type: string; z: number; draw: () => void }[] = [];
    for (let n = s.i32(); n > 0; n--) {
      const texture = words[s.u16()]!, type = words[s.u16()]!, source = words[s.u16()]!, normal = [s.i8() / 127, s.i8() / 127, s.i8() / 127];
      const looks: number[] = [];
      for (let k = s.u8(); k > 0; k--) { looks.push(s.u32()); s.at += 4; }
      const at: number[][] = [], uv: number[][] = [];
      for (let k = 0; k < 4; k++) { at.push([(s.i32() / 1024 + 16) * scale, (s.i32() / 1024 + 16) * scale, s.i32() / 1024]); uv.push([s.i32() / 8192, s.i32() / 8192]); }
      if (/glint/.test(type)) continue; // it moves with the clock
      if (source !== "?") special = source;
      const path = texture.startsWith("sprite:") ? `textures/${texture.slice(7)}.png` : texture, picture = path ? jar.picture(path) : null;
      const [e, f] = [1, 3].map((k) => at[k]!.map((x, i) => x - at[0]![i]!)) as [number[], number[]];
      if (Math.hypot(e[1]! * f[2]! - e[2]! * f[1]!, e[2]! * f[0]! - e[0]! * f[2]!, e[0]! * f[1]! - e[1]! * f[0]!) < 1e-4) continue; // a box with no height still has four sides
      // Which of a flat item's two faces comes first changes from game to game; the one facing away is never drawn.
      if (!/no_cull|entity_translucent$/.test(type) && e[0]! * f[1]! - e[1]! * f[0]! > 0) continue;
      if (!picture) { unknown = `${texture} (${type})`; continue; }
      const lit = SHADED.test(type) ? Math.min(1, lights.reduce((sum, l) => sum + Math.max(0, l[0]! * normal[0]! + l[1]! * normal[1]! + l[2]! * normal[2]!), 0) * 0.6 + 0.4) : 1;
      later.push({ type, z: (at[0]![2]! + at[2]![2]!) / 2, draw: () => {
        const out = [0, 0, 0, 0], tint = [24, 16, 8, 0].map((b) => (looks[0]! >>> b) & 255);
        for (const [i, j, k] of [[0, 1, 2], [0, 2, 3]] as const) theirs.triangle([at[i]!, at[j]!, at[k]!], (a, b, c) => {
          const u = a * uv[i]![0]! + b * uv[j]![0]! + c * uv[k]![0]!, v = a * uv[i]![1]! + b * uv[j]![1]! + c * uv[k]![1]!;
          const x = Math.min(picture.w - 1, Math.max(0, Math.floor(u * picture.w))), y = Math.min(picture.h - 1, Math.max(0, Math.floor(v * picture.h))), p = (y * picture.w + x) * 4;
          for (let m = 0; m < 4; m++) out[m] = (picture.rgba[p + m]! * tint[m]!) / 255 * (m < 3 ? lit : 1);
          return out;
        });
      } });
    }
    // Each layer that lets light through is drawn farthest first (`sortOnUpload`, by VertexSorting.ORTHOGRAPHIC_Z).
    for (let i = 0; i < later.length; ) {
      let end = i + 1;
      while (end < later.length && later[end]!.type === later[i]!.type) end++;
      const layer = later.slice(i, end);
      if (SORTED.test(layer[0]!.type)) layer.sort((a, b) => a.z - b.z);
      for (const q of layer) q.draw();
      i = end;
    }
    for (let n = o.u32() / 3; n > 0; n--) {
      const c = [0, 1, 2].map(() => Array.from({ length: 8 }, () => o.f32())), out = [0, 0, 0, 0];
      ours.triangle(c.map((v) => [((v[0]! + 1) / 2) * SIDE, ((1 - v[1]!) / 2) * SIDE, 0]), (a, b, d) => {
        const of = (i: number) => a * c[0]![i]! + b * c[1]![i]! + d * c[2]![i]!, u = of(2);
        if (u < 0) { for (let m = 0; m < 4; m++) out[m] = of(4 + m) * 255; return out; }
        const p = (Math.min(rows - 1, Math.floor(of(3) * rows)) * 1024 + Math.min(1023, Math.floor(u * 1024))) * 4;
        for (let m = 0; m < 4; m++) out[m] = atlas[p + m]! * of(4 + m);
        return out;
      });
    }
    const kind = special ? `drawn by ${special}` : lights[0]![2]! > 0.9 ? "a flat item" : "an item with a block's model";
    for (const check of ["outline", "colour"]) report.asked(`${item}/${check}`);
    if (unknown) throw new Error(`${item} is drawn with ${unknown}, a texture the jar does not hold`);

    let points = 0, gone = 0, extra = 0, off = 0, first = "";
    const near = (x: number, y: number, right: (at: number) => boolean) => { for (let j = Math.max(0, y - 1); j <= Math.min(SIDE - 1, y + 1); j++) for (let i = Math.max(0, x - 1); i <= Math.min(SIDE - 1, x + 1); i++) if (right(j * SIDE + i)) return true; return false; };
    for (let y = 0; y < SIDE; y++) for (let x = 0; x < SIDE; x++) {
      const at = y * SIDE + x, t = theirs.a[at]! > 0.05, m = ours.a[at]! > 0.05;
      if (!t && !m) continue;
      points++;
      if (t && !near(x, y, (i) => ours.a[i]! > 0.05)) { gone++; continue; }
      if (m && !near(x, y, (i) => theirs.a[i]! > 0.05)) { extra++; continue; }
      if (t && m && !near(x, y, (i) => Math.max(Math.abs(ours.rgb[i * 3]! - theirs.rgb[at * 3]!), Math.abs(ours.rgb[i * 3 + 1]! - theirs.rgb[at * 3 + 1]!), Math.abs(ours.rgb[i * 3 + 2]! - theirs.rgb[at * 3 + 2]!), Math.abs(ours.a[i]! - theirs.a[at]!) * 255) <= COLOUR)) {
        off++;
        const show = (c: Canvas) => `${[0, 1, 2].map((k) => Math.round(c.rgb[at * 3 + k]!)).join("/")} at ${c.a[at]!.toFixed(2)}`;
        first ||= `at ${(x / scale - 8).toFixed(1)},${(y / scale - 8).toFixed(1)} true ${show(theirs)} ours ${show(ours)}`;
      }
    }
    const share = (n: number) => `${Math.round((100 * n) / points)}%`, empty = !ours.a.some((a) => a > 0.05);
    if (points === 0) continue;
    if (empty) { for (const check of ["outline", "colour"]) report.wrong(`${item}/${check}`, `not drawn at all, ${kind}`, item, "the slot is empty"); continue; }
    if ((gone + extra) / points > WRONG) report.wrong(`${item}/outline`, `the wrong outline, ${kind}`, item, `${share(gone)} missing, ${share(extra)} too much`);
    if (off / points > WRONG) report.wrong(`${item}/colour`, `the wrong colours, ${kind}`, item, `${share(off)} of it, ${first}`);
    else if (gone / points > WRONG) report.wrong(`${item}/colour`, `the wrong outline, ${kind}`, item, `${share(gone)} of it is not there to have a colour`);
  }
}

export const families = { "slots": compareSlots };
