#!/usr/bin/env bun
/** Jar census: fast ZIP + Java constant-pool scan ranking missing client API families by mod count (`--json`, <=2KB stdout, full log in `.tmp/`). */

import { closeSync, existsSync, mkdirSync, openSync, readFileSync, readSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { inflateRawSync } from "node:zlib";
import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { availableParallelism } from "node:os";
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

const UTF8_DECODER = new TextDecoder();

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

// ---------------------------------------------------------------------------
// Fast targeted scan (Wave-4 redesign of the serial 25.3s census).
//
// Diagnosis of the legacy path: it inflated *every* class, TextDecoder-decoded
// *every* constant-pool UTF8 into a string, allocated a Set+Map per class, and
// ran string `includes` for 16 families x ~4 patterns over every ref, all on
// one thread. The redesign never materialises strings except for the (rare)
// Utf8 that actually matches, and never walks the constant pool unless a
// native byte scan proves a wanted pattern exists somewhere in the class:
//
//   1. Prefilter: `Buffer.includes(pattern)` (native memmem-class scan) over
//      the inflated bytes for each still-wanted family. Most classes match
//      nothing and cost a few native scans over ~KBs.
//   2. Verify: walk the constant pool *structure only* (no decoding) and test
//      each Utf8 byte-range against the proven-present families. This step is
//      what makes the result exact: only genuine Utf8 constants can hit, in
//      constant-pool order, so the first-hit example string is identical to
//      the legacy decoded-scan result. Patterns are ASCII and modified-UTF8
//      stores ASCII bytes verbatim, so byte `includes` == decoded `includes`
//      for every pattern in FAMILIES; the appended Class refs of the legacy
//      scan are duplicates of Utf8 entries, so they cannot add hits.
// ---------------------------------------------------------------------------

const FAM_PATS_BUF = FAMILIES.map((f) => ({ id: f.id, pats: f.patterns.map((p) => Buffer.from(p, "ascii")) }));

function toBuffer(bytes: Uint8Array): Buffer {
  return Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

/** CP-scoped scan: exact legacy-equivalent hits for `want` families, no string decoding unless a Utf8 matches. */
export function scanClassFamilies(bytes: Uint8Array, want: ReadonlySet<string>): Map<string, string> {
  const hits = new Map<string, string>();
  if (want.size === 0 || bytes.length < 10 || bytes[0] !== 0xca || bytes[1] !== 0xfe || bytes[2] !== 0xba || bytes[3] !== 0xbe) return hits;
  const buf = toBuffer(bytes);
  // Prefilter: which wanted families occur anywhere in the inflated class?
  const present = FAM_PATS_BUF.filter((f) => want.has(f.id) && f.pats.some((p) => buf.includes(p)));
  if (present.length === 0) return hits;
  const live = new Set(present.map((f) => f.id));
  const count = buf.readUInt16BE(8);
  let off = 10;
  let i = 1;
  while (i < count && off < buf.length) {
    const tag = buf[off++];
    if (tag === 1) {
      const len = buf.readUInt16BE(off); off += 2;
      const sub = buf.subarray(off, off + len); off += len;
      for (const fam of present) {
        if (!live.has(fam.id)) continue;
        for (const p of fam.pats) {
          if (sub.includes(p)) {
            hits.set(fam.id, UTF8_DECODER.decode(sub));
            live.delete(fam.id);
            break;
          }
        }
      }
      if (live.size === 0) break;
    } else if (tag === 7) off += 2;
    else if (tag === 15) off += 3;
    else if (tag === 16 || tag === 19 || tag === 20) off += 2;
    else if (tag === 3 || tag === 4 || tag === 9 || tag === 10 || tag === 11 || tag === 12 || tag === 17 || tag === 18) off += 4;
    else if (tag === 5 || tag === 6) { off += 8; i++; }
    else break;
    i++;
  }
  return hits;
}

interface ZipEntry { name: string; method: number; compSize: number; uncompSize: number; localOffset: number }

function findEocd(buf: Buffer): number {
  const start = Math.max(0, buf.length - 65557);
  for (let p = buf.length - 22; p >= start; p--) {
    if (buf.readUInt32LE(p) === 0x06054b50) return p;
  }
  return -1;
}

function centralEntries(buf: Buffer): ZipEntry[] {
  const eocd = findEocd(buf);
  if (eocd < 0) return [];
  const total = buf.readUInt16LE(eocd + 10);
  let off = buf.readUInt32LE(eocd + 16);
  const entries: ZipEntry[] = [];
  for (let n = 0; n < total && off + 46 <= buf.length; n++) {
    if (buf.readUInt32LE(off) !== 0x02014b50) break;
    const nameLen = buf.readUInt16LE(off + 28);
    const extraLen = buf.readUInt16LE(off + 30);
    const commentLen = buf.readUInt16LE(off + 32);
    entries.push({
      name: buf.toString("utf8", off + 46, off + 46 + nameLen),
      method: buf.readUInt16LE(off + 10),
      compSize: buf.readUInt32LE(off + 20),
      uncompSize: buf.readUInt32LE(off + 24),
      localOffset: buf.readUInt32LE(off + 42),
    });
    off += 46 + nameLen + extraLen + commentLen;
  }
  return entries;
}

function zipClassEntries(buf: Buffer): ZipEntry[] {
  return centralEntries(buf).filter((e) => e.name.endsWith(".class"));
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

// ---------------------------------------------------------------------------
// Central-directory index scan (no inflate): blockstate/model/recipe/asset
// census for startup Stage C. `readJarIndex` reads only the tail + central
// directory ranges of the file, never the whole jar.
// ---------------------------------------------------------------------------

export interface JarIndex {
  entries: number;
  classes: number;
  blockstates: number;
  models: number;
  recipes: number;
  assets: number;
  dataJson: number;
  metadata: number;
  uncompressedBytes: number;
}

export function scanJarIndex(buf: Buffer): JarIndex {
  const idx: JarIndex = { entries: 0, classes: 0, blockstates: 0, models: 0, recipes: 0, assets: 0, dataJson: 0, metadata: 0, uncompressedBytes: 0 };
  for (const e of centralEntries(buf)) {
    idx.entries++;
    idx.uncompressedBytes += e.uncompSize;
    const n = e.name;
    if (n.endsWith(".class")) idx.classes++;
    else if (n.includes("/blockstates/") && n.endsWith(".json")) idx.blockstates++;
    else if (n.includes("/models/") && n.endsWith(".json")) idx.models++;
    else if ((n.includes("/recipe/") || n.includes("/recipes/")) && n.endsWith(".json")) idx.recipes++;
    else if (n.startsWith("assets/")) idx.assets++;
    else if (n.startsWith("data/") && n.endsWith(".json")) idx.dataJson++;
    else if (n === "META-INF/neoforge.mods.toml" || n === "META-INF/mods.toml" || n.endsWith("mixins.json") || n.endsWith(".mixins.json")) idx.metadata++;
  }
  return idx;
}

/** Index one jar by reading only its EOCD tail + central directory (`bytesIn` = physical bytes read). */
export function readJarIndex(filePath: string): { index: JarIndex; bytesIn: number } {
  const fd = openSync(filePath, "r");
  try {
    const size = statSync(filePath).size;
    const tailLen = Math.min(size, 65557);
    const tail = Buffer.alloc(tailLen);
    readSync(fd, tail, 0, tailLen, size - tailLen);
    const eocd = findEocd(tail);
    if (eocd < 0) return { index: scanJarIndex(Buffer.alloc(0)), bytesIn: tailLen };
    const cdSize = tail.readUInt32LE(eocd + 12);
    const cdOffset = tail.readUInt32LE(eocd + 16);
    const cd = Buffer.alloc(cdSize);
    readSync(fd, cd, 0, cdSize, cdOffset);
    // Re-wrap: scanJarIndex expects EOCD after the CD; rebuild a minimal frame.
    const frame = Buffer.alloc(cdSize + 22);
    cd.copy(frame, 0);
    const eo = cdSize;
    frame.writeUInt32LE(0x06054b50, eo);
    frame.writeUInt16LE(tail.readUInt16LE(eocd + 10), eo + 10);
    frame.writeUInt32LE(cdSize, eo + 12);
    frame.writeUInt32LE(0, eo + 16);
    return { index: scanJarIndex(frame), bytesIn: tailLen + cdSize };
  } finally {
    closeSync(fd);
  }
}

export interface CensusFamily { family: string; mods: number; example: string }
export interface CensusResult {
  dir: string;
  jars: number;
  classes: number;
  elapsedMs: number;
  families: CensusFamily[];
  cacheHits?: number;
  cacheMisses?: number;
  /** Per-jar detail (async census only), keyed by jar basename. */
  perJar?: Record<string, JarCensusHit>;
}

export interface JarCensusHit { classes: number; hits: [string, string][] }

/** Census one in-memory jar buffer with the targeted scan. Stops inflating once every family is proven. */
export function censusJarBuffer(buf: Buffer): JarCensusHit {
  const jarHits = new Map<string, string>();
  const want = new Set(FAMILIES.map((f) => f.id));
  let classes = 0;
  for (const e of zipClassEntries(buf)) {
    if (want.size === 0) break;
    const cls = inflateEntry(buf, e);
    if (!cls) continue;
    classes++;
    for (const [fam, ref] of scanClassFamilies(cls, want)) {
      jarHits.set(fam, ref);
      want.delete(fam);
    }
  }
  return { classes, hits: [...jarHits.entries()] };
}

export function listJarFiles(dir: string): string[] {
  return readdirSync(dir).filter((f) => f.toLowerCase().endsWith(".jar")).sort();
}

function mergeResults(dir: string, jarNames: string[], perJar: Map<string, JarCensusHit>, started: number, extra?: Partial<CensusResult>): CensusResult {
  const counts = new Map<string, number>();
  const examples = new Map<string, string>();
  let classes = 0;
  for (const jar of jarNames) {
    const hit = perJar.get(jar);
    if (!hit) continue;
    classes += hit.classes;
    for (const [fam, ref] of hit.hits) {
      counts.set(fam, (counts.get(fam) ?? 0) + 1);
      if (!examples.has(fam)) examples.set(fam, `${jar} -> ${ref}`);
    }
  }
  const families = [...counts.entries()]
    .map(([family, mods]) => ({ family, mods, example: examples.get(family) ?? "" }))
    .sort((a, b) => b.mods - a.mods || a.family.localeCompare(b.family));
  return { dir, jars: jarNames.length, classes, elapsedMs: Math.round(performance.now() - started), families, ...extra };
}

/** Serial census (sync API kept for existing callers/tests; same targeted scan, one thread). */
export function censusDir(dir: string): CensusResult {
  const started = performance.now();
  const jars = listJarFiles(dir);
  const perJar = new Map<string, JarCensusHit>();
  for (const jar of jars) perJar.set(jar, censusJarBuffer(readFileSync(path.join(dir, jar))));
  return mergeResults(dir, jars, perJar, started);
}

// ---------------------------------------------------------------------------
// Bounded worker-pool census: jars are bin-packed by size across at most
// `concurrency` workers (default min(8, cores)); each worker runs the exact
// same targeted scan over its shard. A content-addressed cache keyed by the
// Stage-A SHA-256 lets warm runs skip inflate+scan entirely for known jars.
// ---------------------------------------------------------------------------

export interface CensusCacheEntry { classes: number; hits: [string, string][] }

export interface CensusAsyncOptions {
  concurrency?: number;
  jars?: string[];
  /** jar basename -> sha256 (from Stage A); required when `cache` is given. */
  hashes?: ReadonlyMap<string, string>;
  /** sha256 -> cached per-jar result. Misses are written back into this map. */
  cache?: Map<string, CensusCacheEntry>;
}

interface WorkerJarResult { jar: string; classes: number; hits: [string, string][] }

function runWorkerShard(absJars: string[]): Promise<WorkerJarResult[]> {
  return new Promise((resolve, reject) => {
    const worker = new Worker(new URL(import.meta.url));
    const timer = setTimeout(() => { worker.terminate(); reject(new Error("jar-census worker timeout")); }, 600_000);
    worker.on("message", (res: WorkerJarResult[]) => { clearTimeout(timer); worker.terminate(); resolve(res); });
    worker.on("error", (err) => { clearTimeout(timer); worker.terminate(); reject(err); });
    worker.on("exit", (code) => { if (code !== 0) { clearTimeout(timer); reject(new Error(`jar-census worker exit ${code}`)); } });
    worker.postMessage(absJars);
  });
}

export async function censusDirAsync(dir: string, opts: CensusAsyncOptions = {}): Promise<CensusResult> {
  const started = performance.now();
  const jars = opts.jars ?? listJarFiles(dir);
  const perJar = new Map<string, JarCensusHit>();
  const misses: string[] = [];
  let cacheHits = 0;
  for (const jar of jars) {
    const sha = opts.cache && opts.hashes ? opts.hashes.get(jar) : undefined;
    const cached = sha ? opts.cache!.get(sha) : undefined;
    if (cached) {
      perJar.set(jar, { classes: cached.classes, hits: cached.hits });
      cacheHits++;
    } else {
      misses.push(jar);
    }
  }
  if (misses.length > 0) {
    const concurrency = opts.concurrency ?? Math.min(8, Math.max(1, availableParallelism()));
    let results: WorkerJarResult[] | undefined;
    if (concurrency > 1 && misses.length > 1) {
      try {
        // Bin-pack jars by size so shards finish together (greedy LPT).
        const sized = misses
          .map((jar) => ({ jar, size: statSync(path.join(dir, jar)).size }))
          .sort((a, b) => b.size - a.size);
        const bins: { total: number; jars: string[] }[] = Array.from({ length: Math.min(concurrency, misses.length) }, () => ({ total: 0, jars: [] }));
        for (const s of sized) {
          const bin = bins.reduce((m, b) => (b.total < m.total ? b : m));
          bin.jars.push(s.jar);
          bin.total += s.size;
        }
        const shards = await Promise.all(bins.filter((b) => b.jars.length > 0).map((b) => runWorkerShard(b.jars.map((j) => path.join(dir, j)))));
        results = shards.flat();
      } catch {
        results = undefined; // fall through to the serial path below
      }
    }
    if (!results) results = misses.map((jar) => ({ jar, ...censusJarBuffer(readFileSync(path.join(dir, jar))) }));
    for (const r of results) {
      perJar.set(r.jar, { classes: r.classes, hits: r.hits });
      const sha = opts.cache && opts.hashes ? opts.hashes.get(r.jar) : undefined;
      if (sha) opts.cache!.set(sha, { classes: r.classes, hits: r.hits });
    }
  }
  return mergeResults(dir, jars, perJar, started, { cacheHits, cacheMisses: misses.length, perJar: Object.fromEntries(perJar) });
}

// Worker entry: this module is re-loaded inside each pool worker.
if (!isMainThread) {
  parentPort?.on("message", (absJars: string[]) => {
    const out: WorkerJarResult[] = [];
    for (const abs of absJars) {
      const hit = censusJarBuffer(readFileSync(abs));
      out.push({ jar: path.basename(abs), classes: hit.classes, hits: hit.hits });
    }
    parentPort?.postMessage(out);
  });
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
  censusDirAsync(path.resolve(dir)).then((result) => {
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
  }, (err) => {
    console.error(`jar-census failed: ${err instanceof Error ? err.message : String(err)}`);
    process.exit(1);
  });
}

if (import.meta.main) main();
