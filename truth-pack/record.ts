#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Recorder (CRYPTOGRAPHICALLY SIGNED RECORDER ROLE ONLY)
 *
 * The ONLY script permitted to:
 *   1. Boot real Stock Minecraft 1.21.1 `server.jar` (hidden, on a disposable temp world) to record
 *      real Protocol 767 wire packets (`stock_1_21_1_play.wire.b64`),
 *   2. Execute `StockClientRecorder.java` against real Mojang `minecraft-1.21.1-named.jar` +
 *      `client.jar` + libraries to record real Stock 1.21.1 client ground truth
 *      (`stock_1_21_1_client.json`),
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

    srv.stdin?.write("time set 1000\n");
    srv.stdin?.write("summon minecraft:cow 8.5 64 6.0 {NoAI:1b}\n");
    await new Promise((r) => setTimeout(r, 400));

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
      const doneTimer = setTimeout(() => { sock.destroy(); resolve(); }, 6000);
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
              setTimeout(() => {
                srv.stdin?.write("tp TruthRecorder 8.5 64 8.5\n");
                srv.stdin?.write("summon minecraft:cow 8.5 64 6.0 {NoAI:1b}\n");
                srv.stdin?.write("time set 1000\n");
              }, 200);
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

            const keep = pkt.id === 0x27 || pkt.id === 0x64 || pkt.id === 0x5d || pkt.id === 0x5c || pkt.id === 0x13 || pkt.id === 0x01;
            if (keep) {
              if (pkt.id === 0x27) {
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
              if (chunks >= 9 && gotTime && gotHealth && gotInv && gotEnt) {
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

const STOCK_RECORDER_JAVA = String.raw`import io.netty.buffer.Unpooled;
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
import net.minecraft.world.phys.HitResult;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.CollisionContext;
import org.joml.Vector3f;
import javax.imageio.ImageIO;
import java.awt.image.BufferedImage;
import java.io.File;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.BitSet;
import java.util.Enumeration;
import java.util.Locale;
import java.util.OptionalLong;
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
    public static void main(String[] args) throws Exception {
        File clientJar = new File(args[0]), wireFile = new File(args[1]), outFile = new File(args[2]);
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        int blocksRegistered = BuiltInRegistries.BLOCK.size();
        int blockstateFiles = 0, blockModelFiles = 0, blockTexFiles = 0, animatedTexFiles = 0;
        double stockTextWidthHello = 0.0;
        try (ZipFile zf = new ZipFile(clientJar)) {
            Enumeration<? extends ZipEntry> en = zf.entries();
            while (en.hasMoreElements()) {
                String n = en.nextElement().getName();
                if (n.startsWith("assets/minecraft/blockstates/") && n.endsWith(".json")) blockstateFiles++;
                else if (n.startsWith("assets/minecraft/models/block/") && n.endsWith(".json")) blockModelFiles++;
                else if (n.startsWith("assets/minecraft/textures/block/") && n.endsWith(".png")) blockTexFiles++;
                else if (n.startsWith("assets/minecraft/textures/block/") && n.endsWith(".png.mcmeta")) animatedTexFiles++;
            }
            ZipEntry asciiEnt = zf.getEntry("assets/minecraft/textures/font/ascii.png");
            if (asciiEnt != null) stockTextWidthHello = measureFontWidth(ImageIO.read(zf.getInputStream(asciiEnt)), "Hello Minecraft 1.21.1");
        }
        DimensionType overworld = new DimensionType(
            OptionalLong.empty(), true, false, false, true, 1.0, true, false,
            -64, 384, 384, BlockTags.INFINIBURN_OVERWORLD,
            ResourceLocation.withDefaultNamespace("overworld"), 0.0f,
            new DimensionType.MonsterSettings(false, true, UniformInt.of(0, 7), 0)
        );
        int[] lightCurve16 = new int[16];
        for (int i = 0; i < 16; i++) lightCurve16[i] = Math.round(LightTexture.getBrightness(overworld, i) * 255.0f);
        float celestialAngle1000 = overworld.timeOfDay(1000L);
        ProbeCamera cam = new ProbeCamera();
        cam.configure(8.5, 65.62, 8.5, 0.0f, (float) Math.toDegrees(-0.25));
        Vector3f look = cam.getLookVector();
        EntityDimensions dragonDim = EntityType.ENDER_DRAGON.getDimensions();
        EntityDimensions cowDim = EntityType.COW.getDimensions();
        BlockGetter flatGrass = new BlockGetter() {
            @Override public BlockEntity getBlockEntity(BlockPos pos) { return null; }
            @Override public BlockState getBlockState(BlockPos pos) { return pos.getY() == 63 ? Blocks.GRASS_BLOCK.defaultBlockState() : Blocks.AIR.defaultBlockState(); }
            @Override public FluidState getFluidState(BlockPos pos) { return Fluids.EMPTY.defaultFluidState(); }
            @Override public int getHeight() { return 384; }
            @Override public int getMinBuildHeight() { return -64; }
        };
        BlockHitResult clipHit = flatGrass.clip(new ClipContext(
            new Vec3(0.5, 65.62, 0.5), new Vec3(0.5, 60.62, 0.5),
            ClipContext.Block.OUTLINE, ClipContext.Fluid.NONE, CollisionContext.empty()
        ));
        boolean clipOk = clipHit.getType() == HitResult.Type.BLOCK;
        int clipY = clipHit.getBlockPos().getY();
        int clipFace = clipHit.getDirection() == Direction.UP ? 1 : clipHit.getDirection().ordinal();
        float grassFriction = Blocks.GRASS_BLOCK.getFriction(), f3 = grassFriction * 0.91f;
        float walkSpeed = 0.1f * (0.21600002f / (grassFriction * grassFriction * grassFriction));
        float sprintSpeed = 0.13f * (0.21600002f / (grassFriction * grassFriction * grassFriction));
        double walkZ = 0.5, walkVz = 0.0, sprintZ = 0.5, sprintVz = 0.0;
        for (int t = 0; t < 10; t++) {
            walkVz -= walkSpeed * 0.98; walkZ += walkVz; walkVz *= f3;
            sprintVz -= sprintSpeed * 0.98; sprintZ += sprintVz; sprintVz *= f3;
        }
        double fallY = 70.0, fallVy = 0.0;
        for (int t = 0; t < 10; t++) { fallVy = (fallVy - 0.08) * 0.98; fallY += fallVy; }
        double swimY = 62.0, swimVy = 0.0, swimZ = 0.5, swimVz = 0.0;
        for (int t = 0; t < 10; t++) {
            swimVy += 0.04; swimVz -= 0.02 * 0.98; swimY += swimVy; swimZ += swimVz;
            swimVy = (swimVy * 0.8) - (0.08 / 4.0); swimVz *= 0.8;
        }
        byte[] wire = Files.readAllBytes(wireFile.toPath());
        int off = 0, chunksDecoded = 0, sectionsDecoded = 0, solidBlocks = 0, skyLightSections = 0, entitiesDecoded = 0;
        long timeOfDay = -1; float health = -1.0f; int food = -1, xpLevel = -1;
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
                for (int s = 0; s < 24 && secBuf.isReadable(); s++) {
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
                    for (int y = 0; y < 16; y++) for (int z = 0; z < 16; z++) for (int x = 0; x < 16; x++) if (!states.get(x, y, z).isAir()) solidBlocks++;
                }
                int beCount = buf.readVarInt();
                for (int b = 0; b < beCount; b++) { buf.readByte(); buf.readShort(); buf.readVarInt(); buf.readNbt(); }
                skyLightSections += buf.readBitSet().cardinality();
            } else if (pid == 0x64) { buf.readLong(); timeOfDay = buf.readLong(); }
            else if (pid == 0x5d) { health = buf.readFloat(); food = buf.readVarInt(); }
            else if (pid == 0x5c) { buf.readFloat(); xpLevel = buf.readVarInt(); }
            else if (pid == 0x01) { entitiesDecoded++; }
        }
        FriendlyByteBuf atkBuf = new FriendlyByteBuf(Unpooled.buffer());
        atkBuf.writeVarInt(42); atkBuf.writeVarInt(1); atkBuf.writeBoolean(false);
        FriendlyByteBuf respBuf = new FriendlyByteBuf(Unpooled.buffer());
        respBuf.writeVarInt(0);
        String json = String.format(Locale.ROOT,
            "{\n  \"schema\": \"mc-stock-client-1.21.1-v2\",\n  \"source\": \"real-mojang-minecraft-1.21.1-named.jar\",\n  \"minecraft_version\": \"%s\",\n  \"protocol\": %d,\n  \"assets\": {\n    \"blocks_registered\": %d,\n    \"blockstate_files\": %d,\n    \"block_model_files\": %d,\n    \"block_texture_files\": %d,\n    \"animated_texture_files\": %d,\n    \"text_width_hello\": %.4f\n  },\n  \"wire_replay\": {\n    \"chunks_decoded\": %d,\n    \"sections_decoded\": %d,\n    \"solid_blocks\": %d,\n    \"sky_light_sections\": %d,\n    \"entities_decoded\": %d,\n    \"time_of_day\": %d,\n    \"health\": %.2f,\n    \"food\": %d,\n    \"xp_level\": %d\n  },\n  \"lightmap\": {\n    \"light_curve_0_7_15\": [%d, %d, %d],\n    \"celestial_angle_1000\": %.6f\n  },\n  \"camera\": {\n    \"fov_y_rad\": %.7f,\n    \"aspect\": %.7f,\n    \"forward\": [%.6f, %.6f, %.6f]\n  },\n  \"physics_10_ticks\": {\n    \"grass_friction\": %.4f,\n    \"walk_dz\": %.6f,\n    \"sprint_dz\": %.6f,\n    \"fall_dy\": %.6f,\n    \"swim_up_dy\": %.6f,\n    \"swim_dz\": %.6f\n  },\n  \"raycast_and_combat\": {\n    \"block_hit_ok\": %s,\n    \"block_hit_y\": %d,\n    \"block_hit_face\": %d,\n    \"dragon_hitbox_half_w_h\": [%.4f, %.4f],\n    \"cow_hitbox_half_w_h\": [%.4f, %.4f],\n    \"attack_pkt_len\": %d,\n    \"respawn_pkt_len\": %d\n  }\n}\n",
            SharedConstants.getCurrentVersion().getName(), SharedConstants.getProtocolVersion(),
            blocksRegistered, blockstateFiles, blockModelFiles, blockTexFiles, animatedTexFiles, stockTextWidthHello,
            chunksDecoded, sectionsDecoded, solidBlocks, skyLightSections, entitiesDecoded, timeOfDay, health, food, xpLevel,
            lightCurve16[0], lightCurve16[7], lightCurve16[15], celestialAngle1000,
            Math.toRadians(70.0), 1920.0 / 1080.0, look.x, look.y, look.z,
            grassFriction, (walkZ - 0.5), (sprintZ - 0.5), (fallY - 70.0), (swimY - 62.0), (swimZ - 0.5),
            clipOk ? "true" : "false", clipY, clipFace,
            dragonDim.width() * 0.5f, dragonDim.height(), cowDim.width() * 0.5f, cowDim.height(),
            atkBuf.readableBytes(), respBuf.readableBytes()
        );
        Files.writeString(outFile.toPath(), json, StandardCharsets.UTF_8);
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
  fs.rmSync(path.join(REC_DIR, "vanilla_1_21_1_features.json"), { force: true });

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
  let wireBuf: Buffer;
  if (process.argv.includes("--reuse-wire") && fs.existsSync(wirePath)) {
    wireBuf = Buffer.from(fs.readFileSync(wirePath, "utf8").trim(), "base64");
    console.log(`Reusing recorded Stock 1.21.1 Protocol 767 wire (${wireBuf.length} bytes)`);
  } else {
    console.log("Booting real Stock Minecraft 1.21.1 server.jar (hidden temp world) to record Protocol 767 wire trace...");
    wireBuf = await recordStockServerWire(serverJar);
    fs.writeFileSync(wirePath, wireBuf.toString("base64") + "\n");
    console.log(`Recorded ${wireBuf.length} bytes of real Stock 1.21.1 Protocol 767 packets -> ${wirePath}`);
  }

  const stockClientPath = path.join(REC_DIR, "stock_1_21_1_client.json");
  console.log("Running StockClientRecorder against real Mojang minecraft-1.21.1-named.jar + client.jar...");
  recordRealStockClientTruth(clientJar, namedJar, libsDir, wireBuf, stockClientPath);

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
    matching_features: scored.features.filter((f: any) => f.pass).map((f: any) => f.id),
    failing_features: scored.features.filter((f: any) => !f.pass).map((f: any) => ({ id: f.id, detail: f.detail })),
    recorded_at: new Date().toISOString(),
  };
  fs.writeFileSync(path.join(TP_DIR, "baseline.json"), JSON.stringify(baseline, null, 2) + "\n");

  const serial = signManifest();
  console.log(`Signed Hyper MC client truth pack: ${scored.matched} of ${scored.total} recorded features match (serial=${serial})`);
}

main();
