/** Stage the local version contracts over the worker's pinned MMT checkout, without modifying it. */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

export function hostContracts(root = process.env.MMT_ROOT ?? resolve(import.meta.dir, "../../../modding-accelerator")) {
  const inputs = ["crafting-remainders", "neoforge-network", "registry"].map(kind => {
    const name = kind + "-1.21.1.json";
    const bytes = readFileSync(resolve(root, "knowledge", name));
    const digest = new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
    return [name, digest, bytes.toString("base64")];
  });
  return `export MMT_ROOT="$WORK/mmt"
python3 - <<'PY' || exit 1
import base64, hashlib, os, pathlib, tomllib
cargo = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home()/".cargo"))
rev = next(p["source"].split("#")[1] for p in tomllib.loads(pathlib.Path("Cargo.lock").read_text())["package"] if p["name"] == "mmt-layer")
base = next(p for p in (cargo/"git/checkouts").glob("*/*") if rev.startswith(p.name) and (p/"crates/mmt-layer/Cargo.toml").exists())
root = pathlib.Path(os.environ["MMT_ROOT"])
knowledge = root/"knowledge"
knowledge.mkdir(parents=True)
(root/"coverage").symlink_to(base/"coverage")
for name, digest, encoded in ${JSON.stringify(inputs)}:
    data = base64.b64decode(encoded, validate=True)
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("MMT contract differs: " + name)
    (knowledge/name).write_bytes(data)
    print("MMT_CONTRACT", name, digest)
for path in (base/"knowledge").iterdir():
    target = knowledge/path.name
    if not target.exists():
        target.symlink_to(path)
PY`;
}

if (import.meta.main) {
  const script = `set -eu
WORK=$(mktemp -d)
${hostContracts()}
cargo test --locked -p horizon-mmt-host --lib
`;
  const result = Bun.spawnSync(["compute","--need","cpu","--file","-"],{stdin:Buffer.from(script),stdout:"inherit",stderr:"inherit"});
  process.exit(result.exitCode);
}
