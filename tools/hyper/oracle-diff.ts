#!/usr/bin/env bun
/** Oracle diff: compare local `horizon-mmt*` outputs against frozen NeoForge golden facts (`--registry|--models|--wire|--shims|--all`, `--tier 1|2`, `--json`, <=2KB stdout, full log in `.tmp/`). */

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";

export type Pillar = "registry" | "models" | "wire" | "shims";
export const ALL_PILLARS: Pillar[] = ["registry", "models", "wire", "shims"];

export interface Golden {
  blocks: Record<string, unknown>;
  items: Record<string, unknown>;
  wire: string[];
  shims: string[];
}

export interface LocalOutputs {
  registry?: { blocks: string[]; items: string[] };
  models?: string[];
  wire?: string[];
  shims?: string[];
}

export interface PillarResult {
  expected: number;
  divergences: number;
  first: string[];
}

function setDiff(expected: Iterable<string>, local: Iterable<string> | undefined, label: string, missingPrefix: string): string[] {
  const exp = new Set(expected);
  if (!local) return [...exp].sort().map((id) => `${missingPrefix} ${label}:${id} (no local output)`);
  const loc = new Set(local);
  const out: string[] = [];
  for (const id of exp) if (!loc.has(id)) out.push(`missing ${label}:${id}`);
  for (const id of loc) if (!exp.has(id)) out.push(`unexpected ${label}:${id}`);
  return out.sort();
}

/** Pure comparison core (unit-tested): exact divergence counts, first 8 kept for display by callers. */
export function comparePillars(golden: Golden, local: LocalOutputs, pillars: Pillar[]): Partial<Record<Pillar, PillarResult>> {
  const results: Partial<Record<Pillar, PillarResult>> = {};
  for (const p of pillars) {
    if (p === "registry") {
      const exp = [...Object.keys(golden.blocks).map((id) => `block:${id}`), ...Object.keys(golden.items).map((id) => `item:${id}`)];
      const loc = local.registry ? [...local.registry.blocks.map((id) => `block:${id}`), ...local.registry.items.map((id) => `item:${id}`)] : undefined;
      const divs = setDiff(exp, loc, "registry", "missing");
      results.registry = { expected: exp.length, divergences: divs.length, first: divs.slice(0, 8) };
    } else if (p === "models") {
      const exp = Object.keys(golden.blocks);
      const divs = setDiff(exp, local.models, "model", "missing");
      results.models = { expected: exp.length, divergences: divs.length, first: divs.slice(0, 8) };
    } else if (p === "wire") {
      const divs = setDiff(golden.wire, local.wire, "wire", "missing");
      results.wire = { expected: golden.wire.length, divergences: divs.length, first: divs.slice(0, 8) };
    } else {
      const divs = setDiff(golden.shims, local.shims, "shim", "missing");
      results.shims = { expected: golden.shims.length, divergences: divs.length, first: divs.slice(0, 8) };
    }
  }
  return results;
}

function readJsonArray(file: string, keys: string[]): unknown[] | undefined {
  if (!existsSync(file)) return undefined;
  try {
    const data = JSON.parse(readFileSync(file, "utf8"));
    if (Array.isArray(data)) return data;
    for (const k of keys) if (Array.isArray(data?.[k])) return data[k];
    return undefined;
  } catch { return undefined; }
}

function loadLocal(outDir: string): LocalOutputs {
  const local: LocalOutputs = {};
  const regBlocks = readJsonArray(path.join(outDir, "registry.json"), ["blocks"]);
  const regItems = readJsonArray(path.join(outDir, "registry.json"), ["items"]);
  if (regBlocks || regItems) {
    local.registry = {
      blocks: (regBlocks ?? []).filter((v): v is string => typeof v === "string"),
      items: (regItems ?? []).filter((v): v is string => typeof v === "string"),
    };
  }
  const models = readJsonArray(path.join(outDir, "models.json"), ["models", "entries"]);
  if (models) local.models = models.filter((v): v is string => typeof v === "string");
  const wire = readJsonArray(path.join(outDir, "wire.json"), ["entries"]);
  if (wire) local.wire = wire.filter((v): v is string => typeof v === "string");
  const shims = readJsonArray(path.join(outDir, "shims.json"), ["entries"]);
  if (shims) local.shims = shims.filter((v): v is string => typeof v === "string");
  return local;
}

function main() {
  const started = performance.now();
  const args = process.argv.slice(2);
  const ROOT = path.resolve(import.meta.dir, "../..");
  if (args.includes("--help") || args.includes("-h")) {
    console.log("usage: bun tools/hyper/oracle-diff.ts [--registry|--models|--wire|--shims|--all] [--tier 1|2] [--out <dir>] [--json]");
    process.exit(0);
  }
  const jsonMode = args.includes("--json");
  const tierIdx = args.indexOf("--tier");
  const tierRaw = tierIdx >= 0 ? args[tierIdx + 1] : "1";
  const tier = Number(tierRaw);
  if (tier !== 1 && tier !== 2) { console.error(`unsupported --tier ${tierRaw} (want 1 or 2)`); process.exit(2); }
  const outIdx = args.indexOf("--out");
  const outDir = outIdx >= 0 ? path.resolve(args[outIdx + 1] ?? "") : path.join(ROOT, ".tmp", "horizon-mmt-out");

  let pillars: Pillar[] = ALL_PILLARS;
  if (!args.includes("--all")) {
    const sel = ALL_PILLARS.filter((p) => args.includes(`--${p}`));
    if (sel.length > 0) pillars = sel;
  }

  const local = loadLocal(outDir);
  const missingOutputs = pillars.filter(p => local[p] === undefined);
  const results: Partial<Record<Pillar, PillarResult>> = {};
  {
    const goldenDir = path.join(ROOT, "fixtures", "golden", `tier${tier}`);
    const factsGz = path.join(goldenDir, "facts.json.gz");
    const factsRaw = existsSync(factsGz)
      ? new TextDecoder().decode(Bun.gunzipSync(readFileSync(factsGz)))
      : readFileSync(path.join(goldenDir, "facts.json"), "utf8");
    const facts = JSON.parse(factsRaw);
    const wireT = JSON.parse(readFileSync(path.join(goldenDir, "wire-transcript.json"), "utf8"));
    const shimT = JSON.parse(readFileSync(path.join(goldenDir, "shim-transcript.json"), "utf8"));
    const golden: Golden = { blocks: facts.blocks ?? {}, items: facts.items ?? {}, wire: wireT.entries ?? [], shims: shimT.entries ?? [] };
    Object.assign(results, comparePillars(golden, local, pillars.filter(p => local[p] !== undefined)));
  }

  const totalDivergences = Object.values(results).reduce((n, r) => n + (r?.divergences ?? 0), 0);
  const ok = missingOutputs.length === 0 && totalDivergences === 0;
  const elapsedMs = Math.round(performance.now() - started);
  const first: string[] = [];
  for (const p of pillars) { for (const d of results[p]?.first ?? []) if (first.length < 8) first.push(`${p}: ${d}`); }
  const summary: Record<string, { expected: number; divergences: number }> = {};
  for (const p of pillars) if (results[p]) summary[p] = { expected: results[p]!.expected, divergences: results[p]!.divergences };

  mkdirSync(path.join(ROOT, ".tmp"), { recursive: true });
  writeFileSync(path.join(ROOT, ".tmp", "oracle-diff.log"), JSON.stringify({ tier, ok, missingOutputs, elapsedMs, outDir, pillars: results, first }, null, 2));

  if (jsonMode) {
    console.log(JSON.stringify({ tier, ok, missingOutputs, elapsedMs, totalDivergences, pillars: summary, first }));
  } else {
    console.log(`oracle-diff tier=${tier} [${ok ? "GREEN" : "RED"}] missingOutputs=${missingOutputs.join(",") || "none"} divergences=${totalDivergences} ${elapsedMs}ms (full: .tmp/oracle-diff.log)`);
    for (const p of pillars) { const r = results[p]; if (r) console.log(`  ${p.padEnd(9)} expected=${r.expected} divergences=${r.divergences}`); }
    for (const d of first) console.log(`  ! ${d.length > 110 ? d.slice(0, 107) + "..." : d}`);
  }
  process.exit(ok ? 0 : 1);
}

if (import.meta.main) main();
