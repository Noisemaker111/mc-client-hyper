/** Signing in: the server hash, the cipher, each login and cookie packet's answer, the session join and the opening
 *  packets, as vanilla's own classes made them with made-up keys and a made-up session service. */
import { Reader } from "./reader";
import type { Report } from "./report";

const power = (base: bigint, by: bigint, mod: bigint) => {
  let out = 1n;
  for (base %= mod; by > 0n; by >>= 1n, base = (base * base) % mod) if (by & 1n) out = (out * base) % mod;
  return out;
};

export function compareSignIn(said: Buffer, answered: Buffer, report: Report) {
  const s = new Reader(said), o = new Reader(answered, true);
  const run = (r: Reader, n: number) => { r.at += n; return r.b.subarray(r.at - n, r.at); };
  const theirs = () => run(s, s.i32());
  const ours = () => run(o, o.u32());
  const same = (check: string, cause: string, a: Buffer | string | number, b: Buffer | string | number) => {
    report.asked(check);
    const text = (v: Buffer | string | number) => (Buffer.isBuffer(v) ? v.toString("hex") : String(v));
    if (text(a) !== text(b)) report.wrong(check, cause, check, `true ${text(a).slice(0, 160)}; ours ${text(b).slice(0, 160)}`);
  };

  for (let i = 0, n = s.i32(); i < n; i++) same(`server hash, ${i}`, "another server hash (Crypt.digestData)", s.utf(), o.utf());
  for (let i = 0, n = s.i32(); i < n; i++) {
    same(`cipher out, ${i}`, "other bytes on the wire (Crypt.getCipher)", theirs(), ours());
    same(`cipher in, ${i}`, "other bytes read (Crypt.getCipher)", theirs(), ours());
  }

  for (let i = 0, n = s.i32(); i < n; i++) {
    const handled = s.utf(), sends = s.utf(), keyed = s.u8() !== 0, check = `handles ${handled}, ${i}`;
    const cause = `${handled} is answered differently (ClientHandshakePacketListenerImpl)`;
    const kind = o.u8();
    let sent: Buffer[] = [], words = "", from: number | undefined;
    let key: { hash: string; authenticate: number; secret: Buffer; body: Buffer } | undefined;
    if (kind === 0) { const id = o.u8(); sent = [Buffer.concat([Buffer.from([id]), ours()])]; }
    if (kind === 1) key = { hash: o.utf(), authenticate: o.u8(), secret: ours(), body: ours() };
    if (kind === 2) from = o.i32();
    if (kind === 3) for (let k = o.u8(); k > 0; k--) { const id = o.u8(); sent.push(Buffer.concat([Buffer.from([id]), ours()])); }
    if (kind === 4) words = o.utf();
    if (keyed) {
      const hash = s.utf(), authenticate = s.u8(), secret = theirs(), challenge = theirs(), mod = BigInt("0x" + s.utf()), secretKey = BigInt("0x" + s.utf());
      same(check, cause, `${hash} ${authenticate} ${secret.toString("hex")}`, key ? `${key.hash} ${key.authenticate} ${key.secret.toString("hex")}` : `kind ${kind}`);
      // Our key packet's padding is random: the made-up server's own key opens it, as the server would.
      const opened: string[] = [];
      for (let at = 0, part = 0; key && part < 2; part++) {
        let size = 0;
        for (let shift = 0; ; shift += 7) { const b = key.body[at++]!; size |= (b & 127) << shift; if (b < 128) break; }
        const plain = power(BigInt("0x" + key.body.subarray(at, (at += size)).toString("hex")), secretKey, mod).toString(16);
        const padded = Buffer.from(plain.padStart((mod.toString(16).length + 1) & ~1, "0"), "hex");
        const end = padded.indexOf(0, 2);
        opened.push(padded[0] === 0 && padded[1] === 2 && end >= 10 ? padded.subarray(end + 1).toString("hex") : "not padded as PKCS#1");
      }
      same(`sends ${sends}, ${i}`, "the server cannot open the key packet (ServerboundKeyPacket)", `${secret.toString("hex")} ${challenge.toString("hex")}`, opened.join(" "));
      continue;
    }
    const packets = Array.from({ length: s.u8() }, () => theirs()), gone = s.utf(), compresses = s.u8() !== 0, threshold = s.i32();
    if (compresses) same(check, cause, threshold, from ?? `kind ${kind}`);
    else if (gone) same(check, cause, gone, kind === 4 ? words : `kind ${kind}`);
    else {
      const names = [sends, "configuration/custom_payload", "configuration/client_information"];
      same(check, cause, packets.length, sent.length);
      packets.forEach((p, k) => same(`sends ${names[k]}, ${i}`, `${names[k]} goes out differently`, p, sent[k] ?? "nothing"));
    }
  }

  for (let i = 0, n = s.i32(); i < n; i++) {
    same(`join refusal, ${i}`, "the player is told something else (ClientHandshakePacketListenerImpl.authenticateServer)", s.utf(), o.utf());
    const sorted = (j: string) => JSON.stringify(Object.entries(JSON.parse(j)).sort());
    same(`join request, ${i}`, "the session service is sent something else (joinServer)", sorted(s.utf()), sorted(o.utf()));
  }
  for (let i = 0, n = s.i32(); i < n; i++) { const p = theirs(); same(`sends login/hello, ${i}`, "login/hello goes out differently", p.subarray(1), ours()); }
  for (let i = 0, n = s.i32(); i < n; i++) { const p = theirs(); same(`sends handshake/intention, ${i}`, "handshake/intention goes out differently", p.subarray(1), ours()); }
  for (let i = 0, n = s.i32(); i < n; i++) {
    const phase = i % 2 ? "play" : "configuration";
    const p = theirs(), id = o.u8(), body = ours();
    const got = Buffer.concat([Buffer.from([id]), body]);
    for (const name of [`handles ${phase}/store_cookie`, `handles ${phase}/cookie_request`, `sends ${phase}/cookie_response`]) same(`${name}, ${i}`, `a ${phase} cookie is not handed back as vanilla does`, p, got);
  }
  if (o.at !== answered.length) throw new Error(`the client answered ${answered.length - o.at} bytes more than was asked`);
}

export const families = { sign_in: compareSignIn };
