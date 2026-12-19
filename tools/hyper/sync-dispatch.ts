// Refresh only the shared world-free Java dispatch files. Builds use the checked-in mirror.
import { dirname, resolve } from "node:path";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const pin = "03675b42270ffb3c31dc1d9af1cc265935ca513a";
const root = resolve(import.meta.dir, "../..");
const server = resolve(Bun.argv.slice(2).find(arg => arg !== "--check") ?? resolve(root, "../mc-hyper"));
const files = [
  "tools/parity/compare.rs",
  "mchyper-aot/src/cranelift_jit.rs",
  "mchyper-aot/src/real_mod_aot.rs",
  "mchyper-jvmrt/src/classloader.rs",
  "mchyper-jvmrt/src/intermediary.rs",
  "mchyper-jvmrt/src/item_fields_1_21_1.txt",
  "mchyper-jvmrt/src/mc_thunks.rs",
  "mchyper-jvmrt/src/mod_shims.rs",
  "mchyper-jvmrt/src/mod_shims/location_methods.rs",
  "mchyper-jvmrt/src/platform_loader.rs",
  "mchyper-jvmrt/src/registry_keys_1_21_1.tsv",
  "mchyper-server/src/mod_be_ticker/names.rs",
];
const updates = files.map(path => {
  const source = path.startsWith("tools/") ? path : "crates/" + path;
  const src = Bun.spawnSync(["git", "show", pin + ":" + source], { cwd: server });
  if (!src.success) throw Error(src.stderr.toString());
  const dest = path === "mchyper-server/src/mod_be_ticker/names.rs"
    ? resolve(root, "crates/horizon-mmt-runtime/src/names.rs")
    : resolve(root, "third_party/mchyper", path.replace("tools/parity/", "").replace("mchyper-jvmrt/", "mchyper-jvmrt-core/"));
  const code = src.stdout.toString()
    .replaceAll("mchyper_jvmrt::", "mchyper_jvmrt_core::")
    .replaceAll("mchyper_mmt::sha256_hex", "horizon_mmt::sha256::sha256_hex");
  return { dest, code };
});
for (const { dest, code } of updates) {
  if (existsSync(dest) && readFileSync(dest, "utf8").replaceAll("\r\n", "\n") === code) continue;
  if (Bun.argv.includes("--check")) throw Error("Dispatch mirror differs at " + dest);
  mkdirSync(dirname(dest), { recursive: true });
  writeFileSync(dest, code);
}
