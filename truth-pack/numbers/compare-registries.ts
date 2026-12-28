/**
 * What data packs made (biomes, enchantments, paintings and the rest), as a server sends it on joining, against what the game holds of it:
 * each thing by its name and whole value, and all of a kind in the order of their numbers. Then the same from a second server with more in it.
 */
import { Reader } from "./reader";
import type { Report } from "./report";

type Value = number | string | Value[] | { [name: string]: Value };

/** The client's own way of writing a value: `{name:value}`, `[value]`, `"text"` or a number. A name may hold a colon; the last one before a value ends it. */
function parsed(text: string): Value {
  let at = 0;
  const one = (): Value => {
    if (text[at] === "{") {
      const out: { [name: string]: Value } = {};
      for (at++; text[at] !== "}"; ) {
        const name = /[^]+?:(?=[{\["\d-])/y;
        name.lastIndex = at;
        const found = name.exec(text);
        if (!found) throw new Error(`no value at ${at} of ${text}`);
        at += found[0].length;
        out[found[0].slice(0, -1)] = one();
        if (text[at] === ",") at++;
      }
      at++;
      return out;
    }
    if (text[at] === "[") {
      const out: Value[] = [];
      for (at++; text[at] !== "]"; ) { out.push(one()); if (text[at] === ",") at++; }
      at++;
      return out;
    }
    if (text[at] === '"') { const end = text.indexOf('"', at + 1), out = text.slice(at + 1, end); at = end + 1; return out; }
    const number = /-?[\d.]+(?:e[+-]?\d+)?|-?inf|NaN/iy;
    number.lastIndex = at;
    const found = number.exec(text);
    if (!found) throw new Error(`no number at ${at} of ${text}`);
    at += found[0].length;
    return Number(found[0]);
  };
  const out = one();
  if (at !== text.length) throw new Error(`more after the value: ${text.slice(at)}`);
  return out;
}

/** The first place two values differ. The client's tags have no kind, so it writes an empty text, list or group as 0. */
function differs(want: Value | undefined, got: Value | undefined, at = ""): [string, string, string] | null {
  if (want === undefined || got === undefined) return want === got ? null : [at, JSON.stringify(want) ?? "not there", JSON.stringify(got) ?? "not there"];
  if (typeof want === "number" && typeof got === "number") return Math.abs(want - got) <= 1e-6 * Math.max(1e-3, Math.abs(want)) ? null : [at, String(want), String(got)];
  if (got === 0 && typeof want !== "number" && Object.keys(want).length === 0) return null;
  if (typeof want === "object" && typeof got === "object" && Array.isArray(want) === Array.isArray(got)) {
    for (const name of new Set([...Object.keys(want), ...Object.keys(got)])) { const d = differs((want as any)[name], (got as any)[name], at ? `${at}.${name}` : name); if (d) return d; }
    return null;
  }
  return want === got ? null : [at, JSON.stringify(want), JSON.stringify(got)];
}

export function compareRegistries(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), a = new Reader(answered, true);
  const text = (r: Reader, n: number) => { r.at += n; return r.b.toString("utf8", r.at - n, r.at); };
  const servers = s.u8();
  for (let server = 0; server < servers; server++) for (let kinds = s.u8(); kinds > 0; kinds--) {
    const kind = s.utf(), of = server ? "from a second server/" : "";
    const want = Array.from({ length: s.i32() }, () => [s.utf(), text(s, s.i32())] as const);
    const got = Array.from({ length: a.u32() }, () => [text(a, a.u32()), text(a, a.u32())] as const), held = new Map(got);
    for (const [name, value] of want) {
      const check = `${kind}/${of}${name.replace("minecraft:", "")}`, ours = held.get(name);
      report.asked(check);
      if (ours === undefined) { report.wrong(check, `the client does not hold every ${kind}`, kind, `${name} is not there`); continue; }
      const d = differs(JSON.parse(value), parsed(ours));
      if (d) report.wrong(check, `the client holds another ${d[0].split(".")[0]} of ${kind}`, kind, `${name}: ${d[0]} is ${d[1]}, ours ${d[2]}`);
    }
    const check = `${kind}/${of}in the order of their numbers`, order = (l: readonly (readonly [string, string])[]) => l.map((e) => e[0]).join(" ");
    report.asked(check);
    if (order(want) !== order(got)) report.wrong(check, `the client numbers ${kind} otherwise`, kind, `${want.length} in vanilla's order, ours ${got.length}`);
  }
  if (a.at !== answered.length) throw new Error(`the client answered ${answered.length - a.at} bytes more than was asked`);
}

export const families = { "registries": compareRegistries };
