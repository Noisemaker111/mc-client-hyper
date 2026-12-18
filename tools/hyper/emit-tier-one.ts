import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
type Input = {file: string; sha256: string; bytes: number};

export function verifyJar(source: string, input: Input) {
  if (input.file !== basename(input.file) || !input.file.endsWith(".jar")) throw Error("Invalid jar name");
  const bytes = readFileSync(join(source, input.file));
  if (bytes.length !== input.bytes || createHash("sha256").update(bytes).digest("hex") !== input.sha256) {
    throw Error("Wrong jar revision: " + input.file);
  }
  return bytes;
}

// Use only the pinned input identities. Rust produces every comparison output.
export function emitTierOne() {
  const manifest = JSON.parse(readFileSync(join(root, "fixtures/golden/tier1/manifest.json"), "utf8"));
  const source = process.env.HORIZON_ATM10_MODS ?? join(homedir(), ".mmt/packs/atm10-8.7/server/mods");
  const scratch = join(root, ".tmp");
  mkdirSync(scratch, {recursive:true});
  const dir = mkdtempSync(join(scratch, "tier1-"));
  const jars = join(dir, "jars");
  const out = join(dir, "out");
  mkdirSync(jars);
  for (const input of manifest.jars as Input[]) {
    writeFileSync(join(jars, input.file), verifyJar(source, input), {flag:"wx"});
  }
  const proc = Bun.spawnSync(["cargo", "run", "--locked", "-q", "-p", "horizon-mmt-cli", "--",
    "emit-oracle", "--jars", jars, "--out", out, "--mc", manifest.minecraft, "--json"],
    {cwd:root, stdout:"pipe", stderr:"pipe"});
  writeFileSync(join(dir,"emission.log"),proc.stdout.toString()+proc.stderr.toString());
  for (const input of manifest.jars as Input[]) {
    verifyJar(source,input);
    verifyJar(jars,input);
  }
  if (!proc.success) throw Error("Rust emission failed, see " + join(dir,"emission.log"));
  return out;
}
if (import.meta.main) console.log(emitTierOne());
