import { buildRung3Script, ROOT } from "./prove-client.ts";
import { join } from "node:path";
import { mkdirSync } from "node:fs";

mkdirSync(join(ROOT, ".tmp"), { recursive: true });
const proof = Bun.spawn(["compute", "--need", "cpu", "--file", "-"], {
  cwd: ROOT,
  stdin: new TextEncoder().encode("export STOCK_PLAY=1\n" + buildRung3Script()),
  stdout: "pipe", stderr: "inherit",
});
const lines: string[] = [];
let pending = "";
for await (const chunk of proof.stdout.pipeThrough(new TextDecoderStream())) {
  const batch = (pending + chunk).split(/\r?\n/);
  pending = batch.pop()!;
  for (const line of batch) {
    lines.push(line);
    if (/^(?:[A-Z_]+=|click |counts |RuntimeError:)|joined the game|following entity data/.test(line))
      console.log(line);
  }
}
lines.push(pending);
await Bun.write(join(ROOT, ".tmp/stock-play.log"), lines.join("\n"));
const exit = await proof.exited;
if (exit !== 0) throw Error("Compute failed, see .tmp/stock-play.log");
for (const marker of ["BUILD_EXIT=0", "INSPECT_ASSERTS=PASS", "READONLY_OK=1", "PREPARE_EXIT=0",
  "CONTROL_READY=1", "STOCK_INVENTORY=1", "STOCK_CRAFT=1", "STOCK_PLACE=1", "BOOT_EXIT=0",
  "BOOT_READONLY_OK=1", "RUNG3_DONE=1"]) {
  if (!lines.includes(marker)) throw Error("Missing " + marker + " in .tmp/stock-play.log");
}
