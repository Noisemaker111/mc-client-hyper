/**
 * What is in the air. Vanilla's particles are random, so no single one can be compared: vanilla was watched for thousands
 * of ticks, and here the client's are watched too. Compared is how many there are, where they are, how big and how they look.
 */
import type { Jar } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";
import { compileShader } from "./wgsl";

const PLACE = 0.08, SIZE = 0.15, AMOUNT = 0.25, LOOK = 0.08; // blocks, share, share, share
const LUCK = 3 * Math.SQRT2; // three times what luck does to a number, which it does to theirs and to ours
const MOST = 1000; // drawn of what was seen at a moment, picked by lot: all of it says the same

interface Air { count: number; at: number[][]; size: number[]; look: number[] }

export function compareParticles(said: Buffer, answered: Buffer, report: Report, _jar: () => Jar) {
  const s = new Reader(said), o = new Reader(answered, true);
  const length = o.u32(), shader = compileShader(answered.toString("utf8", o.at, (o.at += length)));
  const rows = o.u32(), atlas = answered.subarray(o.at, (o.at += rows * 4096));
  shader.host.sample = (_, uv) => { const x = Math.min(1023, Math.max(0, Math.floor(uv[0]! * 1024))), y = Math.min(rows - 1, Math.max(0, Math.floor(uv[1]! * rows))), p = (y * 1024 + x) * 4; return [0, 1, 2, 3].map((i) => atlas[p + i]! / 255); };
  const u = (shader.host.u = shader.uniforms(answered.subarray(o.at, (o.at += 320))));
  const looks = new Map<string, number[]>();

  /** One of the client's, as its own shader puts it: where its corners land, and what is left of it from far off. */
  const drawn = (raw: number[]) => {
    const pos_uw = raw.slice(0, 4), right_u0 = raw.slice(4, 8), up_v0 = raw.slice(8, 12), tint = raw.slice(12, 16);
    const vh_light = [raw[16]!, 1, 1, raw[19]!]; // the asker applies no light
    const vertex = (s: number, t: number) => shader.run.vs_particle!({ corner: [s - 0.5, 0.5 - t], uv: [s, t], pos_uw, right_u0, up_v0, tint, vh_light });
    const corner = (s: number, t: number) => { const c = vertex(s, t).clip as number[]; const tan = u.cam_fwd[3]; return [c[0]! * u.cam_right[3] * tan, c[1]! * tan, c[3]!]; };
    const a = corner(0, 1), b = corner(1, 0), c = corner(1, 1);
    const mid = [0, 1, 2].map((i) => (a[i]! + b[i]!) / 2);
    const at = [0, 1, 2].map((i) => u.cam_pos[i] + mid[0]! * u.cam_right[i] + mid[1]! * u.cam_up[i] + mid[2]! * u.cam_fwd[i] - [8.5, 65, 8.5][i]!);
    const key = [pos_uw[3], right_u0[3], up_v0[3], vh_light[0], vh_light[3], ...tint.map((x) => x.toFixed(2))].join();
    let look = looks.get(key);
    if (!look) {
      look = [0, 0, 0, 0];
      for (let j = 0; j < 8; j++) for (let i = 0; i < 8; i++) {
        const v = vertex((i + 0.5) / 8, (j + 0.5) / 8);
        const c = shader.run.fs_particle!({ clip: [0, 0, 0, 1], uv: v.uv, tint: v.tint, light: v.light, world_pos: u.cam_pos.slice(0, 3) }) as number[] | null;
        if (c) { for (let k = 0; k < 3; k++) look[k]! += (c[k]! * c[3]!) / 64; look[3]! += c[3]! / 64; }
      }
      looks.set(key, look);
    }
    return { at, size: Math.hypot(a[0]! - c[0]!, a[1]! - c[1]!, a[2]! - c[2]!) / 2, look };
  };
  const spots = (v: number[]) => { v.sort((a, b) => a - b); const at = (p: number) => v[Math.floor(p * (v.length - 1))] ?? 0; return [at(0.1), v.reduce((x, y) => x + y, 0) / Math.max(1, v.length), at(0.9)]; }; // the edge, the average, the other edge
  const floats = (n: number) => Array.from({ length: n }, () => s.f32());

  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), kinds = s.utf(), ticks = Array.from({ length: s.u8() }, () => s.u16());
    const times = o.u32();
    if (times !== Math.max(1, ticks.length)) throw new Error(`${thing} was asked ${ticks.length} times and answered ${times}`);
    for (let t = 0; t < times; t++) {
      const theirs: Air = { count: s.f32(), at: [floats(3), floats(3), floats(3)], size: floats(3), look: floats(4) }, luck = [floats(3), floats(3), floats(3), floats(3), floats(4)];
      const moments = o.u32(), n = o.u32(), start = o.at, kept = Math.min(n, MOST);
      const all = Array.from({ length: kept }, (_, k) => { o.at = start + (n > MOST ? (k * 2654435761) % 4294967296 % n : k) * 80; return drawn(Array.from({ length: 20 }, () => o.f32())); });
      o.at = start + n * 80;
      const ours: Air = { count: n / moments, at: [0, 1, 2].map((i) => spots(all.map((p) => p.at[i]!))), size: spots(all.map((p) => p.size)), look: [0, 1, 2, 3].map((k) => all.reduce((sum, p) => sum + p.look[k]!, 0) / Math.max(1, kept)) };
      const when = ticks.length ? `after ${ticks[t]} ticks: ` : "", group = thing.startsWith("level event") ? `of a level event (LevelRenderer.levelEvent ${thing.split(" ")[2]})` : thing.startsWith("sent") ? "sent by the server" : thing.startsWith("broken") ? "of a broken block" : /^(the air|under)/.test(thing) ? "of the air itself" : "around a block";
      const wrong = (check: string, what: string, detail: string) => report.wrong(`${thing}/${check}`, `${what}, ${group}${check === "amount" && ours.count === 0 ? ` (${kinds})` : ""}`, thing, `${when}${detail} (${kinds || "none"})`);
      if (theirs.count < 0.02) {
        report.asked(`${thing}/amount`);
        if (ours.count > 0.02) wrong("amount", "particles where vanilla has none", `true ${theirs.count.toFixed(2)} ours ${ours.count.toFixed(2)}`);
        continue;
      }
      for (const check of ["amount", "place", "size", "look"]) report.asked(`${thing}/${check}`);
      if (ours.count === 0) { for (const check of ["amount", "place", "size", "look"]) wrong(check, "none drawn", `true ${theirs.count.toFixed(2)} at a time, ours none`); continue; }
      const show = (v: number[]) => v.map((x) => x.toFixed(2)).join(" ");
      if (Math.abs(ours.count - theirs.count) > Math.max(0.1, theirs.count * AMOUNT)) wrong("amount", "too many or too few", `true ${theirs.count.toFixed(2)} at a time, ours ${ours.count.toFixed(2)}`);
      // A wide cloud is known less exactly than a narrow one.
      const spread = (v: number[]) => Math.max(PLACE, (v[2]! - v[0]!) * 0.15);
      const off = [0, 1, 2].find((i) => theirs.at[i]!.some((x, k) => Math.abs(x - ours.at[i]![k]!) > spread(theirs.at[i]!) + LUCK * luck[i]![k]!));
      if (off !== undefined) wrong("place", "in the wrong place", `${["east", "up", "south"][off]} of the middle of the block's floor, edge to edge: true ${show(theirs.at[off]!)} ours ${show(ours.at[off]!)}`);
      if (theirs.size.some((x, k) => Math.abs(x - ours.size[k]!) > Math.max(0.01, x * SIZE) + LUCK * luck[3]![k]!)) wrong("size", "the wrong size", `half as wide as: true ${show(theirs.size)} ours ${show(ours.size)}`);
      if (theirs.look.some((x, k) => Math.abs(x - ours.look[k]!) > Math.max(4 / 255, x * LOOK) + LUCK * luck[4]![k]!)) wrong("look", "the wrong look", `red green blue and how much is covered: true ${show(theirs.look)} ours ${show(ours.look)}`);
    }
  }
}

export const families = { "particles": compareParticles, "level-events": compareParticles };
