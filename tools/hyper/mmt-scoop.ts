#!/usr/bin/env bun
/** Scoop: inspect the live upstream modding-accelerator MMT layer ingested inside Horizon (`--json`). */

import { resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "../..");
const json = process.argv.includes("--json");

const proc = Bun.spawnSync(
  ["cargo", "run", "--quiet", "-p", "horizon-mmt-cli", "--", "mmt-info", ...(json ? ["--json"] : [])],
  { cwd: ROOT, stdout: "pipe", stderr: "pipe", windowsHide: true },
);

if (proc.exitCode !== 0) {
  console.error(proc.stderr.toString().trim() || "mmt-scoop failed");
  process.exit(proc.exitCode ?? 1);
}
process.stdout.write(proc.stdout);
