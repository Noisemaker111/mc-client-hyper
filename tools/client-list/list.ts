#!/usr/bin/env bun
/**
 * The list: everything the 1.21.1 client does, as `AskList.java` read it from the client's own jar, marked against our
 * sources (is it here?) and the scorer's checks (does vanilla's own answer equal ours?). No status is kept by hand.
 *
 *   bun tools/client-list/list.ts                      # totals by kind
 *   bun tools/client-list/list.ts "fog rule"           # one kind, with what is missing and what differs
 *   bun tools/client-list/list.ts --nether-end         # only what belongs to the Nether, the End and caves
 *   --scores <file>   the output of `bun truth-pack/score.ts --family ... --json`; without it the scorer is run
 *   --json <file>     totals as HQ reads them     --marks <file>   every line and its state
 */
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gunzipSync } from "node:zlib";
import { NUMBER_FAMILIES } from "../../truth-pack/numbers/index";

const ROOT = join(import.meta.dir, "../..");
const FAMILIES = [...NUMBER_FAMILIES, "multiplayer_wire_actions"].join();
/** Tables copied whole from vanilla's registries: a name in one says the name is known, not that anything is done with it. */
const TABLES = ["sound_tables.blood", "item_names.blood", "vanilla_blocks.blood", "entity_model_data.blood"];
export const NETHER_END_CAVES = /nether|(^|[ _./])end($|[ _.])|end_|_end|TheEnd|EndCrystal|Ender|dragon|crystal|gateway|portal|lava|basalt|soul|crimson|warped|cave|dripstone|deep_dark|sculk/i;

export interface Thing { kind: string; name: string; where: string; proof: string }
export interface Feature { id: string; pass: boolean }
export type Marked = Thing & { state: "proven" | "differs" | "there" | "missing" };

export const things = (): Thing[] => gunzipSync(readFileSync(join(import.meta.dir, "list.tsv.gz"))).toString().trimEnd().split("\n")
  .map((l) => { const [kind, name, where, proof] = l.split("\t"); return { kind: kind!, name: name!, where: where!, proof: proof ?? "" }; });

/**
 * Every vanilla name one `@derived` note gives, as they are written: `a/B.c, d & net/minecraft/e/F.g`. After a comma or
 * `&` a lower-case word is another method of the class just named, and `G`, `G.h` or `i/G.h` a neighbour of it. Reading
 * stops at the first thing that is none of these, so prose after a note names nothing.
 */
export function derivedNames(note: string): string[] {
  const names: string[] = [];
  let owner = "";
  for (const part of note.split(/\s*(?:,|&)\s*/)) {
    const word = /^[\w/$]+(?:\.(?:<\w+>|[\w$]+))?|^<\w+>/.exec(part)?.[0];
    if (!word) break;
    let name: string;
    if (word.startsWith("net/minecraft/")) name = word;
    else if (!owner) break;
    else if (/^([a-z]\w*|<\w+>)$/.test(word)) name = `${owner}.${word}`;
    else if (/(^|\/)[A-Z]/.test(word)) name = owner.slice(0, owner.lastIndexOf("/") + 1) + word;
    else break;
    names.push(name);
    owner = name.split(".")[0]!;
    if (word !== part.replace(/\.$/, "")) break;
  }
  return names;
}

/** What the client's sources say: the vanilla code they are derived from, the names they use and the packets they touch. */
export function sources(files: Map<string, string>) {
  const derived = new Set<string>(), classes = new Set<string>(), literals = new Set<string>(), tables = new Set<string>();
  const constants: { name: string; way: string; id: number }[] = [];
  let code = "";
  for (const [file, text] of files) {
    const table = TABLES.some((t) => file.endsWith(t));
    for (const m of text.matchAll(/"((?:[^"\\\n]|\\.)*)"/g)) (table ? tables : literals).add(m[1]!);
    // One note may name several with "&" between them; a name without a class is another function of the class before it.
    for (const m of text.matchAll(/@derived (net\/minecraft\/.*)/g))
      for (const name of derivedNames(m[1]!)) {
        derived.add(name);
        classes.add(name.split(".")[0]!.split("$")[0]!);
      }
    for (const m of text.matchAll(/const (([CS])2[SC]_\w+): i32 = 0x([0-9a-fA-F]+)/g)) constants.push({ name: m[1]!, way: m[2]!, id: parseInt(m[3]!, 16) });
    code += text.replace(/^.*const [CS]2[SC]_\w+: i32 =.*$/gm, "");
  }
  // A packet is handled or sent when its number's name is used, or its number is compared or queued in its phase's branch.
  const packets = new Set<string>();
  for (const c of constants) if (new RegExp(`\\b${c.name}\\b`).test(code)) packets.add(`${/CONFIG/.test(c.name) ? "configuration" : /LOGIN_/.test(c.name) ? "login" : /STATUS_/.test(c.name) ? "status" : "play"} ${c.way === "S" ? "in" : "out"} ${c.id}`);
  const net = [...files].find(([f]) => f.endsWith("net_mc.blood"))?.[1] ?? "";
  const branch = /conn\.phase == ClientPhase\.(Login|Config|Play)\b \{/g;
  const starts = [...net.matchAll(branch)];
  for (let i = 0; i < starts.length; i++) {
    const phase = starts[i]![1] === "Config" ? "configuration" : starts[i]![1]!.toLowerCase();
    if (phase === "play") continue;
    const body = net.slice(starts[i]!.index!, starts[i + 1]?.index ?? net.length);
    for (const m of body.matchAll(/packet_id == 0x([0-9a-fA-F]+)/g)) packets.add(`${phase} in ${parseInt(m[1]!, 16)}`);
    for (const m of body.matchAll(/queue_packet\([^,]+, 0x([0-9a-fA-F]+)/g)) packets.add(`${phase} out ${parseInt(m[1]!, 16)}`);
  }
  if (/Handshake \(0x00/.test(net)) { packets.add("handshake out 0"); packets.add("login out 0"); }
  return { derived, classes, literals, tables, packets };
}
export type Sources = ReturnType<typeof sources>;

export function ourSources(): Sources {
  const files = new Map<string, string>();
  const dir = join(ROOT, "blood-client/client");
  for (const f of new Bun.Glob("*.blood").scanSync(dir)) if (!/_tests\.blood$/.test(f)) files.set(f, readFileSync(join(dir, f), "utf8"));
  return sources(files);
}

export function mark(list: Thing[], ours: Sources, features: Feature[]): Marked[] {
  const cache = new Map<string, Feature[]>();
  const asked = (proof: string) => {
    let got = cache.get(proof);
    if (!got) { const re = new RegExp(proof); cache.set(proof, (got = features.filter((f) => re.test(f.id)))); }
    return got;
  };
  const uses = (...words: string[]) => words.some((w) => ours.literals.has(w) || ours.literals.has(`minecraft:${w}`));
  const has = (t: Thing, checks: Feature[]): boolean => {
    const owner = t.where.split(".")[0]!;
    const passes = checks.some((c) => c.pass);
    switch (t.kind) {
      case "packet handled": case "packet sent": {
        const [phase, rest] = t.name.split("/") as [string, string];
        return ours.packets.has(`${phase} ${t.kind === "packet handled" ? "in" : "out"} ${rest.split(" ")[1]}`);
      }
      case "entity renderer": case "block entity renderer": return passes || ours.classes.has(owner.split("$")[0]!);
      case "model layer": case "block model": case "item model": case "block light": case "block sound": case "block pushed": case "block picture": return passes;
      case "render layer": return ours.classes.has(owner.split("$")[0]!);
      case "particle": return passes || uses(t.name);
      case "sound event": return ours.tables.has(t.name) || uses(t.name);
      case "option": return uses(t.name, `options.${t.name}`);
      case "key": return uses(t.name);
      case "level event": return passes || ours.derived.has(t.where);
      case "screen": return passes || ours.classes.has(t.where);
      case "resource pack kind": return [...ours.literals].some((l) => l.includes(`assets/minecraft/${t.name}`) || l === t.name);
      case "data pack kind": return [...ours.literals].some((l) => l.includes(`data/minecraft/${t.name}`) || l === `minecraft:${t.name}`);
      case "ambience": return t.name.endsWith(" particle") ? passes : ours.derived.has(t.where) || ours.classes.has(owner);
      case "music rule": return ours.derived.has(t.where) || (!t.where.includes(".") && ours.classes.has(t.where));
      // A rule is here when a function says it is derived from that very vanilla function: a note naming only its class
      // says nothing about the class's other functions.
      default: return ours.derived.has(t.where);
    }
  };
  return list.map((t) => {
    const checks = t.proof ? asked(t.proof) : [];
    const proven = checks.length > 0 && checks.every((c) => c.pass);
    const state = proven ? "proven" : !has(t, checks) ? "missing" : checks.length > 0 ? "differs" : "there";
    return { ...t, state };
  });
}

export function totals(marked: Marked[], product: string) {
  const kinds = new Map<string, { name: string; matched: number; present: number; total: number; leftOut: number }>();
  for (const t of marked) {
    let k = kinds.get(t.kind);
    if (!k) kinds.set(t.kind, (k = { name: t.kind, matched: 0, present: 0, total: 0, leftOut: 0 }));
    k.total++;
    if (t.state === "proven") k.matched++;
    if (t.state !== "missing") k.present++;
  }
  const parts = [...kinds.values()].sort((a, b) => (b.total - b.matched) - (a.total - a.matched));
  const sum = (f: (p: (typeof parts)[number]) => number) => parts.reduce((s, p) => s + f(p), 0);
  return { product, matched: sum((p) => p.matched), present: sum((p) => p.present), total: sum((p) => p.total), parts };
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const flag = (n: string) => { const i = args.indexOf(n); return i < 0 ? undefined : args.splice(i, 2)[1]; };
  const scores = flag("--scores"), json = flag("--json"), marks = flag("--marks");
  const narrow = args.includes("--nether-end");
  const kind = args.find((a) => !a.startsWith("--"));
  const scored = scores ? readFileSync(scores, "utf8")
    : spawnSync("bun", ["truth-pack/score.ts", "--family", FAMILIES, "--json"], { cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] }).stdout;
  const parsed = JSON.parse(scored) as { features?: Feature[]; passed?: string[]; missing?: { ids?: string[] }[] };
  const features: Feature[] = parsed.features ?? [
    ...(parsed.passed ?? []).map((id) => ({ id, pass: true })),
    ...(parsed.missing ?? []).flatMap((m) => (m.ids ?? []).map((id) => ({ id, pass: false }))),
  ];
  if (!features?.length) throw new Error("the scorer gave no checks: nothing can be proven or told apart");
  let marked = mark(things(), ourSources(), features);
  if (narrow) marked = marked.filter((t) => NETHER_END_CAVES.test(`${t.name} ${t.where.split("/").pop()}`));
  const all = totals(marked, "Hyper MC client, whole list");
  if (json) writeFileSync(json, `${JSON.stringify(all, null, 2)}\n`);
  if (marks) writeFileSync(marks, marked.map((t) => `${t.state}\t${t.kind}\t${t.name}\t${t.where}`).join("\n") + "\n");
  // Why a thing that cannot be, or is not yet, proven stands so; it changes no count.
  const why = new Map(readFileSync(join(import.meta.dir, "reasons.tsv"), "utf8").trimEnd().split("\n")
    .map((l) => { const [k, name, said] = l.split("\t"); return [`${k}\t${name}`, said!] as const; }));
  for (const key of why.keys()) if (!marked.some((t) => `${t.kind}\t${t.name}` === key) && !narrow) throw new Error(`reasons.tsv names nothing on the list: ${key}`);
  if (kind) {
    const of = marked.filter((t) => t.kind === kind);
    for (const state of ["missing", "differs", "there"] as const) {
      const these = of.filter((t) => t.state === state);
      if (these.length) console.log(`\n${state === "there" ? "there, but vanilla is not asked yet" : state}: ${these.length}\n${these.map((t) => `  ${t.name}  (${why.get(`${t.kind}\t${t.name}`) ?? t.where})`).join("\n")}`);
    }
    console.log(`\n${kind}: ${of.filter((t) => t.state === "proven").length} proven, ${of.filter((t) => t.state !== "missing").length} there, of ${of.length}`);
  } else {
    console.log("| Kind | Proven | There | All |\n|---|---|---|---|");
    for (const p of all.parts) console.log(`| ${p.name} | ${p.matched} | ${p.present} | ${p.total} |`);
    console.log(`\n${all.matched} of ${all.total} proven, ${all.present} there${narrow ? " (Nether, End and caves)" : ""}`);
  }
}
