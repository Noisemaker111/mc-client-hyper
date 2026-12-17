#!/usr/bin/env bun
/** Shovel: workspace + layers.json ownership map — disjoint crate/file ownership and local deps (`--json`, <=2 KB stdout, <0.5s). */

import { existsSync, readFileSync } from "node:fs";
import { join, resolve, relative } from "node:path";

export const ROOT = resolve(import.meta.dir, "../..");
const MAX_STDOUT_BYTES = 2048;

export interface CrateEntry {
  crate: string;
  layer: string;
  dir: string;
  deps: string[];
}

export interface ShovelMap {
  crates: CrateEntry[];
  collisions: { dir: string; crates: string[] }[];
  missingLayers: string[];
}

/** Workspace member paths from a root Cargo.toml `[workspace] members = [...]` array. */
export function parseWorkspaceMembers(toml: string): string[] {
  const m = toml.match(/\[workspace\][\s\S]*?members\s*=\s*\[([\s\S]*?)\]/);
  if (!m) return [];
  return [...m[1]!.matchAll(/"([^"]+)"/g)].map((x) => x[1]!);
}

/** Package name from a crate Cargo.toml. */
export function parsePackageName(toml: string): string | null {
  const m = toml.match(/\[package\][\s\S]*?^name\s*=\s*"([^"]+)"/m);
  return m ? m[1]! : null;
}

/**
 * Dependency keys declared under [dependencies]/[build-dependencies]
 * (dev-dependencies excluded: shipped code may not reach them).
 */
export function parseDependencies(toml: string): string[] {
  const deps: string[] = [];
  let section = "";
  for (const raw of toml.split(/\r?\n/)) {
    const line = raw.trim();
    const sec = line.match(/^\[([^\]]+)\]/);
    if (sec) { section = sec[1]!.trim(); continue; }
    if (line.startsWith("#") || !line) continue;
    if (section === "dependencies" || section === "build-dependencies" || section === "target") {
      const m = line.match(/^([A-Za-z0-9_-]+)\s*(=|\.)/);
      if (m && !line.startsWith("[")) deps.push(m[1]!);
    }
  }
  return [...new Set(deps)];
}

/** Dirs claimed by more than one crate (case-insensitive on Windows). Nested member dirs are legal: the inner crate owns its subtree, the outer owns the rest. */
export function findCollisions(entries: { crate: string; dir: string }[]): { dir: string; crates: string[] }[] {
  const byDir = new Map<string, string[]>();
  for (const e of entries) {
    const key = e.dir.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    byDir.set(key, [...(byDir.get(key) ?? []), e.crate]);
  }
  const collisions: { dir: string; crates: string[] }[] = [];
  for (const [dir, crates] of [...byDir.entries()].sort()) {
    if (crates.length > 1) collisions.push({ dir, crates: [...crates].sort() });
  }
  return collisions;
}

export function buildShovelMap(root: string): ShovelMap {
  const rootToml = readFileSync(join(root, "Cargo.toml"), "utf8");
  const layers = JSON.parse(readFileSync(join(root, "tools", "layers.json"), "utf8")) as {
    crates: Record<string, string>;
    workspaces?: string[];
  };
  const members = parseWorkspaceMembers(rootToml);
  // Extra workspaces listed in layers.json (launcher/, telemetry server, ...):
  // their members join the same disjoint ownership map.
  const extraWorkspaces = (layers.workspaces ?? []).filter((w) => w !== "Cargo.toml");
  const memberDirs = [...members];
  for (const ws of extraWorkspaces) {
    const wsPath = join(root, ws);
    if (!existsSync(wsPath)) continue;
    for (const m of parseWorkspaceMembers(readFileSync(wsPath, "utf8"))) {
      const dir = join(ws, "..", m).replace(/\\/g, "/");
      memberDirs.push(dir.replace(/^\.\//, ""));
    }
    // A standalone workspace root crate (its own [package]) owns its dir too.
    const pkg = parsePackageName(readFileSync(wsPath, "utf8"));
    if (pkg) memberDirs.push(ws.replace(/\/Cargo\.toml$/, ""));
  }

  const seen = new Set<string>();
  const tomls = new Map<string, string>();
  const crates: CrateEntry[] = [];
  const missingLayers: string[] = [];
  for (const dirRaw of memberDirs) {
    const dir = relative(root, resolve(root, dirRaw)).replace(/\\/g, "/");
    const manifest = join(root, dir, "Cargo.toml");
    if (!existsSync(manifest)) continue;
    const toml = readFileSync(manifest, "utf8");
    tomls.set(dir, toml);
    const name = parsePackageName(toml);
    if (!name || seen.has(name)) continue;
    seen.add(name);
    const layer = layers.crates[name] ?? "unlayered";
    if (layer === "unlayered") missingLayers.push(name);
    const allDeps = parseDependencies(toml);
    crates.push({ crate: name, layer, dir, deps: allDeps.filter((d) => seen.has(d) || layers.crates[d]).sort() });
  }
  crates.sort((a, b) => a.crate.localeCompare(b.crate));
  // Local-dep filter needs the full crate set, so pass again now all names known.
  const names = new Set(crates.map((c) => c.crate));
  for (const c of crates) {
    c.deps = parseDependencies(tomls.get(c.dir) ?? "").filter((d) => names.has(d) && d !== c.crate).sort();
  }
  // Hyper-owned non-crate paths are disjoint from every crate dir by construction.
  const owned = [
    ...crates.map((c) => ({ crate: c.crate, dir: c.dir })),
    { crate: "hyper-tools", dir: "tools/hyper" },
    { crate: "hyper-tools", dir: "potholes.json" },
  ];
  return { crates, collisions: findCollisions(owned), missingLayers: missingLayers.sort() };
}

function emit(obj: Record<string, unknown>): void {
  let out = JSON.stringify(obj);
  if (Buffer.byteLength(out) > MAX_STDOUT_BYTES) {
    const slim: Record<string, unknown> = { ok: obj.ok, crateCount: obj.crateCount, layers: obj.layers, collisions: obj.collisions, missingLayers: obj.missingLayers, truncated: true };
    out = JSON.stringify(slim);
  }
  console.log(out);
}

function main(): void {
  const started = performance.now();
  const args = process.argv.slice(2);
  const json = args.includes("--json");
  const crateIdx = args.indexOf("--crate");
  const crateName = crateIdx >= 0 ? args[crateIdx + 1] : undefined;
  if (crateIdx >= 0 && !crateName) { console.error("--crate requires a crate name"); process.exit(2); }
  const map = buildShovelMap(ROOT);
  const elapsedMs = Math.round(performance.now() - started);
  const layerCounts: Record<string, number> = {};
  for (const c of map.crates) layerCounts[c.layer] = (layerCounts[c.layer] ?? 0) + 1;
  const ok = map.collisions.length === 0 && map.missingLayers.length === 0;

  if (crateName) {
    const entry = map.crates.find((c) => c.crate === crateName);
    const detail = entry
      ? { ok, elapsedMs, ...entry, dependents: map.crates.filter((c) => c.deps.includes(crateName)).map((c) => c.crate) }
      : { ok: false, elapsedMs, error: `unknown crate '${crateName}'`, crateCount: map.crates.length };
    if (json) emit(detail);
    else console.log(entry ? `${entry.crate} [${entry.layer}] ${entry.dir} deps=[${entry.deps.join(",")}] (${elapsedMs}ms)` : `unknown crate '${crateName}'`);
    process.exit(entry ? 0 : 1);
  }

  if (json) {
    emit({ ok, elapsedMs, crateCount: map.crates.length, layers: layerCounts, collisions: map.collisions, missingLayers: map.missingLayers, sampled: map.crates.slice(0, 3) });
  } else {
    const layers = Object.entries(layerCounts).map(([k, v]) => `${k}=${v}`).join(" ");
    console.log(`ok=${ok} crates=${map.crates.length} ${layers} collisions=${map.collisions.length} missingLayers=${map.missingLayers.length} (${elapsedMs}ms)`);
    for (const c of map.collisions.slice(0, 5)) console.log(`  collision ${c.dir}: ${c.crates.join(" vs ")}`);
    for (const m of map.missingLayers.slice(0, 5)) console.log(`  no layer: ${m}`);
  }
  process.exit(ok ? 0 : 1);
}

if (import.meta.main) main();
