/** Pictures read straight from the player's own client.jar, so no texture is ever kept beside the numbers. */
import fs from "node:fs";
import zlib from "node:zlib";

export interface Picture { w: number; h: number; rgba: Uint8Array }

export class Jar {
  private b: Buffer;
  private at = new Map<string, number>(); // name -> its entry in the central directory
  private pictures = new Map<string, Picture | null>();

  constructor(file: string) {
    const b = (this.b = fs.readFileSync(file));
    let end = b.length - 22;
    while (b.readUInt32LE(end) !== 0x06054b50) end--;
    for (let n = b.readUInt16LE(end + 10), p = b.readUInt32LE(end + 16); n > 0; n--) {
      const name = b.readUInt16LE(p + 28);
      this.at.set(b.toString("utf8", p + 46, p + 46 + name), p);
      p += 46 + name + b.readUInt16LE(p + 30) + b.readUInt16LE(p + 32);
    }
  }

  has(name: string) { return this.at.has(name); }

  read(name: string): Buffer | null {
    const p = this.at.get(name);
    if (p === undefined) return null;
    const local = this.b.readUInt32LE(p + 42);
    const from = local + 30 + this.b.readUInt16LE(local + 26) + this.b.readUInt16LE(local + 28);
    const raw = this.b.subarray(from, from + this.b.readUInt32LE(p + 20));
    return this.b.readUInt16LE(p + 10) === 0 ? raw : zlib.inflateRawSync(raw);
  }

  /** A picture the game makes itself, for whoever asks for it by the name it has there. */
  keep(path: string, picture: Picture) { this.pictures.set(path, picture); }

  /** A texture by its path under assets/minecraft; an animated one is its first frame, as tall as it is wide. */
  picture(path: string): Picture | null {
    let p = this.pictures.get(path);
    if (p === undefined) {
      const raw = this.read(`assets/minecraft/${path}`);
      p = raw ? decodePng(raw) : null;
      if (p && p.h > p.w && this.read(`assets/minecraft/${path}.mcmeta`)?.includes('"animation"')) p = { w: p.w, h: p.w, rgba: p.rgba.subarray(0, p.w * p.w * 4) };
      this.pictures.set(path, p);
    }
    return p;
  }
}

/** Every kind of PNG the game ships: 1 to 16 bits, grey, colour or palette, never interlaced. */
export function decodePng(b: Buffer): Picture {
  const w = b.readUInt32BE(16), h = b.readUInt32BE(20), depth = b[24]!, kind = b[25]!;
  if (b[28] !== 0) throw new Error("interlaced PNG");
  let palette: Buffer = Buffer.alloc(0), clear: Buffer = Buffer.alloc(0);
  const data: Buffer[] = [];
  for (let p = 8; p < b.length; ) {
    const n = b.readUInt32BE(p), type = b.toString("latin1", p + 4, p + 8), body = b.subarray(p + 8, p + 8 + n);
    if (type === "PLTE") palette = body; else if (type === "tRNS") clear = body; else if (type === "IDAT") data.push(body);
    p += 12 + n;
  }
  const raw = zlib.inflateSync(Buffer.concat(data));
  const parts = [1, 0, 3, 1, 2, 0, 4][kind]!, bits = parts * depth, stride = Math.ceil((w * bits) / 8), back = Math.max(1, bits >> 3);
  const rgba = new Uint8Array(w * h * 4), most = (1 << depth) - 1;
  let above = new Uint8Array(stride);
  for (let y = 0, at = 0; y < h; y++, at += stride) {
    const filter = raw[at++]!, line = new Uint8Array(raw.subarray(at, at + stride));
    for (let i = 0; i < stride; i++) {
      const a = i >= back ? line[i - back]! : 0, u = above[i]!, c = i >= back ? above[i - back]! : 0;
      if (filter === 1) line[i]! += a;
      else if (filter === 2) line[i]! += u;
      else if (filter === 3) line[i]! += (a + u) >> 1;
      else if (filter === 4) { const e = a + u - c, da = Math.abs(e - a), du = Math.abs(e - u), dc = Math.abs(e - c); line[i]! += da <= du && da <= dc ? a : du <= dc ? u : c; }
    }
    const value = (x: number, k: number) => depth === 8 ? line[x * parts + k]! : depth === 16 ? line[(x * parts + k) * 2]! : (line[(x * depth) >> 3]! >> (8 - depth - ((x * depth) & 7))) & most;
    for (let x = 0; x < w; x++) {
      const o = (y * w + x) * 4, v = value(x, 0);
      let c: [number, number, number, number];
      if (kind === 3) c = [palette[v * 3]!, palette[v * 3 + 1]!, palette[v * 3 + 2]!, clear[v] ?? 255];
      else if (kind === 0 || kind === 4) { const g = depth < 8 ? Math.round((v * 255) / most) : v; c = [g, g, g, kind === 4 ? value(x, 1) : clear.length && clear[1] === v ? 0 : 255]; }
      else { const g = value(x, 1), l = value(x, 2); c = [v, g, l, kind === 6 ? value(x, 3) : clear.length && clear[1] === v && clear[3] === g && clear[5] === l ? 0 : 255]; }
      rgba.set(c, o);
    }
    above = line;
  }
  return { w, h, rgba };
}
