// Compute syncs the client checkout. Stage only the committed Rust server source
// and the generated baseline from registry-proof, never a launcher directory.
import { createHash, randomUUID } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";
import { ROOT } from "./prove-client.ts";

export function stagePair(dir: string) {
  const server = resolve(process.env.MC_HYPER_ROOT ?? resolve(ROOT, "../mc-hyper"));
  const mmt = resolve(process.env.MMT_ROOT ?? resolve(ROOT, "../modding-accelerator"));
  const run = realpathSync(resolve(server, dir));
  if (dirname(run) !== realpathSync(join(server,".runs")) || !/^registry-[\w-]+$/.test(basename(run))
    || !existsSync(join(run,"craft-setup.json"))) throw Error("Expected a registry-proof --join --craft baseline");
  const receipt = JSON.parse(readFileSync(join(run,"receipt.json"),"utf8"));
  if (receipt.hash !== "59353fb40c36d304f2035d51e7d6e6baa98dc05c" || receipt.client.mmt !== receipt.server.mmt)
    throw Error("Unverified stock baseline");
  assert.deepEqual(receipt.server, receipt.client);
  assert.equal(receipt.server.protocol, 767);
  assert.equal(receipt.server.wire, 300);
  assert.equal(receipt.rejected, 301);
  assert.match(receipt.server.mmt, /^[0-9a-f]{64}$/);
  if ("inputs" in receipt) {
    const { checkContracts } = require(resolve(mmt, "bench/oracle/evidence.ts"));
    checkContracts(receipt.inputs, mmt);
  } else console.warn("Legacy stock receipt without contract pins. Only the registry fixture is verified.");
  const fixture = readFileSync(resolve(mmt, "knowledge/registry-1.21.1.json"));
  assert.equal(createHash("sha256").update(fixture).digest("hex"), receipt.server.fixture);
  const name = "pair-" + randomUUID();
  const stage = join(ROOT,name);
  mkdirSync(stage);
  const cleanup = () => rmSync(stage,{recursive:true,force:true});
  try {
    const command = (...args:string[]) => {
      const p = Bun.spawnSync(args,{cwd:server});
      if(!p.success) throw Error(p.stderr.toString());
      return p.stdout.toString().trim();
    };
    const residue = "crafting-remainders-1.21.1.json";
    copyFileSync(resolve(mmt, "knowledge", residue), join(stage, residue));
    const rev = command("git","rev-parse","HEAD");
    command("git","archive","--format=tar.gz","-o",join(stage,"server.tgz"),rev,"Cargo.toml","Cargo.lock","native","crates");
    command("tar","-czf",join(stage,"base.tgz"),"-C",run,"inline.bin","generated/reports/items.json",
      "stock/world/level.dat","stock/world/playerdata/c63dc98f-3301-33bd-8ec0-c1a8d3c6f512.dat","stock/world/region");
    const sha = (file:string) => createHash("sha256").update(readFileSync(join(stage,file))).digest("hex");
    const script = [
      "export STOCK_PLAY=1 PAIR=1",
      "PAIR_INPUT=$PWD/"+name,
      "echo SERVER_REV="+rev,
      "echo CLIENT_REV="+command("git","-C",ROOT,"rev-parse","HEAD"),
      "echo BASELINE_MMT="+receipt.server.mmt,
      "echo WORLD_INPUT="+sha("base.tgz"),
      "(cd \"$PAIR_INPUT\" && echo '"+sha("server.tgz")+"  server.tgz' | sha256sum -c - && echo '"+sha("base.tgz")+"  base.tgz' | sha256sum -c -) || exit 1",
    ].join("\n");
    return {script, cleanup};
  } catch(e) { cleanup(); throw e; }
}
