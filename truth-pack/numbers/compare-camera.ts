/** What is done to the view before anything is drawn in it: vanilla's numbers against ours, one by one. */
import { Reader } from "./reader";
import type { Report } from "./report";

const BY: Record<string, [by: string, off: number]> = {
  stride: ["GameRenderer.bobView", 1e-4], blow: ["GameRenderer.bobHurt", 1e-4], "width of the view": ["GameRenderer.tickFov & getFov", 1e-3],
  "night vision": ["GameRenderer.getNightVisionScale", 1e-4], "a boss's darkness": ["GameRenderer.getDarkenWorldAmount", 1e-4],
  // Ours stands just before the eye, nearly flat, where vanilla's lies flat on the screen: a pixel and a half apart at the most.
  "a used totem": ["GameRenderer.renderItemActivationAnimation", 1.5], nausea: ["GameRenderer.renderConfusionOverlay", 1e-3],
  "through another's eyes": ["GameRenderer.checkEntityPostEffect", 1e-4],
};

export function compareCamera(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  for (let cases = s.i32(); cases > 0; cases--) {
    const thing = s.utf(), kind = s.utf(), [by, off] = BY[thing]!;
    const theirs = Array.from({ length: s.u16() }, () => s.f32()), ours = Array.from({ length: o.u32() }, () => o.f32());
    report.asked(`${thing}: ${kind}`);
    if (ours.length === 0) { report.wrong(`${thing}: ${kind}`, `our client has no answer yet (${by})`, thing, `${kind}: ${theirs.slice(0, 16).map((v) => +v.toFixed(4)).join(" ")}`); continue; }
    const i = theirs.findIndex((v, k) => !(Math.abs(v - ours[k]!) < off));
    if (i >= 0 || ours.length !== theirs.length) report.wrong(`${thing}: ${kind}`, `another number (${by})`, thing, `${kind}: number ${i + 1} of ${theirs.length} is ${theirs[i]?.toFixed(5)}, ours ${ours[i]?.toFixed(5)}`);
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { "camera": compareCamera };
