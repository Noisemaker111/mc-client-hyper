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

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const SERVERS = ["ours", "stock"] as const;
export type Mark = { step: string; server: string; passed: boolean; why: string };

export const steps = () => readFileSync(join(import.meta.dir, "steps.tsv"), "utf8").trimEnd().split("\n")
  .map((l) => { const [step, covers, comparer] = l.split("\t"); return { step: step!, covers: covers!, comparer: comparer ?? "" }; });

/** How many steps play at once: each is a server and one client at a time. */
const BESIDE = 4;

async function compare(comparer: string, args: string[]) {
  const p = Bun.spawn(["bun", join(import.meta.dir, comparer), ...args], { stdout: "pipe", stderr: "pipe" });
  const [out, err] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text()]);
  const full = [out.trim(), err.trim()].filter(Boolean).join("\n");
  const lines = full.split("\n").filter((l) => l.trim() && !/^Bun v\d/.test(l));
  return { passed: (await p.exited) === 0, said: lines.at(-1) ?? "", full };
}

export async function run(list = steps()): Promise<Mark[]> {
  for (const comparer of new Set(list.map((s) => s.comparer).filter(Boolean))) {
    const built = await compare(comparer, ["build"]);
    if (!built.passed) throw new Error(`${comparer} could not build:\n${built.full || built.said}`);
  }
  const marks: Mark[] = list.flatMap((s) => SERVERS.map((server) => ({ step: s.step, server, passed: false, why: "nothing compares the whole step yet" })));
  const due = marks.map((m) => ({ m, comparer: list.find((s) => s.step === m.step)!.comparer })).filter((d) => d.comparer);
  await Promise.all(Array.from({ length: BESIDE }, async () => {
    for (let d; (d = due.shift()); ) {
      const began = Date.now(), r = await compare(d.comparer, [d.m.server, d.m.step]);
      d.m.passed = r.passed; d.m.why = r.passed ? "" : r.said;
      console.error(`${d.m.step} [${d.m.server}] ${r.passed ? "passed" : r.said} (${Math.round((Date.now() - began) / 1000)} s)`);
    }
  }));
  return marks;
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const flag = (n: string) => { const i = args.indexOf(n); return i < 0 ? undefined : args[i + 1]; };
  const marks = await run(), passed = marks.filter((m) => m.passed).length;
  console.log(`${passed} / ${marks.length} steps pass (${steps().length} steps on ${SERVERS.join(" and ")})`);
  for (const m of marks) if (!m.passed) console.log(`  ${m.step} [${m.server}]: ${m.why}`);
  const json = flag("--json"), out = flag("--marks");
  if (json) writeFileSync(json, `${JSON.stringify({ product: "Hyper MC, an evening of survival", passed, total: marks.length }, null, 2)}\n`);
  if (out) writeFileSync(out, marks.map((m) => `${m.passed ? "passed" : "failed"}\t${m.step}\t${m.server}\t${m.why}`).join("\n") + "\n");
}
