import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { verifyJar } from "./emit-tier-one.ts";
import { buildRung3Script, parseRung3Markers } from "./prove-client.ts";

test("reject a same-size jar substitution before comparison", () => {
  const dir = mkdtempSync(join(tmpdir(),"hyper-input-"));
  try {
    const file = "probe.jar";
    const input = {file, bytes:3, sha256:createHash("sha256").update("one").digest("hex")};
    writeFileSync(join(dir,file),"one");
    expect(verifyJar(dir,input).toString()).toBe("one");
    writeFileSync(join(dir,file),"two");
    expect(() => verifyJar(dir,input)).toThrow("Wrong jar revision");
  } finally {
    rmSync(dir,{recursive:true});
  }
});

test("offscreen boot prepares resources and checks the live game", () => {
  const root = mkdtempSync(join(tmpdir(), "hyper-mmt-"));
  let script: string;
  try {
    const dir = join(root, "knowledge");
    mkdirSync(dir);
    for (const kind of ["crafting-remainders", "registry"]) {
      writeFileSync(join(dir, kind + "-1.21.1.json"), "{}");
    }
    const contract = "neoforge-network-1.21.1.json";
    expect(() => buildRung3Script(root)).toThrow(contract);
    writeFileSync(join(dir, contract), '{"wire":300}');
    script = buildRung3Script(root);
    const digest = createHash("sha256").update('{"wire":300}').digest("hex");
    expect(script.indexOf(digest)).toBeGreaterThan(script.indexOf("cargo build"));
    expect(script.indexOf(digest)).toBeLessThan(script.indexOf("--inspect-launch"));
    writeFileSync(join(dir, contract), '{"wire":301}');
    expect(buildRung3Script(root)).not.toContain(digest);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
  expect(script).toContain("horizon-prepare");
  expect(script).toContain("CONTROL_READY=1");
  expect(script).not.toContain("synthetic-tier1-placeholder");
  expect(parseRung3Markers("BOOT_EXIT=0\nBOOT_READONLY_OK=0\nCONTROL_READY=1")).toEqual({
    BOOT_EXIT:"0", BOOT_READONLY_OK:"0", CONTROL_READY:"1",
  });
});
