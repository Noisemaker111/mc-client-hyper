#!/usr/bin/env bun
/** Sift: fast structured Rust check|test|clippy|layers scoped to MC Client Hyper `horizon-mmt*` crates (`--crate`, `--json`, <=2 KB stdout; full logs in `.tmp/`). */

import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const ROOT = resolve(import.meta.dir, "../..");
export const DEFAULT_CRATES = [
  "horizon-mmt",
  "horizon-mmt-assets",
  "horizon-mmt-aot",
  "horizon-mmt-net",
  "horizon-mmt-render",
  "horizon-mmt-runtime",
  "horizon-mmt-cli",
];
// Heavy crates must never be built locally; route them via remote-run.ts / compute.
export const FORBIDDEN_LOCAL_CRATES = ["horizon-client", "horizon-game"];
const MAX_STDOUT_BYTES = 2048;

export interface SiftArgs {
  mode: string;
  crates: string[];
  json: boolean;
}

export function parseSiftArgs(args: string[]): SiftArgs {
  const modes = ["check", "test", "clippy", "layers"];
  let mode = "";
  const crates: string[] = [];
  let json = false;
  for (let i = 0; i < args.length; i++) {
    const a = args[i]!;
    if (a === "--json") json = true;
    else if (a === "--crate") {
      const v = args[++i];
      if (!v) throw new Error("--crate requires a crate name");
      for (const name of v.split(",").map((s) => s.trim()).filter(Boolean)) crates.push(name);
    } else if (a.startsWith("--crate=")) {
      for (const name of a.slice("--crate=".length).split(",").map((s) => s.trim()).filter(Boolean)) crates.push(name);
    } else if (!a.startsWith("-") && !mode && modes.includes(a)) mode = a;
    else if (!a.startsWith("-") && !mode) throw new Error(`unknown mode '${a}' (want check|test|clippy|layers)`);
    else throw new Error(`unknown argument '${a}'`);
  }
  if (!mode) throw new Error("usage: bun tools/hyper/sift.ts check|test|clippy|layers [--crate <name>] [--json]");
  for (const c of crates) {
    if (FORBIDDEN_LOCAL_CRATES.includes(c)) {
      throw new Error(`refusing local crate '${c}': route full Horizon builds off-PC via tools/hyper/remote-run.ts`);
    }
  }
  return { mode, crates: crates.length ? [...new Set(crates)] : [...DEFAULT_CRATES], json };
}

export function cargoCommand(mode: string, crates: string[]): string[] {
  const flags = crates.flatMap((c) => ["-p", c]);
  return mode === "clippy"
    ? ["cargo", "clippy", ...flags, "--all-targets", "--message-format=json", "--", "-D", "warnings"]
    : ["cargo", mode, ...flags, "--message-format=json"];
}

// The Windows xwin linker alone cannot compile native C dependencies.
export function needsCompute(): boolean {
  return process.platform === "win32" && !process.env.CC && !Bun.which("cl.exe") && !!Bun.which("compute");
}

function truncate(s: string, n: number): string {
  return s.length <= n ? s : s.slice(0, n - 1) + "…";
}

export function emitSummary(obj: Record<string, unknown>): void {
  let out = JSON.stringify(obj);
  if (Buffer.byteLength(out) > MAX_STDOUT_BYTES) {
    const slim: Record<string, unknown> = { ...obj };
    if (Array.isArray(slim.errors)) slim.errors = (slim.errors as unknown[]).slice(0, 2);
    if (Array.isArray(slim.steps)) {
      slim.steps = (slim.steps as Record<string, unknown>[]).map((s) => ({ step: s.step, ok: s.ok }));
    }
    out = JSON.stringify(slim);
  }
  if (Buffer.byteLength(out) > MAX_STDOUT_BYTES) {
    out = JSON.stringify({ ok: obj.ok, mode: obj.mode, elapsedMs: obj.elapsedMs, logPath: obj.logPath, truncated: true });
  }
  console.log(out);
}

function run(cmd: string[], cwd: string): { exitCode: number; stdout: string; stderr: string } {
  const proc = Bun.spawnSync(cmd, { cwd, stdout: "pipe", stderr: "pipe", windowsHide: true });
  return { exitCode: proc.exitCode ?? 1, stdout: proc.stdout.toString(), stderr: proc.stderr.toString() };
}

function main(): void {
  const args = process.argv.slice(2);
  let parsed: SiftArgs;
  try {
    parsed = parseSiftArgs(args);
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exit(2);
  }
  const { mode, crates, json } = parsed;
  const started = performance.now();
  mkdirSync(join(ROOT, ".tmp"), { recursive: true });

  if (mode === "layers") {
    const python = process.platform === "win32" ? "python" : "python3";
    const steps: { step: string; ok: boolean; exitCode: number }[] = [];
    let log = "";
    for (const [name, cmd] of [
      ["check_layers.py", [python, "tools/check_layers.py"]],
      ["repo-check --potholes .", ["repo-check", "--potholes", "."]],
    ] as [string, string[]][]) {
      const r = run(cmd, ROOT);
      steps.push({ step: name, ok: r.exitCode === 0, exitCode: r.exitCode });
      log += `$ ${cmd.join(" ")}\n${r.stdout}\n--- STDERR ---\n${r.stderr}\n`;
    }
    const elapsedMs = Math.round(performance.now() - started);
    const logPath = join(ROOT, ".tmp", "hyper-sift-layers.log");
    writeFileSync(logPath, log);
    const ok = steps.every((s) => s.ok);
    if (json) emitSummary({ ok, mode, elapsedMs, crates, steps, logPath });
    else {
      console.log(ok ? `ok (layers in ${elapsedMs}ms)` : `FAIL (layers in ${elapsedMs}ms)`);
      for (const s of steps) console.log(`  ${s.ok ? "ok" : "FAIL"} ${s.step}`);
      console.log(`full log: ${logPath}`);
    }
    process.exit(ok ? 0 : 1);
  }

  const cmd = cargoCommand(mode, crates);
  const r = run(needsCompute() ? ["compute", ...cmd] : cmd, ROOT);
  const elapsedMs = Math.round(performance.now() - started);
  const logPath = join(ROOT, ".tmp", `hyper-sift-${mode}.log`);
  writeFileSync(logPath, r.stdout + "\n--- STDERR ---\n" + r.stderr);

  const seen = new Set<string>();
  const errors: { code: string; file: string; message: string }[] = [];
  for (const line of r.stdout.split(/\r?\n/)) {
    if (!line.startsWith("{")) continue;
    try {
      const obj = JSON.parse(line);
      if (obj.reason === "compiler-message" && obj.message?.level === "error") {
        const span = obj.message.spans?.find((s: { is_primary?: boolean }) => s.is_primary) ?? obj.message.spans?.[0];
        const file = span ? `${span.file_name}:${span.line_start}` : "unknown";
        const code = obj.message.code?.code ?? "E0000";
        const message = truncate(String(obj.message.message ?? "").split("\n")[0]!, 160);
        const key = `${code}|${file}|${message}`;
        if (!seen.has(key)) { seen.add(key); errors.push({ code, file, message }); }
      }
    } catch {}
  }
  const ok = r.exitCode === 0;
  if (!ok && !errors.length) {
    const reason = r.stderr.match(/failed to find tool [^\r\n]+|^error: .+$/m)?.[0];
    errors.push({ code: "BUILD", file: logPath, message: truncate(reason ?? "Cargo exited without a structured diagnostic", 160) });
  }
  if (json) {
    emitSummary({ ok, mode, crates, elapsedMs, totalErrors: errors.length, errors: errors.slice(0, 8), logPath });
  } else if (ok) {
    console.log(truncate(`ok (${mode} ${crates.join(",")} in ${elapsedMs}ms)`, MAX_STDOUT_BYTES));
  } else {
    console.log(`FAIL (${mode} ${crates.join(",")} in ${elapsedMs}ms, ${errors.length} root error(s))`);
    for (const e of errors.slice(0, 8)) console.log(`  [${e.code}] ${truncate(e.file, 200)} — ${e.message}`);
    if (errors.length === 0) {
      console.log(truncate((r.stdout + "\n" + r.stderr).trim().split(/\r?\n/).slice(-12).join("\n"), 1200));
    }
    console.log(`full log: ${logPath}`);
  }
  process.exit(ok ? 0 : 1);
}

if (import.meta.main) main();
