#!/usr/bin/env bun
/** Bucket: tier-0 bake cache + real horizon-mod-package Manifest validation benchmark (`--tier 0`, `--json`). */

import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "../..");
const args = process.argv.slice(2);
const jsonMode = args.includes("--json");
const tierIdx = args.indexOf("--tier");
const tier = tierIdx >= 0 ? args[tierIdx + 1] : "0";

if (tier !== "0") {
  console.error("supported tiers today: --tier 0 (synthetic deterministic fixture)");
  process.exit(2);
}

const workDir = join(ROOT, ".tmp", "hyper-bucket-tier0");
rmSync(workDir, { recursive: true, force: true });
const packDir = join(workDir, "pack");
const cacheDir = join(workDir, "cache");
const stageDir = join(workDir, "staged-hmod");
mkdirSync(join(packDir, "mods"), { recursive: true });
mkdirSync(join(packDir, "assets", "minecraft", "models", "block"), { recursive: true });
mkdirSync(join(packDir, "assets", "demo_mod", "models", "block"), { recursive: true });
mkdirSync(join(packDir, "data", "demo_mod", "recipe"), { recursive: true });

writeFileSync(join(packDir, "mods", "demo-mod.jar"), "synthetic-mod-jar-tier0");
writeFileSync(
  join(packDir, "minecraftinstance.json"),
  JSON.stringify({
    gameVersion: "1.21.1",
    baseModLoader: { name: "neoforge-21.1.172", minecraftVersion: "1.21.1" },
  }),
);
writeFileSync(
  join(packDir, "assets", "minecraft", "models", "block", "cube_all.json"),
  JSON.stringify({
    elements: [
      {
        from: [0, 0, 0],
        to: [16, 16, 16],
        faces: {
          up: { texture: "#all", cullface: "up" },
          down: { texture: "#all", cullface: "down" },
          north: { texture: "#all", cullface: "north" },
          south: { texture: "#all", cullface: "south" },
          west: { texture: "#all", cullface: "west" },
          east: { texture: "#all", cullface: "east" },
        },
      },
    ],
  }),
);
for (let i = 0; i < 64; i++) {
  writeFileSync(
    join(packDir, "assets", "demo_mod", "models", "block", `block_${i}.json`),
    JSON.stringify({
      parent: "minecraft:block/cube_all",
      textures: { all: `demo_mod:block/tex_${i}` },
    }),
  );
  writeFileSync(
    join(packDir, "data", "demo_mod", "recipe", `item_${i}.json`),
    JSON.stringify({
      type: "minecraft:crafting_shaped",
      result: { id: `demo_mod:item_${i}` },
    }),
  );
}

function runCli(cliArgs: string[]) {
  const proc = Bun.spawnSync(["cargo", "run", "--quiet", "-p", "horizon-mmt-cli", "--", ...cliArgs], {
    cwd: ROOT,
    stdout: "pipe",
    stderr: "pipe",
    windowsHide: true,
  });
  if (proc.exitCode !== 0) {
    console.error(proc.stderr.toString().trim() || `cli failed: ${cliArgs.join(" ")}`);
    process.exit(1);
  }
  return JSON.parse(proc.stdout.toString());
}

const cold = runCli(["bake-pack", "--pack", packDir, "--cache", cacheDir, "--mc", "1.21.1", "--loader", "neoforge", "--json"]);
const warm = runCli(["bake-pack", "--pack", packDir, "--cache", cacheDir, "--mc", "1.21.1", "--loader", "neoforge", "--json"]);
const hmod = runCli([
  "emit-hmod",
  "--pack",
  packDir,
  "--cache",
  cacheDir,
  "--out",
  stageDir,
  "--name",
  "Tier0-Demo",
  "--mc",
  "1.21.1",
  "--loader",
  "neoforge",
  "--json",
]);

const dropin = runCli([
  "-Xmx10240m",
  "-XX:+UseG1GC",
  "--gameDir",
  packDir,
  "--version",
  "neoforge-21.1.172",
  "--username",
  "Jon",
  "--accessToken",
  "redacted-test-token",
  "--json",
]);

const pass =
  cold.assets.cache_hit === false &&
  warm.assets.cache_hit === true &&
  cold.assets.baked_models === 64 &&
  cold.assets.baked_quads === 384 &&
  cold.assets.recipe_count === 64 &&
  cold.assets.cache_key_short === warm.assets.cache_key_short &&
  hmod.parsed_by_horizon === true &&
  hmod.horizon_api === "0.2" &&
  hmod.mmt_route_hops >= 10 &&
  dropin.instance.launcher_source === "curseforge" &&
  dropin.instance.inferred_mc_version === "1.21.1" &&
  dropin.instance.inferred_loader === "neoforge" &&
  dropin.staged.parsed_by_horizon === true &&
  existsSync(hmod.manifest_path);

if (jsonMode) {
  console.log(JSON.stringify({ tier: 0, pass, cold, warm, hmod, dropin }, null, 2));
} else {
  console.log(
    `tier0 [${pass ? "PASS" : "FAIL"}] models=${cold.assets.baked_models} quads=${cold.assets.baked_quads} recipes=${cold.assets.recipe_count} hmod=${hmod.mod_id}(horizon_verified=${hmod.parsed_by_horizon},api=${hmod.horizon_api},hops=${hmod.mmt_route_hops}->${hmod.horizon_target_mc}) dropin=${dropin.instance.launcher_source}/${dropin.instance.inferred_loader} cold=${cold.assets.elapsed_us}us warm=${warm.assets.elapsed_us}us mmt=${cold.assets.mmt_fingerprint_short}`,
  );
}
process.exit(pass ? 0 : 1);
