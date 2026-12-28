/**
 * Rain and snow. Vanilla hangs a curtain in every column around the eye and seeds each from where it stands, so ours can
 * be laid beside it column by column: where it hangs, from where to where, and what its picture is at the same points.
 */
import type { Jar } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";
import { compileShader } from "./wgsl";

const PLACE = 0.03, LOOK = 10 / 255; // blocks, of 1
const ACROSS = [0.13, 0.38, 0.63, 0.88], UP = [0.07, 0.31, 0.57, 0.83];
type V = number[];

export function compareWeather(said: Buffer, answered: Buffer, report: Report, openJar: () => Jar) {
  const s = new Reader(said), o = new Reader(answered, true), jar = openJar();
  const pictures = ["rain", "snow"].map((n) => jar.picture(`textures/environment/${n}.png`)!);
  const length = o.u32(), shader = compileShader(answered.toString("utf8", o.at, (o.at += length)));
  const rows = o.u32(), atlas = answered.subarray(o.at, (o.at += rows * 4096));
  shader.host.sample = (_, uv) => { const x = Math.min(1023, Math.max(0, Math.floor(uv[0]! * 1024))), y = Math.min(rows - 1, Math.max(0, Math.floor(uv[1]! * rows))), p = (y * 1024 + x) * 4; return [0, 1, 2, 3].map((i) => atlas[p + i]! / 255); };
  const unit = Array.from({ length: 4 }, () => ({ local_pos: [o.f32(), o.f32(), o.f32()], local_uv: [o.f32(), o.f32()] }));

  for (let cases = s.i32(); cases > 0; cases--) {
    const about = s.utf(), biome = s.utf(), time = s.i32(), rain = s.f32(), ticks = s.i32(), y = s.f32(), ground = s.i32();
    const light = said.subarray(s.at, (s.at += 768)), eye = [8.3, y, 8.6];
    const u = (shader.host.u = shader.uniforms(answered.subarray(o.at, (o.at += 320)))), back = inverse(u.vp);
    // Ours, by the column each hangs in: its corners as the shader puts them, taken back from the screen.
    const ours = new Map<string, { at: V[]; out: any[] }>();
    for (let n = o.u32(); n > 0; n--) {
      const col_bounds = [o.f32(), o.f32(), o.f32(), o.f32()], col_meta = [o.f32(), o.f32(), o.f32(), o.f32()];
      const out = unit.map((c) => shader.run.vs_weather!({ ...c, col_bounds, col_meta }));
      const at = out.map((c) => { const w = through(back, c.clip); return [0, 1, 2].map((i) => w[i]! / w[3]!); });
      ours.set([0, 2].map((i) => Math.floor(at.reduce((sum, p) => sum + p[i]! / 4, 0))).join(), { at, out });
    }

    const name = `${biome} ${about}, time ${time}, rain ${rain.toFixed(2)}, tick ${ticks}, eye at ${y.toFixed(1)}, ground at ${ground}`;
    for (const check of ["where it falls", "place", "look"]) report.asked(`${name}/${check}`);
    const wrong = (check: string, what: string, detail: string) => report.wrong(`${name}/${check}`, what, `${biome} ${about}`, detail);
    const count = s.i32(), met = new Set<string>();
    let missing = 0, placed = "", worst = PLACE, points = 0, off = 0, look = "", whole = "";
    const sum = [[0, 0, 0, 0], [0, 0, 0, 0]];
    for (let n = 0; n < count; n++) {
      const snow = s.u8() === 2, at: V[] = [], uv: V[] = [];
      let alpha = 0, blk = 0, sky = 0;
      for (let v = 0; v < 4; v++) { at.push([0, 1, 2].map((i) => s.f32() + eye[i]!)); uv.push([s.f32(), s.f32()]); alpha = s.u8(); blk = s.u8(); sky = s.u8(); }
      if (at.some((p) => p.some(Number.isNaN))) continue; // the column the eye is in: its curtain has no direction, and is never seen
      const mid = [0, 2].map((i) => Math.floor(at.reduce((t, p) => t + p[i]! / 4, 0))), key = mid.join(), own = ours.get(key);
      met.add(key);
      if (!own) { missing++; continue; }
      const top = Math.max(...at.map((p) => p[1]!)), bottom = Math.min(...at.map((p) => p[1]!)), ownTop = Math.max(...own.at.map((p) => p[1]!)), ownBottom = Math.min(...own.at.map((p) => p[1]!));
      const apart = Math.max(...at.map((p) => Math.min(...own.at.map((q) => Math.hypot(p[0]! - q[0]!, p[2]! - q[2]!)))));
      const by = Math.max(Math.abs(top - ownTop), Math.abs(bottom - ownBottom), apart);
      if (by > worst) { worst = by; placed = `column ${key}: from ${bottom.toFixed(2)} to ${top.toFixed(2)}, ours ${ownBottom.toFixed(2)} to ${ownTop.toFixed(2)}, its edges ${apart.toFixed(2)} apart`; }
      const lit = [0, 1, 2].map((i) => light[((sky >> 4) * 16 + (blk >> 4)) * 3 + i]! / 255), p = pictures[snow ? 1 : 0]!;
      const before = [points, off];
      for (const a of ACROSS) for (const b of UP) {
        // Vanilla's corners: top left, top right, bottom right, bottom left.
        const on = [0, 1, 2].map((i) => (at[3]![i]! * (1 - a) + at[2]![i]! * a) * (1 - b) + (at[0]![i]! * (1 - a) + at[1]![i]! * a) * b);
        const tu = (uv[3]![0]! * (1 - a) + uv[2]![0]! * a) * (1 - b) + (uv[0]![0]! * (1 - a) + uv[1]![0]! * a) * b, tv = (uv[3]![1]! * (1 - a) + uv[2]![1]! * a) * (1 - b) + (uv[0]![1]! * (1 - a) + uv[1]![1]! * a) * b;
        const px = (Math.floor((tv - Math.floor(tv)) * p.h) * p.w + Math.floor((tu - Math.floor(tu)) * p.w)) * 4;
        let ta = (p.rgba[px + 3]! / 255) * (alpha / 255);
        if (ta < 0.1) ta = 0; // particle.fsh
        const t = [0, 1, 2].map((i) => (p.rgba[px + i]! / 255) * lit[i]! * ta).concat(ta);
        // The same point on ours, which may hang the other way round.
        const e = [0, 1, 2].map((i) => own.at[1]![i]! - own.at[0]![i]!), f = [0, 1, 2].map((i) => own.at[3]![i]! - own.at[0]![i]!), d = [0, 1, 2].map((i) => on[i]! - own.at[0]![i]!);
        const x = dot(d, e) / dot(e, e), h = dot(d, f) / dot(f, f);
        let m: V = [0, 0, 0, 0];
        if (x > -0.05 && x < 1.05 && h >= 0 && h <= 1) {
          const got = shader.run.fs_weather!(blend(own.out, [(1 - x) * (1 - h), x * (1 - h), x * h, (1 - x) * h])) as V | null;
          if (got) m = [got[0]! * got[3]!, got[1]! * got[3]!, got[2]! * got[3]!, got[3]!];
        }
        if (ta === 0 && m[3] === 0) continue;
        points++;
        for (let i = 0; i < 4; i++) { sum[0]![i]! += t[i]!; sum[1]![i]! += m[i]!; }
        if (t.some((v, i) => Math.abs(v - m[i]!) > LOOK)) { off++; look ||= `column ${key} at height ${on[1]!.toFixed(2)}: true ${show(t)} ours ${show(m)}`; }
      }
      // One curtain all wrong is seen, however many others there are.
      if (points - before[0]! > 4 && (off - before[1]!) * 2 > points - before[0]!) whole ||= `column ${key}: ${off - before[1]!} of its ${points - before[0]!} points, ${look}`;
    }
    const extra = [...ours.keys()].filter((k) => !met.has(k)).length;
    if (count === 0) { if (extra) for (const check of ["where it falls", "place", "look"]) wrong(check, "falls where vanilla has none", `${extra} columns`); continue; }
    if (met.size === missing) { for (const check of ["where it falls", "place", "look"]) wrong(check, "nothing falls (Biome.getPrecipitationAt)", `${missing} columns, ours none`); continue; }
    // A curtain that is not there has no place and no look to praise.
    if (missing || extra) for (const check of missing ? ["where it falls", "place", "look"] : ["where it falls"]) wrong(check, "falls in other columns", `${missing} columns missing, ${extra} that vanilla leaves dry`);
    if (placed && !missing) wrong("place", "hangs elsewhere", placed);
    if (whole && off <= points * 0.02 && !missing) wrong("look", "single curtains look otherwise (LevelRenderer.renderSnowAndRain)", whole);
    if (off > points * 0.02 && !missing) {
      const all = sum.map((v) => v.map((x) => x / points)), near = all[0]!.every((v, i) => Math.abs(v - all[1]![i]!) < 0.12 * Math.max(0.05, v));
      wrong("look", near ? "falls in another place of its picture: the seed of each column, or how fast it falls" : "another colour or strength over all: its light, its alpha", `${Math.round((100 * off) / points)}% of its points; over all true ${show(all[0]!)} ours ${show(all[1]!)}; ${look}`);
    }
  }
}
const show = (v: V) => v.map((x) => x.toFixed(2)).join(" ");
const dot = (a: V, b: V) => a[0]! * b[0]! + a[1]! * b[1]! + a[2]! * b[2]!;
const through = (m: V, v: V) => [0, 1, 2, 3].map((r) => m[r]! * v[0]! + m[r + 4]! * v[1]! + m[r + 8]! * v[2]! + m[r + 12]! * v[3]!);
/** What a card hands a pixel: each thing the corners carry, by how near each corner is. */
function blend(corners: any[], w: V) {
  const o: any = {};
  for (const k of Object.keys(corners[0])) o[k] = Array.isArray(corners[0][k]) ? corners[0][k].map((_: number, i: number) => corners.reduce((t, c, n) => t + c[k][i] * w[n]!, 0)) : corners.reduce((t, c, n) => t + c[k] * w[n]!, 0);
  return o;
}
function inverse(m: V): V {
  const a = [0, 1, 2, 3].map((r) => [0, 1, 2, 3].map((c) => m[c * 4 + r]!).concat([0, 1, 2, 3].map((c) => (c === r ? 1 : 0))));
  for (let i = 0; i < 4; i++) {
    const best = [i, i + 1, i + 2, i + 3].filter((r) => r < 4).reduce((x, r) => (Math.abs(a[r]![i]!) > Math.abs(a[x]![i]!) ? r : x));
    [a[i], a[best]] = [a[best]!, a[i]!];
    const by = a[i]![i]!;
    a[i] = a[i]!.map((v) => v / by);
    for (let r = 0; r < 4; r++) if (r !== i) { const f = a[r]![i]!; a[r] = a[r]!.map((v, c) => v - f * a[i]![c]!); }
  }
  return [0, 1, 2, 3].flatMap((c) => [0, 1, 2, 3].map((r) => a[r]![4 + c]!));
}

export const families = { "weather": compareWeather };
