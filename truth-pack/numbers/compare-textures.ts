/** What the card holds of every block picture, tick after tick, and its smaller copies for far off: vanilla's texture atlas against ours. */
import { Reader } from "./reader";
import type { Report } from "./report";

const FAR = 1, SHARP = 2;

export function compareTextures(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said);
  let o = 0;
  const sum = (b: Buffer, at: number, print: number) => ({ print, mean: [...b.subarray(at + 4, at + 8)] });
  for (let left = s.u16(); left > 0; left--) {
    const name = s.utf(), used = s.u8(), moves = s.u8(), moments = s.u16();
    const near = `${name}, close by`, far = `${name}, far off`;
    const found = answered[o++]!;
    const sharp = found ? answered[o++]! : 0;
    // Its smaller copies count only where the chunk builder draws by them, and a picture it draws both ways has them too.
    const judged = used & FAR ? far : used === SHARP ? `${name}, kept sharp far off` : "";
    report.asked(near);
    if (judged) report.asked(judged);
    if (!found) {
      report.wrong(near, "a picture is not on our card (TextureAtlas.upload)", name, "never loaded");
      if (judged) report.wrong(judged, "a picture is not on our card (TextureAtlas.upload)", name, "never loaded");
    } else if (used === SHARP && !sharp) report.wrong(judged, "a picture is blurred far off where vanilla keeps it sharp (RenderType.cutout)", name, "true no smaller copies ours has them");
    else if (used & FAR && sharp) report.wrong(judged, "a picture is kept sharp far off where vanilla blurs it (RenderType.cutoutMipped)", name, "true four smaller copies ours none");
    const off = [[] as string[], [] as string[]];
    for (let m = 0; m < moments; m++) {
      const tick = s.u16();
      for (let level = 0; level < 5; level++) {
        const t = sum(said, s.at, said.readUInt32BE(s.at));
        s.at += 8;
        if (!found) continue;
        const q = sum(answered, o, answered.readUInt32LE(o));
        o += 8;
        if (t.print === q.print) continue;
        off[level ? 1 : 0]!.push(`tick ${tick}${level ? `, copy ${level}` : ""}: mean colour true ${t.mean.join(",")} ours ${q.mean.join(",")}`);
      }
    }
    if (off[0]!.length) report.wrong(near, moves ? "a moving picture is not where it should be (SpriteContents.Ticker.tickAndUpload)" : "a picture is not vanilla's (SpriteContents.uploadFirstFrame)", name, `${off[0]!.length} of ${moments} moments, first ${off[0]![0]}`);
    if (off[1]!.length && used & FAR && !sharp) report.wrong(far, moves ? "the smaller copies of a moving picture (SpriteContents.InterpolationData.uploadInterpolatedFrame)" : "the smaller copies of a picture (MipmapGenerator.generateMipLevels)", name, `${off[1]!.length} of ${moments * 4}, first ${off[1]![0]}`);
  }
  if (o !== answered.length) throw new Error(`the client answered ${answered.length - o} bytes more than was asked`);
}

export const families = { "textures": compareTextures };
