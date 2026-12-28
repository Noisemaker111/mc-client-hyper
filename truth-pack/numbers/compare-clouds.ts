/**
 * Clouds. Vanilla stretches its picture of them over sheets and strips, ours are made cell by cell: both are taken apart into
 * the faces of the cells of 12 by 4 by 12 blocks they show, and laid beside each other around the same eye.
 */
import type { Jar } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";
import { compileShader } from "./wgsl";

const PLACE = 0.05, COLOUR = 6 / 255; // blocks, of 1
const CELL = 12;
type V = number[];
interface Face { axis: number; mid: V; colour: V }

export function compareClouds(said: Buffer, answered: Buffer, report: Report, jar: () => Jar) {
  const s = new Reader(said), o = new Reader(answered, true), picture = jar().picture("textures/environment/clouds.png")!;
  const length = o.u32(), shader = compileShader(answered.toString("utf8", o.at, (o.at += length)));
  shader.host.sample = () => [1, 1, 1, 1];
  const solid = (u: number, v: number) => picture.rgba[(Math.floor((v - Math.floor(v)) * picture.h) * picture.w + Math.floor((u - Math.floor(u)) * picture.w)) * 4 + 3]! / 255;

  /** A quad cut into the faces of cells it covers, without those its picture leaves out. */
  const cut = (at: V[], colour: V, uv?: V[]): Face[] => {
    const span = [0, 1, 2].map((i) => Math.max(...at.map((p) => p[i]!)) - Math.min(...at.map((p) => p[i]!))), axis = span.indexOf(Math.min(...span));
    const along = (p: V, q: V) => Math.max(1, Math.round(Math.hypot(...p.map((c, i) => c - q[i]!)) / CELL)), n = along(at[0]!, at[1]!), k = along(at[0]!, at[3]!);
    const faces: Face[] = [];
    for (let i = 0; i < n; i++) for (let j = 0; j < k; j++) {
      const a = (i + 0.5) / n, b = (j + 0.5) / k, w = [(1 - a) * (1 - b), a * (1 - b), a * b, (1 - a) * b];
      const mix = (c: V[]) => c[0]!.map((_, d) => c.reduce((sum, p, v) => sum + p[d]! * w[v]!, 0));
      if (uv) { const [u, v] = mix(uv); if (solid(u!, v!) * colour[3]! < 0.1) continue; } // rendertype_clouds.fsh
      faces.push({ axis, mid: mix(at), colour });
    }
    return faces;
  };

  for (let cases = s.i32(); cases > 0; cases--) {
    const about = s.utf(), dimension = ["overworld", "nether", "end"][s.u8()]!, how = s.u8() === 2 ? "fancy" : "fast", eye = [s.f32(), s.f32(), s.f32()], ticks = s.i32(), partial = s.f32();
    const name = `${how} ${about}, ${dimension}, eye at ${eye.map((c) => c.toFixed(1)).join(" ")}, tick ${ticks + partial}`;
    const theirs: Face[] = [], ours: Face[] = [];
    for (let n = s.i32(); n > 0; n--) {
      const at: V[] = [], uv: V[] = [];
      let colour: V = [];
      for (let v = 0; v < 4; v++) { at.push([s.f32(), s.f32(), s.f32()]); uv.push([s.f32(), s.f32()]); const c = s.i32(); colour = [0, 8, 16, 24].map((b) => ((c >> b) & 255) / 255); s.at += 3; }
      theirs.push(...cut(at, colour, uv));
    }
    shader.host.u = shader.uniforms(answered.subarray(o.at, (o.at += 320)));
    const colours = new Map<string, V>();
    for (let n = o.u32(); n > 0; n--) {
      const at: V[] = [];
      let corner = {};
      for (let v = 0; v < 4; v++) { at.push([0, 1, 2].map((i) => o.f32() - eye[i]!)); corner = { uv_packed: o.u32(), packed_color: o.u32(), packed_tm: o.u32() }; }
      // Its colour close by, before any fog.
      const key = Object.values(corner).join();
      if (!colours.has(key)) colours.set(key, shader.run.fs_translucent!(shader.run.vs_main!({ ...corner, pos: [eye[0]! + 1, eye[1]! + 1, eye[2]!] }), true) ?? [0, 0, 0, 0]);
      ours.push(...cut(at, colours.get(key)!));
    }

    const wrong = (check: string, cause: string, detail: string) => report.wrong(`${name}/${check}`, `${how} clouds: ${cause}`, about, `${detail} (${name})`);
    if (!theirs.length) {
      report.asked(`${name}/none`);
      if (ours.length) wrong("none", "drawn where vanilla has none", `${ours.length} faces`);
      continue;
    }
    // Both on vanilla's lattice: which cell, or which side between two, each face is.
    const sheet = theirs.find((f) => f.axis === 1)!, base = Math.min(...theirs.map((f) => f.mid[1]!));
    const low = theirs.some((f) => f.axis === 1 && Math.abs(f.mid[1]! - base) < 1) ? base : base - 2; // the bottom, or half a side under its middle
    const spot = (f: Face) => [Math.round(((f.mid[0]! - sheet.mid[0]!) / CELL) * 2) / 2, f.axis === 1 ? Math.round((f.mid[1]! - low) / 4) : 0, Math.round(((f.mid[2]! - sheet.mid[2]!) / CELL) * 2) / 2];
    const lay = (faces: Face[]) => new Map(faces.map((f) => [`${f.axis}:${spot(f)}`, f]));
    const a = lay(theirs), b = lay(ours);
    const filled = (m: Map<string, Face>, x: number, z: number) => m.has(`1:${x},0,${z}`) || m.has(`1:${x},1,${z}`);
    const reach = [0, 2].map((i) => { const c = theirs.filter((f) => f.axis === 1).map((f) => spot(f)[i]!); return [Math.min(...c), Math.max(...c)]; });
    /** Whether the eye can see a face, by the cells `m` fills: a side between two clouds is hidden, and one turned away is behind its own cloud. */
    const seen = (m: Map<string, Face>, f: Face) => {
      if (how === "fast") return true;
      const [x, up, z] = spot(f);
      if (f.axis === 1) return up ? f.mid[1]! < 0 : f.mid[1]! > 0;
      const [before, after] = f.axis === 0 ? [filled(m, x! - 0.5, z!), filled(m, x! + 0.5, z!)] : [filled(m, x!, z! - 0.5), filled(m, x!, z! + 0.5)];
      return before !== after && (after ? f.mid[f.axis]! > 0 : f.mid[f.axis]! < 0);
    };
    const across = (f: Face) => f.axis === 1 ? "sheet" : "sides";
    const shades = new Map<string, [V, V]>();
    let off = 0, where = "";
    for (const kind of how === "fast" ? ["sheet"] : ["sheet", "sides"]) {
      report.asked(`${name}/${kind}`);
      const need = [...a].filter(([, f]) => across(f) === kind && seen(a, f)), have = [...b].filter(([, f]) => across(f) === kind && seen(b, f));
      const missing = need.filter(([k]) => !b.has(k)), extra = have.filter(([k]) => !a.has(k));
      const beyond = extra.filter(([, f]) => { const c = spot(f); return [0, 2].some((i, n) => c[i]! < reach[n]![0]! || c[i]! > reach[n]![1]!); });
      const show = (l: [string, Face][]) => (l.length ? `, first ${l[0]![1].mid.map((c) => c.toFixed(1)).join(" ")} from the eye` : "");
      if (missing.length) wrong(kind, `${kind === "sheet" ? "tops and bottoms" : "sides"} that are not there (LevelRenderer.buildClouds)`, `${missing.length} of ${need.length} missing${show(missing)}`);
      if (extra.length - beyond.length) wrong(kind, `${kind === "sheet" ? "tops and bottoms" : "sides"} vanilla has not (LevelRenderer.buildClouds)`, `${extra.length - beyond.length} too many${show(extra.filter((e) => !beyond.includes(e)))}`);
      if (beyond.length) wrong(kind, "they reach further than vanilla's (LevelRenderer.buildClouds goes from 24 cells before the eye's to 40 past it)", `${beyond.length} too many${show(beyond)}`);
      for (const [k, f] of need) {
        const g = b.get(k);
        if (!g) continue;
        const by = Math.max(...f.mid.map((c, i) => Math.abs(c - g.mid[i]!)));
        if (by > off) { off = by; where = `${f.mid.map((c) => c.toFixed(2)).join(" ")} from the eye, ours ${g.mid.map((c) => c.toFixed(2)).join(" ")}`; }
        shades.set(f.axis === 1 ? (how === "fast" ? "sheet" : spot(f)[1] ? "top" : "bottom") : f.axis === 0 ? "east and west" : "north and south", [f.colour, g.colour]);
      }
    }
    if (shades.size) {
      report.asked(`${name}/place`);
      if (off > PLACE) wrong("place", "hang elsewhere (LevelRenderer.renderClouds)", where);
      report.asked(`${name}/shade`);
      for (const [side, [t, m]] of shades) if (t.some((c, i) => Math.abs(c - m[i]!) > COLOUR)) wrong("shade", `the colour of their ${side} (LevelRenderer.buildClouds)`, `true ${t.map((c) => c.toFixed(2)).join(" ")} ours ${m.map((c) => c.toFixed(2)).join(" ")}`);
    } else for (const check of ["place", "shade"]) { report.asked(`${name}/${check}`); wrong(check, "none where vanilla has them", "nothing to compare"); }
    // From within a cloud vanilla shows the walls between its cells too.
    if (how === "fancy" && low < 0 && low + 4 > 0) {
      const cell = [0, 2].map((i) => Math.round(-sheet.mid[i]! / CELL)) as [number, number];
      if (filled(a, ...cell)) {
        report.asked(`${name}/within`);
        const walls = [`0:${cell[0] - 0.5},0,${cell[1]}`, `0:${cell[0] + 0.5},0,${cell[1]}`, `2:${cell[0]},0,${cell[1] - 0.5}`, `2:${cell[0]},0,${cell[1] + 0.5}`].filter((k) => a.has(k) !== b.has(k));
        if (walls.length) wrong("within", "the walls between cells, seen from within one (LevelRenderer.buildClouds)", `${walls.length} of 4 differ`);
      }
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "clouds": compareClouds };
