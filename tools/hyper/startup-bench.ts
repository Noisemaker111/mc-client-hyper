#!/usr/bin/env bun
/** Startup bench: real cold/warm Stage A/B/C timings on Tier-1/Tier-2/full ATM10 jars, JSONL in `.tmp/startup-bench.jsonl` (`--json` <=2KB stdout). */

import { createHash } from "node:crypto";
import { appendFileSync, existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { readFile as readFileAsync } from "node:fs/promises";
import { availableParallelism, homedir } from "node:os";
import path from "node:path";
import {
  FAMILIES,
  censusDirAsync,
  listJarFiles,
  readJarIndex,
  type CensusCacheEntry,
  type JarIndex,
} from "./jar-census.ts";

const ROOT = path.resolve(import.meta.dir, "../..");
const TMP = path.join(ROOT, ".tmp");
const JSONL = path.join(TMP, "startup-bench.jsonl");
const CACHE_FILE = path.join(TMP, "startup-bench-cache.json");
const DEFAULT_ATM10_MODS = path.join(homedir(), "curseforge", "minecraft", "Instances", "All the Mods 10 - ATM10", "mods");

/** Tier-1: the three-jar smoke slice (elevatorid/pipez/torchmaster, per tier2-slice.json notes). */
export const TIER1_SUBSTRINGS = ["elevatorid", "pipez", "torchmaster"];

export interface BenchRecord {
  run: number;
  inv: number;
  stage: string;
  parent: string;
  ms: number;
  bytes_in: number;
  bytes_out: number;
  items: number;
  cpu_s: number;
  peak_mb: number;
}

export interface BenchOptions {
  modsDir: string;
  jars: string[];
  runs: number;
  concurrency?: number;
  /** Test seam: redirect all bench outputs (cache + JSONL) away from the repo `.tmp/`. */
  outDir?: string;
  appendJsonl?: boolean;
}

interface BenchCache {
  hashes: Record<string, { sha256: string; bytes: number }>; // key: `${size}|${mtimeMs}`
  census: Record<string, CensusCacheEntry>; // key: sha256
  index: Record<string, JarIndex>; // key: sha256
}

function emptyCache(): BenchCache {
  return { hashes: {}, census: {}, index: {} };
}

export function loadCache(file: string): BenchCache {
  try {
    const raw = JSON.parse(readFileSync(file, "utf8")) as Partial<BenchCache>;
    return { hashes: raw.hashes ?? {}, census: raw.census ?? {}, index: raw.index ?? {} };
  } catch {
    return emptyCache();
  }
}

export function saveCache(file: string, cache: BenchCache): void {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, JSON.stringify(cache));
}

/** Resolve a tier to concrete jar basenames inside `modsDir` (read-only). */
export function resolveTierJars(tier: string, modsDir: string, tier2SliceFile?: string): string[] {
  const all = existsSync(modsDir) ? listJarFiles(modsDir) : [];
  if (tier === "atm10" || tier === "custom") return all;
  if (tier === "1") {
    return all.filter((j) => TIER1_SUBSTRINGS.some((s) => j.toLowerCase().includes(s)));
  }
  if (tier === "2") {
    const sliceFile = tier2SliceFile ?? path.join(import.meta.dir, "tier2-slice.json");
    const slice = JSON.parse(readFileSync(sliceFile, "utf8")) as { jars: { file: string }[] };
    const wanted = new Set(slice.jars.map((j) => j.file));
    return all.filter((j) => wanted.has(j));
  }
  throw new Error(`unknown tier "${tier}" (use 1, 2 or atm10)`);
}

function stageTimer() {
  const wall0 = performance.now();
  const cpu0 = process.cpuUsage();
  return {
    done(bytesIn: number, bytesOut: number, items: number) {
      const cpu = process.cpuUsage(cpu0);
      return {
        ms: Math.round(performance.now() - wall0),
        cpu_s: Number(((cpu.user + cpu.system) / 1e6).toFixed(3)),
        peak_mb: Number((process.memoryUsage().rss / 1048576).toFixed(1)),
        bytes_in: bytesIn,
        bytes_out: bytesOut,
        items,
      };
    },
  };
}

/** Run `fn` over items with a bounded in-process pool (async file IO overlaps; hashing/inflate are native). */
async function pool<T, R>(items: T[], concurrency: number, fn: (item: T) => Promise<R>): Promise<R[]> {
  const out: R[] = new Array(items.length);
  let next = 0;
  const workers = Array.from({ length: Math.max(1, Math.min(concurrency, items.length || 1)) }, async () => {
    for (;;) {
      const i = next++;
      if (i >= items.length) return;
      out[i] = await fn(items[i]!);
    }
  });
  await Promise.all(workers);
  return out;
}

export interface HashResult {
  shaByJar: Map<string, string>;
  totalBytes: number;
  metaHits: number;
}

/** Stage A cold: read every jar and SHA-256 it (bounded async pool). Populates the stat-keyed hash cache. */
export async function hashCold(modsDir: string, jars: string[], cache: BenchCache, concurrency: number): Promise<HashResult> {
  const shaByJar = new Map<string, string>();
  let totalBytes = 0;
  const results = await pool(jars, concurrency, async (jar) => {
    const abs = path.join(modsDir, jar);
    const buf = await readFileAsync(abs);
    const sha = createHash("sha256").update(buf).digest("hex");
    return { jar, sha, bytes: buf.length, mtimeMs: statSync(abs).mtimeMs };
  });
  for (const r of results) {
    shaByJar.set(r.jar, r.sha);
    totalBytes += r.bytes;
    cache.hashes[`${r.bytes}|${r.mtimeMs}`] = { sha256: r.sha, bytes: r.bytes };
  }
  return { shaByJar, totalBytes, metaHits: 0 };
}

/** Stage A warm: stat-only cache lookup (`size|mtimeMs` -> sha256). Reads zero jar bytes. */
export function hashWarm(modsDir: string, jars: string[], cache: BenchCache): HashResult {
  const shaByJar = new Map<string, string>();
  let totalBytes = 0;
  let metaHits = 0;
  for (const jar of jars) {
    const st = statSync(path.join(modsDir, jar));
    totalBytes += st.size;
    const hit = cache.hashes[`${st.size}|${st.mtimeMs}`];
    if (hit) {
      shaByJar.set(jar, hit.sha256);
      metaHits++;
    }
  }
  return { shaByJar, totalBytes, metaHits };
}

/** Stage C cold: central-directory-only index per jar (tail+CD range reads, no whole-jar read, no inflate). */
export function indexCold(modsDir: string, jars: string[], shaByJar: Map<string, string>, cache: BenchCache): { total: JarIndex; bytesIn: number } {
  const total: JarIndex = { entries: 0, classes: 0, blockstates: 0, models: 0, recipes: 0, assets: 0, dataJson: 0, metadata: 0, uncompressedBytes: 0 };
  let bytesIn = 0;
  for (const jar of jars) {
    const { index, bytesIn: n } = readJarIndex(path.join(modsDir, jar));
    bytesIn += n;
    const sha = shaByJar.get(jar);
    if (sha) cache.index[sha] = index;
    for (const k of Object.keys(total) as (keyof JarIndex)[]) total[k] += index[k];
  }
  return { total, bytesIn };
}

/** Stage C warm: content-addressed index cache; reads zero jar bytes on hits. */
export function indexWarm(jars: string[], shaByJar: Map<string, string>, cache: BenchCache): { total: JarIndex; hits: number; misses: number } {
  const total: JarIndex = { entries: 0, classes: 0, blockstates: 0, models: 0, recipes: 0, assets: 0, dataJson: 0, metadata: 0, uncompressedBytes: 0 };
  let hits = 0;
  let misses = 0;
  for (const jar of jars) {
    const sha = shaByJar.get(jar);
    const hit = sha ? cache.index[sha] : undefined;
    if (!hit) {
      misses++;
      continue;
    }
    hits++;
    for (const k of Object.keys(total) as (keyof JarIndex)[]) total[k] += hit[k];
  }
  return { total, hits, misses };
}

function censusCacheMap(cache: BenchCache): Map<string, CensusCacheEntry> {
  return new Map(Object.entries(cache.census));
}

function storeCensusCache(cache: BenchCache, map: Map<string, CensusCacheEntry>): void {
  cache.census = Object.fromEntries(map);
}

/** Previous invocation number from the existing JSONL (the diff baseline). */
export function previousInvocations(file: string): { inv: number; byStage: Map<string, number> } {
  const byStage = new Map<string, number>();
  if (!existsSync(file)) return { inv: 0, byStage };
  let maxInv = 0;
  const sums = new Map<number, Map<string, { ms: number; n: number }>>();
  for (const line of readFileSync(file, "utf8").split(/\r?\n/)) {
    if (!line.trim()) continue;
    try {
      const r = JSON.parse(line) as BenchRecord;
      if (typeof r.inv !== "number" || typeof r.ms !== "number" || typeof r.stage !== "string") continue;
      maxInv = Math.max(maxInv, r.inv);
      const m = sums.get(r.inv) ?? new Map();
      const cur = m.get(r.stage) ?? { ms: 0, n: 0 };
      cur.ms += r.ms;
      cur.n++;
      m.set(r.stage, cur);
      sums.set(r.inv, m);
    } catch { /* skip torn last line */ }
  }
  if (maxInv < 1) return { inv: maxInv, byStage };
  // Diff baseline is the most recent completed invocation.
  const prev = sums.get(maxInv);
  if (prev) for (const [stage, v] of prev) byStage.set(stage, Math.round(v.ms / v.n));
  return { inv: maxInv, byStage };
}

/** Run the full bench: per run, cold then warm for Stages A/B/C. Returns every record (also appended to JSONL unless disabled). */
export async function runBench(opts: BenchOptions): Promise<{ records: BenchRecord[]; inv: number; prevByStage: Map<string, number>; families: { family: string; mods: number }[] }> {
  const outDir = opts.outDir ?? TMP;
  mkdirSync(outDir, { recursive: true });
  const jsonlFile = path.join(outDir, "startup-bench.jsonl");
  const cacheFile = path.join(outDir, "startup-bench-cache.json");
  const prev = opts.appendJsonl === false ? { inv: 0, byStage: new Map<string, number>() } : previousInvocations(jsonlFile);
  const inv = prev.inv + 1;
  const cache = loadCache(cacheFile);
  const concurrency = opts.concurrency ?? Math.min(8, Math.max(1, availableParallelism()));
  const records: BenchRecord[] = [];
  let families: { family: string; mods: number }[] = [];

  const emit = (run: number, stage: string, s: ReturnType<ReturnType<typeof stageTimer>["done"]>) => {
    const rec: BenchRecord = { run, inv, stage, parent: "startup", ...s };
    records.push(rec);
    if (opts.appendJsonl !== false) appendFileSync(jsonlFile, JSON.stringify(rec) + "\n");
    return rec;
  };

  for (let run = 1; run <= opts.runs; run++) {
    // Stage A cold: discovery stats already in hand; hash every jar.
    let t = stageTimer();
    const coldHash = await hashCold(opts.modsDir, opts.jars, cache, concurrency);
    emit(run, "A_hash_cold", t.done(coldHash.totalBytes, 0, opts.jars.length));

    // Stage A warm: stat-only.
    t = stageTimer();
    const warmHash = hashWarm(opts.modsDir, opts.jars, cache);
    emit(run, "A_hash_warm", t.done(0, 0, opts.jars.length));

    // Stage B cold: full census (targeted scan + worker pool), no census cache.
    t = stageTimer();
    const coldCensus = await censusDirAsync(opts.modsDir, { concurrency, jars: opts.jars });
    families = coldCensus.families.map((f) => ({ family: f.family, mods: f.mods }));
    const censusMap = censusCacheMap(cache);
    // Cold populates the content cache (bypassing it on read); warm is then cache-only.
    if (coldCensus.perJar) {
      for (const [jar, hit] of Object.entries(coldCensus.perJar)) {
        const sha = coldHash.shaByJar.get(jar);
        if (sha) censusMap.set(sha, { classes: hit.classes, hits: hit.hits });
      }
    }
    emit(run, "B_census_cold", t.done(coldHash.totalBytes, 0, coldCensus.classes));

    // Stage B warm: same census through the content-addressed cache populated by
    // the first cold pass (misses only on the very first warm pass).
    t = stageTimer();
    const warmCensus = await censusDirAsync(opts.modsDir, {
      concurrency,
      jars: opts.jars,
      hashes: coldHash.shaByJar,
      cache: censusMap,
    });
    storeCensusCache(cache, censusMap);
    emit(run, "B_census_warm", t.done(0, 0, warmCensus.classes));

    // Stage C cold: CD-only index scan (tail-range reads).
    t = stageTimer();
    const coldIdx = indexCold(opts.modsDir, opts.jars, coldHash.shaByJar, cache);
    emit(run, "C_index_cold", t.done(coldIdx.bytesIn, 0, coldIdx.total.entries));

    // Stage C warm: cache-only.
    t = stageTimer();
    const warmIdx = indexWarm(opts.jars, warmHash.shaByJar, cache);
    emit(run, "C_index_warm", t.done(0, 0, warmIdx.total.entries));

    saveCache(cacheFile, cache);
  }
  return { records, inv, prevByStage: prev.byStage, families };
}

export function summarize(records: BenchRecord[], runs: number): { stage: string; meanMs: number; totalMs: number }[] {
  const byStage = new Map<string, { ms: number; n: number }>();
  for (const r of records) {
    const cur = byStage.get(r.stage) ?? { ms: 0, n: 0 };
    cur.ms += r.ms;
    cur.n++;
    byStage.set(r.stage, cur);
  }
  const order = ["A_hash_cold", "A_hash_warm", "B_census_cold", "B_census_warm", "C_index_cold", "C_index_warm"];
  return order.filter((s) => byStage.has(s)).map((stage) => {
    const v = byStage.get(stage)!;
    return { stage, meanMs: Math.round(v.ms / v.n), totalMs: v.ms };
  });
}

function parseArgs(argv: string[]) {
  const opt = (name: string, dflt: string) => {
    const i = argv.indexOf(name);
    return i >= 0 && argv[i + 1] ? argv[i + 1]! : dflt;
  };
  return {
    mods: opt("--mods", process.env.ATM10_MODS ?? DEFAULT_ATM10_MODS),
    tier: opt("--tier", "atm10"),
    runs: Math.max(1, Number(opt("--runs", "2")) || 2),
    json: argv.includes("--json"),
  };
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (!existsSync(args.mods) || !statSync(args.mods).isDirectory()) {
    console.error(`startup-bench: mods dir not found: ${args.mods} (pass --mods <dir>)`);
    process.exit(2);
  }
  const jars = resolveTierJars(args.tier, args.mods);
  if (jars.length === 0) {
    console.error(`startup-bench: no jars resolved for tier ${args.tier} in ${args.mods}`);
    process.exit(2);
  }
  const { records, inv, prevByStage, families } = await runBench({ modsDir: args.mods, jars, runs: args.runs });
  const summary = summarize(records, args.runs);
  const totalColdMs = summary.filter((s) => s.stage.endsWith("_cold")).reduce((a, s) => a + s.meanMs, 0);
  const totalWarmMs = summary.filter((s) => s.stage.endsWith("_warm")).reduce((a, s) => a + s.meanMs, 0);
  const diff: Record<string, number> = {};
  for (const s of summary) {
    const prevMs = prevByStage.get(s.stage);
    if (prevMs !== undefined) diff[s.stage] = s.meanMs - prevMs;
  }
  if (args.json) {
    console.log(JSON.stringify({
      inv,
      tier: args.tier,
      jars: jars.length,
      runs: args.runs,
      stages: summary.map((s) => ({ stage: s.stage, meanMs: s.meanMs })),
      totalColdMs,
      totalWarmMs,
      diffVsPrevInv: diff,
      topFamilies: families.slice(0, 3),
      jsonl: ".tmp/startup-bench.jsonl",
    }));
  } else {
    console.log(`startup-bench tier=${args.tier} jars=${jars.length} runs=${args.runs} inv=${inv}`);
    for (const s of summary) {
      const d = diff[s.stage];
      console.log(`  ${s.stage.padEnd(16)} mean ${String(s.meanMs).padStart(7)} ms${d === undefined ? "" : `  (vs prev inv ${d >= 0 ? "+" : ""}${d} ms)`}`);
    }
    console.log(`  cold total ${totalColdMs} ms | warm total ${totalWarmMs} ms | families tracked ${FAMILIES.length}`);
    console.log(`  JSONL: .tmp/startup-bench.jsonl`);
  }
}

if (import.meta.main) {
  main().catch((err) => {
    console.error(`startup-bench failed: ${err instanceof Error ? err.message : String(err)}`);
    process.exit(1);
  });
}
