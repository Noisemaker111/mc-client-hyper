/** The light around a block that changed, cell by cell: vanilla's own light engine against ours. */
import { Reader } from "./reader";
import type { Report } from "./report";

export function compareLight(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said);
  let o = 0;
  for (let steps = s.i32(); steps > 0; steps--) {
    const thing = s.utf(), step = s.utf(), [x0, y0, z0, wide, high, deep] = Array.from({ length: 6 }, () => s.u8()) as [number, number, number, number, number, number];
    for (const [layer, by] of [["sky", 4], ["block", 0]] as const) {
      const check = `${thing}/${step}, ${layer} light`;
      report.asked(check);
      let off = 0, first = "", brighter = 0;
      for (let i = 0; i < wide * high * deep; i++) {
        const t = (said[s.at + i]! >> by) & 15, q = (answered[o + i]! >> by) & 15;
        if (t === q) continue;
        off++;
        if (q > t) brighter++;
        first ||= `${x0 + (i % wide)},${y0 + Math.floor(i / wide / deep)},${z0 + (Math.floor(i / wide) % deep)} true ${t} ours ${q}`;
      }
      if (off) report.wrong(check, `${layer} light ${brighter === off ? "too bright" : brighter === 0 ? "too dark" : "off both ways"} after a block is ${/again/.test(step) ? "taken away" : "put down"} (LightEngine.runLightUpdates)`, thing, `${step}: ${off} cells, first ${first}`);
    }
    s.at += wide * high * deep; o += wide * high * deep;
  }
  if (o !== answered.length) throw new Error(`the client answered ${answered.length - o} bytes more than was asked`);
}

export const families = { "light": compareLight };
