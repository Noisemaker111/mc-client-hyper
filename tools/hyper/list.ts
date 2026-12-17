#!/usr/bin/env bun
/** Auto-discovering <30ms index of MC Client Hyper tools under tools/hyper/ (`--filter`, `--json`). */

import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";

interface ToolEntry {
  name: string;
  file: string;
  command: string;
  summary: string;
}

const TOOLS_DIR = path.resolve(import.meta.dir);

function extractSummary(src: string, fallbackName: string): string {
  const lines = src.split(/\r?\n/).slice(0, 20);
  for (const raw of lines) {
    const line = raw.trim();
    if (!line || line.startsWith("#!") || line === "/**" || line === "/*" || line === "*/" || line === "*") continue;
    const cleaned = line
      .replace(/^\/\*\*\s*/, "")
      .replace(/\*\/$/, "")
      .replace(/^\/\/\s*/, "")
      .replace(/^\*\s?/, "")
      .trim();
    if (!cleaned || /^usage:/i.test(cleaned) || /^import\s+/i.test(cleaned)) continue;
    if (cleaned.length >= 6) return cleaned;
  }
  return fallbackName;
}

function discoverTools(): ToolEntry[] {
  if (!existsSync(TOOLS_DIR)) return [];
  const out: ToolEntry[] = [];
  for (const ent of readdirSync(TOOLS_DIR, { withFileTypes: true })) {
    if (!ent.isFile() || !ent.name.endsWith(".ts") || ent.name.endsWith(".test.ts")) continue;
    const src = readFileSync(path.join(TOOLS_DIR, ent.name), "utf8");
    const name = ent.name.replace(/\.ts$/, "");
    out.push({
      name,
      file: `tools/hyper/${ent.name}`,
      command: `bun tools/hyper/${ent.name}`,
      summary: extractSummary(src, name),
    });
  }
  return out.sort((a, b) => a.name.localeCompare(b.name));
}

const argv = process.argv.slice(2);
if (argv.includes("--help") || argv.includes("-h")) {
  console.log("Usage: bun tools/hyper/list.ts [--filter <word>] [--json]");
  process.exit(0);
}

const jsonMode = argv.includes("--json");
const filterIdx = argv.indexOf("--filter");
const filter = filterIdx >= 0 ? (argv[filterIdx + 1] ?? "").toLowerCase() : "";

let entries = discoverTools();
if (filter) {
  entries = entries.filter(
    (e) => e.name.toLowerCase().includes(filter) || e.summary.toLowerCase().includes(filter),
  );
}

if (jsonMode) {
  console.log(JSON.stringify(entries, null, 2));
} else {
  console.log(`MC Client Hyper Toolshed (${entries.length} tools, auto-discovered):\n`);
  for (const e of entries) {
    console.log(`  ${e.name.padEnd(20)} ${e.summary}`);
  }
}
