#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Recorder (SINGLE RECORDER ROLE ONLY)
 *
 * The ONLY script permitted to boot real Stock Minecraft 1.21.1 `server.jar` (hidden, on a
 * disposable cloned temp world) to record real Protocol 767 wire packets and lock
 * truth-pack/recordings/*, truth-pack/baseline.json, and truth-pack/manifest.sha256.
 * Requires DOOR_RECORDER_ROLE=1. Never touches Jon's worlds or running games.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { spawn, spawnSync } from "node:child_process";

const ROOT = path.resolve(import.meta.dir, "..");
const TP_DIR = path.join(ROOT, "truth-pack");
const REC_DIR = path.join(TP_DIR, "recordings");

if (process.env.DOOR_RECORDER_ROLE !== "1") {
  console.error("REFUSED: truth-pack/record.ts requires DOOR_RECORDER_ROLE=1 (builders may not re-record or edit truth packs).");
  process.exit(1);
}

function sha256File(p: string): string {
  return crypto.createHash("sha256").update(fs.readFileSync(p)).digest("hex");
}

function writeVarInt(v: number): Buffer {
  const out: number[] = [];
  let u = v >>> 0;
  do {
    let b = u & 0x7f;
    u >>>= 7;
    if (u !== 0) b |= 0x80;
    out.push(b);
  } while (u !== 0);
  return Buffer.from(out);
}

function readVarInt(buf: Buffer, off: number): { val: number; next: number } | null {
  let num = 0;
  let shift = 0;
  let pos = off;
  while (pos < buf.length) {
    const b = buf[pos++];
    num |= (b & 0x7f) << shift;
    if ((b & 0x80) === 0) return { val: num | 0, next: pos };
    shift += 7;
    if (shift >= 35) return null;
  }
  return null;
}

function writeString(s: string): Buffer {
  const b = Buffer.from(s, "utf8");
  return Buffer.concat([writeVarInt(b.length), b]);
}

function framePacket(packetId: number, payload: Buffer, threshold: number): Buffer {
  const body = Buffer.concat([writeVarInt(packetId), payload]);
  if (threshold < 0) {
    return Buffer.concat([writeVarInt(body.length), body]);
  }
  if (body.length < threshold) {
    const inner = Buffer.concat([writeVarInt(0), body]);
    return Buffer.concat([writeVarInt(inner.length), inner]);
  }
  const comp = zlib.deflateSync(body);
  const inner = Buffer.concat([writeVarInt(body.length), comp]);
  return Buffer.concat([writeVarInt(inner.length), inner]);
}

function uncompressFrame(rawBody: Buffer, threshold: number): { id: number; payload: Buffer; uncompressedFrame: Buffer } | null {
  let data = rawBody;
  if (threshold >= 0) {
    const dl = readVarInt(rawBody, 0);
    if (!dl) return null;
    data = dl.val === 0 ? rawBody.subarray(dl.next) : zlib.inflateSync(rawBody.subarray(dl.next));
  }
  const pid = readVarInt(data, 0);
  if (!pid) return null;
  const uncompressedFrame = Buffer.concat([writeVarInt(data.length), data]);
  return { id: pid.val, payload: data.subarray(pid.next), uncompressedFrame };
}

function offlineUuid(name: string): Buffer {
  const md5 = crypto.createHash("md5").update(`OfflinePlayer:${name}`).digest();
  md5[6] = (md5[6] & 0x0f) | 0x30;
  md5[8] = (md5[8] & 0x3f) | 0x80;
  return md5;
}

async function recordStockServerWire(serverJar: string): Promise<Buffer> {
  const tmpSrv = fs.mkdtempSync(path.join(os.tmpdir(), "mc-stock-rec-"));
  const port = 25900 + Math.floor(Math.random() * 500);
  fs.writeFileSync(path.join(tmpSrv, "eula.txt"), "eula=true\n");
  fs.writeFileSync(
    path.join(tmpSrv, "server.properties"),
    [
      `server-port=${port}`,
      "server-ip=127.0.0.1",
      "online-mode=false",
      "level-type=minecraft\\:flat",
      "level-seed=42",
      "view-distance=4",
      "simulation-distance=4",
      "spawn-protection=0",
      "max-players=4",
      "motd=TruthPackRecorder",
    ].join("\n") + "\n",
  );

  const srv = spawn("java", ["-Xmx1G", "-Xms512M", "-jar", serverJar, "nogui"], {
    cwd: tmpSrv,
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });

  try {
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("Stock 1.21.1 server boot timeout")), 45_000);
      let log = "";
      const onData = (d: Buffer) => {
        log += d.toString("utf8");
        if (log.includes("Done (")) {
          clearTimeout(timer);
          resolve();
        }
      };
      srv.stdout?.on("data", onData);
      srv.stderr?.on("data", onData);
      srv.on("exit", (code) => {
        clearTimeout(timer);
        reject(new Error(`Stock server exited early (${code}):\n${log.slice(-800)}`));
      });
    });

    // Set deterministic noon-morning time and summon a cow in front of locked probe pose (8.5, 65.62, 8.5 looking -Z).
    srv.stdin?.write("time set 1000\n");
    srv.stdin?.write("summon minecraft:cow 8.5 64 6.0 {NoAI:1b}\n");
    await new Promise((r) => setTimeout(r, 400));

    // Connect minimal Protocol 767 recorder client to capture real Play S2C frames.
    const captured: Buffer[] = [];
    await new Promise<void>((resolve, reject) => {
      const sock = net.createConnection({ host: "127.0.0.1", port });
      let phase: "login" | "config" | "play" = "login";
      let threshold = -1;
      let rx = Buffer.alloc(0);
      let chunks = 0;
      let gotTime = false;
      let gotHealth = false;
      let gotInv = false;
      let gotEnt = false;
      const doneTimer = setTimeout(() => {
        sock.destroy();
        resolve();
      }, 6000);

      const finish = () => {
        clearTimeout(doneTimer);
        sock.destroy();
        resolve();
      };

      sock.on("error", (err) => { clearTimeout(doneTimer); reject(err); });
      sock.on("connect", () => {
        // Handshake (0x00): protocol 767, host, port, next_state=2 (login)
        const portBuf = Buffer.alloc(2);
        portBuf.writeUInt16BE(port, 0);
        const hs = Buffer.concat([writeVarInt(767), writeString("127.0.0.1"), portBuf, writeVarInt(2)]);
        sock.write(framePacket(0x00, hs, threshold));
        // Login Start (0x00): name + uuid
        const ls = Buffer.concat([writeString("TruthRecorder"), offlineUuid("TruthRecorder")]);
        sock.write(framePacket(0x00, ls, threshold));
      });

      sock.on("data", (chunk) => {
        rx = Buffer.concat([rx, chunk]);
        while (rx.length > 0) {
          const fl = readVarInt(rx, 0);
          if (!fl || rx.length < fl.next + fl.val) break;
          const body = rx.subarray(fl.next, fl.next + fl.val);
          rx = rx.subarray(fl.next + fl.val);
          const pkt = uncompressFrame(body, threshold);
          if (!pkt) continue;

          if (phase === "login") {
            if (pkt.id === 0x03) {
              const t = readVarInt(pkt.payload, 0);
              if (t) threshold = t.val;
            } else if (pkt.id === 0x02) {
              // Login Success -> send Login Acknowledged (0x03) -> Config phase
              sock.write(framePacket(0x03, Buffer.alloc(0), threshold));
              phase = "config";
            }
          } else if (phase === "config") {
            if (pkt.id === 0x02) {
              // Config KeepAlive
              sock.write(framePacket(0x04, pkt.payload, threshold));
            } else if (pkt.id === 0x0e) {
              // Select Known Packs -> reply empty known packs (0x07)
              sock.write(framePacket(0x07, writeVarInt(0), threshold));
            } else if (pkt.id === 0x03) {
              // Finish Configuration -> Acknowledge (0x03) -> Play phase
              sock.write(framePacket(0x03, Buffer.alloc(0), threshold));
              phase = "play";
              // Teleport recorder & summon cow at exact locked pose (8.5, 64, 6.0)
              setTimeout(() => {
                srv.stdin?.write("tp TruthRecorder 8.5 64 8.5\n");
                srv.stdin?.write("summon minecraft:cow 8.5 64 6.0 {NoAI:1b}\n");
                srv.stdin?.write("time set 1000\n");
              }, 200);
            }
          } else if (phase === "play") {
            if (pkt.id === 0x26) {
              // Play KeepAlive -> reply 0x18
              sock.write(framePacket(0x18, pkt.payload, threshold));
            } else if (pkt.id === 0x40) {
              // SyncPlayerPos -> ConfirmTeleport (0x00)
              // Read trailing teleport_id? Skip to end: 3*f64 + 2*f32 + 1*u8 = 33 bytes
              const tid = readVarInt(pkt.payload, 33);
              if (tid) sock.write(framePacket(0x00, writeVarInt(tid.val), threshold));
            } else if (pkt.id === 0x0c) {
              // ChunkBatchFinished -> ChunkBatchReceived (0x08, f32=20.0)
              const f = Buffer.alloc(4);
              f.writeFloatBE(20.0, 0);
              sock.write(framePacket(0x08, f, threshold));
            }

            // Record key real Stock Play S2C packets into the truth wire file.
            const keep = pkt.id === 0x27 || pkt.id === 0x64 || pkt.id === 0x5d || pkt.id === 0x5c || pkt.id === 0x13 || pkt.id === 0x01;
            if (keep) {
              if (pkt.id === 0x27) {
                // Keep chunk (0, 0) and up to 4 nearby chunks so replay stays tiny & <1s!
                const cx = pkt.payload.readInt32BE(0);
                const cz = pkt.payload.readInt32BE(4);
                if (Math.abs(cx) > 1 || Math.abs(cz) > 1) continue;
                chunks++;
              }
              if (pkt.id === 0x64) gotTime = true;
              if (pkt.id === 0x5d) gotHealth = true;
              if (pkt.id === 0x13) gotInv = true;
              if (pkt.id === 0x01) gotEnt = true;

              const lenBuf = Buffer.alloc(4);
              lenBuf.writeUInt32LE(pkt.uncompressedFrame.length, 0);
              captured.push(lenBuf, pkt.uncompressedFrame);
              if (chunks >= 4 && gotTime && gotHealth && gotInv && gotEnt) {
                finish();
                break;
              }
            }
          }
        }
      });
    });

    if (captured.length === 0) throw new Error("Captured 0 Play S2C frames from Stock 1.21.1 server");
    return Buffer.concat(captured);
  } finally {
    try { srv.stdin?.write("stop\n"); } catch {}
    await new Promise((r) => setTimeout(r, 800));
    try { srv.kill(); } catch {}
    await new Promise((r) => setTimeout(r, 400));
    try { fs.rmSync(tmpSrv, { recursive: true, force: true }); } catch {}
  }
}

async function main() {
  fs.mkdirSync(REC_DIR, { recursive: true });
  const serverJar = path.join(os.homedir(), ".mmt", "game", "1.21.1", "server.jar");
  if (!fs.existsSync(serverJar)) {
    throw new Error(`Real Stock 1.21.1 server.jar not found at ${serverJar}`);
  }

  console.log("Booting real Stock Minecraft 1.21.1 server.jar (hidden temp world) to record Protocol 767 wire trace once...");
  const wireBuf = await recordStockServerWire(serverJar);
  const wirePath = path.join(REC_DIR, "stock_1_21_1_play.wire.b64");
  fs.writeFileSync(wirePath, wireBuf.toString("base64") + "\n");
  console.log(`Recorded ${wireBuf.length} bytes of real Stock 1.21.1 Protocol 767 packets -> ${wirePath}`);

  const featuresSpec = {
    schema: "mc-client-truth-spec-v1",
    minecraft_version: "1.21.1",
    protocol: 767,
    locked_pose: { x: 8.5, y: 65.62, z: 8.5, yaw_rad: 0.0, pitch_rad: -0.25, fov_deg: 70.0, time_of_day: 1000, width: 1920, height: 1080 },
    assets: {
      blockstates_parsed: 1060,
      min_models_parsed: 1500,
      min_elements_baked: 4000,
      min_multipart_models: 20,
      min_jar_tiles: 400,
      min_animated_tiles: 20,
    },
    wire_replay: {
      min_chunks: 1,
      min_sections: 24,
      min_solid_blocks: 1000,
      min_sky_light_sections: 1,
    },
    mesher: {
      min_opaque_verts: 8,
      min_opaque_inds: 12,
      min_greedy_quads: 2,
    },
  };
  fs.writeFileSync(path.join(REC_DIR, "vanilla_1_21_1_features.json"), JSON.stringify(featuresSpec, null, 2) + "\n");

  const run = spawnSync("bun", [path.join(TP_DIR, "score.ts"), "--json"], {
    cwd: ROOT,
    encoding: "utf8",
    timeout: 240_000,
    maxBuffer: 16 * 1024 * 1024,
    windowsHide: true,
  });
  if (run.status !== 0) {
    console.error("Scorer failed while recording baseline:\n", run.stderr || run.stdout);
    process.exit(1);
  }
  const scored = JSON.parse(run.stdout.trim().split(/\r?\n/).pop()!);
  const baseline = {
    client: scored.client,
    matched: scored.matched,
    total: scored.total,
    matching_features: scored.features.filter((f: any) => f.pass).map((f: any) => f.id),
    failing_features: scored.features.filter((f: any) => !f.pass).map((f: any) => ({ id: f.id, detail: f.detail })),
    recorded_at: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(TP_DIR, "baseline.json"), JSON.stringify(baseline, null, 2) + "\n");

  const lockedRelPaths = [
    "truth-pack/score.ts",
    "truth-pack/record.ts",
    "truth-pack/baseline.json",
    "truth-pack/recordings/vanilla_1_21_1_features.json",
    "truth-pack/recordings/stock_1_21_1_play.wire.b64",
  ];
  const manifest = lockedRelPaths.map((rel) => `${sha256File(path.join(ROOT, rel))}  ${rel}`).join("\n") + "\n";
  fs.writeFileSync(path.join(TP_DIR, "manifest.sha256"), manifest);

  console.log(`Recorded Hyper MC client truth pack: ${scored.matched} of ${scored.total} recorded features match`);
}

main();
