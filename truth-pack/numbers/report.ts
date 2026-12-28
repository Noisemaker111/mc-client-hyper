/** What was asked, what came out wrong, and the wrong ones gathered by cause. */
export class Report {
  checks = new Map<string, number>(); // check -> how many of its answers were wrong
  why = new Map<string, string>(); // check -> its first wrong answer
  causes = new Map<string, { count: number; checks: Set<string>; things: Map<string, number>; first: string[] }>();
  constructor(public family: string) {}

  asked(check: string) { if (!this.checks.has(check)) this.checks.set(check, 0); }

  wrong(check: string, cause: string, thing: string, detail: string) {
    this.checks.set(check, (this.checks.get(check) ?? 0) + 1);
    if (!this.why.has(check)) this.why.set(check, `${cause}: ${detail}`);
    let c = this.causes.get(cause);
    if (!c) this.causes.set(cause, (c = { count: 0, checks: new Set(), things: new Map(), first: [] }));
    c.count++;
    c.checks.add(check);
    if (!c.things.has(thing) && c.first.length < 200) c.first.push(`${thing}: ${detail}`);
    c.things.set(thing, (c.things.get(thing) ?? 0) + 1);
  }

  get total() { return this.checks.size; }
  get matched() { let n = 0; for (const v of this.checks.values()) if (v === 0) n++; return n; }

  print(examples = 3) {
    console.log(`${this.family}: ${this.matched} of ${this.total} match`);
    for (const [cause, c] of [...this.causes].sort((a, b) => b[1].checks.size - a[1].checks.size)) {
      const things = [...c.things].sort((a, b) => b[1] - a[1]).map(([t]) => t);
      console.log(`\n${c.checks.size} checks, ${c.count} answers: ${cause}`);
      console.log(`  in ${things.length}: ${things.slice(0, 12).join(", ")}${things.length > 12 ? ", ..." : ""}`);
      for (const f of c.first.slice(0, examples)) console.log(`  ${f}`);
    }
  }
}
