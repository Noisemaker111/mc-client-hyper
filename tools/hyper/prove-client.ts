#!/usr/bin/env bun
/** Executable parity proof for MC Client Hyper (Horizon + MMT fork). Starts honestly RED on live Horizon runtime pillars. */

import { resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "../..");
const jsonMode = process.argv.includes("--json");

interface PillarResult {
  pillar: string;
  status: "GREEN" | "RED";
  detail: string;
}

function runOk(argv: string[]): { ok: boolean; out: string } {
  const proc = Bun.spawnSync(argv, { cwd: ROOT, stdout: "pipe", stderr: "pipe", windowsHide: true });
  return {
    ok: proc.exitCode === 0,
    out: (proc.stdout.toString() + proc.stderr.toString()).trim(),
  };
}

const sift = runOk(["bun", "tools/hyper/sift.ts", "test"]);
const bucket = runOk(["bun", "tools/hyper/pack-bake-bucket.ts", "--tier", "0"]);

const pillars: PillarResult[] = [
  {
    pillar: "1. Shared upstream MMT ingestion + 1.7.10->26.3 routing + horizon-mmt* unit tests",
    status: sift.ok ? "GREEN" : "RED",
    detail: sift.ok ? sift.out : "horizon-mmt* tests failed",
  },
  {
    pillar: "2. Bake-once asset cache + real horizon-mod-package Manifest::read validation + MMT invalidation",
    status: bucket.ok ? "GREEN" : "RED",
    detail: bucket.ok ? bucket.out : "tier-0 bake + Horizon manifest validation failed",
  },
  {
    pillar: "3. Integrated horizon-client binary boots with MMT asset overlay mounted in horizon-assets",
    status: "RED",
    detail: "unbuilt: horizon-assets / horizon-client-render hook into horizon-mmt-assets not wired yet",
  },
  {
    pillar: "4. Integrated horizon-protocol connects to modded NeoForge/Fabric/MC Hyper server",
    status: "RED",
    detail: "unbuilt: multi-era FML/NeoForge login handshake inside horizon-protocol not wired yet",
  },
  {
    pillar: "5. Real unmodified modded pack (ATM10) executes client mod logic/GUIs inside Horizon via Cranelift AOT",
    status: "RED",
    detail: "unbuilt: Cranelift AOT runtime wired directly into horizon-mod-runtime & horizon-mod-render missing",
  },
];

const allGreen = pillars.every((p) => p.status === "GREEN");

if (jsonMode) {
  console.log(JSON.stringify({ playable: allGreen, pillars }, null, 2));
} else {
  console.log(`MC Client Hyper (Integrated Horizon Fork) Parity Proof — playable=${allGreen ? "YES" : "NO"}`);
  for (const p of pillars) {
    console.log(`  [${p.status.padEnd(5)}] ${p.pillar} — ${p.detail}`);
  }
}
process.exit(allGreen ? 0 : 1);
