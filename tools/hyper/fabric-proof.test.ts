import { expect, test } from "bun:test";
import { fabricPassed, parseProveArgs, parseRung3Markers } from "./prove-client.ts";

test("Fabric requires a fresh live positive and removal control with a clean exit", () => {
  expect(parseProveArgs(["--fabric"]).rung3).toBe(true);
  const lines = ["STOCK_CRAFT=1", "STOCK_PLACE=1", "FABRIC_RECIPE=1", "FABRIC_REMOVED=1",
    "BOOT_EXIT=0", "BOOT_READONLY_OK=1", "RUNG3_DONE=1"];
  const markers = parseRung3Markers(lines.join("\n"));
  expect(fabricPassed(markers)).toBe(true);
  for (const missing of lines) {
    expect(fabricPassed(parseRung3Markers(lines.filter(x => x !== missing).join("\n")))).toBe(false);
  }
  expect(fabricPassed({ ...markers, RUNG3_ERROR: "failed" })).toBe(false);
  expect(fabricPassed({ ...markers, BOOT_READONLY_OK: "0" })).toBe(false);
});
