import { afterEach, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { deflateRawSync } from "node:zlib";
import {
  censusJarBuffer,
  familiesForRefs,
  parseClassRefs,
  readZipClasses,
} from "./jar-census.ts";
import {
  hashCold,
  hashWarm,
  indexCold,
  indexWarm,
  loadCache,
  previousInvocations,
  resolveTierJars,
  runBench,
  summarize,
  type BenchCache,
} from "./startup-bench.ts";

const tmpRoots: string[] = [];
function tempDir(): string {
  const d = mkdtempSync(path.join(tmpdir(), "startup-bench-test-"));
  tmpRoots.push(d);
  return d;
}
afterEach(() => {
  for (const d of tmpRoots.splice(0)) rmSync(d, { recursive: true, force: true });
});

/** Minimal valid .class: CP = [Utf8 screen, Class->screen, Utf8 payload, ...given]. */
function fakeClass(extraUtf8: string[] = [], tail: Uint8Array = new Uint8Array()): Uint8Array {
  const bytes: number[] = [0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 21];
  const u2 = (n: number) => bytes.push((n >> 8) & 0xff, n & 0xff);
  const utf8 = (s: string) => { bytes.push(1); u2(s.length); for (const c of s) bytes.push(c.charCodeAt(0) & 0x7f); };
  const strings = ["net/minecraft/client/gui/screens/Screen", "net/minecraft/network/protocol/common/custom/CustomPacketPayload", ...extraUtf8];
  u2(1 + strings.length * 2); // cp count (Utf8 + Class per string, + terminator slot slack)
  strings.forEach((s, i) => {
    utf8(s); // index 2i+1
    bytes.push(7); u2(2 * i + 1); // Class -> utf8
  });
  u2(0); u2(0); u2(0); u2(0);
  return new Uint8Array([...bytes, ...tail]);
}

interface ZipEntrySpec { name: string; data: Uint8Array; method?: number }

/** Build a real single/multi-entry ZIP buffer (local headers + CD + EOCD). */
function makeZip(entries: ZipEntrySpec[]): Buffer {
  const parts: Buffer[] = [];
  const cdParts: Buffer[] = [];
  let offset = 0;
  for (const e of entries) {
    const name = Buffer.from(e.name, "utf8");
    const method = e.method ?? 8;
    const comp = method === 8 ? deflateRawSync(e.data) : Buffer.from(e.data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(method, 8);
    local.writeUInt32LE(comp.length, 18);
    local.writeUInt32LE(e.data.length, 22);
    local.writeUInt16LE(name.length, 26);
    parts.push(local, name, comp);
    const cd = Buffer.alloc(46);
    cd.writeUInt32LE(0x02014b50, 0);
    cd.writeUInt16LE(method, 10);
    cd.writeUInt32LE(comp.length, 20);
    cd.writeUInt32LE(e.data.length, 24);
    cd.writeUInt16LE(name.length, 28);
    cd.writeUInt32LE(offset, 42);
    cdParts.push(cd, name);
    offset += local.length + name.length + comp.length;
  }
  const cdSize = cdParts.reduce((a, b) => a + b.length, 0);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cdSize, 12);
  eocd.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, ...cdParts, eocd]);
}

function writeJar(dir: string, name: string, entries: ZipEntrySpec[]): string {
  const p = path.join(dir, name);
  writeFileSync(p, makeZip(entries));
  return p;
}

function emptyCache(): BenchCache {
  return { hashes: {}, census: {}, index: {} };
}

function legacyCensusCounts(buf: Buffer): Map<string, number> {
  const hits = new Map<string, string>();
  for (const cls of readZipClasses(buf)) {
    for (const [fam, ref] of familiesForRefs(parseClassRefs(cls))) {
      if (!hits.has(fam)) hits.set(fam, ref);
    }
  }
  return hits;
}

describe("startup-bench", () => {
  test("resolveTierJars: atm10 lists all, tier1 picks the 3-jar slice, tier2 uses the slice file", () => {
    const dir = tempDir();
    writeJar(dir, "elevatorid-neoforge-1.jar", [{ name: "a/A.class", data: fakeClass() }]);
    writeJar(dir, "pipez-neoforge-1.jar", [{ name: "a/A.class", data: fakeClass() }]);
    writeJar(dir, "torchmaster-neoforge-1.jar", [{ name: "a/A.class", data: fakeClass() }]);
    writeJar(dir, "waystones-neoforge-1.jar", [{ name: "a/A.class", data: fakeClass() }]);
    writeFileSync(path.join(dir, "notes.txt"), "not a jar");
    expect(resolveTierJars("atm10", dir)).toEqual([
      "elevatorid-neoforge-1.jar",
      "pipez-neoforge-1.jar",
      "torchmaster-neoforge-1.jar",
      "waystones-neoforge-1.jar",
    ]);
    expect(resolveTierJars("1", dir)).toEqual([
      "elevatorid-neoforge-1.jar",
      "pipez-neoforge-1.jar",
      "torchmaster-neoforge-1.jar",
    ]);
    const slice = path.join(dir, "tier2-slice.json");
    writeFileSync(slice, JSON.stringify({ jars: [{ file: "waystones-neoforge-1.jar" }, { file: "missing.jar" }] }));
    expect(resolveTierJars("2", dir, slice)).toEqual(["waystones-neoforge-1.jar"]);
    expect(() => resolveTierJars("9", dir)).toThrow("unknown tier");
  });

  test("hashCold/hashWarm parity and index cold/warm parity", async () => {
    const dir = tempDir();
    writeJar(dir, "a.jar", [
      { name: "com/example/A.class", data: fakeClass() },
      { name: "assets/example/blockstates/stone.json", data: Buffer.from("{}") },
      { name: "assets/example/models/block/stone.json", data: Buffer.from("{}") },
      { name: "data/example/recipes/stone.json", data: Buffer.from("{}") },
      { name: "META-INF/neoforge.mods.toml", data: Buffer.from("x") },
    ]);
    writeJar(dir, "b.jar", [{ name: "com/example/B.class", data: fakeClass(["software/bernie/geckolib/animation/Animation"]) }]);
    const cache = emptyCache();
    const cold = await hashCold(dir, ["a.jar", "b.jar"], cache, 2);
    expect(cold.shaByJar.get("a.jar")).toBe(createHash("sha256").update(readFileSync(path.join(dir, "a.jar"))).digest("hex"));
    const warm = hashWarm(dir, ["a.jar", "b.jar"], cache);
    expect(warm.metaHits).toBe(2);
    expect(warm.shaByJar).toEqual(cold.shaByJar);

    const coldIdx = indexCold(dir, ["a.jar", "b.jar"], cold.shaByJar, cache);
    expect(coldIdx.total).toMatchObject({ entries: 6, classes: 2, blockstates: 1, models: 1, recipes: 1, metadata: 1 });
    const warmIdx = indexWarm(["a.jar", "b.jar"], warm.shaByJar, cache);
    expect(warmIdx.misses).toBe(0);
    expect(warmIdx.total).toEqual(coldIdx.total);
  });

  test("fast census matches legacy decoded scan exactly, including bytecode-tail false-positive guard", () => {
    const tailPattern = new TextEncoder().encode("software/bernie/geckolib/evil");
    const buf = makeZip([
      { name: "x/A.class", data: fakeClass([], tailPattern) },
      { name: "x/B.class", data: fakeClass(["software/bernie/geckolib/animation/Animation"]) },
    ]);
    const fast = censusJarBuffer(buf);
    const fastHits = new Map(fast.hits);
    const legacyHits = legacyCensusCounts(buf);
    expect([...fastHits.keys()].sort()).toEqual([...legacyHits.keys()].sort());
    for (const [fam, ref] of legacyHits) expect(fastHits.get(fam)).toBe(ref);
    // The tail bytes alone (class A) must not produce a GeckoLib hit.
    const onlyTail = censusJarBuffer(makeZip([{ name: "x/A.class", data: fakeClass([], tailPattern) }]));
    expect(onlyTail.hits.some(([f]) => f === "GeckoLib/Animation")).toBe(false);
  });

  test("runBench: 6 stages per run, JSONL schema, and read-only pack invariance", async () => {
    const mods = tempDir();
    const out = tempDir();
    writeJar(mods, "elevatorid-x.jar", [
      { name: "com/example/A.class", data: fakeClass() },
      { name: "assets/e/blockstates/a.json", data: Buffer.from("{}") },
    ]);
    writeJar(mods, "pipez-x.jar", [{ name: "com/example/B.class", data: fakeClass(["net/minecraft/client/KeyMapping"]) }]);
    writeJar(mods, "torchmaster-x.jar", [{ name: "com/example/C.class", data: fakeClass(["org/spongepowered/asm/mixin/Mixin"]) }]);

    const snapshot = () => readdirSync(mods).sort().map((f) => ({
      file: f,
      sha: createHash("sha256").update(readFileSync(path.join(mods, f))).digest("hex"),
      bytes: statSync(path.join(mods, f)).size,
    }));
    const before = snapshot();

    const jars = resolveTierJars("1", mods);
    const { records } = await runBench({ modsDir: mods, jars, runs: 2, outDir: out, concurrency: 2 });
    expect(records.length).toBe(12);
    expect(records.map((r) => r.stage)).toEqual([
      "A_hash_cold", "A_hash_warm", "B_census_cold", "B_census_warm", "C_index_cold", "C_index_warm",
      "A_hash_cold", "A_hash_warm", "B_census_cold", "B_census_warm", "C_index_cold", "C_index_warm",
    ]);
    for (const r of records) {
      expect(typeof r.run).toBe("number");
      expect(typeof r.ms).toBe("number");
      expect(typeof r.bytes_in).toBe("number");
      expect(typeof r.bytes_out).toBe("number");
      expect(typeof r.items).toBe("number");
      expect(typeof r.cpu_s).toBe("number");
      expect(typeof r.peak_mb).toBe("number");
    }
    // Warm stages read no jar bytes.
    for (const r of records.filter((x) => x.stage.endsWith("_warm"))) expect(r.bytes_in).toBe(0);
    expect(summarize(records, 2).length).toBe(6);

    const jsonl = path.join(out, "startup-bench.jsonl");
    expect(existsSync(jsonl)).toBe(true);
    const lines = readFileSync(jsonl, "utf8").trim().split("\n");
    expect(lines.length).toBe(12);
    for (const line of lines) {
      const parsed = JSON.parse(line) as Record<string, unknown>;
      for (const k of ["run", "stage", "ms", "bytes_in", "bytes_out", "items", "cpu_s", "peak_mb"]) expect(k in parsed).toBe(true);
    }
    expect(existsSync(path.join(out, "startup-bench-cache.json"))).toBe(true);
    expect(loadCache(path.join(out, "startup-bench-cache.json")).census).toBeObject();

    // Pack invariance: the mods dir is byte-identical and gained no files.
    expect(snapshot()).toEqual(before);
    expect(readdirSync(mods).sort()).toEqual(before.map((s) => s.file));
  });

  test("previousInvocations diff baseline reads the prior invocation", async () => {
    const out = tempDir();
    const mods = tempDir();
    writeJar(mods, "a.jar", [{ name: "x/A.class", data: fakeClass() }]);
    const first = await runBench({ modsDir: mods, jars: ["a.jar"], runs: 1, outDir: out, concurrency: 1 });
    expect(first.inv).toBe(1);
    expect(first.prevByStage.size).toBe(0);
    const prev = previousInvocations(path.join(out, "startup-bench.jsonl"));
    expect(prev.inv).toBe(1);
    expect(prev.byStage.size).toBe(6); // the one completed invocation is the diff baseline
    const second = await runBench({ modsDir: mods, jars: ["a.jar"], runs: 1, outDir: out, concurrency: 1 });
    expect(second.inv).toBe(2);
    expect(second.prevByStage.get("A_hash_cold")).toBe(first.records.find((r) => r.stage === "A_hash_cold")!.ms);
    expect(second.prevByStage.get("B_census_cold")).toBe(first.records.find((r) => r.stage === "B_census_cold")!.ms);
  });
});
