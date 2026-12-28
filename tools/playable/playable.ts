#!/usr/bin/env bun
/**
 * An ordinary survival evening, step by step, on our server and on a stock 1.21.1 server. A step passes on a server only
 * when its comparer, run now, finds that what our client sends, does and draws through the whole step equals what
 * vanilla's own classes do on the same state. A step with no comparer does not pass, whatever else is scored of it.
 *
 *   bun tools/playable/playable.ts [--json <file>] [--marks <file>]
 *
 * `steps.tsv`: step, what the whole step covers, and its comparer: a script beside this one that is run with the server's
 * name and the step's, and exits 0 only when nothing differs.
 */
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const SERVERS = ["ours", "stock"] as const;
export type Mark = { step: string; server: string; passed: boolean; why: string };

export const steps = () => readFileSync(join(import.meta.dir, "steps.tsv"), "utf8").trimEnd().split("\n")
  .map((l) => { const [step, covers, comparer] = l.split("\t"); return { step: step!, covers: covers!, comparer: comparer ?? "" }; });

export function run(list = steps()): Mark[] {
  return list.flatMap((s) => SERVERS.map((server) => {
    if (!s.comparer) return { step: s.step, server, passed: false, why: "nothing compares the whole step yet" };
    const r = spawnSync("bun", [join(import.meta.dir, s.comparer), server, s.step], { encoding: "utf8", maxBuffer: 1 << 26 });
    return { step: s.step, server, passed: r.status === 0, why: r.status === 0 ? "" : (r.stderr || r.stdout).trim().split("\n").at(-1)! };
  }));
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const flag = (n: string) => { const i = args.indexOf(n); return i < 0 ? undefined : args[i + 1]; };
  const marks = run(), passed = marks.filter((m) => m.passed).length;
  console.log(`${passed} / ${marks.length} steps pass (${steps().length} steps on ${SERVERS.join(" and ")})`);
  for (const m of marks) if (!m.passed) console.log(`  ${m.step} [${m.server}]: ${m.why}`);
  const json = flag("--json"), out = flag("--marks");
  if (json) writeFileSync(json, `${JSON.stringify({ product: "Hyper MC, an evening of survival", passed, total: marks.length }, null, 2)}\n`);
  if (out) writeFileSync(out, marks.map((m) => `${m.passed ? "passed" : "failed"}\t${m.step}\t${m.server}\t${m.why}`).join("\n") + "\n");
}
