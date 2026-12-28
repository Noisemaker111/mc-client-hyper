/** What the client puts on the wire for each thing it has to say, against the bytes of vanilla's own packet for it. */
import { Reader } from "./reader";
import type { Report } from "./report";

/** Every packet of this id among the frames written, framed again, for what is said over several ticks. */
function every(wire: Buffer, id: number): Buffer {
  const found: Buffer[] = [];
  let at = 0;
  const number = () => { let n = 0, shift = 0, b = 0; do { b = wire[at++]!; n |= (b & 127) << shift; shift += 7; } while (b & 128 && at < wire.length); return n; };
  while (at < wire.length) {
    const length = number(), body = wire.subarray(at, at + length);
    if (body[0] === id) found.push(Buffer.from([length]), body);
    at += length;
  }
  return Buffer.concat(found);
}

/** The first packet of this id among the frames written: each a length, then the id and body. */
function framed(wire: Buffer, id: number): Buffer | undefined {
  let at = 0;
  const number = () => { let n = 0, shift = 0, b = 0; do { b = wire[at++]!; n |= (b & 127) << shift; shift += 7; } while (b & 128 && at < wire.length); return n; };
  while (at < wire.length) {
    const length = number(), body = wire.subarray(at, at + length);
    if (body[0] === id) return body;
    at += length;
  }
}

export function compareSends(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), story = s.utf();
    const theirs = Buffer.from(Array.from({ length: s.u16() }, () => s.u8()));
    const wire = Buffer.from(Array.from({ length: o.u32() }, () => o.u8()));
    const check = `${thing}, what it says`;
    report.asked(check);
    const ours = thing === "sends mode/continueDestroyBlock" ? every(wire, theirs[1]!) : framed(wire, theirs[0]!);
    if (ours?.equals(theirs)) continue;
    report.wrong(check, `${ours ? "it is said another way" : "nothing is said"} (${thing})`, thing, `${story}: true ${theirs.toString("hex")}; ours ${ours?.toString("hex") ?? wire.toString("hex")}`);
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { sends: compareSends };
