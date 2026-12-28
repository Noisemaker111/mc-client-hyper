/** A tap between a client and a server: passes every byte through untouched and keeps each protocol 767 packet. */
import net from "node:net";
import { inflateSync } from "node:zlib";

export type State = "handshake" | "status" | "login" | "configuration" | "play";
export type Packet = { to: "server" | "client"; state: State; id: number; body: Buffer; tick: number };

export function varint(b: Buffer, at: number): [number, number] | null {
  let v = 0;
  for (let i = 0; i < 5; i++) {
    if (at + i >= b.length) return null;
    v |= (b[at + i]! & 0x7f) << (7 * i);
    if (!(b[at + i]! & 0x80)) return [v, at + i + 1];
  }
  return null;
}

export async function tap(serverPort: number) {
  const packets: Packet[] = [];
  const clock = { tick: -1 };
  const open: net.Socket[] = [];
  const srv = net.createServer((client) => {
    const server = net.connect(serverPort, "127.0.0.1");
    open.push(client, server);
    // Each way has its own state: it changes when that side says it is done with the old one.
    const state: Record<"server" | "client", State> = { server: "handshake", client: "login" };
    let compressed = false;
    const read = (to: "server" | "client") => {
      let buf = Buffer.alloc(0);
      return (chunk: Buffer) => {
        buf = Buffer.concat([buf, chunk]);
        for (;;) {
          const len = varint(buf, 0);
          if (!len || len[1] + len[0] > buf.length) return;
          let frame = buf.subarray(len[1], len[1] + len[0]);
          buf = buf.subarray(len[1] + len[0]);
          if (compressed) {
            const [size, at] = varint(frame, 0)!;
            frame = size === 0 ? frame.subarray(at) : inflateSync(frame.subarray(at));
          }
          const [id, at] = varint(frame, 0)!;
          const body = Buffer.from(frame.subarray(at));
          const now = state[to];
          packets.push({ to, state: now, id, body, tick: clock.tick });
          if (to === "server") {
            if (now === "handshake") state.server = body.at(-1) === 1 ? "status" : "login";
            else if (now === "login" && id === 0x03) state.server = "configuration";
            else if (now === "configuration" && id === 0x03) state.server = "play";
            else if (now === "play" && id === 0x0c) state.server = "configuration"; // acknowledges a reconfiguration
          } else {
            if (now === "login" && id === 0x03) compressed = true;
            else if (now === "login" && id === 0x02) state.client = "configuration";
            else if (now === "configuration" && id === 0x03) state.client = "play";
            else if (now === "play" && id === 0x69) state.client = "configuration"; // start_configuration
          }
        }
      };
    };
    const up = read("server"), down = read("client");
    client.on("data", (d) => { server.write(d); up(d); });
    server.on("data", (d) => { client.write(d); down(d); });
    client.on("close", () => server.destroy());
    server.on("close", () => client.destroy());
    client.on("error", () => {});
    server.on("error", () => {});
  });
  await new Promise<void>((done) => srv.listen(0, "127.0.0.1", done));
  return {
    port: (srv.address() as net.AddressInfo).port,
    packets,
    clock,
    close: () => { for (const s of open) s.destroy(); srv.close(); },
  };
}
