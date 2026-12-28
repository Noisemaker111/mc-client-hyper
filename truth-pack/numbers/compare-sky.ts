/**
 * Sky, fog, light and clouds of a moment: vanilla's numbers against what the client's shaders make of the client's.
 *
 * Vanilla said its colours, fog, sun angle and light map, and the corners of its sky disc and stars. What it paints with
 * them (`LevelRenderer.renderSky`, `renderEndSky`, `fog.glsl`) is worked out here for one direction at a time; the client's
 * own shader is run for the same direction. Where a picture is part of it (sun, moon, End) the true one is the jar's.
 */
import { Jar, type Picture } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";
import { compileShader } from "./wgsl";

type V = number[];
const COLOUR = 3 / 255, LIGHT = 5 / 255, AMOUNT = 0.02, STAR = 0.05; // of 1, of 1, of the fog, blocks at 100 blocks away
const HORIZON = 63, TURN = Math.PI / 180;

const add = (a: V, b: V) => a.map((x, i) => x + b[i]!), times = (a: V, k: number) => a.map((x) => x * k), dot = (a: V, b: V) => a.reduce((s, x, i) => s + x * b[i]!, 0);
const cross = (a: V, b: V) => [a[1]! * b[2]! - a[2]! * b[1]!, a[2]! * b[0]! - a[0]! * b[2]!, a[0]! * b[1]! - a[1]! * b[0]!];
const unit = (a: V) => times(a, 1 / Math.hypot(...a));
const mix = (a: V, b: V, t: number) => a.map((x, i) => x + (b[i]! - x) * t);
const smooth = (lo: number, hi: number, x: number) => { const t = Math.min(Math.max((x - lo) / (hi - lo), 0), 1); return t * t * (3 - 2 * t); };
const off = (a: V, b: V) => Math.max(...a.map((x, i) => Math.abs(x - b[i]!)));
const rgb = (c: V) => c.slice(0, 3).map((x) => Math.round(x * 255)).join("/");
const turnX = (d: number) => (p: V) => { const s = Math.sin(d * TURN), c = Math.cos(d * TURN); return [p[0]!, p[1]! * c - p[2]! * s, p[1]! * s + p[2]! * c]; };
const turnY = (d: number) => (p: V) => { const s = Math.sin(d * TURN), c = Math.cos(d * TURN); return [p[0]! * c + p[2]! * s, p[1]!, -p[0]! * s + p[2]! * c]; };
const turnZ = (d: number) => (p: V) => { const s = Math.sin(d * TURN), c = Math.cos(d * TURN); return [p[0]! * c - p[1]! * s, p[0]! * s + p[1]! * c, p[2]!]; };

/** `fog.glsl`: how far a point counts as, and how much of the fog it takes. */
const farness = (p: V, shape: number) => (shape === 0 ? Math.hypot(...p) : Math.max(Math.hypot(p[0]!, p[2]!), Math.abs(p[1]!)));
const fogged = (far: number, start: number, end: number) => (far <= start ? 0 : far < end ? smooth(start, end, far) : 1);

/** How the ray from the eye meets a triangle: each corner's share, or nothing. */
function met(ray: V, a: V, b: V, c: V): V | null {
  const whole = dot(a, cross(b, c));
  if (Math.abs(whole) < 1e-9) return null;
  const w = [dot(ray, cross(b, c)) / whole, dot(ray, cross(c, a)) / whole, dot(ray, cross(a, b)) / whole], sum = w[0]! + w[1]! + w[2]!;
  return w.every((x) => x >= -1e-9) && sum > 0 ? times(w, 1 / sum) : null;
}
/** A mesh drawn as a fan, and what a value at its corners comes to where the ray meets it. */
function acrossFan(ray: V, corners: V[], values: number[]): number | null {
  for (let i = 1; i + 1 < corners.length; i++) { const w = met(ray, corners[0]!, corners[i]!, corners[i + 1]!); if (w) return dot(w, [values[0]!, values[i]!, values[i + 1]!]); }
  return null;
}

interface Moment {
  about: string; dimension: string; biome: string; time: number; rain: number; thunder: number; y: number; yaw: number; pitch: number; chunks: number;
  sky: V; clouds: V; fog: V; foggy: boolean; skyFog: V; landFog: V; sunrise: V; angle: number; stars: number; phase: number; light: Buffer;
}

export function compareSky(said: Buffer, answered: Buffer, report: Report, jar: () => Jar) {
  const s = new Reader(said), o = new Reader(answered, true), textures = jar();
  const v3 = () => [s.f32(), s.f32(), s.f32()];
  const mesh = () => Array.from({ length: s.i32() }, v3);
  const disc = mesh(), darkDisc = mesh(), stars = mesh();
  const faceShade = Array.from({ length: 3 }, () => Array.from({ length: 6 }, () => s.f32())); // down, up, north, south, west, east
  const text = () => { const n = o.u32(); o.at += n; return answered.toString("utf8", o.at - n, o.at); };
  const sky = compileShader(text()), land = compileShader(text());
  const rows = o.u32(), atlas = answered.subarray(o.at, (o.at += rows * 4096));
  const corners = Array.from({ length: 16 * 16 + 6 + 1 }, () => { o.at += 12; return { uv_packed: o.u32(), packed_color: o.u32(), packed_tm: o.u32() }; });
  const fromAtlas = (_: string, uv: V) => { const x = Math.min(Math.max(Math.floor(uv[0]! * 1024), 0), 1023), y = Math.min(Math.max(Math.floor(uv[1]! * rows), 0), rows - 1), at = (y * 1024 + x) * 4; return [0, 1, 2, 3].map((i) => atlas[at + i]! / 255); };
  const nothing = () => [0, 0, 0, 0];
  land.host.sample = () => [1, 1, 1, 1];
  const texel = (p: Picture, x: number, y: number) => [0, 1, 2, 3].map((i) => p.rgba[(y * p.w + x) * 4 + i]! / 255);
  const sun = textures.picture("textures/environment/sun.png")!, moon = textures.picture("textures/environment/moon_phases.png")!, end = textures.picture("textures/environment/end_sky.png")!;

  const around: V[] = [];
  for (const up of [-75, -40, -15, -5, -1, 0.8, 2.5, 5, 10, 20, 35, 55, 80]) for (let i = 0; i < 12; i++) { const a = (i * 30 + 4) * TURN; around.push([Math.cos(a) * Math.cos(up * TURN), Math.sin(up * TURN), Math.sin(a) * Math.cos(up * TURN)]); }

  const count = s.i32();
  for (let n = 0; n < count; n++) {
    const [about, exactly] = s.utf().split(" | ");
    const m: Moment = {
      about: about!, dimension: s.utf(), biome: s.utf(), time: s.i32(), rain: s.f32(), thunder: s.f32(), y: s.f32(), yaw: s.f32(), pitch: s.f32(), chunks: s.u8(),
      sky: v3(), clouds: v3(), fog: v3(), foggy: s.u8() === 1, skyFog: [s.f32(), s.f32(), s.u8()], landFog: [s.f32(), s.f32(), s.u8()],
      sunrise: [...v3(), s.f32()], angle: s.f32() / TURN, stars: s.f32(), phase: s.u8(), light: said.subarray(s.at, (s.at += 768)),
    };
    const u = sky.uniforms(answered.subarray(o.at, (o.at += 320)));
    sky.host.u = land.host.u = u;

    const daily = /^(clear|rain|rain starting|thunder)$/.test(m.about);
    const thing = m.about.startsWith("biome") ? `${m.biome}${m.about.slice(5)}` : `${m.about}, ${m.dimension}${daily ? `, ${m.time}` : ""}`;
    const when = `${m.time} ticks, ${m.biome}, ${m.about}${exactly ? `, ${exactly}` : ""}, eye at ${m.y} looking ${m.yaw}/${m.pitch}, ${m.chunks} chunks`;
    // What the eye is in decides first, then what the viewer is under.
    const eye = m.about.match(/water|lava|powder snow/)?.[0] ?? m.about.match(/^eye in air, (.*)|^(boss .*)/)?.slice(1).find(Boolean) ?? "";
    const where = `${m.dimension}${eye ? `, ${eye}` : ""}`;
    const check = (aspect: string, cause: string, right: boolean, detail: () => string) => {
      const name = `${thing}/${aspect}`;
      report.asked(name);
      if (!right) report.wrong(name, `${cause}, ${where}`, thing, `${detail()} (${when})`);
    };

    // The client's sky in one direction. Turning the camera's axes turns the picture; what was settled for the frame stays.
    const looking = (ray: V, star: number, picture: (t: string, uv: V) => V): V => {
      const right = unit(cross(ray, Math.abs(ray[1]!) > 0.99 ? [1, 0, 0] : [0, 1, 0]));
      sky.host.u = { ...u, cam_fwd: [...ray, u.cam_fwd[3]], cam_right: [...right, u.cam_right[3]], cam_up: [...cross(right, ray), u.cam_up[3]] };
      sky.host.sample = picture;
      return sky.run.fs_sky!({ clip: [0, 0, 0, 1], ndc: [0, 0], star });
    };

    // `renderSky` stops for thick fog, lava, powder snow, blindness and darkness, and has nothing for the Nether.
    const drawn = !m.foggy && !/lava|powder|blindness|darkness/.test(m.about) && m.dimension !== "the_nether";
    const normal = drawn && m.dimension === "overworld";
    const dark = (ray: V) => (normal && m.y < HORIZON ? acrossFan(ray, darkDisc.map((p) => [p[0]!, p[1]! + 12, p[2]!]), darkDisc.map((p) => farness(p, m.skyFog[2]!))) : null);
    if (m.dimension === "the_end" && drawn) {
      const faces = [(p: V) => p, turnX(90), turnX(-90), turnX(180), turnZ(90), turnZ(-90)];
      for (const [i, turn] of faces.entries()) for (const [a, b] of [[3.3, 5.7], [8.2, 2.4], [12.6, 13.1], [7.55, 8.45]] as const) {
        const x = Math.floor((a % 1) * end.w), y = Math.floor((b % 1) * end.h), at = [Math.floor(a) + (x + 0.5) / end.w, Math.floor(b) + (y + 0.5) / end.h];
        const ours = looking(unit(turn([-100 + at[0]! * 12.5, -100, -100 + at[1]! * 12.5])), 0, fromAtlas), theirs = times(texel(end, x, y), 40 / 255).slice(0, 3);
        check("sky", "the End's sky (LevelRenderer.renderEndSky)", off(ours.slice(0, 3), theirs) <= COLOUR, () => `face ${i} at texel ${x},${y}: true ${rgb(theirs)} ours ${rgb(ours)}`);
      }
    } else {
      const turnFan = (p: V) => turnX(90)(turnZ(Math.sin(m.angle * TURN) < 0 ? 180 : 0)(turnZ(90)(p)));
      const alpha = m.sunrise[3]!, fan = normal && alpha > 0 ? [[0, 100, 0], ...Array.from({ length: 17 }, (_, i) => { const a = (i * Math.PI) / 8; return [Math.sin(a) * 120, Math.cos(a) * 120, -Math.cos(a) * 40 * alpha]; })].map(turnFan) : null;
      const discFar = disc.map((p) => farness(p, m.skyFog[2]!));
      for (const ray of around) {
        let theirs = m.fog;
        const above = normal ? acrossFan(ray, disc, discFar) : null, below = dark(ray);
        if (above !== null) theirs = mix(m.sky, m.fog, fogged(above, m.skyFog[0]!, m.skyFog[1]!));
        const glow = fan ? (acrossFan(ray, fan, [alpha, ...new Array(17).fill(0)]) ?? 0) : 0;
        theirs = mix(theirs, m.sunrise.slice(0, 3), glow);
        if (below !== null) theirs = mix([0, 0, 0], m.fog, fogged(below, m.skyFog[0]!, m.skyFog[1]!));
        const ours = looking(ray, 0, nothing), up = Math.round(Math.asin(ray[1]!) / TURN), about = Math.round(Math.atan2(ray[2]!, ray[0]!) / TURN);
        const [aspect, cause] = !drawn ? ["sky", "nothing but fog behind the world (LevelRenderer.renderSky)"]
          : glow > 0.02 && below === null ? ["sunrise", "the glow of sunrise and sunset (DimensionSpecialEffects.getSunriseColor, renderSky's fan)"]
          : ray[1]! < 0 ? ["below the horizon", "below the horizon (fog colour, or renderSky's dark disc under y 63)"]
          : ["sky", "the sky's colour and its fade into the fog (ClientLevel.getSkyColor, renderSky's disc)"];
        check(aspect!, cause!, off(ours.slice(0, 3), theirs) <= COLOUR, () => `${up} degrees up, ${about} from east: true ${rgb(theirs)} ours ${rgb(ours)}`);
      }
      if (normal) {
        // Sun and moon are added to the sky behind them, so only what they add is compared.
        const turned = (p: V) => turnY(-90)(turnX(m.angle)(p));
        const bodies = [
          { aspect: "sun", half: 30, y: 100, p: sun, at: (x: number, z: number) => [((x + 30) / 60) * sun.w, ((z + 30) / 60) * sun.h] },
          { aspect: "moon", half: 20, y: -100, p: moon, at: (x: number, z: number) => [((m.phase % 4) + (20 - x) / 40) * (moon.w / 4), (Math.floor(m.phase / 4) % 2 + (z + 20) / 40) * (moon.h / 2)] },
        ];
        for (const b of bodies) for (let i = -1; i <= 8; i++) for (let k = -1; k <= 8; k++) {
          const step = (b.half * 2) / 32, inside = i >= 0 && k >= 0 && i < 8 && k < 8, x = -b.half + (i * 4 + 1.5) * step, z = -b.half + (k * 4 + 1.5) * step;
          const ray = unit(turned([x, b.y, z])), behind = looking(ray, 0, nothing).slice(0, 3), ours = looking(ray, 0, fromAtlas).slice(0, 3).map((c, j) => c - behind[j]!);
          const [tx, ty] = b.at(x, z), c = inside && dark(ray) === null ? texel(b.p, Math.floor(tx!), Math.floor(ty!)) : [0, 0, 0, 0];
          const theirs = behind.map((c0, j) => Math.min(c0 + c[j]! * c[3]! * (1 - m.rain), 1) - c0);
          check(b.aspect, `the ${b.aspect} (renderSky)`, off(ours, theirs) <= COLOUR, () => `${inside ? "in" : "beside"} it at ${Math.round(x)},${Math.round(z)} of ${b.half}: adds ${rgb(theirs)} ours ${rgb(ours)}`);
        }
        const glint = Math.pow(m.stars * (1 - m.rain), 2);
        for (const ray of [[0.3, 0.8, 0.52], [-0.2, 0.7, -0.68], [0.1, 0.5, 0.86]].map(unit)) {
          const behind = looking(ray, 0, nothing), ours = looking(ray, 1, nothing).slice(0, 3).map((c, j) => c - behind[j]!), theirs = behind.slice(0, 3).map((c) => Math.min(c + glint, 1) - c);
          check("stars", "how bright the stars are (ClientLevel.getStarBrightness)", off(ours, theirs) <= COLOUR, () => `adds ${rgb(theirs)} ours ${rgb(ours)}`);
        }
        if (glint > 0 && m.about === "clear" && m.yaw > 0 && m.time % 3000 === 0) {
          sky.host.u = u;
          for (let star = 0; star * 4 < stars.length; star++) {
            const theirs = [0, 1, 2, 3].map((i) => turned(stars[star * 4 + i]!));
            const missing = [...Array(6).keys()].map((i) => {
              const c = sky.run.vs_sky!(3 + star * 6 + i)?.clip as V, way = unit(add(add(times(u.cam_fwd.slice(0, 3), c[3]!), times(u.cam_right.slice(0, 3), c[0]! * u.cam_right[3] * u.cam_fwd[3])), times(u.cam_up.slice(0, 3), c[1]! * u.cam_fwd[3])));
              return Math.min(...theirs.map((t) => Math.hypot(...add(times(way, Math.hypot(...t)), times(t, -1)))));
            });
            check("where the stars are", "where the stars are (LevelRenderer.drawStars)", Math.max(...missing) <= STAR, () => `star ${star} is ${Math.max(...missing).toFixed(2)} off at 100 blocks`);
          }
        }
      }
    }

    // The world under it: one white corner, lit and fogged by the client's own shader.
    const at = [8.5, m.y, 8.5];
    const world = (corner: number, away: V, how = "fs_opaque"): V => land.run[how]!(land.run.vs_main!({ ...corners[corner]!, pos: add(at, away) }), true) ?? [0, 0, 0, 0];
    for (const sk of [0, 2, 5, 8, 12, 15]) for (const bl of [0, 2, 5, 8, 12, 15]) {
      // `minecraft_sample_lightmap` blends between texels, and level n is where texel n-1 meets texel n; entities and particles fetch whole ones.
      const theirs = [0, 1, 2].map((i) => [sk, Math.max(0, sk - 1)].reduce((sum, y) => sum + m.light[(y * 16 + bl) * 3 + i]! + m.light[(y * 16 + Math.max(0, bl - 1)) * 3 + i]!, 0) / 1020), ours = world(sk * 16 + bl, [0, 0, 0]);
      if (m.landFog[0]! >= 0) check("light", "light (LightTexture.updateLightTexture)", off(ours.slice(0, 3), theirs) <= LIGHT, () => `sky ${sk} block ${bl}: true ${rgb(theirs)} ours ${rgb(ours)}`);
    }
    if (m.about === "clear" && m.time === 6000) {
      const SIDES = [1, 0, 5, 4, 3, 2], base = [1, 0.5, 0.6, 0.6, 0.8, 0.8], full = m.light[767]! / 255; // the client's order: up, down, east, west, south, north
      SIDES.forEach((side, i) => {
        const c = corners[256 + i]!, was = c.packed_color;
        c.packed_color = ((Math.round(base[i]! * 255) << 24) | 0xffffff) >>> 0;
        const theirs = faceShade[["overworld", "the_nether", "the_end"].indexOf(m.dimension)]![side]! * full, ours = world(256 + i, [0, 0, 0])[0]!;
        c.packed_color = was;
        check("face shade", "how dark each side of a block is (ClientLevel.getShade)", Math.abs(theirs - ours) <= LIGHT, () => `${["down", "up", "north", "south", "west", "east"][side]}: true ${rgb([theirs])} ours ${rgb([ours])}`);
      });
    }
    const [start, stop, shape] = m.landFog as [number, number, number], bright = 255;
    const fogOf = (aspect: string, cause: string, corner: number, how: string) => {
      const near = world(corner, [0.01, 0, 0], how), far = world(corner, [stop * 4 + 1000, 0, 0], how), span = add(far, times(near, -1)).slice(0, 3);
      const ends = start < 0 ? fogged(0, start, stop) : 0;
      if (dot(span, span) < 0.003 || ends > 0) return;
      for (const [name, way] of [["ahead", [1, 0, 0]], ["below", [0, -1, 0]], ["ahead and below", [1, -1, 0]]] as [string, V][]) for (const part of [0.05, 0.25, 0.5, 0.75, 0.95]) {
        const p = times(way, start + (stop - start) * part), ours = dot(add(world(corner, p, how), times(near, -1)).slice(0, 3), span) / dot(span, span), theirs = fogged(farness(p, shape), start, stop);
        check(aspect, cause, Math.abs(ours - theirs) <= AMOUNT, () => `${Math.round(Math.hypot(...p) * 10) / 10} blocks ${name}, fog from ${start.toFixed(1)} to ${stop.toFixed(1)}: true ${theirs.toFixed(2)} ours ${ours.toFixed(2)}`);
      }
    };
    const thick = world(bright, [stop * 4 + 1000, 0, 0]);
    check("fog colour", "the fog's colour (FogRenderer.setupColor)", off(thick.slice(0, 3), m.fog) <= COLOUR, () => `true ${rgb(m.fog)} ours ${rgb(thick)}`);
    if (start >= 0) fogOf("fog distance", "how far one sees through the fog (FogRenderer.setupFog, fog.glsl)", bright, "fs_opaque");
    else {
      // Under water the fog has begun at the eye: the mix itself is compared.
      const lit = [0, 1, 2].map((i) => m.light[767 - 2 + i]! / 255);
      for (const d of [0, stop * 0.1, stop * 0.3, stop * 0.6, stop * 0.9]) for (const way of [[1, 0, 0], [0, -1, 0]]) {
        const theirs = mix(lit, m.fog, fogged(d, start, stop)), ours = world(bright, times(way, d));
        check("fog distance", "how far one sees through the fog (FogRenderer.setupFog, fog.glsl)", off(ours.slice(0, 3), theirs) <= COLOUR * 2, () => `${d.toFixed(1)} blocks, fog from ${start} to ${stop.toFixed(1)}: true ${rgb(theirs)} ours ${rgb(ours)}`);
      }
    }
    if (m.dimension === "overworld" && start > 10) {
      const ours = world(262, [10, 5, 0], "fs_translucent");
      check("clouds", "the clouds' colour (ClientLevel.getCloudColor)", off(ours, [...m.clouds, 0.8]) <= COLOUR, () => `true ${rgb(m.clouds)} at 0.80 ours ${rgb(ours)} at ${ours[3]!.toFixed(2)}`);
      fogOf("clouds in the fog", "how the fog takes the clouds (rendertype_clouds.fsh)", 262, "fs_translucent");
    }
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "sky": compareSky };
