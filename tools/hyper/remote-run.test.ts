import { describe, expect, test } from "bun:test";
import { buildComputeCommand, buildRemoteScript, parseRemoteArgs, planCommands } from "./remote-run.ts";

describe("remote-run planning", () => {
  test("defaults to batched heavy-crate check off-PC", () => {
    const plan = parseRemoteArgs([]);
    expect(plan.mode).toBe("check");
    expect(planCommands(plan)).toEqual(["cargo check -p horizon-client -p horizon-game"]);
  });

  test("honours --crate, mode and custom batched commands", () => {
    const plan = parseRemoteArgs(["test", "--crate", "horizon-mmt-cli", "--crate", "horizon-mmt"]);
    expect(planCommands(plan)).toEqual(["cargo test -p horizon-mmt-cli -p horizon-mmt"]);

    const custom = parseRemoteArgs(["--", "cargo test -p horizon-mmt", "&&", "bun tools/hyper/prove-client.ts"]);
    expect(planCommands(custom)).toEqual(["cargo test -p horizon-mmt && bun tools/hyper/prove-client.ts"]);
  });

  test("remote script shares sccache/CARGO_TARGET_DIR and fails fast", () => {
    const script = buildRemoteScript(parseRemoteArgs(["build", "--crate", "horizon-client"]));
    expect(script).toContain("set -euo pipefail");
    expect(script).toContain("CARGO_TARGET_DIR=");
    expect(script).toContain("SCCACHE_DIR=");
    expect(script).toContain("command -v sccache");
    expect(script).toContain("cargo build -p horizon-client");
    expect(script).not.toContain(".mc-client-hyper-cache");
  });

  test("compute command is a single --need cpu invocation", () => {
    const plan = parseRemoteArgs(["prove"]);
    const cmd = buildComputeCommand(plan);
    expect(cmd).toEqual(["compute", "--need", "cpu", "--file", "-"]);
    expect(buildRemoteScript(plan)).toContain("prove-client.ts");
  });

  test("rejects unknown arguments", () => {
    expect(() => parseRemoteArgs(["--bogus"])).toThrow("unknown argument");
    expect(() => parseRemoteArgs(["--crate"])).toThrow("--crate requires");
  });
});

describe("remote-run CLI dry-run", () => {
  test("--dry-run --json stays under 2 KB and runs nothing", () => {
    const proc = Bun.spawnSync(["bun", "tools/hyper/remote-run.ts", "--dry-run", "--json"], {
      cwd: import.meta.dir + "/../..",
      stdout: "pipe",
      stderr: "pipe",
      windowsHide: true,
    });
    const out = proc.stdout.toString();
    expect(proc.exitCode).toBe(0);
    expect(Buffer.byteLength(out)).toBeLessThanOrEqual(2048);
    const parsed = JSON.parse(out);
    expect(parsed.ok).toBe(true);
    expect(parsed.dryRun).toBe(true);
    expect(parsed.need).toBe("cpu");
  });
});
