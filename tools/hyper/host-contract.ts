/** Test the host with unpublished MMT knowledge, without editing the worker's Cargo checkout. */
import { resolve } from "node:path";
const root = process.env.MMT_ROOT ?? resolve(import.meta.dir, "../../../modding-accelerator");
const contract = await Bun.file(resolve(root, "knowledge/neoforge-network-1.21.1.json")).bytes();
const digest = new Bun.CryptoHasher("sha256").update(contract).digest("hex");
const script = `set -eu
base=$(python3 - <<'PY'
import os,pathlib,tomllib
cargo=pathlib.Path(os.environ.get("CARGO_HOME",pathlib.Path.home()/".cargo"))
rev=next(p["source"].split("#")[1] for p in tomllib.loads(pathlib.Path("Cargo.lock").read_text())["package"] if p["name"]=="mmt-layer")
print(next(p for p in (cargo/"git/checkouts").glob("*/*") if rev.startswith(p.name) and (p/"crates/mmt-layer/Cargo.toml").exists()))
PY
)
export MMT_ROOT=$(mktemp -d)
ln -s "$base/coverage" "$MMT_ROOT/coverage"
mkdir "$MMT_ROOT/knowledge"
for file in "$base"/knowledge/*; do
  if [ "$(basename "$file")" != neoforge-network-1.21.1.json ]; then ln -s "$file" "$MMT_ROOT/knowledge/"; fi
done
target="$MMT_ROOT/knowledge/neoforge-network-1.21.1.json"
echo '${Buffer.from(contract).toString("base64")}' | base64 -d > "$target"
echo "${digest}  $target" | sha256sum -c -
cargo test --locked -p horizon-mmt-host --lib
`;
const result = Bun.spawnSync(["compute","--need","cpu","--file","-"],{stdin:Buffer.from(script),stdout:"inherit",stderr:"inherit"});
process.exit(result.exitCode);
