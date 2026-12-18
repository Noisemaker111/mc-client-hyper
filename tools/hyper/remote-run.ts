#!/usr/bin/env bun
/** Remote-run: batched off-PC `compute --need cpu` for Horizon builds/proofs, shared sccache/CARGO_TARGET_DIR (`--dry-run`, `--json`, <=2 KB stdout; full logs in `.tmp/`). */

import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const ROOT = resolve(import.meta.dir, "../..");
const MAX_STDOUT_BYTES = 2048;
const MODES = ["check", "test", "clippy", "build", "prove"] as const;
export type RemoteMode = (typeof MODES)[number];

export interface RemotePlan {
  mode: RemoteMode;
  crates: string[];
  commands: string[];
  json: boolean;
  dryRun: boolean;
}

export function parseRemoteArgs(args: string[]): RemotePlan {
  let mode: RemoteMode = "check";
  let modeSeen = false;
  const crates: string[] = [];
  const commands: string[] = [];
  let json = false;
  let dryRun = false;
  for (let i = 0; i < args.length; i++) {
    const a = args[i]!;
    if (a === "--") {
      const rest = args.slice(i + 1).join(" ").trim();
      if (rest) commands.push(rest);
      break;
    } else if (a === "--json") json = true;
    else if (a === "--dry-run") dryRun = true;
    else if (a === "--crate") {
      const v = args[++i];
      if (!v) throw new Error("--crate requires a crate name");
      crates.push(...v.split(",").map((s) => s.trim()).filter(Boolean));
    } else if (a.startsWith("--crate=")) {
      crates.push(...a.slice("--crate=".length).split(",").map((s) => s.trim()).filter(Boolean));
    } else if ((MODES as readonly string[]).includes(a) && !modeSeen) {
      mode = a as RemoteMode;
      modeSeen = true;
    } else {
      throw new Error(`unknown argument '${a}' (usage: remote-run.ts [check|test|clippy|build|prove] [--crate <name>]... [--dry-run] [--json] [-- <cmd...>])`);
    }
  }
  return { mode, crates: [...new Set(crates)], commands, json, dryRun };
}

const HEAVY_CRATES = ["horizon-client", "horizon-game"];

/** Bash commands for a plan. `prove` runs the honest end-to-end parity probe. */
export function planCommands(plan: RemotePlan): string[] {
  if (plan.commands.length) return plan.commands;
  if (plan.mode === "prove") return ["bun tools/hyper/prove-client.ts"];
  const crates = plan.crates.length ? plan.crates : HEAVY_CRATES;
  const flags = crates.map((c) => `-p ${c}`).join(" ");
  return [`cargo ${plan.mode} ${flags}`];
}

export function shellQuote(s: string): string {
  return `'${s.replace(/'/g, `'\\''`)}'`;
}

/**
 * One batched remote bash script: shared sccache + CARGO_TARGET_DIR under the
 * hyper cache (keyed by `$HOME`, never a player's game dir), commands chained
 * with `&&` so a single off-PC job runs the whole batch or fails fast.
 */
export function buildRemoteScript(plan: RemotePlan): string {
  const cmds = planCommands(plan);
  const lines = [
    "set -euo pipefail",
    'export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/mc-client-hyper/cargo-target}"',
    'export SCCACHE_DIR="${SCCACHE_DIR:-$HOME/.cache/mc-client-hyper/sccache}"',
    'if command -v sccache >/dev/null 2>&1; then export RUSTC_WRAPPER="${RUSTC_WRAPPER:-sccache}"; fi',
    ...cmds.map((c, i) => (i === 0 ? c : `&& ${c}`)),
  ];
  // Join batched commands onto one logical line so `&&` chains them.
  const head = lines.slice(0, -cmds.length);
  const batched = cmds.join(" \\\n  && ");
  return [...head, batched, ""].join("\n");
}

/** The off-PC invocation: `compute --need cpu --file -` (stdin carries the bash script, avoiding Windows cmd multiline quoting). */
export function buildComputeCommand(_plan: RemotePlan): string[] {
  return ["compute", "--need", "cpu", "--file", "-"];
}

function emit(obj: Record<string, unknown>): void {
  let out = JSON.stringify(obj);
  if (Buffer.byteLength(out) > MAX_STDOUT_BYTES) {
    out = JSON.stringify({ ok: obj.ok, mode: obj.mode, dryRun: obj.dryRun, elapsedMs: obj.elapsedMs, logPath: obj.logPath, truncated: true });
  }
  console.log(out);
}

function main(): void {
  let plan: RemotePlan;
  try {
    plan = parseRemoteArgs(process.argv.slice(2));
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exit(2);
  }
  const started = performance.now();
  const computeCmd = buildComputeCommand(plan);
  const commands = planCommands(plan);

  if (plan.dryRun) {
    const elapsedMs = Math.round(performance.now() - started);
    const summary = {
      ok: true,
      mode: plan.mode,
      dryRun: true,
      elapsedMs,
      crates: plan.crates.length ? plan.crates : plan.mode === "prove" ? [] : HEAVY_CRATES,
      need: "cpu",
      commands,
      compute: ["compute", "--need", "cpu", "bash", "-lc", "<batched script>"],
      sharedCache: "CARGO_TARGET_DIR + SCCACHE_DIR under ~/.cache/mc-client-hyper/",
    };
    if (plan.json) emit(summary);
    else {
      console.log(`dry-run ok=${true} (${elapsedMs}ms) compute --need cpu`);
      for (const c of commands) console.log(`  $ ${c.length > 120 ? c.slice(0, 120) + "…" : c}`);
    }
    process.exit(0);
  }

  mkdirSync(join(ROOT, ".tmp"), { recursive: true });
  const logPath = join(ROOT, ".tmp", "hyper-remote-run.log");
  const scriptPath = join(ROOT, ".tmp", "hyper-remote-run.sh");
  writeFileSync(scriptPath, buildRemoteScript(plan));
  const script = buildRemoteScript(plan);
  const proc = Bun.spawnSync(computeCmd, {
    cwd: ROOT,
    stdin: new TextEncoder().encode(script),
    stdout: "pipe",
    stderr: "pipe",
    windowsHide: true,
  });
  const elapsedMs = Math.round(performance.now() - started);
  const stdout = proc.stdout.toString();
  const stderr = proc.stderr.toString();
  writeFileSync(logPath, `$ ${computeCmd.slice(0, 4).join(" ")} <script>\n${stdout}\n--- STDERR ---\n${stderr}`);
  const ok = proc.exitCode === 0;
  if (plan.json) {
    emit({ ok, mode: plan.mode, dryRun: false, elapsedMs, exitCode: proc.exitCode, commands, logPath, scriptPath });
  } else {
    console.log(`${ok ? "ok" : "FAIL"} (remote ${plan.mode} in ${elapsedMs}ms, exit=${proc.exitCode})`);
    console.log(stdout.trim().split(/\r?\n/).slice(-6).join("\n").slice(0, 1200));
    console.log(`full log: ${logPath}`);
  }
  process.exit(ok ? 0 : proc.exitCode ?? 1);
}

if (import.meta.main) main();
