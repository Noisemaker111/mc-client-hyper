// Run MMT comparisons from the Horizon checkout. See mmt dev oracle --help.
import { resolve } from "node:path";

export function oracle(command?: string) {
  const client = resolve(import.meta.dir, "../..");
  const mmt = resolve(process.env.MMT_ROOT ?? resolve(client, "../modding-accelerator"));
  const runner = resolve(mmt, "bench/oracle/run.ts");
  if (!Bun.file(runner).size) throw Error("Set MMT_ROOT to a Minecraft Modding Tools checkout with bench/oracle");
  const result = Bun.spawnSync([process.execPath, runner, ...(command ? [command] : []), ...Bun.argv.slice(2)], {
    env: { ...process.env, HORIZON_ROOT: client, MC_HYPER_ROOT: process.env.MC_HYPER_ROOT ?? resolve(client, "../mc-hyper") },
    stdin: "inherit", stdout: "inherit", stderr: "inherit",
  });
  process.exit(result.exitCode ?? 1);
}

if (import.meta.main) oracle();
