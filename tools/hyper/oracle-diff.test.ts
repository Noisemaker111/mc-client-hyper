import { expect, test } from "bun:test";

test("absent output is unmeasured and still fails the CLI", () => {
  const result = Bun.spawnSync(["bun", "tools/hyper/oracle-diff.ts", "--wire", "--json", "--out", ".tmp/" + crypto.randomUUID()]);
  expect(result.exitCode).toBe(1);
  expect(JSON.parse(result.stdout.toString())).toMatchObject({
    ok: false, missingOutputs: ["wire"], totalDivergences: 0,
  });
});
