/**
 * What the game holds of each kind of file: its own alone, and with resource packs over it that each do one thing to every kind.
 * A file is right when it is there, or not there, as in vanilla, with the same bytes. English is held as words, not as a file.
 */
import crypto from "node:crypto";
import { Reader } from "./reader";
import type { Report } from "./report";

const sum = (words: string) => { const b = Buffer.from(words, "utf8"); return `${b.length} ${crypto.createHash("sha1").update(b).digest("hex").slice(0, 16)}`; };

export function comparePacks(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), a = new Reader(answered, true);
  const words = () => { const n = a.u32(); a.at += n; return answered.toString("utf8", a.at - n, a.at); };
  const held = (kind: string) => {
    const all = new Map<string, string>();
    for (let n = a.u32(); n > 0; n--) { const at = words(), is = words(); all.set(at, kind === "lang" ? sum(is) : is.slice(0, is.indexOf(" ") + 17)); }
    for (const at of all.keys()) if (at.endsWith(".mcmeta") && !all.has(at.slice(0, -7))) all.delete(at); // the card of no picture: the game has one, and never looks at it
    return all;
  };
  const theirs = () => { const n = s.u32(); s.at += 8; return `${n} ${said.toString("hex", s.at - 8, s.at)}`; };
  for (let kinds = s.u8(); kinds > 0; kinds--) {
    const kind = s.utf(), alone = held(kind), under = held(kind), own = new Map<string, string>();
    for (let n = s.i32(); n > 0; n--) { const at = s.utf(); own.set(at, theirs()); }
    const tell = (check: string, at: string, want: string | undefined, got: string | undefined) => {
      report.asked(`${kind}/${check}`);
      if (want === got) return;
      const cause = alone.size === 0 && under.size === 0 ? "the client reads no file of this kind" : `${check}: ${want === undefined ? "the client has it all the same" : got === undefined ? "the client lacks it" : "the client has another"}`;
      report.wrong(`${kind}/${check}`, cause, kind, `${at} is ${want ?? "not there"}, ours ${got ?? "not there"}`);
    };
    const all = (check: string, want: Map<string, string>, got: Map<string, string>) => {
      report.asked(`${kind}/${check}`);
      for (const at of new Set([...want.keys(), ...got.keys()])) if (want.get(at) !== got.get(at)) tell(check, at, want.get(at), got.get(at));
    };
    if (own.size) all("the game's own", own, alone);
    for (let n = s.i32(); n > 0; n--) {
      const at = s.utf(), check = s.utf(), there = s.u8() ? theirs() : undefined;
      tell(check, at, there, under.get(at));
      own.delete(at); under.delete(at);
    }
    if (own.size) all("what no pack touches", own, under);
  }
}

export const families = { "packs": comparePacks };
