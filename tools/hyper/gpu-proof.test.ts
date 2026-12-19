import { expect, test } from "bun:test";
import { gpuPassed, parseProveArgs } from "./prove-client";

test("GPU acceptance requires pack evidence, a changed frame, restart and stock rollback", () => {
  expect(() => parseProveArgs(["--gpu-baseline=run"])).toThrow();
  expect(() => parseProveArgs(["--instance=pack"])).toThrow();
  const lines = ["ATM10_PACK", "ENGINE_TIER1_CONTENT", "FRAME_CHANGE", "RUST_CRAFT", "RUST_PLACE",
    "RUST_REJOIN", "ROLLBACK", "BOOT_READONLY_OK", "GPU_PAIR"].map(key => key + "=1");
  expect(gpuPassed(0, lines.join("\r\n"))).toBe(true);
  expect(gpuPassed(1, lines.join("\n"))).toBe(false);
  for (const missing of lines) {
    expect(gpuPassed(0, lines.filter(line => line !== missing).join("\n"))).toBe(false);
  }
});
