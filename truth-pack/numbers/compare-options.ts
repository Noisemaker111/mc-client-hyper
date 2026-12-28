/** Every setting and key: what `options.txt` holds after vanilla loads a file and saves it, against ours. */
import { Reader } from "./reader";
import type { Report } from "./report";

export function compareOptions(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const byName = (lines: string[]) => new Map(lines.map((l) => [l.slice(0, l.indexOf(":")), l.slice(l.indexOf(":") + 1)]));
  for (let files = s.i32(); files > 0; files--) {
    const file = s.utf();
    const theirs = byName(Array.from({ length: s.i32() }, () => s.utf()));
    const ours = byName(o.utf().split("\n").filter((l) => l.includes(":")));
    for (const [name, value] of theirs) {
      const check = `${name}, ${file}`, got = ours.get(name);
      report.asked(check);
      if (got === value) continue;
      report.wrong(check, got === undefined ? "a setting is not saved" : "another value is kept (Options.load & Options.save)", name, `${file}: true ${value}; ours ${got ?? "nothing"}`);
    }
    for (const name of ours.keys()) if (!theirs.has(name)) report.wrong(`${name}, ${file}`, "a line vanilla does not save", name, file);
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "options": compareOptions };
