import { describe, expect, test } from "bun:test";
import { familiesForRefs, parseClassRefs, readZipClasses } from "./jar-census.ts";
import { deflateRawSync } from "node:zlib";

/** Minimal hand-built .class: CP = [Utf8 screen, Class->screen, Utf8 payload, String->payload]. */
function fakeClass(): Uint8Array {
  const bytes: number[] = [0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 21];
  const u2 = (n: number) => bytes.push((n >> 8) & 0xff, n & 0xff);
  const utf8 = (s: string) => { bytes.push(1); u2(s.length); for (const c of s) bytes.push(c.charCodeAt(0)); };
  u2(4); // cp count: 3 entries + terminator slot
  utf8("net/minecraft/client/gui/screens/Screen"); // #1
  bytes.push(7); u2(1); // #2 Class -> #1
  utf8("net/minecraft/network/protocol/common/custom/CustomPacketPayload"); // #3
  u2(0); u2(0); u2(0); u2(0); // this/super + interfaces count
  return new Uint8Array(bytes);
}

describe("jar-census", () => {
  test("parseClassRefs reads UTF8s and resolved Class refs, rejects non-classes", () => {
    const refs = parseClassRefs(fakeClass());
    expect(refs).toContain("net/minecraft/client/gui/screens/Screen");
    expect(refs).toContain("net/minecraft/network/protocol/common/custom/CustomPacketPayload");
    expect(parseClassRefs(new Uint8Array([1, 2, 3]))).toEqual([]);
  });

  test("familiesForRefs maps Screen/GUI and CustomPacketPayload", () => {
    const hits = familiesForRefs(parseClassRefs(fakeClass()));
    expect(hits.get("Screen/GUI")).toContain("Screen");
    expect(hits.get("CustomPacketPayload")).toBe("net/minecraft/network/protocol/common/custom/CustomPacketPayload");
    expect(hits.has("Fluid")).toBe(false);
  });

  test("readZipClasses extracts deflated .class entries from a real ZIP buffer", () => {
    const cls = fakeClass();
    const comp = deflateRawSync(cls);
    const name = new TextEncoder().encode("x/Screen.class");
    const localSize = 30 + name.length + comp.length;
    const cdSize = 46 + name.length;
    const buf = Buffer.alloc(localSize + cdSize + 22);
    buf.writeUInt32LE(0x04034b50, 0);
    buf.writeUInt16LE(8, 8); // method deflate
    buf.writeUInt32LE(comp.length, 18);
    buf.writeUInt32LE(cls.length, 22);
    buf.writeUInt16LE(name.length, 26);
    buf.set(name, 30);
    buf.set(comp, 30 + name.length);
    const cd = localSize;
    buf.writeUInt32LE(0x02014b50, cd);
    buf.writeUInt16LE(8, cd + 10);
    buf.writeUInt32LE(comp.length, cd + 20);
    buf.writeUInt32LE(cls.length, cd + 24);
    buf.writeUInt16LE(name.length, cd + 28);
    buf.set(name, cd + 46);
    const eo = cd + cdSize;
    buf.writeUInt32LE(0x06054b50, eo);
    buf.writeUInt16LE(1, eo + 10);
    buf.writeUInt32LE(cdSize, eo + 12);
    buf.writeUInt32LE(cd, eo + 16);
    const got = readZipClasses(buf);
    expect(got.length).toBe(1);
    expect(parseClassRefs(got[0]!)).toContain("net/minecraft/client/gui/screens/Screen");
    expect(readZipClasses(Buffer.from("not a zip"))).toEqual([]);
  });
});
