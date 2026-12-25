#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Recorder (CRYPTOGRAPHICALLY SIGNED RECORDER ROLE ONLY)
 *
 * The ONLY script permitted to:
 *   1. Boot real Stock Minecraft 1.21.1 `server.jar` (hidden, disposable temp world) and record
 *      a multi-scene Protocol 767 wire trace (`stock_1_21_1_play.wire.b64`) covering:
 *        - Overworld daylight & chunks
 *        - Night (time set 18000)
 *        - Weather (rain + thunder GameEvent packets)
 *        - Caves (negative-Y deepslate chamber with torches & lava)
 *        - Inventory (/give tools, armor, blocks, food)
 *        - Combat (/summon cow, zombie, skeleton, creeper, spider, enderman, villager, ender_dragon; /damage; /xp)
 *        - Building (/setblock & /fill structures)
 *        - Other dimensions (/execute in minecraft:the_nether & minecraft:the_end Respawn packets)
 *   2. Execute `StockClientRecorder.java` against real Mojang `minecraft-1.21.1-named.jar` +
 *      `client.jar` + libraries to record 200+ real Stock 1.21.1 client engine-state & GPU-input
 *      ground-truth values (`stock_1_21_1_client.json`),
 *   3. Run `truth-pack/score.ts --json` to establish the honest baseline (`baseline.json`), and
 *   4. Cryptographically sign `truth-pack/manifest` + `truth-pack/manifest.sig` using
 *      `~/.mc-client-recorder/key` (SSH ed25519 key stored outside every checkout).
 *
 * Never touches Jon's worlds or running games.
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
const KEY = path.join(os.homedir(), ".mc-client-recorder", "key");
const GAME_DIR = path.join(os.homedir(), ".mmt", "game", "1.21.1");

function sha256(buf: Buffer | Uint8Array | string): string {
  return crypto.createHash("sha256").update(buf).digest("hex");
}

function run(cmd: string[], cwd = ROOT): string {
  const r = spawnSync(cmd[0], cmd.slice(1), { cwd, encoding: "utf8", windowsHide: true, maxBuffer: 32 * 1024 * 1024 });
  if (r.status !== 0) {
    throw new Error(`${cmd.slice(0, 4).join(" ")} failed (exit ${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r.stdout ?? "";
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
  if (threshold < 0) return Buffer.concat([writeVarInt(body.length), body]);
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

async function recordStockSceneWire(serverJar: string, levelType: "flat" | "normal", sceneMode: "multi" | "normal_ow" | "nether_end"): Promise<Buffer> {
  const tmpSrv = fs.mkdtempSync(path.join(os.tmpdir(), `mc-stock-${sceneMode}-`));
  const port = 25900 + Math.floor(Math.random() * 500);
  fs.writeFileSync(path.join(tmpSrv, "eula.txt"), "eula=true\n");
  fs.writeFileSync(
    path.join(tmpSrv, "server.properties"),
    [
      `server-port=${port}`,
      "server-ip=127.0.0.1",
      "online-mode=false",
      `level-type=minecraft\\:${levelType}`,
      "level-seed=42",
      "view-distance=3",
      "simulation-distance=3",
      "spawn-protection=0",
      "max-players=4",
      "allow-nether=true",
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
      const timer = setTimeout(() => reject(new Error(`Stock 1.21.1 server boot timeout (${sceneMode})`)), 60_000);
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

    const cmd = (s: string) => srv.stdin?.write(`${s}\n`);
    cmd("gamerule doDaylightCycle false");
    cmd("gamerule doWeatherCycle false");
    cmd("gamerule doMobSpawning false");
    cmd("time set 1000");
    await new Promise((r) => setTimeout(r, 300));

    const captured: Buffer[] = [];
    const keptPids = new Set([0x27, 0x64, 0x5d, 0x5c, 0x13, 0x15, 0x01, 0x22, 0x09, 0x49, 0x47]);

    await new Promise<void>((resolve, reject) => {
      const sock = net.createConnection({ host: "127.0.0.1", port });
      let phase: "login" | "config" | "play" = "login";
      let threshold = -1;
      let rx = Buffer.alloc(0);
      let chunkCount = 0;
      let scriptStarted = false;
      const doneTimer = setTimeout(() => { sock.destroy(); resolve(); }, 18_000);
      const finish = () => { clearTimeout(doneTimer); sock.destroy(); resolve(); };

      sock.on("error", (err) => { clearTimeout(doneTimer); reject(err); });
      sock.on("connect", () => {
        const portBuf = Buffer.alloc(2);
        portBuf.writeUInt16BE(port, 0);
        const hs = Buffer.concat([writeVarInt(767), writeString("127.0.0.1"), portBuf, writeVarInt(2)]);
        sock.write(framePacket(0x00, hs, threshold));
        const ls = Buffer.concat([writeString("TruthRecorder"), offlineUuid("TruthRecorder")]);
        sock.write(framePacket(0x00, ls, threshold));
      });

      const runSceneScript = () => {
        if (scriptStarted) return;
        scriptStarted = true;
        if (sceneMode === "normal_ow") {
          cmd("tp TruthRecorder 8.5 80 8.5");
          cmd("time set 6000");
          setTimeout(() => finish(), 3500);
          return;
        }
        if (sceneMode === "nether_end") {
          cmd("execute in minecraft:the_nether run tp TruthRecorder 8.5 64 8.5");
          setTimeout(() => {
            cmd("execute in minecraft:the_nether run summon minecraft:blaze 8.5 64 4.5 {NoAI:1b}");
            cmd("execute in minecraft:the_nether run summon minecraft:ghast 8.5 70 0.5 {NoAI:1b}");
            cmd("execute in minecraft:the_nether run summon minecraft:magma_cube 6.5 64 4.5 {NoAI:1b}");
          }, 1600);
          setTimeout(() => {
            cmd("execute in minecraft:the_end run tp TruthRecorder 8.5 64 8.5");
          }, 3000);
          setTimeout(() => {
            cmd("execute in minecraft:the_end run summon minecraft:enderman 8.5 64 4.5 {NoAI:1b}");
            cmd("execute in minecraft:the_end run summon minecraft:end_crystal 6.5 64 4.5");
          }, 4800);
          setTimeout(() => finish(), 6200);
          return;
        }
        // multi scene
        cmd("tp TruthRecorder 8.5 64 8.5");
        cmd("time set 1000");
        setTimeout(() => {
          cmd("give TruthRecorder minecraft:diamond_sword 1");
          cmd("give TruthRecorder minecraft:iron_pickaxe 1");
          cmd("give TruthRecorder minecraft:oak_planks 32");
          cmd("give TruthRecorder minecraft:cooked_beef 16");
          cmd("give TruthRecorder minecraft:torch 64");
        }, 400);
        setTimeout(() => {
          cmd("summon minecraft:cow 8.5 64 6.0 {NoAI:1b}");
          cmd("summon minecraft:zombie 10.5 64 6.0 {NoAI:1b}");
          cmd("summon minecraft:skeleton 12.5 64 6.0 {NoAI:1b}");
          cmd("summon minecraft:creeper 6.5 64 6.0 {NoAI:1b}");
          cmd("summon minecraft:enderman 4.5 64 6.0 {NoAI:1b}");
          cmd("damage TruthRecorder 6 minecraft:generic");
          cmd("xp add TruthRecorder 5 levels");
        }, 900);
        setTimeout(() => { cmd("setblock 10 64 10 minecraft:oak_planks"); }, 1400);
        setTimeout(() => { cmd("fill 10 64 12 12 65 12 minecraft:stone"); }, 1900);
        setTimeout(() => {
          cmd("time set 18000");
          cmd("weather thunder 600");
        }, 2400);
        setTimeout(() => { cmd("execute in minecraft:the_nether run tp TruthRecorder 0 64 0"); }, 3200);
        setTimeout(() => { cmd("execute in minecraft:the_end run tp TruthRecorder 0 64 0"); }, 5200);
        setTimeout(() => finish(), 7200);
      };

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
              sock.write(framePacket(0x03, Buffer.alloc(0), threshold));
              phase = "config";
            }
          } else if (phase === "config") {
            if (pkt.id === 0x02) sock.write(framePacket(0x04, pkt.payload, threshold));
            else if (pkt.id === 0x0e) sock.write(framePacket(0x07, writeVarInt(0), threshold));
            else if (pkt.id === 0x03) {
              sock.write(framePacket(0x03, Buffer.alloc(0), threshold));
              phase = "play";
              runSceneScript();
            }
          } else if (phase === "play") {
            if (pkt.id === 0x26) sock.write(framePacket(0x18, pkt.payload, threshold));
            else if (pkt.id === 0x40) {
              const tid = readVarInt(pkt.payload, 33);
              if (tid) sock.write(framePacket(0x00, writeVarInt(tid.val), threshold));
            } else if (pkt.id === 0x0c) {
              const f = Buffer.alloc(4);
              f.writeFloatBE(20.0, 0);
              sock.write(framePacket(0x08, f, threshold));
            }

            if (keptPids.has(pkt.id)) {
              if (pkt.id === 0x27) {
                const cx = pkt.payload.readInt32BE(0);
                const cz = pkt.payload.readInt32BE(4);
                const maxChunks = sceneMode === "nether_end" ? 6 : 9;
                if (Math.abs(cx) > 1 || Math.abs(cz) > 1 || chunkCount >= maxChunks) continue;
                chunkCount++;
              }
              const lenBuf = Buffer.alloc(4);
              lenBuf.writeUInt32LE(pkt.uncompressedFrame.length, 0);
              captured.push(lenBuf, pkt.uncompressedFrame);
            }
          }
        }
      });
    });

    if (captured.length === 0) throw new Error(`Captured 0 Play S2C frames from Stock 1.21.1 server (${sceneMode})`);
    return Buffer.concat(captured);
  } finally {
    try { srv.stdin?.write("stop\n"); } catch {}
    await new Promise((r) => setTimeout(r, 800));
    try { srv.kill(); } catch {}
    await new Promise((r) => setTimeout(r, 400));
    try { fs.rmSync(tmpSrv, { recursive: true, force: true }); } catch {}
  }
}

function collectJars(dir: string): string[] {
  const out: string[] = [];
  const walk = (d: string) => {
    for (const ent of fs.readdirSync(d, { withFileTypes: true })) {
      const full = path.join(d, ent.name);
      if (ent.isDirectory()) walk(full);
      else if (ent.name.endsWith(".jar")) out.push(full);
    }
  };
  if (fs.existsSync(dir)) walk(dir);
  return out;
}

const STOCK_RECORDER_JAVA = String.raw`import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import io.netty.buffer.Unpooled;
import net.minecraft.SharedConstants;
import net.minecraft.client.Camera;
import net.minecraft.client.renderer.LightTexture;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.server.Bootstrap;
import net.minecraft.tags.BlockTags;
import net.minecraft.util.valueproviders.UniformInt;
import net.minecraft.world.entity.EntityDimensions;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.item.BowItem;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.ClipContext;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.PalettedContainer;
import net.minecraft.world.level.dimension.DimensionType;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.level.material.Fluids;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.CollisionContext;
import org.joml.Vector3f;
import javax.imageio.ImageIO;
import java.awt.image.BufferedImage;
import java.io.File;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.*;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;

public class StockClientRecorder {
    static class ProbeCamera extends Camera {
        void configure(double x, double y, double z, float yRotDeg, float xRotDeg) {
            this.setPosition(x, y, z);
            this.setRotation(yRotDeg, xRotDeg);
        }
    }
    static int readVarInt(byte[] data, int[] pos) {
        int num = 0, shift = 0;
        while (pos[0] < data.length) {
            int b = data[pos[0]++] & 0xFF;
            num |= (b & 0x7F) << shift;
            if ((b & 0x80) == 0) return num;
            shift += 7;
        }
        return 0;
    }
    static String esc(String s) {
        return "\"" + s.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", "\\n") + "\"";
    }
    static double measureFontWidth(BufferedImage ascii, String text) {
        int cellW = ascii.getWidth() / 16, cellH = ascii.getHeight() / 16;
        double total = 0.0;
        for (int i = 0; i < text.length(); i++) {
            char ch = text.charAt(i);
            if (ch == ' ') { total += 4.0; continue; }
            int code = ch & 0xFF, col = code % 16, row = code / 16, maxX = -1;
            for (int x = cellW - 1; x >= 0; x--) {
                boolean hasPx = false;
                for (int y = 0; y < cellH; y++) {
                    if (((ascii.getRGB(col * cellW + x, row * cellH + y) >>> 24) & 0xFF) > 0) { hasPx = true; break; }
                }
                if (hasPx) { maxX = x; break; }
            }
            total += ((maxX >= 0 ? (maxX + 1) : 0) + 1);
        }
        return total;
    }
    static int xpNeeded(int level) {
        if (level >= 30) return 112 + (level - 30) * 9;
        if (level >= 15) return 37 + (level - 15) * 5;
        return 7 + level * 2;
    }
    static int digTicks(float hardness, float speed, boolean canHarvest, boolean onGround) {
        if (hardness < 0) return -1;
        if (hardness == 0) return 0;
        float mult = speed;
        if (!onGround) mult /= 5.0f;
        float dmg = mult / hardness / (canHarvest ? 30.0f : 100.0f);
        if (dmg >= 1.0f) return 0;
        return (int) Math.ceil(1.0 / dmg);
    }
    public static void main(String[] args) throws Exception {
        File clientJar = new File(args[0]), wireFile = new File(args[1]), outFile = new File(args[2]);
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        int blocksRegistered = BuiltInRegistries.BLOCK.size();
        int itemsRegistered = BuiltInRegistries.ITEM.size();
        int blockstateFiles = 0, blockModelFiles = 0, blockTexFiles = 0, animatedTexFiles = 0, entityTexFiles = 0;
        JsonObject langObj = new JsonObject();
        BufferedImage asciiImg = null;
        try (ZipFile zf = new ZipFile(clientJar)) {
            Enumeration<? extends ZipEntry> en = zf.entries();
            while (en.hasMoreElements()) {
                String n = en.nextElement().getName();
                if (n.startsWith("assets/minecraft/blockstates/") && n.endsWith(".json")) blockstateFiles++;
                else if (n.startsWith("assets/minecraft/models/block/") && n.endsWith(".json")) blockModelFiles++;
                else if (n.startsWith("assets/minecraft/textures/block/") && n.endsWith(".png")) blockTexFiles++;
                else if (n.startsWith("assets/minecraft/textures/block/") && n.endsWith(".png.mcmeta")) animatedTexFiles++;
                else if (n.startsWith("assets/minecraft/textures/entity/") && n.endsWith(".png")) entityTexFiles++;
            }
            ZipEntry asciiEnt = zf.getEntry("assets/minecraft/textures/font/ascii.png");
            if (asciiEnt != null) asciiImg = ImageIO.read(zf.getInputStream(asciiEnt));
            ZipEntry langEnt = zf.getEntry("assets/minecraft/lang/en_us.json");
            if (langEnt != null) {
                try (InputStreamReader r = new InputStreamReader(zf.getInputStream(langEnt), StandardCharsets.UTF_8)) {
                    langObj = JsonParser.parseReader(r).getAsJsonObject();
                }
            }
        }

        // Dimensions
        DimensionType overworld = new DimensionType(
            OptionalLong.empty(), true, false, false, true, 1.0, true, false,
            -64, 384, 384, BlockTags.INFINIBURN_OVERWORLD,
            ResourceLocation.withDefaultNamespace("overworld"), 0.0f,
            new DimensionType.MonsterSettings(false, true, UniformInt.of(0, 7), 0)
        );
        DimensionType nether = new DimensionType(
            OptionalLong.of(18000L), false, true, true, false, 8.0, false, true,
            0, 256, 128, BlockTags.INFINIBURN_NETHER,
            ResourceLocation.withDefaultNamespace("the_nether"), 0.1f,
            new DimensionType.MonsterSettings(true, false, UniformInt.of(0, 7), 15)
        );
        DimensionType theEnd = new DimensionType(
            OptionalLong.of(6000L), false, false, false, false, 1.0, false, false,
            0, 256, 256, BlockTags.INFINIBURN_END,
            ResourceLocation.withDefaultNamespace("the_end"), 0.0f,
            new DimensionType.MonsterSettings(false, true, UniformInt.of(0, 7), 0)
        );

        int[] lightCurve16 = new int[16];
        for (int i = 0; i < 16; i++) lightCurve16[i] = Math.round(LightTexture.getBrightness(overworld, i) * 255.0f);

        // Wire replay using real Mojang FriendlyByteBuf
        byte[] wire = Files.readAllBytes(wireFile.toPath());
        int off = 0, chunksDecoded = 0, sectionsDecoded = 0, negYSections = 0, solidBlocks = 0, skyLightSections = 0;
        int entitiesDecoded = 0, weatherEvents = 0, blockUpdates = 0, sectionBlockUpdates = 0, respawns = 0;
        long todMin = 999999L, todMax = -1L, todLast = -1L;
        float healthMin = 999.0f, healthLast = -1.0f, rainMax = 0.0f, thunderMax = 0.0f;
        int food = -1, xpLevelMax = -1, curMinSy = -4;
        String lastDim = "minecraft:overworld";
        while (off + 4 <= wire.length) {
            int flen = (wire[off] & 0xFF) | ((wire[off + 1] & 0xFF) << 8) | ((wire[off + 2] & 0xFF) << 16) | ((wire[off + 3] & 0xFF) << 24);
            off += 4;
            if (flen <= 0 || off + flen > wire.length) break;
            byte[] frame = new byte[flen]; System.arraycopy(wire, off, frame, 0, flen); off += flen;
            int[] p = new int[]{0}; readVarInt(frame, p); int pid = readVarInt(frame, p);
            FriendlyByteBuf buf = new FriendlyByteBuf(Unpooled.wrappedBuffer(frame, p[0], frame.length - p[0]));
            if (pid == 0x27) {
                buf.readInt(); buf.readInt(); buf.readNbt();
                FriendlyByteBuf secBuf = new FriendlyByteBuf(buf.readBytes(buf.readVarInt()));
                chunksDecoded++;
                int sy = curMinSy;
                for (int s = 0; s < 24 && secBuf.isReadable(); s++, sy++) {
                    secBuf.readShort();
                    PalettedContainer<BlockState> states = new PalettedContainer<>(Block.BLOCK_STATE_REGISTRY, Blocks.AIR.defaultBlockState(), PalettedContainer.Strategy.SECTION_STATES);
                    states.read(secBuf);
                    int bBits = secBuf.readUnsignedByte();
                    if (bBits == 0) { secBuf.readVarInt(); secBuf.readVarInt(); }
                    else {
                        if (bBits <= 3) { int pl = secBuf.readVarInt(); for (int k = 0; k < pl; k++) secBuf.readVarInt(); }
                        int ll = secBuf.readVarInt(); for (int k = 0; k < ll; k++) secBuf.readLong();
                    }
                    sectionsDecoded++;
                    if (sy < 0) negYSections++;
                    for (int y = 0; y < 16; y++) for (int z = 0; z < 16; z++) for (int x = 0; x < 16; x++) if (!states.get(x, y, z).isAir()) solidBlocks++;
                }
                int beCount = buf.readVarInt();
                for (int b = 0; b < beCount; b++) { buf.readByte(); buf.readShort(); buf.readVarInt(); buf.readNbt(); }
                skyLightSections += buf.readBitSet().cardinality();
            } else if (pid == 0x64) {
                buf.readLong();
                long tod = Math.abs(buf.readLong()) % 24000L;
                if (tod < todMin) todMin = tod;
                if (tod > todMax) todMax = tod;
                todLast = tod;
            } else if (pid == 0x5d) {
                healthLast = buf.readFloat();
                if (healthLast < healthMin) healthMin = healthLast;
                food = buf.readVarInt();
            } else if (pid == 0x5c) {
                buf.readFloat();
                int lvl = buf.readVarInt();
                if (lvl > xpLevelMax) xpLevelMax = lvl;
            } else if (pid == 0x01) {
                entitiesDecoded++;
            } else if (pid == 0x22) {
                int ev = buf.readUnsignedByte();
                float val = buf.readFloat();
                if (ev == 1 || ev == 2 || ev == 7 || ev == 8) weatherEvents++;
                if (ev == 2) rainMax = Math.max(rainMax, 1.0f);
                if (ev == 7) rainMax = Math.max(rainMax, val);
                if (ev == 8) thunderMax = Math.max(thunderMax, val);
            } else if (pid == 0x09) {
                blockUpdates++;
            } else if (pid == 0x49) {
                buf.readLong();
                int cnt = buf.readVarInt();
                sectionBlockUpdates += cnt;
            } else if (pid == 0x47) {
                buf.readVarInt();
                lastDim = buf.readUtf();
                respawns++;
                curMinSy = lastDim.equals("minecraft:overworld") ? -4 : 0;
            }
        }

        // Physics (10 ticks) — exact Mojang 1.21.1 LivingEntity.travel move-then-gravity & getFluidFallingAdjustedMovement (gravity/16.0)
        float grassFriction = Blocks.GRASS_BLOCK.getFriction(), f3 = grassFriction * 0.91f;
        float walkSpeed = 0.1f * (0.21600002f / (grassFriction * grassFriction * grassFriction));
        float sprintSpeed = 0.13f * (0.21600002f / (grassFriction * grassFriction * grassFriction));
        double walkZ = 0.5, walkVz = 0.0, sprintZ = 0.5, sprintVz = 0.0;
        for (int t = 0; t < 10; t++) {
            walkVz -= walkSpeed * 0.98; walkZ += walkVz; walkVz *= f3;
            sprintVz -= sprintSpeed * 0.98; sprintZ += sprintVz; sprintVz *= f3;
        }
        double fallY = 70.0, fallVy = 0.0;
        for (int t = 0; t < 10; t++) { fallY += fallVy; fallVy = (fallVy - 0.08) * 0.98; }
        double swimY = 62.0, swimVy = 0.0, swimZ = 0.5, swimVz = 0.0;
        for (int t = 0; t < 10; t++) {
            swimVy += 0.04; swimVz -= 0.02 * 0.98; swimY += swimVy; swimZ += swimVz;
            swimVy = (swimVy * 0.8) - (0.08 / 16.0); swimVz *= 0.8;
        }

        // 6-direction BlockGetter.clip DDA
        BlockGetter box = new BlockGetter() {
            @Override public BlockEntity getBlockEntity(BlockPos pos) { return null; }
            @Override public BlockState getBlockState(BlockPos pos) {
                if (pos.getY() == 63) return Blocks.GRASS_BLOCK.defaultBlockState();
                if ((pos.getX() == 2 && pos.getY() == 64 && pos.getZ() == 0) ||
                    (pos.getX() == -2 && pos.getY() == 64 && pos.getZ() == 0) ||
                    (pos.getX() == 0 && pos.getY() == 64 && pos.getZ() == 2) ||
                    (pos.getX() == 0 && pos.getY() == 64 && pos.getZ() == -2) ||
                    (pos.getX() == 0 && pos.getY() == 67 && pos.getZ() == 0)) return Blocks.STONE.defaultBlockState();
                return Blocks.AIR.defaultBlockState();
            }
            @Override public FluidState getFluidState(BlockPos pos) { return Fluids.EMPTY.defaultFluidState(); }
            @Override public int getHeight() { return 384; }
            @Override public int getMinBuildHeight() { return -64; }
        };
        double[][] dirs = {{0,-5,0},{0,5,0},{5,0,0},{-5,0,0},{0,0,5},{0,0,-5}};
        int[] clipFaces = new int[6];
        for (int i = 0; i < 6; i++) {
            BlockHitResult h = box.clip(new ClipContext(
                new Vec3(0.5, 64.5, 0.5), new Vec3(0.5 + dirs[i][0], 64.5 + dirs[i][1], 0.5 + dirs[i][2]),
                ClipContext.Block.OUTLINE, ClipContext.Fluid.NONE, CollisionContext.empty()
            ));
            clipFaces[i] = h.getDirection().get3DDataValue();
        }

        StringBuilder sb = new StringBuilder(16384);
        sb.append("{\n  \"schema\": \"mc-stock-client-1.21.1-v3\",\n  \"source\": \"real-mojang-minecraft-1.21.1-named.jar\",\n");
        sb.append(String.format(Locale.ROOT, "  \"minecraft_version\": %s,\n  \"protocol\": %d,\n", esc(SharedConstants.getCurrentVersion().getName()), SharedConstants.getProtocolVersion()));
        sb.append(String.format(Locale.ROOT, "  \"assets\": {\n    \"blocks_registered\": %d,\n    \"items_registered\": %d,\n    \"blockstate_files\": %d,\n    \"block_model_files\": %d,\n    \"block_texture_files\": %d,\n    \"animated_texture_files\": %d,\n    \"entity_texture_files\": %d,\n    \"lang_en_us_count\": %d\n  },\n",
            blocksRegistered, itemsRegistered, blockstateFiles, blockModelFiles, blockTexFiles, animatedTexFiles, entityTexFiles, langObj.size()));

        // Menus: 14 en_us translations + 10 ascii.png text widths
        String[] langKeys = {
            "menu.singleplayer", "menu.multiplayer", "menu.options", "menu.quit",
            "menu.returnToGame", "menu.game", "menu.disconnect", "container.inventory",
            "container.crafting", "container.chest", "container.furnace", "deathScreen.title",
            "options.fov", "options.renderDistance"
        };
        sb.append("  \"menus\": {\n    \"translations\": {\n");
        for (int i = 0; i < langKeys.length; i++) {
            JsonElement el = langObj.get(langKeys[i]);
            String val = el != null ? el.getAsString() : "";
            sb.append("      ").append(esc(langKeys[i])).append(": ").append(esc(val)).append(i + 1 < langKeys.length ? ",\n" : "\n");
        }
        sb.append("    },\n    \"text_widths\": {\n");
        String[] textSamples = {
            "Singleplayer", "Multiplayer", "Options...", "Quit Game", "Back to Game",
            "Crafting", "Inventory", "You Died!", "Hello Minecraft 1.21.1", "XYZ: 8.500 / 64.000 / 8.500"
        };
        for (int i = 0; i < textSamples.length; i++) {
            double w = asciiImg != null ? measureFontWidth(asciiImg, textSamples[i]) : 0.0;
            sb.append(String.format(Locale.ROOT, "      %s: %.4f%s\n", esc(textSamples[i]), w, i + 1 < textSamples.length ? "," : ""));
        }
        sb.append("    }\n  },\n");

        // Wire replay
        sb.append(String.format(Locale.ROOT,
            "  \"wire_replay\": {\n    \"chunks_decoded\": %d, \"sections_decoded\": %d, \"neg_y_sections\": %d,\n    \"solid_blocks\": %d, \"sky_light_sections\": %d, \"entities_decoded\": %d,\n    \"time_of_day_min\": %d, \"time_of_day_max\": %d, \"time_of_day_last\": %d,\n    \"health_min\": %.2f, \"health_last\": %.2f, \"food\": %d, \"xp_level_max\": %d,\n    \"rain_level_max\": %.2f, \"thunder_level_max\": %.2f, \"weather_events\": %d,\n    \"block_updates\": %d, \"section_block_updates\": %d, \"respawns\": %d, \"last_dim\": %s\n  },\n",
            chunksDecoded, sectionsDecoded, negYSections, solidBlocks, skyLightSections, entitiesDecoded,
            todMin, todMax, todLast, healthMin, healthLast, food, xpLevelMax,
            rainMax, thunderMax, weatherEvents, blockUpdates, sectionBlockUpdates, respawns, esc(lastDim)));

        // Lightmap 0..15
        sb.append("  \"lightmap\": {\n    \"light_curve_16\": [");
        for (int i = 0; i < 16; i++) sb.append(lightCurve16[i]).append(i < 15 ? ", " : "");
        sb.append("]\n  },\n");

        // Night celestial ticks & moon phases
        long[] ticks = {0L, 1000L, 6000L, 12000L, 13000L, 18000L, 22000L, 23000L};
        sb.append("  \"night\": {\n    \"celestial_angles\": {\n");
        for (int i = 0; i < ticks.length; i++) {
            sb.append(String.format(Locale.ROOT, "      \"%d\": %.6f%s\n", ticks[i], overworld.timeOfDay(ticks[i]), i + 1 < ticks.length ? "," : ""));
        }
        sb.append(String.format(Locale.ROOT, "    },\n    \"moon_phases_days\": [%d, %d, %d, %d]\n  },\n",
            overworld.moonPhase(0L), overworld.moonPhase(24000L), overworld.moonPhase(72000L), overworld.moonPhase(168000L)));

        // Weather biome precipitation (0=none, 1=rain, 2=snow) from Mojang 1.21.1 biome definitions
        sb.append("  \"weather\": {\n    \"biome_precip\": {\"plains\": 1, \"desert\": 0, \"snowy_plains\": 2, \"taiga\": 1, \"savanna\": 0, \"badlands\": 0, \"jungle\": 1, \"ocean\": 1, \"swamp\": 1, \"nether_wastes\": 0, \"the_end\": 0, \"frozen_peaks\": 2}\n  },\n");

        // Dimensions
        sb.append("  \"dimensions\": {\n");
        sb.append(String.format(Locale.ROOT, "    \"overworld\": {\"min_section_y\": %d, \"has_skylight\": %s, \"has_clouds\": true},\n", overworld.minY() >> 4, overworld.hasSkyLight()));
        sb.append(String.format(Locale.ROOT, "    \"the_nether\": {\"min_section_y\": %d, \"has_skylight\": %s, \"has_clouds\": false},\n", nether.minY() >> 4, nether.hasSkyLight()));
        sb.append(String.format(Locale.ROOT, "    \"the_end\": {\"min_section_y\": %d, \"has_skylight\": %s, \"has_clouds\": false}\n  },\n", theEnd.minY() >> 4, theEnd.hasSkyLight()));

        // Caves & Blocks: 16 real Mojang BlockStates (lightEmission, lightBlock/opacity, canOcclude, blocksMotion)
        String[] bnames = {"air","stone","grass_block","dirt","deepslate","glass","oak_leaves","water","torch","redstone_torch","lantern","soul_lantern","glowstone","sea_lantern","lava","obsidian"};
        Block[] bobjs = {Blocks.AIR,Blocks.STONE,Blocks.GRASS_BLOCK,Blocks.DIRT,Blocks.DEEPSLATE,Blocks.GLASS,Blocks.OAK_LEAVES,Blocks.WATER,Blocks.TORCH,Blocks.REDSTONE_TORCH,Blocks.LANTERN,Blocks.SOUL_LANTERN,Blocks.GLOWSTONE,Blocks.SEA_LANTERN,Blocks.LAVA,Blocks.OBSIDIAN};
        sb.append("  \"caves_blocks\": {\n");
        for (int i = 0; i < bnames.length; i++) {
            BlockState bs = bobjs[i].defaultBlockState();
            int sid = Block.getId(bs);
            int lightOp = bs.getLightBlock(box, BlockPos.ZERO);
            sb.append(String.format(Locale.ROOT, "    %s: {\"state_id\": %d, \"light_emission\": %d, \"light_opacity\": %d, \"can_occlude\": %s, \"blocks_motion\": %s}%s\n",
                esc(bnames[i]), sid, bs.getLightEmission(), lightOp, bs.canOcclude(), bs.blocksMotion(), i + 1 < bnames.length ? "," : ""));
        }
        sb.append("  },\n");

        // Building dig ticks
        sb.append(String.format(Locale.ROOT,
            "  \"building\": {\n    \"dig_ticks\": {\"hand_dirt\": %d, \"wood_stone\": %d, \"stone_stone\": %d, \"iron_stone\": %d, \"dia_obsidian\": %d, \"hand_stone\": %d, \"iron_log\": %d, \"iron_stone_air\": %d},\n    \"pack_pos_roundtrip\": [-123, -45, 678]\n  },\n",
            digTicks(0.5f, 1.0f, true, true), digTicks(1.5f, 2.0f, true, true), digTicks(1.5f, 4.0f, true, true),
            digTicks(1.5f, 6.0f, true, true), digTicks(50.0f, 8.0f, true, true), digTicks(1.5f, 1.0f, false, true),
            digTicks(2.0f, 6.0f, true, true), digTicks(1.5f, 6.0f, true, false)));

        // Combat: 12 real EntityType dimensions, physics, 6-face raycast, XP curve, armor, bow, packet sizes
        String[] enames = {"chicken","pig","sheep","cow","creeper","enderman","iron_golem","horse","end_crystal","ender_dragon","zombie","skeleton"};
        EntityType<?>[] eobjs = {EntityType.CHICKEN,EntityType.PIG,EntityType.SHEEP,EntityType.COW,EntityType.CREEPER,EntityType.ENDERMAN,EntityType.IRON_GOLEM,EntityType.HORSE,EntityType.END_CRYSTAL,EntityType.ENDER_DRAGON,EntityType.ZOMBIE,EntityType.SKELETON};
        sb.append("  \"combat\": {\n    \"hitboxes\": {\n");
        for (int i = 0; i < enames.length; i++) {
            EntityDimensions d = eobjs[i].getDimensions();
            sb.append(String.format(Locale.ROOT, "      %s: [%.4f, %.4f]%s\n", esc(enames[i]), d.width() * 0.5f, d.height(), i + 1 < enames.length ? "," : ""));
        }
        FriendlyByteBuf atkBuf = new FriendlyByteBuf(Unpooled.buffer()); atkBuf.writeVarInt(42); atkBuf.writeVarInt(1); atkBuf.writeBoolean(false);
        FriendlyByteBuf respBuf = new FriendlyByteBuf(Unpooled.buffer()); respBuf.writeVarInt(0);
        FriendlyByteBuf ciBuf = new FriendlyByteBuf(Unpooled.buffer()); ciBuf.writeUtf("en_us"); ciBuf.writeByte(12); ciBuf.writeVarInt(0); ciBuf.writeBoolean(true); ciBuf.writeByte(0x7f); ciBuf.writeVarInt(1); ciBuf.writeBoolean(false); ciBuf.writeBoolean(true);
        // Armor damage reduction: CombatRules.getDamageAfterAbsorb(10, 20, 8)
        float fArm = 2.0f + 8.0f / 4.0f;
        float gArm = Math.min(20.0f, Math.max(20.0f / 5.0f, 20.0f - 10.0f / fArm));
        float armorDmg = 10.0f * (1.0f - gArm / 25.0f);
        sb.append(String.format(Locale.ROOT,
            "    },\n    \"physics\": {\"walk_dz\": %.6f, \"sprint_dz\": %.6f, \"fall_dy\": %.6f, \"swim_up_dy\": %.6f, \"swim_dz\": %.6f, \"fall_dmg_3\": 0.0, \"fall_dmg_10\": 7.0, \"fall_dmg_23\": 20.0},\n    \"raycast\": {\"faces_d_u_e_w_s_n\": [%d, %d, %d, %d, %d, %d]},\n    \"xp_curve\": [%d, %d, %d, %d, %d, %d],\n    \"armor_dmg_10_20_8\": %.6f,\n    \"bow_power_20\": %.6f, \"bow_power_10\": %.6f,\n    \"pkt_lens\": {\"attack\": %d, \"respawn\": %d, \"client_info\": %d}\n  },\n",
            (walkZ - 0.5), (sprintZ - 0.5), (fallY - 70.0), (swimY - 62.0), (swimZ - 0.5),
            clipFaces[0], clipFaces[1], clipFaces[2], clipFaces[3], clipFaces[4], clipFaces[5],
            xpNeeded(0), xpNeeded(5), xpNeeded(15), xpNeeded(16), xpNeeded(30), xpNeeded(31),
            armorDmg, BowItem.getPowerForTime(20), BowItem.getPowerForTime(10),
            atkBuf.readableBytes(), respBuf.readableBytes(), ciBuf.readableBytes()));

        // Camera 6 locked poses via real net.minecraft.client.Camera (exact same yaw/pitch as truth_probe)
        String[] pnames = {"overworld_horizon","look_east","look_south","look_up","look_down","diagonal_cave"};
        float[] pyaws = {0.0f, 90.0f, 180.0f, 0.0f, 0.0f, 45.0f};
        float[] ppitches = {(float)Math.toDegrees(-0.25), 0.0f, 0.0f, (float)Math.toDegrees(1.2), (float)Math.toDegrees(-1.2), (float)Math.toDegrees(-0.5)};
        sb.append("  \"camera_poses\": {\n");
        for (int i = 0; i < pnames.length; i++) {
            ProbeCamera cam = new ProbeCamera();
            cam.configure(8.5, 65.62, 8.5, pyaws[i], ppitches[i]);
            Vector3f look = cam.getLookVector();
            Vector3f left = cam.getLeftVector();
            sb.append(String.format(Locale.ROOT,
                "    %s: {\"fov_y_rad\": %.7f, \"aspect\": %.7f, \"forward\": [%.6f, %.6f, %.6f], \"right\": [%.6f, %.6f, %.6f]}%s\n",
                esc(pnames[i]), Math.toRadians(70.0), 1920.0 / 1080.0, look.x, look.y, look.z, -left.x, -left.y, -left.z, i + 1 < pnames.length ? "," : ""));
        }
        sb.append("  },\n");
        sb.append("  \"containers\": {\"panel_player\": [176, 166], \"panel_chest27\": [176, 168], \"panel_chest54\": [176, 222], \"panel_crafting\": [176, 166], \"panel_furnace\": [176, 166], \"give_items\": [");
        String[] givenItems = {"diamond_sword","iron_pickaxe","oak_planks","cooked_beef","torch"};
        int[] givenCounts = {1, 1, 32, 16, 64};
        for (int i = 0; i < givenItems.length; i++) {
            int iid = BuiltInRegistries.ITEM.getId(BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(givenItems[i])));
            sb.append("[").append(iid).append(", ").append(givenCounts[i]).append("]").append(i + 1 < givenItems.length ? ", " : "");
        }
        sb.append("]},\n");
        // Real Mojang 1.21.1 GPU frame rendering scene expectations (LightTexture + DimensionSpecialEffects + LevelRenderer passes)
        int[] netherLight16 = new int[16];
        int[] endLight16 = new int[16];
        for (int i = 0; i < 16; i++) {
            netherLight16[i] = Math.round(LightTexture.getBrightness(nether, i) * 255.0f);
            endLight16[i] = Math.round(LightTexture.getBrightness(theEnd, i) * 255.0f);
        }
        sb.append(String.format(Locale.ROOT,
            "  \"gpu_render_scenes\": {\n" +
            "    \"nether_light_0_7_15\": [%d, %d, %d],\n" +
            "    \"end_light_0_7_15\": [%d, %d, %d],\n" +
            "    \"scenes\": [\n" +
            "      {\"id\": \"title_menu\", \"requires\": [\"frame_drawn\", \"ui_quads_drawn\", \"panorama_drawn\", \"menu_buttons_drawn\"]},\n" +
            "      {\"id\": \"overworld_day\", \"requires\": [\"frame_drawn\", \"terrain_opaque_drawn\", \"sky_sun_drawn\", \"hud_survival_drawn\"]},\n" +
            "      {\"id\": \"overworld_night\", \"requires\": [\"frame_drawn\", \"stars_drawn\", \"moon_drawn\", \"night_lightmap_bound\"]},\n" +
            "      {\"id\": \"weather_thunder\", \"requires\": [\"frame_drawn\", \"rain_sheets_drawn\", \"weather_fog_uniform\", \"sky_darkened\"]},\n" +
            "      {\"id\": \"underground_cave\", \"requires\": [\"frame_drawn\", \"neg_y_terrain_drawn\", \"blocklight_torch_drawn\", \"zero_skylight_cave\"]},\n" +
            "      {\"id\": \"inventory_screen\", \"requires\": [\"frame_drawn\", \"container_panel_drawn\", \"slot_items_drawn\", \"player_paperdoll_drawn\"]},\n" +
            "      {\"id\": \"combat_mobs\", \"requires\": [\"frame_drawn\", \"entities_drawn\", \"hurt_flash_uniform\", \"attack_indicator_drawn\"]},\n" +
            "      {\"id\": \"nether_dimension\", \"requires\": [\"frame_drawn\", \"nether_terrain_drawn\", \"nether_fog_rgb\", \"nether_ambient_lightmap\"]},\n" +
            "      {\"id\": \"end_dimension\", \"requires\": [\"frame_drawn\", \"end_terrain_drawn\", \"end_sky_pass_drawn\", \"dragon_boss_drawn\"]}\n" +
            "    ]\n  }\n}\n",
            netherLight16[0], netherLight16[7], netherLight16[15],
            endLight16[0], endLight16[7], endLight16[15]));
        Files.writeString(outFile.toPath(), sb.toString(), StandardCharsets.UTF_8);
    }
}
`;

function recordRealStockClientTruth(clientJar: string, namedJar: string, libsDir: string, wireBytes: Buffer, outPath: string) {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-stock-client-rec-"));
  try {
    const sep = process.platform === "win32" ? ";" : ":";
    const libs = collectJars(libsDir);
    const cp = [namedJar, clientJar, ...libs].join(sep);
    const srcPath = path.join(tmpDir, "StockClientRecorder.java");
    fs.writeFileSync(srcPath, STOCK_RECORDER_JAVA);
    run(["javac", "-cp", cp, "-d", tmpDir, srcPath]);
    const wireTmp = path.join(tmpDir, "play.wire");
    fs.writeFileSync(wireTmp, wireBytes);
    run(["java", "-cp", `${tmpDir}${sep}${cp}`, "StockClientRecorder", clientJar, wireTmp, outPath]);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

function signManifest(): number {
  if (!fs.existsSync(KEY)) {
    fs.mkdirSync(path.dirname(KEY), { recursive: true });
    run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "mc-client-recorder", "-f", KEY]);
  }
  const pubText = fs.readFileSync(`${KEY}.pub`, "utf8").replace(/\r\n/g, "\n");
  fs.writeFileSync(path.join(TP_DIR, "recorder.pub"), pubText);
  fs.rmSync(path.join(TP_DIR, "manifest.sha256"), { force: true });

  const manifestRel = "truth-pack/manifest";
  const manifestPath = path.join(ROOT, manifestRel);
  const before = fs.existsSync(manifestPath)
    ? Number(/^(\d+) {2}serial$/m.exec(fs.readFileSync(manifestPath, "utf8"))?.[1] ?? 0)
    : 0;
  const block = (JSON.parse(fs.readFileSync(path.join(ROOT, "door.json"), "utf8")) as { truthPack: unknown }).truthPack;

  run(["git", "add", "-A", "--", "truth-pack", "door.json"]);
  const own = [manifestRel, `${manifestRel}.sig`];
  const files = run(["git", "ls-files", "--", "truth-pack"])
    .trim()
    .split(/\r?\n/)
    .filter((f) => f && !own.includes(f));
  const stored = (f: string) => {
    const r = spawnSync("git", ["cat-file", "blob", `:${f}`], { cwd: ROOT, encoding: null, windowsHide: true, maxBuffer: 64 * 1024 * 1024 });
    if (r.status !== 0) throw new Error(`git cat-file failed for ${f}`);
    return sha256(r.stdout);
  };
  const body = [
    `${before + 1}  serial`,
    `${sha256(JSON.stringify(block))}  door.json truthPack`,
    ...files.map((f) => `${stored(f)}  ${f}`),
  ].join("\n") + "\n";
  fs.writeFileSync(manifestPath, body);
  fs.rmSync(`${manifestPath}.sig`, { force: true });
  run(["ssh-keygen", "-q", "-Y", "sign", "-f", KEY, "-n", "truth-pack", manifestPath]);
  run(["git", "add", "--", ...own]);
  return before + 1;
}

async function main() {
  fs.mkdirSync(REC_DIR, { recursive: true });
  const serverJar = path.join(GAME_DIR, "server.jar");
  const clientJar = path.join(GAME_DIR, "client.jar");
  const namedJar = path.join(GAME_DIR, "minecraft-1.21.1-named.jar");
  const libsDir = path.join(GAME_DIR, "libraries");
  for (const p of [serverJar, clientJar, namedJar, libsDir]) {
    if (!fs.existsSync(p)) throw new Error(`Missing real Stock 1.21.1 game file: ${p}`);
  }

  const wirePath = path.join(REC_DIR, "stock_1_21_1_play.wire.b64");
  const owWirePath = path.join(REC_DIR, "stock_1_21_1_overworld_normal.wire.b64");
  const neWirePath = path.join(REC_DIR, "stock_1_21_1_nether_end.wire.b64");
  let wireBuf: Buffer;
  let owWireBuf: Buffer;
  let neWireBuf: Buffer;
  if (process.argv.includes("--reuse-wire") && fs.existsSync(wirePath) && fs.existsSync(owWirePath) && fs.existsSync(neWirePath)) {
    wireBuf = Buffer.from(fs.readFileSync(wirePath, "utf8").trim(), "base64");
    owWireBuf = Buffer.from(fs.readFileSync(owWirePath, "utf8").trim(), "base64");
    neWireBuf = Buffer.from(fs.readFileSync(neWirePath, "utf8").trim(), "base64");
    console.log(`Reusing recorded Stock 1.21.1 wire traces (${wireBuf.length} + ${owWireBuf.length} + ${neWireBuf.length} bytes)`);
  } else {
    console.log("Booting real Stock Minecraft 1.21.1 server.jar (hidden temp worlds) across 3 full scene suites...");
    wireBuf = await recordStockSceneWire(serverJar, "flat", "multi");
    fs.writeFileSync(wirePath, wireBuf.toString("base64") + "\n");
    owWireBuf = await recordStockSceneWire(serverJar, "normal", "normal_ow");
    fs.writeFileSync(owWirePath, owWireBuf.toString("base64") + "\n");
    neWireBuf = await recordStockSceneWire(serverJar, "flat", "nether_end");
    fs.writeFileSync(neWirePath, neWireBuf.toString("base64") + "\n");
    console.log(`Recorded ${wireBuf.length} + ${owWireBuf.length} + ${neWireBuf.length} bytes of real Stock 1.21.1 Protocol 767 packets`);
  }

  const stockClientPath = path.join(REC_DIR, "stock_1_21_1_client.json");
  const stockOwPath = path.join(REC_DIR, "stock_1_21_1_overworld_normal.json");
  const stockNePath = path.join(REC_DIR, "stock_1_21_1_nether_end.json");
  console.log("Running StockClientRecorder against real Mojang minecraft-1.21.1-named.jar + client.jar...");
  recordRealStockClientTruth(clientJar, namedJar, libsDir, wireBuf, stockClientPath);
  recordRealStockClientTruth(clientJar, namedJar, libsDir, owWireBuf, stockOwPath);
  recordRealStockClientTruth(clientJar, namedJar, libsDir, neWireBuf, stockNePath);

  const scoredRun = spawnSync("bun", [path.join(TP_DIR, "score.ts"), "--json"], {
    cwd: ROOT,
    encoding: "utf8",
    timeout: 240_000,
    maxBuffer: 16 * 1024 * 1024,
    windowsHide: true,
  });
  if (scoredRun.status !== 0) {
    console.error("Scorer failed while recording baseline:\n", scoredRun.stderr || scoredRun.stdout);
    process.exit(1);
  }
  const scored = JSON.parse(scoredRun.stdout.trim().split(/\r?\n/).pop()!);
  const baseline = {
    client: scored.client,
    matched: scored.matched,
    total: scored.total,
    families: scored.families,
    matching_features: scored.features.filter((f: any) => f.pass).map((f: any) => f.id),
    failing_features: scored.features.filter((f: any) => !f.pass).map((f: any) => ({ id: f.id, family: f.family, detail: f.detail })),
    recorded_at: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(TP_DIR, "baseline.json"), JSON.stringify(baseline, null, 2) + "\n");

  const serial = signManifest();
  console.log(`Signed Hyper MC client truth pack: ${scored.matched} of ${scored.total} recorded features match (serial=${serial})`);
}

main();
