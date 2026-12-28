/**
 * Every screen and every state of the HUD. Vanilla says what it draws, rectangle by rectangle; both sides are painted here on
 * the same window and each thing vanilla drew (a button, a line of text, a heart) is right if the window shows it. A thing is
 * asked once, in the first state that has it, so a screen with the mouse elsewhere adds only what the mouse changed.
 */
import type { Jar, Picture } from "./jar";
import { Reader } from "./reader";
import type { Report } from "./report";

const W = 640, H = 360, COLOUR = 8, WRONG = 0.02; // GUI pixels, 0..255, share of a thing's pixels
const BEHIND = 128; // what stands behind it all: neither side draws the world
const LIT = 1, MIXED = 2, HELD = 4, DARKENS = 8, TURNS = 16; // how a rectangle is drawn; MIXED is in a way not worked out here

interface Quad { file: string; who: string; flags: number; held: number[]; x: number[]; y: number[]; u: number[]; v: number[]; c: number[] }
type Art = Picture | null; // null: plain colour
interface Corner { x: number; y: number; u: number; v: number; c: number[] } // in GUI pixels, colour 0..255

/** Which pixel of a picture: past its edge it starts over, as the card does. A point right between two takes the second, however the place was rounded. */
const on = (at: number, size: number) => { const p = Math.floor(at * size + 0.01) % size; return p < 0 ? p + size : p; };

class Window {
  rgb = new Float32Array(W * H * 3);
  top = new Int32Array(W * H); // the last thing to colour this pixel; -1 none, -2 something that cannot be judged
  private across = new Int32Array(W);

  clear() { this.rgb.fill(BEHIND); this.top.fill(-1); }

  paint(p: Corner[], art: Art, mark: number, held: number[] | null, how = 0) {
    const flat = p.length === 4 && p[0]!.x === p[1]!.x && p[1]!.y === p[2]!.y && p[2]!.x === p[3]!.x && p[3]!.y === p[0]!.y && p[0]!.u === p[1]!.u && p[1]!.v === p[2]!.v;
    if (flat) this.rectangle(p[0]!, p[1]!, p[2]!, p[3]!, art, mark, held, how);
    else for (let i = 1; i + 1 < p.length; i++) this.triangle(p[0]!, p[i]!, p[i + 1]!, art, mark, held, how);
  }

  private put(at: number, r: number, g: number, b: number, a: number, mark: number, how: number) {
    const rgb = this.rgb, i = at * 3;
    if (how === DARKENS) { rgb[i]! *= 1 - r / 255; rgb[i + 1]! *= 1 - g / 255; rgb[i + 2]! *= 1 - b / 255; this.top[at] = mark; return; }
    if (a < 0.5) return;
    if (how === TURNS) { rgb[i] = 255 - rgb[i]!; rgb[i + 1] = 255 - rgb[i + 1]!; rgb[i + 2] = 255 - rgb[i + 2]!; this.top[at] = mark; return; }
    const share = a >= 255 ? 1 : a / 255;
    rgb[i]! += (r - rgb[i]!) * share; rgb[i + 1]! += (g - rgb[i + 1]!) * share; rgb[i + 2]! += (b - rgb[i + 2]!) * share;
    if (this.top[at] !== -2 || share > 0.99) this.top[at] = mark; // what lets something unknown through is unknown too
  }

  private rectangle(a: Corner, down: Corner, c: Corner, over: Corner, art: Art, mark: number, held: number[] | null, how: number) {
    const wide = c.x - a.x, high = c.y - a.y;
    if (!wide || !high) return;
    const x0 = Math.max(0, Math.ceil(Math.min(a.x, c.x) - 0.25), held ? Math.ceil(held[0]! / 2 - 0.25) : 0), x1 = Math.min(W, Math.ceil(Math.max(a.x, c.x) - 0.25), held ? Math.ceil((held[0]! + held[2]!) / 2 - 0.25) : W);
    const y0 = Math.max(0, Math.ceil(Math.min(a.y, c.y) - 0.25), held ? Math.ceil(held[1]! / 2 - 0.25) : 0), y1 = Math.min(H, Math.ceil(Math.max(a.y, c.y) - 0.25), held ? Math.ceil((held[1]! + held[3]!) / 2 - 0.25) : H);
    if (x1 <= x0) return;
    const across = this.across;
    if (art) for (let x = x0; x < x1; x++) across[x] = on(a.u + ((over.u - a.u) * (x + 0.25 - a.x)) / wide, art.w) * 4;
    const sides = a.c.some((v, k) => v !== over.c[k] || down.c[k] !== c.c[k]);
    for (let y = y0; y < y1; y++) {
      const f = (y + 0.25 - a.y) / high, row = art ? on(a.v + (down.v - a.v) * f, art.h) * art.w * 4 : 0;
      let r = a.c[0]! + (down.c[0]! - a.c[0]!) * f, g = a.c[1]! + (down.c[1]! - a.c[1]!) * f, b = a.c[2]! + (down.c[2]! - a.c[2]!) * f, al = a.c[3]! + (down.c[3]! - a.c[3]!) * f;
      const l = [r, g, b, al];
      for (let x = x0; x < x1; x++) {
        if (sides) {
          const e = (x + 0.25 - a.x) / wide, k = (n: number) => l[n]! + (over.c[n]! + (c.c[n]! - over.c[n]!) * f - l[n]!) * e;
          r = k(0); g = k(1); b = k(2); al = k(3);
        }
        if (!art) this.put(y * W + x, r, g, b, al, mark, how);
        else { const t = row + across[x]!, px = art.rgba; if (px[t + 3]! > 0 || how === DARKENS) this.put(y * W + x, (px[t]! * r) / 255, (px[t + 1]! * g) / 255, (px[t + 2]! * b) / 255, (px[t + 3]! * al) / 255, mark, how); }
      }
    }
  }

  private triangle(a: Corner, b: Corner, c: Corner, art: Art, mark: number, held: number[] | null, how: number) {
    const area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if (Math.abs(area) < 1e-9) return;
    const x1 = Math.min(W - 1, Math.max(a.x, b.x, c.x)), y1 = Math.min(H - 1, Math.max(a.y, b.y, c.y));
    for (let y = Math.max(0, Math.floor(Math.min(a.y, b.y, c.y))); y <= y1; y++) for (let x = Math.max(0, Math.floor(Math.min(a.x, b.x, c.x))); x <= x1; x++) {
      const px = x + 0.25, py = y + 0.25;
      if (held && (2 * px < held[0]! || 2 * px >= held[0]! + held[2]! || 2 * py < held[1]! || 2 * py >= held[1]! + held[3]!)) continue;
      const wb = ((px - a.x) * (c.y - a.y) - (c.x - a.x) * (py - a.y)) / area, wc = ((b.x - a.x) * (py - a.y) - (px - a.x) * (b.y - a.y)) / area, wa = 1 - wb - wc;
      if (wa < 0 || wb < 0 || wc < 0) continue;
      const k = (n: number) => wa * a.c[n]! + wb * b.c[n]! + wc * c.c[n]!;
      if (!art) { this.put(y * W + x, k(0), k(1), k(2), k(3), mark, how); continue; }
      const t = (on(wa * a.v + wb * b.v + wc * c.v, art.h) * art.w + on(wa * a.u + wb * b.u + wc * c.u, art.w)) * 4, of = art.rgba;
      this.put(y * W + x, (of[t]! * k(0)) / 255, (of[t + 1]! * k(1)) / 255, (of[t + 2]! * k(2)) / 255, (of[t + 3]! * k(3)) / 255, mark, how);
    }
  }
}

/** Which letter stands where on each of the font's sheets, from the font's own list. */
function letters(jar: Jar): Map<string, string[][]> {
  const sheets = new Map<string, string[][]>();
  for (const font of ["include/default", "alt", "illageralt"]) {
    const list = JSON.parse(jar.read(`assets/minecraft/font/${font}.json`)?.toString("utf8") ?? '{"providers":[]}');
    for (const p of list.providers) if (p.type === "bitmap") sheets.set(`textures/${p.file.replace("minecraft:", "")}`, p.chars.map((row: string) => [...row]));
  }
  return sheets;
}

/** Things: rectangles in a row that make up one button, one line of text, one bar. */
interface Thing { file: string; who: string; quads: number[]; x0: number; x1: number; y0: number; y1: number }
function things(quads: Quad[]): { of: number[]; list: Thing[] } {
  const of: number[] = [], list: Thing[] = [];
  quads.forEach((q, i) => {
    const last = list[list.length - 1], b = last && quads[last.quads[last.quads.length - 1]!]!, text = q.file.startsWith("textures/font/");
    const joins = last && b && !(q.flags & (LIT | MIXED)) && !(b.flags & (LIT | MIXED)) && b.who === q.who && (text ? b.file.startsWith("textures/font/") : b.file === q.file)
      && Math.min(...q.x) <= last.x1 + (text ? 6 : 0.01) && Math.max(...q.x) >= last.x0 - (text ? 6 : 0.01) && (text ? Math.abs((q.y[0]! + q.y[1]! - last.y0 - last.y1) / 2) < 6 : Math.min(...q.y) <= last.y1 + 0.01 && Math.max(...q.y) >= last.y0 - 0.01);
    if (!joins) list.push({ file: q.file, who: q.who, quads: [], x0: 1e9, x1: -1e9, y0: 1e9, y1: -1e9 });
    const mine = list[list.length - 1]!;
    mine.quads.push(i);
    mine.x0 = Math.min(mine.x0, ...q.x); mine.x1 = Math.max(mine.x1, ...q.x); mine.y0 = Math.min(mine.y0, ...q.y); mine.y1 = Math.max(mine.y1, ...q.y);
    of.push(list.length - 1);
  });
  return { of, list };
}

export function compareUi(said: Buffer, answered: Buffer, report: Report, openJar: () => Jar) {
  const jar = openJar(), s = new Reader(said), o = new Reader(answered, true), sheets = letters(jar);
  const files = Array.from({ length: s.u16() }, () => s.utf()), whos = Array.from({ length: s.u16() }, () => s.utf());
  const all: Quad[] = Array.from({ length: s.i32() }, () => {
    const q: Quad = { file: files[s.u16()]!, who: whos[s.u16()]!, flags: s.u8(), held: [s.i16(), s.i16(), s.i16(), s.i16()], x: [], y: [], u: [], v: [], c: [] };
    for (let k = 0; k < 4; k++) { q.x.push(s.f32()); q.y.push(s.f32()); q.u.push(s.f32()); q.v.push(s.f32()); q.c.push(s.u32()); }
    return q;
  });
  const art = new Map<string, Art>(files.map((f) => [f, f && f !== "?" ? jar.picture(f) : null]));
  const spoken = (quads: Quad[]) => quads.map((q) => { const rows = sheets.get(q.file); return rows?.[Math.floor(((q.v[0]! + q.v[2]!) / 2) * rows.length)]?.[Math.floor(q.u[0]! * rows[0]!.length + 0.001)] ?? ""; }).join("");

  const rows = o.u32(), atlas = answered.subarray(o.at, (o.at += rows * 4096)), seen = new Set<string>();
  const sheet: Picture = { w: 1024, h: rows, rgba: atlas }, theirs = new Window(), ours = new Window(), backgrounds: [number, Buffer][][] = [];

  for (let cases = s.i32(); cases > 0; cases--) {
    const screen = s.utf(), kind = s.utf(), ids = Array.from({ length: s.i32() }, () => s.i32()), quads = ids.map((i) => all[i]!), { of, list } = things(quads);
    const has = o.u8() === 1;
    theirs.clear(); ours.clear();
    quads.forEach((q, i) => {
      const picture = art.get(q.file)!, judged = (picture || !q.file) && !(q.flags & (LIT | MIXED));
      const corners = q.x.map((x, k) => ({ x, y: q.y[k]!, u: q.u[k]!, v: q.v[k]!, c: [0, 8, 16, 24].map((b) => (q.c[k]! >>> b) & 255) }));
      theirs.paint(corners, picture, judged ? of[i]! : -2, q.flags & HELD ? q.held : null, q.flags & (DARKENS | TURNS));
    });
    if (has) {
      const verts: Corner[] = Array.from({ length: o.u32() }, () => {
        const x = ((o.f32() + 1) / 2) * W, y = ((1 - o.f32()) / 2) * H, u = o.f32(), v = o.f32(), c = [o.f32() * 255, o.f32() * 255, o.f32() * 255, o.f32() * 255];
        // `fs_hud` turns this one colour into the shade behind a menu.
        if (u < 0 && u >= -2 && c[3]! > 127.5 && c[3]! < 153 && c[0]! < 20.4 && c[1]! < 20.4 && c[2]! < 20.4) { c[0] = c[1] = c[2] = 16; c[3] = 192 + (16 * y) / H; }
        return { x: Math.round(x * 512) / 512, y: Math.round(y * 512) / 512, u, v, c };
      });
      const order = Array.from({ length: o.u32() }, () => o.u32());
      const background = o.u32();
      if (background > backgrounds.length) backgrounds.push(Array.from({ length: o.u32() }, () => { const at = o.u32(); o.at += 1024; return [at, answered.subarray(o.at - 1024, o.at)] as [number, Buffer]; }));
      if (background) for (const [tile, of] of backgrounds[background - 1]!) for (let y = 0; y < 16; y++) of.copy(atlas, ((Math.floor(tile / 64) * 16 + y) * 1024 + (tile % 64) * 16) * 4, y * 64, y * 64 + 64);
      const draw = (p: Corner[]) => {
        if (p[0]!.u < -2) for (const c of p) c.u += 4; // the same picture, with a glint over it that moves with the clock
        const plain = p[0]!.u < 0, turns = !plain && p.every((c) => c.u * 1024 > 223.9 && c.u * 1024 < 239.1 && c.v * rows > 511.9 && c.v * rows < 527.1); // `fs_hud_invert`
        ours.paint(p, plain ? null : sheet, 0, null, turns ? TURNS : 0);
      };
      for (let i = 0; i + 2 < order.length; ) {
        const a = order[i]!, b = order[i + 1]!, c = order[i + 2]!, rest = i + 5 < order.length ? [order[i + 3]!, order[i + 4]!, order[i + 5]!] : [];
        const other = rest.filter((k) => k !== a && k !== b && k !== c);
        if (rest.length === 3 && other.length === 1) {
          // Two triangles of one rectangle, whichever way round: from its upper left, down, and on.
          const p = [a, b, c, other[0]!].map((k) => ({ ...verts[k]! })), left = Math.min(...p.map((q) => q.x)), high = Math.min(...p.map((q) => q.y)), right = Math.max(...p.map((q) => q.x)), low = Math.max(...p.map((q) => q.y));
          const at = (x: number, y: number) => p.find((q) => q.x === x && q.y === y), around = [at(left, high), at(left, low), at(right, low), at(right, high)];
          if (around.every(Boolean)) { draw(around as Corner[]); i += 6; continue; }
        }
        draw([a, b, c].map((k) => ({ ...verts[k]! })));
        i += 3;
      }
    }

    // Each thing by the pixels it is the last to colour.
    const pixels = list.map(() => 0), wrong = list.map(() => 0), first = list.map(() => -1);
    let more = 0, moreAt = -1;
    const off = (at: number) => { for (let k = at * 3; k < at * 3 + 3; k++) if (Math.abs(theirs.rgb[k]! - ours.rgb[k]!) > COLOUR) return true; return false; };
    for (let at = 0; at < W * H; at++) {
      const t = theirs.top[at]!;
      if (t === -2) continue;
      if (t === -1) { if (has && ours.top[at] !== -1 && off(at)) { more++; if (moreAt < 0) moreAt = at; } continue; }
      pixels[t]!++;
      if (!has || off(at)) { wrong[t]!++; if (first[t]! < 0) first[t] = at; }
    }
    const about = `${screen}: ${kind}`, show = (w: Window, at: number) => [0, 1, 2].map((k) => Math.round(w.rgb[at * 3 + k]!)).join("/"), named = new Map<string, number>();
    list.forEach((thing, i) => {
      if (!pixels[i]) return;
      const key = `${screen}|${thing.quads.map((q) => ids[q]).join(",")}`, mine = thing.quads.map((q) => quads[q]!);
      if (seen.has(key)) return;
      seen.add(key);
      const words = thing.file.startsWith("textures/font/"), what = words ? "text" : thing.file ? thing.file.replace(/^textures\/(gui\/(sprites\/)?)?|\.png$/g, "") : "plain colour", n = (named.get(what) ?? 0) + 1;
      named.set(what, n);
      const check = `${about}/${what} ${n}`;
      report.asked(check);
      if (wrong[i]! / pixels[i]! <= WRONG) return;
      const xs = mine.flatMap((q) => q.x), ys = mine.flatMap((q) => q.y), place = `${Math.min(...xs).toFixed(1)},${Math.min(...ys).toFixed(1)} to ${Math.max(...xs).toFixed(1)},${Math.max(...ys).toFixed(1)}`;
      if (!has) { report.wrong(check, `the client has no ${screen}`, thing.who, `${what}${words ? ` "${spoken(mine)}"` : ""} at ${place} (${about})`); return; }
      const f = first[i]!;
      report.wrong(check, `${thing.who} draws ${what}`, screen, `${words ? `"${spoken(mine)}" ` : ""}at ${place}: ${Math.round((100 * wrong[i]!) / pixels[i]!)}% wrong, at ${f % W},${Math.floor(f / W)} true ${show(theirs, f)} ours ${show(ours, f)} (${about})`);
    });
    const check = `${about}/nothing more`;
    report.asked(check);
    if (!has) report.wrong(check, `the client has no ${screen}`, screen, about);
    else if (more > 4) report.wrong(check, "something is drawn where vanilla draws nothing", screen, `${more} pixels, the first at ${moreAt % W},${Math.floor(moreAt / W)}: ${show(ours, moreAt)} (${about})`);
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}
