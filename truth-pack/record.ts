#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Recorder (CRYPTOGRAPHICALLY SIGNED RECORDER ROLE ONLY)
 *
 * Orchestrates the full real stock Minecraft 1.21.1 recording pipeline:
 *   1. Runs `truth-pack/capture.ts` (unless `--from-raw` is passed) to boot REAL stock Mojang
 *      Minecraft 1.21.1 client + server hidden/offscreen under RenderDoc 1.47 and capture:
 *        - Public raw captures (seed 42) in `~/.cache/mc-client-truth-pack/raw-1.21.1`
 *        - Held-out raw captures (seed 13379001) in `~/.mc-client-recorder/heldout/raw-1.21.1`
 *   2. Runs `truth-pack/extract.ts` deterministically on BOTH raw capture dirs to produce:
 *        - `truth-pack/recordings/stock_1_21_1_truth.json` + compact wire slices (committed & signed)
 *        - `~/.mc-client-recorder/heldout/stock_1_21_1_heldout.json` (outside Git — held-out!)
 *   3. Runs `truth-pack/score.ts --json` against current `blood-client` to write honest `baseline.json`
 *   4. Signs `truth-pack/manifest` + `truth-pack/manifest.sig` using `~/.mc-client-recorder/key`
 *
 * Zero `.jar` constant tables. Zero hand-written formulas. Never edits `blood-client/`.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";

const ROOT = path.resolve(import.meta.dir, "..");
const TP_DIR = path.join(ROOT, "truth-pack");
const REC_DIR = path.join(TP_DIR, "recordings");
const KEY = path.join(os.homedir(), ".mc-client-recorder", "key");
const PUBLIC_RAW_DIR = path.join(os.homedir(), ".cache", "mc-client-truth-pack", "raw-1.21.1");
const HELDOUT_DIR = path.join(os.homedir(), ".mc-client-recorder", "heldout");
const HELDOUT_RAW_DIR = path.join(HELDOUT_DIR, "raw-1.21.1");

function sha256(buf: Buffer | Uint8Array | string): string {
  return crypto.createHash("sha256").update(buf).digest("hex");
}

function run(cmd: string[], cwd = ROOT): string {
  const r = spawnSync(cmd[0], cmd.slice(1), {
    cwd,
    encoding: "utf8",
    windowsHide: true,
    maxBuffer: 32 * 1024 * 1024,
  });
  if (r.status !== 0) {
    throw new Error(`${cmd.slice(0, 4).join(" ")} failed (exit ${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r.stdout ?? "";
}

function signManifest(): number {
  if (!fs.existsSync(KEY)) {
    throw new Error(
      `Recorder signing key is locked in C:\\ProgramData\\TruthRecorder\\mc-client (not at ${KEY}). ` +
        `Run from Administrator PowerShell: pwsh -File C:\\Users\\Jk101\\Projects\\tokens-and-context\\tools\\sign-truth-pack.ps1 -Pack mc-client -Repo ${ROOT}`,
    );
  }
  const pubText = fs.readFileSync(`${KEY}.pub`, "utf8").replace(/\r\n/g, "\n");
  fs.writeFileSync(path.join(TP_DIR, "recorder.pub"), pubText);

  const manifestRel = "truth-pack/manifest";
  const manifestPath = path.join(ROOT, manifestRel);
  const before = fs.existsSync(manifestPath)
    ? Number(/^(\d+) {2}serial$/m.exec(fs.readFileSync(manifestPath, "utf8"))?.[1] ?? 0)
    : 0;
  const block = (JSON.parse(fs.readFileSync(path.join(ROOT, "door.json"), "utf8")) as { truthPack: unknown }).truthPack;

  run(["git", "add", "-A", "--", "truth-pack", "door.json"]);
  const own = [manifestRel, `${manifestRel}.sig`];
  const files = run(["git", "ls-files", "--", "truth-pack"])
    .trim()
    .split(/\r?\n/)
    .filter((f) => f && !own.includes(f));
  const stored = (f: string) => {
    const r = spawnSync("git", ["cat-file", "blob", `:${f}`], {
      cwd: ROOT,
      encoding: null,
      windowsHide: true,
      maxBuffer: 64 * 1024 * 1024,
    });
    if (r.status !== 0) throw new Error(`git cat-file failed for ${f}`);
    return sha256(r.stdout);
  };
  const body =
    [
      `${before + 1}  serial`,
      `${sha256(JSON.stringify(block))}  door.json truthPack`,
      ...files.map((f) => `${stored(f)}  ${f}`),
    ].join("\n") + "\n";
  fs.writeFileSync(manifestPath, body);
  fs.rmSync(`${manifestPath}.sig`, { force: true });
  run(["ssh-keygen", "-q", "-Y", "sign", "-f", KEY, "-n", "truth-pack", manifestPath]);
  run(["git", "add", "--", ...own]);
  return before + 1;
}

function main() {
  const fromRaw = process.argv.includes("--from-raw");
  fs.mkdirSync(REC_DIR, { recursive: true });

  // Remove retired wire/json files from previous generations before re-extracting
  for (const f of fs.readdirSync(REC_DIR)) {
    if (f.endsWith(".wire.b64") || f.endsWith(".wire.gz.b64") || f.endsWith(".pack.gz.b64") || f === "stock_1_21_1_client.json" || f === "stock_1_21_1_overworld_normal.json" || f === "stock_1_21_1_nether_end.json") {
      fs.rmSync(path.join(REC_DIR, f), { force: true });
    }
  }

  if (!fromRaw) {
    console.log("[record] Step 1a: Capturing REAL stock 1.21.1 public session (seed 42)...");
    run(["bun", path.join(TP_DIR, "capture.ts"), "--seed", "42", "--raw-dir", PUBLIC_RAW_DIR]);
    console.log("[record] Step 1b: Capturing REAL stock 1.21.1 held-out session (seed 13379001, outside Git)...");
    run(["bun", path.join(TP_DIR, "capture.ts"), "--seed", "13379001", "--raw-dir", HELDOUT_RAW_DIR]);
  }

  console.log("[record] Step 2: Deterministically extracting public & held-out truth packs from raw captures...");
  const pubOut = path.join(REC_DIR, "stock_1_21_1_truth.json");
  const hoOut = path.join(HELDOUT_DIR, "stock_1_21_1_heldout.json");
  run([
    "bun", path.join(TP_DIR, "extract.ts"),
    "--raw-dir", PUBLIC_RAW_DIR,
    "--out", pubOut,
    "--wire-dir", REC_DIR,
    "--wire-prefix", "stock_1_21_1",
  ]);
  run([
    "bun", path.join(TP_DIR, "extract.ts"),
    "--raw-dir", HELDOUT_RAW_DIR,
    "--out", hoOut,
    "--wire-dir", HELDOUT_DIR,
    "--wire-prefix", "heldout_1_21_1",
  ]);

  // Commit only the SHA-256 hash of the held-out truth JSON (never its contents!) inside stock_1_21_1_truth.json
  const pubJson = JSON.parse(fs.readFileSync(pubOut, "utf8"));
  pubJson.heldout_commitment = {
    world_seed: "13379001",
    sha256: sha256(fs.readFileSync(hoOut)),
    note: "Held-out pack lives outside Git; builders never see its expected values.",
  };
  fs.writeFileSync(pubOut, JSON.stringify(pubJson, null, 2) + "\n");

  console.log("[record] Step 3: Scoring current blood-client to establish honest baseline...");
  const scoredRun = spawnSync("bun", [path.join(TP_DIR, "score.ts"), "--json"], {
    cwd: ROOT,
    encoding: "utf8",
    timeout: 240_000,
    maxBuffer: 16 * 1024 * 1024,
    windowsHide: true,
  });
  if (scoredRun.status !== 0) {
    console.error("Scorer failed while recording baseline:\n", scoredRun.stderr || scoredRun.stdout);
    process.exit(1);
  }
  const scored = JSON.parse(scoredRun.stdout.trim().split(/\r?\n/).pop()!);
  const baseline = {
    client: scored.client,
    matched: scored.matched,
    total: scored.total,
    heldout: scored.heldout,
    telemetry: scored.telemetry,
    families: scored.families,
    leniencies: scored.leniencies,
    matching_features: scored.features.filter((f: any) => f.pass).map((f: any) => f.id),
    failing_features: scored.features.filter((f: any) => !f.pass).map((f: any) => ({ id: f.id, family: f.family, detail: f.detail })),
    recorded_at: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(TP_DIR, "baseline.json"), JSON.stringify(baseline, null, 2) + "\n");

  const serial = signManifest();
  console.log(
    `[record] Signed Hyper MC client truth pack: ${scored.matched} of ${scored.total} recorded features match (held-out: ${
      typeof scored.heldout === "object" ? `${scored.heldout.matched}/${scored.heldout.total}` : scored.heldout
    }, serial=${serial})`,
  );
}

main();
