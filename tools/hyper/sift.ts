#!/usr/bin/env bun
/** Sift: fast structured Rust check|test|clippy scoped to MC Client Hyper's `horizon-mmt*` crates (`--json`). */

import { mkdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "../..");
const args = process.argv.slice(2);
const jsonMode = args.includes("--json");
const mode = args.find((a) => !a.startsWith("--"));

if (!mode || !["check", "test", "clippy"].includes(mode)) {
  console.error("usage: bun tools/hyper/sift.ts check|test|clippy [--json]");
  process.exit(2);
}

const crates = ["-p", "horizon-mmt", "-p", "horizon-mmt-assets", "-p", "horizon-mmt-aot", "-p", "horizon-mmt-cli"];
const cmd =
  mode === "clippy"
    ? ["cargo", "clippy", ...crates, "--all-targets", "--message-format=json", "--", "-D", "warnings"]
    : ["cargo", mode, ...crates, "--message-format=json"];

const started = performance.now();
const proc = Bun.spawnSync(cmd, { cwd: ROOT, stdout: "pipe", stderr: "pipe", windowsHide: true });
const elapsedMs = Math.round(performance.now() - started);

const stdoutText = proc.stdout.toString();
const stderrText = proc.stderr.toString();

mkdirSync(join(ROOT, ".tmp"), { recursive: true });
const logPath = join(ROOT, ".tmp", `hyper-sift-${mode}.log`);
writeFileSync(logPath, stdoutText + "\n--- STDERR ---\n" + stderrText);

const seen = new Set<string>();
const errors: { code: string; file: string; message: string }[] = [];
for (const line of stdoutText.split(/\r?\n/)) {
  if (!line.startsWith("{")) continue;
  try {
    const obj = JSON.parse(line);
    if (obj.reason === "compiler-message" && obj.message?.level === "error") {
      const span = obj.message.spans?.find((s: { is_primary?: boolean }) => s.is_primary) ?? obj.message.spans?.[0];
      const file = span ? `${span.file_name}:${span.line_start}` : "unknown";
      const code = obj.message.code?.code ?? "E0000";
      const message = String(obj.message.message ?? "").split("\n")[0];
      const key = `${code}|${file}|${message}`;
      if (!seen.has(key)) {
        seen.add(key);
        errors.push({ code, file, message });
      }
    }
  } catch {}
}

const ok = proc.exitCode === 0;
if (jsonMode) {
  console.log(JSON.stringify({ ok, mode, elapsedMs, totalErrors: errors.length, errors: errors.slice(0, 8), logPath }, null, 2));
} else if (ok) {
  console.log(`ok (${mode} horizon-mmt* in ${elapsedMs}ms)`);
} else {
  console.log(`FAIL (${mode} horizon-mmt* in ${elapsedMs}ms, ${errors.length} root error(s))`);
  for (const e of errors.slice(0, 8)) {
    console.log(`  [${e.code}] ${e.file} — ${e.message}`);
  }
  if (errors.length === 0) {
    console.log((stdoutText + "\n" + stderrText).trim().split(/\r?\n/).slice(-12).join("\n"));
  }
  console.log(`full log: ${logPath}`);
}
process.exit(ok ? 0 : 1);
