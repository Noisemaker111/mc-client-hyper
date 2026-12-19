// Refresh only the shared world-free Java dispatch files. Builds use the checked-in mirror.
import { resolve } from "node:path";
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const pin = "1684ca7261ec3cdcbe4aebad8bdc6e264664298f";
const root = resolve(import.meta.dir, "../..");
const server = resolve(Bun.argv.slice(2).find(arg => arg !== "--check") ?? resolve(root, "../mc-hyper"));
const files = [
  "tools/parity/compare.rs",
  "mchyper-aot/src/cranelift_jit.rs",
  "mchyper-aot/src/real_mod_aot.rs",
  "mchyper-jvmrt/src/classloader.rs",
  "mchyper-jvmrt/src/intermediary.rs",
  "mchyper-jvmrt/src/mc_thunks.rs",
  "mchyper-jvmrt/src/mod_shims.rs",
  "mchyper-jvmrt/src/platform_loader.rs",
];
const updates = files.map(path => {
  const source = path.startsWith("tools/") ? path : "crates/" + path;
  const src = Bun.spawnSync(["git", "show", pin + ":" + source], { cwd: server });
  if (!src.success) throw Error(src.stderr.toString());
  const dest = resolve(root, "third_party/mchyper", path.replace("tools/parity/", "").replace("mchyper-jvmrt/", "mchyper-jvmrt-core/"));
  return { dest, code: src.stdout.toString().replaceAll("mchyper_jvmrt::", "mchyper_jvmrt_core::") };
});
for (const { dest, code } of updates) {
  if (existsSync(dest) && readFileSync(dest, "utf8").replaceAll("\r\n", "\n") === code) continue;
  if (Bun.argv.includes("--check")) throw Error("Dispatch mirror differs at " + dest);
  writeFileSync(dest, code);
}
