import { stagePair } from "./pair-input.ts";
import { buildRung3Script, ROOT } from "./prove-client.ts";
import { join } from "node:path";
import { appendFileSync, mkdirSync } from "node:fs";

mkdirSync(join(ROOT, ".tmp"), { recursive: true });
const fabric = process.argv[2] === "--fabric";
const pair = !fabric && process.argv[2] ? stagePair(process.argv[2]) : undefined;
if (pair) process.on("exit", pair.cleanup);
const recipe = Boolean(pair) && process.argv.includes("--recipe");
const log = pair ? ".tmp/pair-play.log" : fabric ? ".tmp/fabric-play.log" : ".tmp/stock-play.log";
const partial = join(ROOT, log + "." + Date.now() + ".partial");
console.log("Live evidence", partial);
const proof = Bun.spawn(["compute", "--need", "cpu", "--file", "-"], {
  cwd: ROOT,
  stdin: new TextEncoder().encode((fabric ? "export FABRIC_REFERENCE=1\n" : "") + (recipe ? "export RECIPE_PROBE=1\n" : "") + (pair?.script ?? "export STOCK_PLAY=1") + "\n" + buildRung3Script()),
  stdout: "pipe", stderr: "inherit",
});
const lines: string[] = [];
let pending = "";
for await (const chunk of proof.stdout.pipeThrough(new TextDecoderStream())) {
  const batch = (pending + chunk).split(/\r?\n/);
  pending = batch.pop()!;
  for (const line of batch) {
    if (line.startsWith("FRAME=")) {
      const png = Buffer.from(line.slice(6), "base64");
      if (!png.subarray(0, 8).equals(Buffer.from("89504e470d0a1a0a", "hex"))) throw Error("Bad frame");
      await Bun.write(join(ROOT, ".tmp/placement.png"), png);
      lines.push("FRAME_CAPTURED=1");
      continue;
    }
    appendFileSync(partial, line + "\n");
    lines.push(line);
    if (/^(?:[A-Z_]+=|click |counts |RuntimeError:)|joined the game|following entity data/.test(line))
      console.log(line);
  }
}
lines.push(pending);
await Bun.write(join(ROOT, log), lines.join("\n"));
const exit = await proof.exited;
if (exit !== 0) throw Error("Compute failed, see " + log);
const actions = pair
  ? ["SERVER_BUILT=1", "FRAME_CAPTURED=1", "RUST_INVENTORY=1", "RUST_CRAFT=1", "RUST_PLACE=1", "RUST_REJOIN=1", "ROLLBACK=1"]
  : ["STOCK_INVENTORY=1", "STOCK_CRAFT=1", "STOCK_PLACE=1"];
if (recipe || fabric) actions.push("HONEY_RETURN=1");
if (fabric) actions.push("FABRIC_RECIPE=1", "FABRIC_REMOVED=1");
if (recipe) actions.push("MOD_RECIPE=1", "MOD_REMOVED=1");
for (const marker of ["BUILD_EXIT=0", "INSPECT_ASSERTS=PASS", "READONLY_OK=1", "PREPARE_EXIT=0",
  "CONTROL_READY=1", ...actions, "BOOT_EXIT=0", "BOOT_READONLY_OK=1", "RUNG3_DONE=1"]) {
  if (!lines.includes(marker)) throw Error("Missing " + marker + " in " + log);
}
