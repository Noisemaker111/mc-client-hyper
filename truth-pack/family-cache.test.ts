import { expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

test("family keys follow input bytes even when sizes and timestamps are unchanged", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "family-key-"));
  try {
    const sources = path.join(dir, "numbers");
    const records = path.join(dir, "recordings", "numbers");
    fs.mkdirSync(sources);
    fs.mkdirSync(records, { recursive: true });
    for (const name of fs.readdirSync(path.join(import.meta.dir, "numbers")).filter(name => name.endsWith(".ts"))) {
      fs.copyFileSync(path.join(import.meta.dir, "numbers", name), path.join(sources, name));
    }
    for (const family of ["handles", "sends"]) {
      for (const part of ["asked", "said"]) {
        const file = family + "." + part + ".gz";
        fs.copyFileSync(path.join(import.meta.dir, "recordings", "numbers", file), path.join(records, file));
      }
    }
    const { familyStockHash } = await import(path.join(sources, "index.ts"));
    const file = path.join(records, "handles.said.gz");
    fs.utimesSync(file, 100, 100);
    const before = familyStockHash("handles"), neighbor = familyStockHash("sends");
    const bytes = fs.readFileSync(file);
    bytes[4] ^= 1; // gzip timestamp, leaving the actual recording intact
    fs.writeFileSync(file, bytes);
    fs.utimesSync(file, 100, 100);
    expect(familyStockHash("handles")).not.toBe(before);
    expect(familyStockHash("sends")).toBe(neighbor);
    bytes[4] ^= 1;
    fs.writeFileSync(file, bytes);
    expect(familyStockHash("handles")).toBe(before);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
