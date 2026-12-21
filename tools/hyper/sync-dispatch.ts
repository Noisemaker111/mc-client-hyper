// Mirror MC Hyper's shared execution crates into third_party/mchyper from one pinned
// server revision. Builds use the checked-in mirror.
//
// Every mirror file that exists on the server is copied from the pin, together with
// the module folder of each copied file (`x.rs` brings `x/`), so a server-side split
// into new modules is picked up and a module the server deleted is removed. Files that
// Horizon deliberately edits are listed in `clientOwned` with the reason.
import { dirname, resolve } from "node:path";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";

export const pin = "8d0a5902d606b3cc84bc66bec2cb31d217b28661";
/** Server crate directory -> mirror crate directory. */
export const crates: Record<string, string> = {
  "mchyper-aot": "mchyper-aot",
  "mchyper-core": "mchyper-core",
  "mchyper-ir": "mchyper-ir",
  "mchyper-jvmrt": "mchyper-jvmrt-core",
};
/** Mirror paths Horizon edits on purpose; the sync leaves them alone. */
export const clientOwned: Record<string, string> = {
  "mchyper-jvmrt-core/src/lib.rs": "its IndexedVec test avoids the server-only mchyper_world dependency",
};
/** Server files that live outside the mirrored crates. */
const extras: Record<string, string> = {
  "crates/mchyper-server/src/mod_be_ticker/names.rs": "crates/horizon-mmt-runtime/src/names.rs",
  "tools/parity/compare.rs": "third_party/mchyper/compare.rs",
};
const mirroredDirs = ["src", "tests", "examples"];

const toMirror = (server: string) => {
  const [crate, ...rest] = server.split("/");
  return crates[crate] === undefined ? undefined : [crates[crate], ...rest].join("/");
};
const moduleFolder = (path: string) =>
  path.endsWith(".rs") && !/(^|\/)(lib|main|mod)\.rs$/.test(path) ? path.slice(0, -3) + "/" : undefined;

/**
 * Decide which server files to copy and which mirror files to delete.
 * `serverFiles` are relative to the server's `crates/`; `mirrorFiles` to `third_party/mchyper/`.
 */
export function planMirror(serverFiles: string[], mirrorFiles: string[]) {
  const mirrored = new Set(mirrorFiles);
  const copy = new Set(serverFiles.filter(path => {
    const dest = toMirror(path);
    return dest !== undefined && mirrored.has(dest) && !(dest in clientOwned);
  }));
  for (let grew = true; grew;) {
    grew = false;
    const folders = [...copy].map(moduleFolder).filter(folder => folder !== undefined);
    for (const path of serverFiles) {
      if (copy.has(path) || !folders.some(folder => path.startsWith(folder))) continue;
      const dest = toMirror(path);
      if (dest === undefined || dest in clientOwned) continue;
      copy.add(path);
      grew = true;
    }
  }
  const kept = new Set([...copy].map(toMirror));
  const prune = mirrorFiles.filter(path => !kept.has(path) && !(path in clientOwned));
  return { copy: [...copy].sort(), prune: prune.sort() };
}

const rewrite = (code: string) => code
  .replaceAll("mchyper_jvmrt::", "mchyper_jvmrt_core::")
  .replaceAll("mchyper_mmt::sha256_hex", "horizon_mmt::sha256::sha256_hex");

if (import.meta.main) {
  const check = Bun.argv.includes("--check");
  const root = resolve(import.meta.dir, "../..");
  const server = resolve(Bun.argv.slice(2).find(arg => arg !== "--check") ?? resolve(root, "../mc-hyper"));
  const mirror = resolve(root, "third_party/mchyper");
  const git = (...args: string[]) => {
    const result = Bun.spawnSync(["git", ...args], { cwd: server });
    if (!result.success) throw Error(result.stderr.toString());
    return result.stdout.toString();
  };
  const serverFiles = git("ls-tree", "-r", "--name-only", pin, ...Object.keys(crates).map(crate => "crates/" + crate))
    .split("\n").filter(Boolean).map(path => path.slice("crates/".length));
  const mirrorFiles = Object.values(crates).flatMap(crate => mirroredDirs.flatMap(dir => {
    const base = resolve(mirror, crate, dir);
    if (!existsSync(base)) return [];
    return [...new Bun.Glob("**/*").scanSync({ cwd: base })].map(rel => `${crate}/${dir}/${rel.replaceAll("\\", "/")}`);
  }));
  const { copy, prune } = planMirror(serverFiles, mirrorFiles);
  const updates = [
    ...copy.map(path => ({ source: "crates/" + path, dest: resolve(mirror, toMirror(path)!) })),
    ...Object.entries(extras).map(([source, dest]) => ({ source, dest: resolve(root, dest) })),
  ];
  const problems: string[] = [];
  for (const path of prune) {
    if (check) problems.push("server removed " + path);
    else rmSync(resolve(mirror, path));
  }
  for (const { source, dest } of updates) {
    const code = rewrite(git("show", pin + ":" + source));
    if (existsSync(dest) && readFileSync(dest, "utf8").replaceAll("\r\n", "\n") === code) continue;
    if (check) { problems.push("differs " + dest); continue; }
    mkdirSync(dirname(dest), { recursive: true });
    writeFileSync(dest, code);
  }
  if (problems.length) throw Error(`Mirror differs from server ${pin}:\n` + problems.join("\n"));
  console.log(`${check ? "checked" : "synced"} ${updates.length} files from ${pin.slice(0, 10)}, ${check ? 0 : prune.length} removed`);
}
