/**
 * Which families a change to the client can move, read from its source: a family's answers come from one function of
 * the files in `numbers/answer/`, and everything that function names, and what those name in turn, is what it depends on.
 * A method called on a value is taken for every method of that name, so it says too many families rather than too few. What the screens and the HUD
 * depend on needs the pictures; what neither reaches (the window, the sound) no family can see.
 */
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** One top-level definition, where it is, and what its text names: `f` a function or a type, `T.f` a method of `T`, `.f` one of any type. */
interface Item { name: string; file: string; from: number; to: number; names: Set<string> }

/** The files that draw screens and the HUD. */
const SCREENS = /\/(hud|.*screen.*|container.*|book_model|title.*)\.blood$/;
const OPENS = /^(?:pub |priv |extern )*(?:fn|const|static|struct|enum|service|type|trait|impl)\s+([\w.]+)/;

export function itemsOf(file: string, text: string): Item[] {
  // A shader is text in Blood and has functions of its own.
  let quoted = false;
  const lines = text.split("\n");
  const inText = lines.map((l) => { const was = quoted; if ((l.match(/"""/g)?.length ?? 0) % 2) quoted = !quoted; return was; });
  const at = lines.flatMap((l, i) => { const m = inText[i] ? null : OPENS.exec(l); return m ? [{ i, name: m[1]! }] : []; });
  return at.map(({ i, name }, k) => {
    // The comment and derives above the next one are the next one's.
    let to = at[k + 1]?.i ?? lines.length;
    while (to > i + 1 && /^(\/\/|@|\s*$)/.test(lines[to - 1]!)) to--;
    let from = i;
    while (from > 0 && lines[from - 1]!.startsWith("@")) from--;
    const body = lines.slice(from, to).map((l) => l.replace(/\/\/.*$/, "")).join("\n");
    return { name, file, from: from + 1, to, names: new Set([
      ...[...body.matchAll(/(?<![\w.])([A-Z]\w*)(?:\.([a-z_]\w*)(?=\s*[(<]))?/g)].flatMap(([, type, method]) => (method ? [type!, `${type}.${method}`] : [type!])),
      ...[...body.matchAll(/(?<=[\w)\]?}])\s*\.([a-z_]\w*)(?=\s*[(<])/g)].map(([, method]) => `.${method}`),
      ...[...body.matchAll(/(?<![\w.])([a-z_]\w*)(?=\s*[(<])/g)].map(([, f]) => f!),
      // A function handed over by its name: `par_map(rows, pack_row)`.
      ...[...body.matchAll(/[(,]\s*([a-z]\w*_\w+)\s*(?=[,)])/g)].map(([, f]) => f!),
    ]) };
  });
}

/** Everything the definitions called `roots` depend on. */
export function reached(items: Item[], roots: string[]): Set<Item> {
  const named = Map.groupBy(items.flatMap((i) => (i.name.includes(".") ? [{ n: i.name, i }, { n: `.${i.name.split(".").at(-1)}`, i }] : [{ n: i.name, i }])), (x) => x.n);
  const of = (n: string) => (named.get(n) ?? []).map((x) => x.i);
  const seen = new Set<Item>();
  const todo = roots.flatMap(of);
  for (let item = todo.pop(); item; item = todo.pop()) {
    if (seen.has(item)) continue;
    seen.add(item);
    for (const n of item.names) for (const next of of(n)) if (!seen.has(next)) todo.push(next);
  }
  return seen;
}

const answerOf = (family: string) => `answer_${family.replaceAll("-", "_")}`;
/** What the scorer calls: it hands the family its question, and writes what goes before the answer. */
const routeOf = (family: string) => answerOf(family).replace("answer_", "route_");

/** What `answer_main` does before it asks any family: it loads the jar's models, items and atlas, so every answer depends on it. */
export function loading(items: Item[], answers: Item[], families: string[]): Set<Item> {
  const each = new Set(families.map(answerOf));
  const lost = [...each].filter((name) => !answers.some((a) => a.name === name));
  if (lost.length || !answers.some((a) => a.name === "answer_main")) throw new Error(`numbers/answer/ has no ${lost.join(", ") || "answer_main"}, so what it depends on cannot be read`);
  return reached([...items, ...answers.filter((a) => !each.has(a.name))], ["answer_main"]);
}

/** The families to score for what differs between `base` and the files as they are, and why; `null` families when all of them must be. */
export function familiesTouched(root: string, base: string, numberFamilies: string[], drawn: string[]): { families: string[]; changed: string[] } {
  const git = (...args: string[]) => spawnSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 28, windowsHide: true }).stdout;
  const all = [...numberFamilies, ...drawn];
  const files = [...git("diff", "--name-only", base, "--", "blood-client", "truth-pack").split("\n"), ...git("ls-files", "-o", "--exclude-standard", "--", "blood-client", "truth-pack").split("\n")].filter(Boolean);
  const counts = files.filter((f) => !/_tests\.blood$|\.md$/.test(f));
  if (counts.some((f) => !f.endsWith(".blood") || /\/(package|workspace)\.blood$/.test(f) || f.startsWith("truth-pack/") || !fs.existsSync(path.join(root, f)))) return { families: all, changed: counts };
  const client = path.join(root, "blood-client", "client");
  const items = fs.readdirSync(client, { withFileTypes: true }).filter((e) => e.isFile() && e.name.endsWith(".blood") && !e.name.endsWith("_tests.blood")).flatMap((e) => itemsOf(`blood-client/client/${e.name}`, fs.readFileSync(path.join(client, e.name), "utf8")));
  const asking = path.join(import.meta.dir, "numbers", "answer");
  const answers = fs.readdirSync(asking, { withFileTypes: true }).filter((e) => e.isFile() && e.name.endsWith(".blood")).flatMap((e) => itemsOf(e.name, fs.readFileSync(path.join(asking, e.name), "utf8")));
  const changed = new Set<Item>();
  for (const file of counts) {
    const here = items.filter((i) => i.file === file);
    const tracked = git("ls-files", "--", file).trim() !== "";
    if (!tracked) for (const i of here) changed.add(i);
    for (const [, from, count] of git("diff", "-U0", base, "--", file).matchAll(/^@@ -\S+ \+(\d+)(?:,(\d+))? @@/gm)) {
      const a = Number(from), b = a + Math.max(Number(count ?? 1), 1) - 1;
      for (const i of here) if (i.from <= b && i.to >= a) changed.add(i);
    }
  }
  const depends = (roots: string[]) => reached([...items, ...answers], roots);
  const by = new Map(numberFamilies.map((f) => [f, depends([answerOf(f), routeOf(f)])]));
  const loaded = loading(items, answers, numberFamilies);
  const families = numberFamilies.filter((f) => [...changed].some((c) => by.get(f)!.has(c) || loaded.has(c)));
  // The pictures judge the screens and the HUD: they are drawn for what those depend on and no number already judges.
  const screens = depends(items.filter((i) => SCREENS.test(i.file)).map((i) => i.name));
  if ([...changed].some((c) => screens.has(c) && ![...by.values()].some((s) => s.has(c)))) families.push(...drawn);
  return { families, changed: [...changed].map((c) => c.name) };
}

/** Deterministic per-family source hash covering every Blood item reachable from that family's answerer plus shared setup/manifests. */
export function familySourceHashes(root: string, numberFamilies: string[]): Map<string, string> {
  const clientDir = path.join(root, "blood-client", "client");
  const askingDir = path.join(import.meta.dir, "numbers", "answer");
  const fileLines = new Map<string, string[]>();
  const readLines = (rel: string, abs: string) => {
    const text = fs.readFileSync(abs, "utf8");
    fileLines.set(rel, text.split("\n"));
    return text;
  };
  const items = fs.readdirSync(clientDir, { withFileTypes: true }).filter((e) => e.isFile() && e.name.endsWith(".blood") && !e.name.endsWith("_tests.blood")).map((e) => e.name).sort()
    .flatMap((f) => itemsOf(`blood-client/client/${f}`, readLines(`blood-client/client/${f}`, path.join(clientDir, f))));
  const answers = fs.readdirSync(askingDir, { withFileTypes: true }).filter((e) => e.isFile() && e.name.endsWith(".blood")).map((e) => e.name).sort()
    .flatMap((f) => itemsOf(f, readLines(f, path.join(askingDir, f))));
  const allItems = [...items, ...answers];
  const shared = crypto.createHash("sha256");
  for (const extra of [
    path.join(root, "blood-client", "workspace.blood"),
    path.join(clientDir, "package.blood"),
    path.join(clientDir, "package.lock"),
    path.join(import.meta.dir, "numbers", "index.ts"),
  ]) {
    if (fs.existsSync(extra)) shared.update(path.basename(extra)).update("\0").update(fs.readFileSync(extra)).update("\0");
  }
  const cDir = path.join(clientDir, "c");
  if (fs.existsSync(cDir)) {
    const walk = (d: string) => {
      for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
        const p = path.join(d, e.name);
        if (e.isDirectory()) walk(p);
        else shared.update(path.relative(cDir, p)).update("\0").update(fs.readFileSync(p)).update("\0");
      }
    };
    walk(cDir);
  }
  const loaded = loading(items, answers, numberFamilies);
  const sharedDigest = shared.digest("hex");
  const itemText = (it: Item) => (fileLines.get(it.file) ?? []).slice(it.from - 1, it.to).join("\n");
  const out = new Map<string, string>();
  for (const f of numberFamilies) {
    const deps = reached(allItems, [answerOf(f), routeOf(f)]);
    const combined = [...new Set([...loaded, ...deps])].sort((a, b) =>
      a.file.localeCompare(b.file) || a.from - b.from || a.name.localeCompare(b.name),
    );
    const h = crypto.createHash("sha256").update(sharedDigest).update("\0").update(f).update("\0");
    for (const it of combined) h.update(it.file).update(":").update(it.name).update("\0").update(itemText(it)).update("\0");
    out.set(f, h.digest("hex").slice(0, 24));
  }
  return out;
}
