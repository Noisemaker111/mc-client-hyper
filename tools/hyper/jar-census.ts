#!/usr/bin/env bun
/** Jar census: fast ZIP + Java constant-pool scan ranking missing client API families by mod count (`--json`, <=2KB stdout, full log in `.tmp/`). */

import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { inflateRawSync } from "node:zlib";
import path from "node:path";

export interface FamilyDef {
  id: string;
  patterns: string[];
}

/** Client API families Horizon must shim, matched against class-file constant-pool refs (like `horizon-port-pack::classes`). */
export const FAMILIES: FamilyDef[] = [
  { id: "Screen/GUI", patterns: ["client/gui/screens/Screen", "AbstractContainerScreen", "client/gui/GuiGraphics", "MenuScreens", "/client/gui/"] },
  { id: "BlockEntityRenderer", patterns: ["BlockEntityRenderer", "client/renderer/blockentity/"] },
  { id: "BakedModel", patterns: ["BakedModel", "client/resources/model/", "ModelBakery", "UnbakedModel"] },
  { id: "CustomPacketPayload", patterns: ["CustomPacketPayload", "PayloadRegistrar", "PacketDistributor", "neoforge/network/registration/"] },
  { id: "KeyMapping", patterns: ["client/KeyMapping", "KeyMapping", "InputConstants"] },
  { id: "Fluid", patterns: ["world/level/material/Fluid", "FluidStack", "neoforge/common/Fluid"] },
  { id: "KubeJS", patterns: ["dev/latvian/mods/kubejs/", "kubejs/"] },
  { id: "Menu/Container", patterns: ["world/inventory/AbstractContainerMenu", "MenuType", "IContainerFactory"] },
  { id: "EntityRenderer/RenderType", patterns: ["client/renderer/entity/EntityRenderer", "RenderType", "client/renderer/entity/ItemRenderer"] },
  { id: "DeferredRegister", patterns: ["neoforge/registries/DeferredRegister", "RegistryObject"] },
  { id: "Mixin", patterns: ["org/spongepowered/asm/mixin/Mixin"] },
  { id: "ModConfig", patterns: ["ModConfigSpec", "neoforge/common/ModConfig"] },
  { id: "LegacyNetworking", patterns: ["SimpleChannel", "network/Packet", "FMLPlayNetworking"] },
  { id: "JEI/EMI", patterns: ["mezz/jei/", "dev/emi/emi/"] },
  { id: "GeckoLib/Animation", patterns: ["software/bernie/geckolib/"] },
  { id: "ClientSetupEvents", patterns: ["FMLClientSetupEvent", "RegisterClientReloadListenersEvent", "client/event/"] },
];

/** Every UTF8 constant + resolved Class ref of one `.class` file (constant pool only, no bytecode walk). */
export function parseClassRefs(bytes: Uint8Array): string[] {
  if (bytes.length < 10 || bytes[0] !== 0xca || bytes[1] !== 0xfe || bytes[2] !== 0xba || bytes[3] !== 0xbe) return [];
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = dv.getUint16(8);
  const utf8 = new Map<number, string>();
  const classNameIdx = new Map<number, number>();
  const out: string[] = [];
  let off = 10;
  let i = 1;
  while (i < count && off < bytes.byteLength) {
    const tag = bytes[off++];
    if (tag === 1) {
      const len = dv.getUint16(off); off += 2;
      const s = UTF8_DECODER.decode(bytes.subarray(off, off + len));
      utf8.set(i, s); out.push(s); off += len;
    } else if (tag === 7) {
      classNameIdx.set(i, dv.getUint16(off)); off += 2;
    } else if (tag === 15) off += 3;
    else if ([16, 19, 20].includes(tag)) off += 2;
    else if ([3, 4, 9, 10, 11, 12, 17, 18].includes(tag)) off += 4;
    else if (tag === 5 || tag === 6) { off += 8; i++; }
    else break;
    i++;
  }
  for (const idx of classNameIdx.values()) {
    const s = utf8.get(idx);
    if (s) out.push(s);
  }
  return out;
}

const UTF8_DECODER = new TextDecoder();

export function familiesForRefs(refs: Iterable<string>, skip?: ReadonlySet<string>): Map<string, string> {
  const hits = new Map<string, string>();
  for (const ref of refs) {
    for (const fam of FAMILIES) {
      if (skip?.has(fam.id)) continue;
      if (!hits.has(fam.id) && fam.patterns.some((p) => ref.includes(p))) hits.set(fam.id, ref);
    }
  }
  return hits;
}

interface ZipEntry { name: string; method: number; compSize: number; localOffset: number }

function zipClassEntries(buf: Buffer): ZipEntry[] {
  // End of central directory: scan last 64KB back for signature 0x06054b50.
  let eocd = -1;
  const start = Math.max(0, buf.length - 65557);
  for (let p = buf.length - 22; p >= start; p--) {
    if (buf.readUInt32LE(p) === 0x06054b50) { eocd = p; break; }
  }
  if (eocd < 0) return [];
  const total = buf.readUInt16LE(eocd + 10);
  let off = buf.readUInt32LE(eocd + 16);
  const entries: ZipEntry[] = [];
  for (let n = 0; n < total && off + 46 <= buf.length; n++) {
    if (buf.readUInt32LE(off) !== 0x02014b50) break;
    const method = buf.readUInt16LE(off + 10);
    const compSize = buf.readUInt32LE(off + 20);
    const nameLen = buf.readUInt16LE(off + 28);
    const extraLen = buf.readUInt16LE(off + 30);
    const commentLen = buf.readUInt16LE(off + 32);
    const localOffset = buf.readUInt32LE(off + 42);
    const name = buf.toString("utf8", off + 46, off + 46 + nameLen);
    if (name.endsWith(".class")) entries.push({ name, method, compSize, localOffset });
    off += 46 + nameLen + extraLen + commentLen;
  }
  return entries;
}

function inflateEntry(buf: Buffer, e: ZipEntry): Uint8Array | undefined {
  const lo = e.localOffset;
  if (lo + 30 > buf.length || buf.readUInt32LE(lo) !== 0x04034b50) return undefined;
  const dataOff = lo + 30 + buf.readUInt16LE(lo + 26) + buf.readUInt16LE(lo + 28);
  const comp = buf.subarray(dataOff, dataOff + e.compSize);
  try {
    return e.method === 0 ? new Uint8Array(comp) : new Uint8Array(inflateRawSync(comp));
  } catch { return undefined; }
}

export function readZipClasses(buf: Buffer): Uint8Array[] {
  const out: Uint8Array[] = [];
  for (const e of zipClassEntries(buf)) { const c = inflateEntry(buf, e); if (c) out.push(c); }
  return out;
}

/** Lazy variant: yields inflated classes one at a time so callers can stop early. */
export function* zipClasses(buf: Buffer): Generator<Uint8Array> {
  for (const e of zipClassEntries(buf)) { const c = inflateEntry(buf, e); if (c) yield c; }
}

export interface CensusFamily { family: string; mods: number; example: string }
export interface CensusResult { dir: string; jars: number; classes: number; elapsedMs: number; families: CensusFamily[] }

export function censusDir(dir: string): CensusResult {
  const started = performance.now();
  const jars = readdirSync(dir).filter((f) => f.toLowerCase().endsWith(".jar")).sort();
  const counts = new Map<string, number>();
  const examples = new Map<string, string>();
  let classes = 0;
  for (const jar of jars) {
    const buf = readFileSync(path.join(dir, jar));
    const jarHits = new Map<string, string>();
    for (const cls of zipClasses(buf)) {
      classes++;
      if (jarHits.size === FAMILIES.length) break; // jar already proves every family: stop inflating
      for (const [fam, ref] of familiesForRefs(parseClassRefs(cls), new Set(jarHits.keys()))) {
        if (!jarHits.has(fam)) jarHits.set(fam, ref);
      }
    }
    for (const [fam, ref] of jarHits) {
      counts.set(fam, (counts.get(fam) ?? 0) + 1);
      if (!examples.has(fam)) examples.set(fam, `${jar} -> ${ref}`);
    }
  }
  const families = [...counts.entries()]
    .map(([family, mods]) => ({ family, mods, example: examples.get(family) ?? "" }))
    .sort((a, b) => b.mods - a.mods || a.family.localeCompare(b.family));
  return { dir, jars: jars.length, classes, elapsedMs: Math.round(performance.now() - started), families };
}

function main() {
  const args = process.argv.slice(2);
  const jsonMode = args.includes("--json");
  const positional = args.filter((a) => !a.startsWith("--"));
  const topIdx = args.indexOf("--top");
  const topN = topIdx >= 0 ? Math.max(1, Number(args[topIdx + 1] ?? "8") || 8) : 8;
  const dir = positional[0];
  if (!dir || !existsSync(dir) || !statSync(dir).isDirectory()) {
    console.error("usage: bun tools/hyper/jar-census.ts <modsDir> [--json] [--top N]");
    process.exit(2);
  }
  const result = censusDir(path.resolve(dir));
  const ROOT = path.resolve(import.meta.dir, "../..");
  mkdirSync(path.join(ROOT, ".tmp"), { recursive: true });
  writeFileSync(path.join(ROOT, ".tmp", "jar-census.json"), JSON.stringify(result, null, 2));
  if (jsonMode) {
    console.log(JSON.stringify({ jars: result.jars, classes: result.classes, elapsedMs: result.elapsedMs, families: result.families.slice(0, topN).map((f) => ({ family: f.family, mods: f.mods })) }));
  } else {
    console.log(`jar-census jars=${result.jars} classes=${result.classes} ${result.elapsedMs}ms (full: .tmp/jar-census.json)`);
    for (const f of result.families.slice(0, topN)) console.log(`  ${f.family.padEnd(26)} ${f.mods} mods`);
  }
  process.exit(result.jars > 0 ? 0 : 1);
}

if (import.meta.main) main();
