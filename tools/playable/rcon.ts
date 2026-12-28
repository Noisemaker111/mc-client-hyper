/** The server's remote console: both servers take the same commands through it. */
import net from "node:net";

export async function rcon(port: number, password: string) {
  const sock = net.connect(port, "127.0.0.1");
  await new Promise<void>((ok, no) => { sock.once("connect", ok); sock.once("error", no); });
  let buf = Buffer.alloc(0), waiting: ((body: string) => void) | undefined;
  sock.on("data", (d) => {
    buf = Buffer.concat([buf, d]);
    while (buf.length >= 4 && buf.length >= 4 + buf.readInt32LE(0)) {
      const len = buf.readInt32LE(0), body = buf.subarray(12, 2 + len).toString();
      buf = buf.subarray(4 + len);
      waiting?.(body);
    }
  });
  const send = (type: number, body: string) => new Promise<string>((done, no) => {
    const text = Buffer.from(body), out = Buffer.alloc(14 + text.length);
    out.writeInt32LE(10 + text.length, 0); out.writeInt32LE(1, 4); out.writeInt32LE(type, 8); text.copy(out, 12);
    const late = setTimeout(() => no(new Error(`the console did not answer: ${body}`)), 5_000);
    waiting = (said) => { clearTimeout(late); done(said); };
    sock.write(out);
  });
  await send(3, password);
  return { run: (command: string) => send(2, command), close: () => sock.destroy() };
}
