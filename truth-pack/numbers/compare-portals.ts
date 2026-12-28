/**
 * An End portal and a gateway: the surfaces they have, and what is seen in them. Both shaders run here on the same points of the
 * same surfaces, vanilla's own from the player's jar.
 */
import { vanillaShader } from "./glsl";
import type { Jar } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";
import { compileShader } from "./wgsl";

const ACROSS = [0.03, 0.22, 0.41, 0.58, 0.77, 0.96], COLOUR = 2 / 255, PLACE = 0.002;
type V = number[];

export function comparePortals(said: Buffer, answered: Buffer, report: Report, jar: () => Jar) {
  const s = new Reader(said), o = new Reader(answered, true), pack = jar();
  const length = o.u32(), shader = compileShader(answered.toString("utf8", o.at, (o.at += length)));
  const rows = o.u32(), atlas = answered.subarray(o.at, (o.at += rows * 4096));
  shader.host.sample = (_, uv) => { const x = Math.min(1023, Math.max(0, Math.floor(uv[0]! * 1024))), y = Math.min(rows - 1, Math.max(0, Math.floor(uv[1]! * rows))), p = (y * 1024 + x) * 4; return [0, 1, 2, 3].map((i) => atlas[p + i]! / 255); };
  const stages = new Map<string, { vertex: ReturnType<typeof vanillaShader>; fragment: ReturnType<typeof vanillaShader>; told: Record<string, any> }>();
  const stage = (name: string) => {
    let made = stages.get(name);
    if (!made) {
      const about = JSON.parse(pack.read(`assets/minecraft/shaders/core/${name}.json`)!.toString("utf8"));
      const told = Object.fromEntries(about.uniforms.filter((u: any) => u.count === 1).map((u: any) => [u.name, u.values[0]]));
      stages.set(name, (made = { vertex: vanillaShader(pack, `core/${about.vertex}.vsh`), fragment: vanillaShader(pack, `core/${about.fragment}.fsh`), told }));
    }
    return made;
  };

  for (let cases = s.i32(); cases > 0; cases--) {
    const name = s.utf(), thing = name.split(" ")[0]!, { vertex, fragment, told } = stage(s.utf()), GameTime = s.f32();
    const pictures: Record<string, NonNullable<ReturnType<Jar["picture"]>>> = {};
    for (const sampler of ["Sampler0", "Sampler1"]) { const from = s.utf(); if (s.u8()) throw new Error(`${from} is smoothed, which this does not do`); pictures[sampler] = pack.picture(from)!; }
    // Neither picture is smoothed, and both go on for ever.
    const sample = (which: string, uv: V) => { const t = pictures[which]!, x = Math.floor((uv[0]! - Math.floor(uv[0]!)) * t.w), y = Math.floor((uv[1]! - Math.floor(uv[1]!)) * t.h), p = (y * t.w + x) * 4; return [0, 1, 2, 3].map((i) => t.rgba[p + i]! / 255); };
    const theirs: V[][] = [], ours: { at: V[]; corner: any }[] = [];
    for (let n = s.i32(); n > 0; n--) theirs.push([0, 1, 2, 3].map(() => [8 + s.f32(), 65 + s.f32(), 8 + s.f32()]));
    const u = (shader.host.u = shader.uniforms(answered.subarray(o.at, (o.at += 320))));
    for (let n = o.u32(); n > 0; n--) {
      const at: V[] = []; let corner = {};
      for (let v = 0; v < 4; v++) { at.push([o.f32(), o.f32(), o.f32()]); corner = { uv_packed: o.u32(), packed_color: o.u32(), packed_tm: o.u32() }; }
      ours.push({ at, corner });
    }
    const middle = (q: V[]) => [0, 1, 2].map((i) => q.reduce((sum, c) => sum + c[i]!, 0) / 4), apart = (a: V, b: V) => Math.max(...a.map((c, i) => Math.abs(c - b[i]!)));
    const same = (a: V[], b: V[]) => a.every((c) => b.some((d) => apart(c, d) < PLACE));
    const show = (q: V[]) => middle(q).map((c) => c.toFixed(3)).join(" ");
    report.asked(`${name}/sides`);
    const pairs = theirs.map((t) => ({ t, m: ours.find((q) => same(t, q.at)) }));
    for (const { t, m } of pairs) if (!m) report.wrong(`${name}/sides`, "a side of it is not there (TheEndPortalRenderer.renderCube)", thing, `the one about ${show(t)} (${name})`);
    for (const q of ours) if (!pairs.some((p) => p.m === q)) report.wrong(`${name}/sides`, "a side vanilla does not draw (Block.shouldRenderFace)", thing, `the one about ${show(q.at)} (${name})`);
    if (!theirs.length) continue;
    report.asked(`${name}/picture`);
    let points = 0, off = 0, first = "";
    for (const { t, m } of pairs) for (const a of ACROSS) for (const b of ACROSS) {
      const pos = [0, 1, 2].map((i) => (t[0]![i]! * (1 - a) + t[1]![i]! * a) * (1 - b) + (t[3]![i]! * (1 - a) + t[2]![i]! * a) * b);
      points++;
      // Both are looked at by one camera: whether it is vanilla's is asked elsewhere.
      const seen = vertex({ Position: pos, ModelViewMat: [[1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]], ProjMat: [0, 4, 8, 12].map((c) => u.vp.slice(c, c + 4)) }, sample)!;
      const need = fragment({ ...told, GameTime, texProj0: seen.texProj0 }, sample)!.fragColor.map((c: number) => Math.min(1, c));
      const have = m && shader.run.fs_cutout!(shader.run.vs_main!({ ...m.corner, pos }), true);
      if (have && need.every((c: number, i: number) => Math.abs(c - have[i]) <= COLOUR)) continue;
      off++;
      first ||= `at ${pos.map((c) => c.toFixed(2)).join(" ")} true ${need.map((c: number) => c.toFixed(3)).join(" ")} ours ${have ? have.map((c: number) => c.toFixed(3)).join(" ") : "nothing"}`;
    }
    // A point right on the edge of a dot may fall to either side of it.
    if (off > points / 50) report.wrong(`${name}/picture`, "the sky and lights in it (rendertype_end_portal.fsh)", thing, `${off} of ${points} points, first ${first} (${name})`);
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "portals": comparePortals };
