#!/usr/bin/env bun
/**
 * Real Stock Minecraft 1.21.1 Client GPU + Engine-State + Wire Capture Tool
 *
 * Launches the REAL unmodified stock Mojang Minecraft 1.21.1 client (`client.jar`, SHA-1
 * `30c73b1c5da787909b2f73340419fdf13b9def88`) hidden/offscreen (`GLFW_VISIBLE=0`,
 * `GLFW_FOCUSED=0` — never touches Jon's active screen) under RenderDoc 1.47, connected
 * through a passive localhost Protocol 767 wire tap to the real stock 1.21.1 `server.jar`
 * (`59353fb40c36d304f2035d51e7d6e6baa98dc05c`) on a disposable temp world.
 *
 * Writes raw capture artifacts on disk (default: `~/.cache/mc-client-truth-pack/raw-1.21.1`):
 *   - `gpu/<scene>.rdc`           — raw RenderDoc 1.47 OpenGL frame capture per scene
 *   - `gpu/<scene>.zip.xml`+.zip  — RenderDoc XML+ZIP export (real GL draws, shaders, uniforms, textures)
 *   - `state/<scene>.jsonl`       — raw live engine-state trace read from the running 1.21.1 JVM
 *   - `wire/session_play.wire`    — raw S2C Protocol 767 packets tapped from live stock server->client
 *   - `wire/<scene>.wire`         — per-scene S2C Protocol 767 slices (overworld_normal, nether_end, etc.)
 *   - `raw_manifest.json`         — exact file paths, byte sizes, and SHA-256 hashes of every raw artifact
 *
 * Zero `.jar` constant tables. Zero hand-written physics/lighting formulas. Zero edits to `blood-client/`.
 */
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { spawn, spawnSync } from "node:child_process";

const GAME_DIR = path.join(os.homedir(), ".mmt", "game", "1.21.1");
const DEFAULT_RAW_DIR = path.join(os.homedir(), ".cache", "mc-client-truth-pack", "raw-1.21.1");
const RENDERDOC_CMD =
  process.env.RENDERDOC_CMD ??
  path.join(os.homedir(), ".openark", "perf-loop", "renderdoc", "RenderDoc_1.47_64", "renderdoccmd.exe");

const EXPECTED_CLIENT_SHA1 = "30c73b1c5da787909b2f73340419fdf13b9def88";
const EXPECTED_SERVER_SHA1 = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";

function sha256File(p: string): string {
  const h = crypto.createHash("sha256");
  const fd = fs.openSync(p, "r");
  const buf = Buffer.alloc(1024 * 1024);
  try {
    let n: number;
    while ((n = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      h.update(buf.subarray(0, n));
    }
  } finally {
    fs.closeSync(fd);
  }
  return h.digest("hex");
}

function sha1File(p: string): string {
  const h = crypto.createHash("sha1");
  h.update(fs.readFileSync(p));
  return h.digest("hex");
}

function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

function collectClientLibs(libsDir: string): string[] {
  const out: string[] = [];
  const walk = (d: string) => {
    for (const ent of fs.readdirSync(d, { withFileTypes: true })) {
      const full = path.join(d, ent.name);
      if (ent.isDirectory()) walk(full);
      else if (
        ent.name.endsWith(".jar") &&
        !/natives-windows-(arm64|x86)\.jar$/.test(ent.name) &&
        !/natives-(linux|macos)/.test(ent.name)
      ) {
        out.push(full);
      }
    }
  };
  walk(libsDir);
  return out.sort();
}

function resolveJavaExe(): string {
  if (process.platform === "win32") {
    const r = spawnSync("where.exe", ["java"], { encoding: "utf8", windowsHide: true });
    if (r.status === 0 && r.stdout.trim()) return r.stdout.trim().split(/\r?\n/)[0].trim();
  }
  return "java";
}

async function getFreePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      srv.close(() => resolve(port));
    });
    srv.on("error", reject);
  });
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

/**
 * Passive localhost TCP wire tap proxy between real stock 1.21.1 server and real stock 1.21.1 client.
 * Forwards every byte untouched while decoding Protocol 767 framing in parallel to record raw S2C play
 * packets (both full session and per-scene tagged slices).
 */
class WireTapProxy {
  private server: net.Server;
  public configFrames: Buffer[] = [];
  public playFrames: { scene: string; packetId: number; rawFrame: Buffer }[] = [];
  public c2sPlayFrames: { scene: string; packetId: number; rawFrame: Buffer; s2cSeq: number }[] = [];
  public sceneFrameMarks: Record<string, number> = {};
  public currentScene = "join";
  public c2sCount = 0;
  public s2cCount = 0;

  constructor(private listenPort: number, private targetPort: number) {
    this.server = net.createServer((clientSock) => this.handleClient(clientSock));
  }

  async start(): Promise<void> {
    await new Promise<void>((res, rej) => {
      this.server.once("error", rej);
      this.server.listen(this.listenPort, "127.0.0.1", () => res());
    });
  }

  close(): void {
    this.server.close();
  }

  private handleClient(clientSock: net.Socket): void {
    const serverSock = net.createConnection({ host: "127.0.0.1", port: this.targetPort });
    let phase: "handshake" | "login" | "config" | "play" = "handshake";
    let threshold = -1;
    let c2sBuf = Buffer.alloc(0);
    let s2cBuf = Buffer.alloc(0);

    const parseFrames = (buf: Buffer, dir: "c2s" | "s2c"): Buffer => {
      let off = 0;
      while (off < buf.length) {
        const lenR = readVarInt(buf, off);
        if (!lenR) break;
        const frameEnd = lenR.next + lenR.val;
        if (frameEnd > buf.length) break;
        const body = buf.subarray(lenR.next, frameEnd);
        off = frameEnd;

        let data = body;
        if (threshold >= 0 && phase !== "handshake") {
          const dl = readVarInt(body, 0);
          if (!dl) continue;
          try {
            data = dl.val === 0 ? body.subarray(dl.next) : zlib.inflateSync(body.subarray(dl.next));
          } catch {
            continue;
          }
        }
        const pid = readVarInt(data, 0);
        if (!pid) continue;
        const id = pid.val;
        const payload = data.subarray(pid.next);

        if (dir === "c2s") {
          this.c2sCount++;
          if (phase === "handshake" && id === 0x00) {
            // Check nextState at end of handshake (2 = login)
            if (payload.length > 0 && payload[payload.length - 1] === 2) phase = "login";
          } else if (phase === "login" && id === 0x03) {
            phase = "config";
          } else if (phase === "config" && id === 0x03) {
            phase = "play";
          } else if (phase === "play") {
            const uncompressedFrame = Buffer.concat([writeVarInt(data.length), data]);
            this.c2sPlayFrames.push({ scene: this.currentScene, packetId: id, rawFrame: uncompressedFrame, s2cSeq: this.playFrames.length });
          }
        } else {
          this.s2cCount++;
          if (phase === "login" && id === 0x03) {
            const th = readVarInt(payload, 0);
            if (th) threshold = th.val;
          } else if (phase === "config" && id === 0x07) {
            const uncompressedFrame = Buffer.concat([writeVarInt(data.length), data]);
            this.configFrames.push(uncompressedFrame);
          } else if (phase === "play") {
            const uncompressedFrame = Buffer.concat([writeVarInt(data.length), data]);
            this.playFrames.push({ scene: this.currentScene, packetId: id, rawFrame: uncompressedFrame });
          }
        }
      }
      return buf.subarray(off);
    };

    clientSock.on("data", (chunk) => {
      serverSock.write(chunk);
      c2sBuf = parseFrames(Buffer.concat([c2sBuf, chunk]), "c2s");
    });
    serverSock.on("data", (chunk) => {
      clientSock.write(chunk);
      s2cBuf = parseFrames(Buffer.concat([s2cBuf, chunk]), "s2c");
    });
    clientSock.on("close", () => serverSock.destroy());
    serverSock.on("close", () => clientSock.destroy());
    clientSock.on("error", () => serverSock.destroy());
    serverSock.on("error", () => clientSock.destroy());
  }

  writeConfigWireFile(outPath: string): { frames: number; bytes: number } {
    const chunks: Buffer[] = [];
    for (const f of this.configFrames) {
      const hdr = Buffer.alloc(4);
      hdr.writeUInt32LE(f.length, 0);
      chunks.push(hdr, f);
    }
    const all = Buffer.concat(chunks);
    fs.writeFileSync(outPath, all);
    return { frames: this.configFrames.length, bytes: all.length };
  }

  writeWireFile(outPath: string, filterFn?: (f: { scene: string; packetId: number }) => boolean): { frames: number; bytes: number } {
    const chunks: Buffer[] = [];
    let count = 0;
    for (const f of this.playFrames) {
      if (filterFn && !filterFn(f)) continue;
      const hdr = Buffer.alloc(4);
      hdr.writeUInt32LE(f.rawFrame.length, 0);
      chunks.push(hdr, f.rawFrame);
      count++;
    }
    const all = Buffer.concat(chunks);
    fs.writeFileSync(outPath, all);
    return { frames: count, bytes: all.length };
  }
}

/**
 * Generates the lightweight read-only Java instrumentation agent (compiled at record time to a temp jar;
 * zero `.java` or `.jar` files committed to Git).
 *
 * Responsibilities:
 *   1. Forces `GLFW_VISIBLE=0`, `GLFW_FOCUSED=0`, `GLFW_FOCUS_ON_SHOW=0` and no-ops `glfwShowWindow` so
 *      the real stock Minecraft 1.21.1 window NEVER touches Jon's screen or steals focus.
 *   2. Hooks `Minecraft.runTick(boolean)` (`fgo.c(Z)V`) and `Minecraft.tick()` (`fgo.t()V`).
 *   3. Connects to the local control socket (`127.0.0.1:<ctrlPort>`) to execute capture commands from
 *      `capture.ts`:
 *        - `WAIT_TITLE`       — waits for `TitleScreen` (`fof`) with `overlay == null`
 *        - `WAIT_IN_WORLD`    — waits for `player != null && level != null && chunks >= N`
 *        - `WAIT_TICKS <n>`   — waits `n` real client game ticks
 *        - `OPEN_OPTIONS`     — opens real `OptionsScreen`
 *        - `OPEN_INVENTORY`   — opens real `InventoryScreen(player)`
 *        - `USE_BLOCK <x> <y> <z> <dir>` — calls real `MultiPlayerGameMode.useItemOn`
 *        - `CLOSE_SCREEN`     — calls `mc.setScreen(null)`
 *        - `LOOK <yaw> <pitch>` — sets real `player.setYRot`/`setXRot`
 *        - `RECORD_MOVE <name> <ticks> <up> <sprint> <jump>` — drives real `Options.keyUp/keySprint/keyJump`
 *          and records EVERY tick's real `(x, y, z, vx, vy, vz, onGround, inWater, underWater, air, fallDistance, health, sprinting)`
 *        - `RECORD_BREAK <name> <x> <y> <z> <ticks>` — calls real `startDestroyBlock` + `continueDestroyBlock`
 *          and records real `destroyProgress`, `isDestroying`, and block state each tick
 *        - `CAPTURE <scene> <rdcPrefix> <stateOut>` — triggers RenderDoc `StartFrameCapture`/`EndFrameCapture`
 *          on the NEXT real `Minecraft.runTick(true)` AND writes full live engine-state JSONL snapshot!
 *        - `SAMPLE_TIME <stateOut>` — appends live `ClientLevel` time/sky/lightmap snapshot
 *        - `SAMPLE_POSES <stateOut>` — steps real `player` yaw/pitch through 6 locked angles, ticks 1 frame
 *          each, and records real `Camera.getLookVector()`/`getLeftVector()`/`getUpVector()`/`getFov()`!
 *        - `STOP` — calls `Minecraft.stop()` (`mc.q()`).
 */
const TRUTH_AGENT_JAVA = String.raw`
package mctruth;

import com.sun.jna.Function;
import com.sun.jna.NativeLibrary;
import com.sun.jna.Pointer;
import com.sun.jna.ptr.PointerByReference;
import java.awt.image.BufferedImage;
import java.io.*;
import java.lang.classfile.*;
import java.lang.constant.ClassDesc;
import java.lang.constant.ConstantDescs;
import java.lang.constant.MethodTypeDesc;
import java.lang.instrument.*;
import java.lang.reflect.*;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.ProtectionDomain;
import java.util.*;
import java.util.concurrent.*;
import java.util.zip.GZIPOutputStream;
import javax.imageio.ImageIO;

public class TruthAgent {
    private static volatile boolean rdocTried = false;
    private static Function fnSetPath = null;
    private static Function fnStart = null;
    private static Function fnEnd = null;
    private static Function fnGetNum = null;

    private static volatile Object mcInstance = null;
    private static volatile long frameCounter = 0;
    private static volatile long tickCounter = 0;

    // Pending single-frame RenderDoc capture
    private static volatile String pendingCaptureScene = null;
    private static volatile String pendingCapturePrefix = null;
    private static volatile String pendingCaptureStatePath = null;
    private static volatile CompletableFuture<String> pendingCaptureFuture = null;
    private static volatile long pendingCaptureArmedNs = 0L;
    private static volatile int pendingCaptureReadyStreak = 0;
    private static volatile boolean inRdocCapture = false;
    private static volatile boolean depthCapturedThisFrame = false;

    // Live FPS benchmark state (same-scene uncapped GPU timing, outside RenderDoc capture)
    private static volatile int fpsBenchLeft = 0;
    private static volatile long fpsLastNs = 0L;
    private static final List<Long> fpsSamplesNs = new ArrayList<>();
    private static volatile Path fpsBenchOut = null;
    private static volatile CompletableFuture<String> fpsBenchFuture = null;

    // Live played SoundEngine events (read-only hook on SoundEngine.play)
    private static volatile String currentSceneTag = "boot";
    private static final List<String> recordedSounds = Collections.synchronizedList(new ArrayList<>());

    // Pending main-thread tasks
    private static final ConcurrentLinkedQueue<Runnable> tickTasks = new ConcurrentLinkedQueue<>();
    private static final ConcurrentLinkedQueue<Runnable> frameTasks = new ConcurrentLinkedQueue<>();

    // Tick-by-tick movement/break recorder state
    private static volatile int activeMoveTicksLeft = 0;
    private static volatile String activeMoveName = null;
    private static volatile boolean activeMoveUp = false;
    private static volatile boolean activeMoveSprint = false;
    private static volatile boolean activeMoveJump = false;
    private static volatile StringBuilder activeMoveBuf = null;
    private static volatile Path activeMoveOut = null;
    private static volatile CompletableFuture<String> activeMoveFuture = null;

    private static volatile int activeBreakTicksLeft = 0;
    private static volatile int activeBreakX = 0, activeBreakY = 0, activeBreakZ = 0;
    private static volatile boolean activeBreakStarted = false;
    private static volatile StringBuilder activeBreakBuf = null;
    private static volatile Path activeBreakOut = null;
    private static volatile CompletableFuture<String> activeBreakFuture = null;

    private static volatile boolean ctrlStarted = false;

    public static void premain(String args, Instrumentation inst) {
        System.out.println("[TruthAgent] premain attached");
        inst.addTransformer(new ClassFileTransformer() {
            @Override
            public byte[] transform(ClassLoader loader, String className, Class<?> cbr, ProtectionDomain pd, byte[] bytes) {
                try {
                    if ("org/lwjgl/glfw/GLFW".equals(className)) return transformGlfw(bytes);
                    if ("fgo".equals(className)) return transformMinecraft(bytes);
                    if ("gex".equals(className)) return transformLevelRenderer(bytes);
                    if ("gvc".equals(className)) return transformSoundEngine(bytes);
                } catch (Throwable t) {
                    t.printStackTrace();
                }
                return null;
            }
        });
    }

    private static byte[] transformGlfw(byte[] bytes) {
        ClassFile cf = ClassFile.of();
        ClassModel cm = cf.parse(bytes);
        ClassDesc self = ClassDesc.of("mctruth", "TruthAgent");
        MethodTypeDesc voidMtd = MethodTypeDesc.of(ConstantDescs.CD_void);
        return cf.transformClass(cm, (clb, cle) -> {
            if (cle instanceof MethodModel mm) {
                String n = mm.methodName().stringValue();
                if ("glfwCreateWindow".equals(n)) {
                    clb.transformMethod(mm, MethodTransform.transformingCode(new CodeTransform() {
                        @Override public void atStart(CodeBuilder cb) { cb.invokestatic(self, "beforeCreateWindow", voidMtd); }
                        @Override public void accept(CodeBuilder cb, CodeElement ce) { cb.with(ce); }
                    }));
                    return;
                } else if ("glfwShowWindow".equals(n)) {
                    clb.transformMethod(mm, MethodTransform.transformingCode(new CodeTransform() {
                        @Override public void atStart(CodeBuilder cb) { cb.return_(); }
                        @Override public void accept(CodeBuilder cb, CodeElement ce) { }
                    }));
                    return;
                }
            }
            clb.with(cle);
        });
    }

    private static byte[] transformMinecraft(byte[] bytes) {
        ClassFile cf = ClassFile.of();
        ClassModel cm = cf.parse(bytes);
        ClassDesc self = ClassDesc.of("mctruth", "TruthAgent");
        MethodTypeDesc mtd = MethodTypeDesc.of(ConstantDescs.CD_void, ConstantDescs.CD_Object);
        return cf.transformClass(cm, (clb, cle) -> {
            if (cle instanceof MethodModel mm) {
                String n = mm.methodName().stringValue();
                String d = mm.methodTypeSymbol().descriptorString();
                if ("c".equals(n) && "(Z)V".equals(d)) {
                    clb.transformMethod(mm, MethodTransform.transformingCode(new CodeTransform() {
                        @Override public void atStart(CodeBuilder cb) {
                            cb.aload(0);
                            cb.invokestatic(self, "onFrameStart", mtd);
                        }
                        @Override public void accept(CodeBuilder cb, CodeElement ce) {
                            if (ce instanceof java.lang.classfile.instruction.ReturnInstruction) {
                                cb.aload(0);
                                cb.invokestatic(self, "onFrameEnd", mtd);
                            }
                            cb.with(ce);
                        }
                    }));
                    return;
                } else if ("t".equals(n) && "()V".equals(d)) {
                    clb.transformMethod(mm, MethodTransform.transformingCode(new CodeTransform() {
                        @Override public void accept(CodeBuilder cb, CodeElement ce) {
                            if (ce instanceof java.lang.classfile.instruction.ReturnInstruction) {
                                cb.aload(0);
                                cb.invokestatic(self, "onClientTickEnd", mtd);
                            }
                            cb.with(ce);
                        }
                    }));
                    return;
                }
            }
            clb.with(cle);
        });
    }

    private static byte[] transformLevelRenderer(byte[] bytes) {
        ClassFile cf = ClassFile.of();
        ClassModel cm = cf.parse(bytes);
        ClassDesc self = ClassDesc.of("mctruth.TruthAgent");
        MethodTypeDesc voidMtd = MethodTypeDesc.of(ConstantDescs.CD_void);
        return cf.transformClass(cm, (clb, cle) -> {
            // Exact Minecraft 1.21.1 LevelRenderer.renderLevel(DeltaTracker, boolean, Camera, GameRenderer, LightTexture, Matrix4f, Matrix4f)
            // Must NOT match 7-param renderEntity or renderClouds, which return BEFORE entities/block-entities flush to the depth buffer!
            if (cle instanceof MethodModel mm && "a".equals(mm.methodName().stringValue())
                && "(Lfgf;ZLffy;Lges;Lgey;Lorg/joml/Matrix4f;Lorg/joml/Matrix4f;)V".equals(mm.methodTypeSymbol().descriptorString())) {
                clb.transformMethod(mm, MethodTransform.transformingCode((cb, ce) -> {
                    if (ce instanceof java.lang.classfile.instruction.ReturnInstruction) {
                        cb.invokestatic(self, "onWorldDepthReady", voidMtd);
                    }
                    cb.with(ce);
                }));
                return;
            }
            clb.with(cle);
        });
    }

    private static byte[] transformSoundEngine(byte[] bytes) {
        ClassFile cf = ClassFile.of();
        ClassModel cm = cf.parse(bytes);
        ClassDesc self = ClassDesc.of("mctruth.TruthAgent");
        MethodTypeDesc mtd = MethodTypeDesc.of(ConstantDescs.CD_void, ConstantDescs.CD_Object);
        return cf.transformClass(cm, (clb, cle) -> {
            if (cle instanceof MethodModel mm && "c".equals(mm.methodName().stringValue())
                && "(Lgua;)V".equals(mm.methodType().stringValue())) {
                clb.transformMethod(mm, MethodTransform.transformingCode(new CodeTransform() {
                    boolean injected = false;
                    @Override public void accept(CodeBuilder cb, CodeElement ce) {
                        if (!injected) {
                            injected = true;
                            cb.aload(1);
                            cb.invokestatic(self, "onSoundPlay", mtd);
                        }
                        cb.with(ce);
                    }
                }));
                return;
            }
            clb.with(cle);
        });
    }

    public static void onSoundPlay(Object soundInst) {
        if (soundInst == null) return;
        try {
            Object loc = invokeMethod(soundInst, "a", new Class<?>[0]);
            Object src = invokeMethod(soundInst, "c", new Class<?>[0]);
            recordedSounds.add(String.format(Locale.ROOT,
                "{\"kind\":\"sound\",\"scene\":%s,\"tick\":%d,\"sound\":%s,\"source\":%s}",
                jstr(currentSceneTag), tickCounter, jstr(String.valueOf(loc)), jstr(String.valueOf(src))));
        } catch (Throwable ignored) {}
    }

    private static void readMainFboDepth(Object mc, String outGzPath) {
        try {
            Object rt = getField(mc, "an"); // mainRenderTarget
            if (rt == null) return;
            int w = ((Number) getField(rt, "c")).intValue();
            int h = ((Number) getField(rt, "d")).intValue();
            int fbo = ((Number) getField(rt, "h")).intValue();
            if (w <= 0 || h <= 0) return;
            ClassLoader cl = mc.getClass().getClassLoader();
            Class<?> gl11 = cl.loadClass("org.lwjgl.opengl.GL11");
            Class<?> gl30 = cl.loadClass("org.lwjgl.opengl.GL30");
            int prevRead = ((Number) gl11.getMethod("glGetInteger", int.class).invoke(null, 0x8CAA)).intValue();
            gl30.getMethod("glBindFramebuffer", int.class, int.class).invoke(null, 0x8CA8, fbo);
            ByteBuffer buf = ByteBuffer.allocateDirect(w * h * 4).order(ByteOrder.LITTLE_ENDIAN);
            gl11.getMethod("glReadPixels", int.class, int.class, int.class, int.class, int.class, int.class, ByteBuffer.class)
                .invoke(null, 0, 0, w, h, 0x1902, 0x1406, buf); // GL_DEPTH_COMPONENT, GL_FLOAT
            gl30.getMethod("glBindFramebuffer", int.class, int.class).invoke(null, 0x8CA8, prevRead);
            byte[] row = new byte[w * 4];
            try (GZIPOutputStream gz = new GZIPOutputStream(Files.newOutputStream(Path.of(outGzPath)))) {
                for (int y = h - 1; y >= 0; y--) {
                    buf.position(y * w * 4);
                    buf.get(row);
                    gz.write(row);
                }
            }
        } catch (Throwable t) {
            t.printStackTrace();
        }
    }

    private static void readMainFboColorPng(Object mc, String outPngPath) {
        try {
            Object rt = getField(mc, "an"); // mainRenderTarget
            if (rt == null) return;
            int w = ((Number) getField(rt, "c")).intValue();
            int h = ((Number) getField(rt, "d")).intValue();
            int fbo = ((Number) getField(rt, "h")).intValue();
            if (w <= 0 || h <= 0) return;
            ClassLoader cl = mc.getClass().getClassLoader();
            Class<?> gl11 = cl.loadClass("org.lwjgl.opengl.GL11");
            Class<?> gl30 = cl.loadClass("org.lwjgl.opengl.GL30");
            int prevRead = ((Number) gl11.getMethod("glGetInteger", int.class).invoke(null, 0x8CAA)).intValue();
            gl30.getMethod("glBindFramebuffer", int.class, int.class).invoke(null, 0x8CA8, fbo);
            ByteBuffer buf = ByteBuffer.allocateDirect(w * h * 4);
            gl11.getMethod("glReadPixels", int.class, int.class, int.class, int.class, int.class, int.class, ByteBuffer.class)
                .invoke(null, 0, 0, w, h, 0x1908, 0x1401, buf); // GL_RGBA, GL_UNSIGNED_BYTE
            gl30.getMethod("glBindFramebuffer", int.class, int.class).invoke(null, 0x8CA8, prevRead);
            BufferedImage img = new BufferedImage(w, h, BufferedImage.TYPE_INT_ARGB);
            int[] rowRgb = new int[w];
            for (int y = 0; y < h; y++) {
                int srcRow = (h - 1 - y) * w * 4;
                for (int x = 0; x < w; x++) {
                    int off = srcRow + x * 4;
                    int r = buf.get(off) & 0xff;
                    int g = buf.get(off + 1) & 0xff;
                    int b = buf.get(off + 2) & 0xff;
                    rowRgb[x] = (0xff << 24) | (r << 16) | (g << 8) | b;
                }
                img.setRGB(0, y, w, 1, rowRgb, 0, w);
            }
            ImageIO.write(img, "png", Path.of(outPngPath).toFile());
        } catch (Throwable t) {
            t.printStackTrace();
        }
    }

    public static void onWorldDepthReady() {
        if (inRdocCapture && !depthCapturedThisFrame && mcInstance != null && pendingCapturePrefix != null) {
            depthCapturedThisFrame = true;
            readMainFboDepth(mcInstance, pendingCapturePrefix + "_depth.f32.gz");
        }
    }

    public static void beforeCreateWindow() {
        try {
            Class<?> glfw = Class.forName("org.lwjgl.glfw.GLFW");
            Method hint = glfw.getMethod("glfwWindowHint", int.class, int.class);
            hint.invoke(null, 0x00020004, 0); // GLFW_VISIBLE = FALSE
            hint.invoke(null, 0x00020001, 0); // GLFW_FOCUSED = FALSE
            hint.invoke(null, 0x0002000C, 0); // GLFW_FOCUS_ON_SHOW = FALSE
        } catch (Throwable t) {
            t.printStackTrace();
        }
    }

    private static void initRdoc() {
        if (rdocTried) return;
        rdocTried = true;
        try {
            NativeLibrary lib = NativeLibrary.getInstance("renderdoc");
            Function getApi = lib.getFunction("RENDERDOC_GetAPI");
            PointerByReference out = new PointerByReference();
            int ok = getApi.invokeInt(new Object[]{ 10600, out });
            System.out.println("[TruthAgent] RENDERDOC_GetAPI(10600) ok=" + ok);
            if (ok == 1 && out.getValue() != null) {
                Pointer api = out.getValue();
                Function fnMaskOverlay = Function.getFunction(api.getPointer(8L * 8L));
                fnMaskOverlay.invokeVoid(new Object[]{ 0, 0 }); // disable RenderDoc top-left HUD overlay
                fnSetPath = Function.getFunction(api.getPointer(11L * 8L));
                fnGetNum = Function.getFunction(api.getPointer(13L * 8L));
                fnStart = Function.getFunction(api.getPointer(19L * 8L));
                fnEnd = Function.getFunction(api.getPointer(21L * 8L));
            }
        } catch (Throwable t) {
            System.out.println("[TruthAgent] RenderDoc init error: " + t);
        }
    }

    private static void ensureControlThread() {
        if (ctrlStarted) return;
        ctrlStarted = true;
        String portStr = System.getProperty("truth.ctrl.port");
        if (portStr == null || portStr.isEmpty()) return;
        int port = Integer.parseInt(portStr);
        Thread t = new Thread(() -> runControlLoop(port), "TruthAgent-Control");
        t.setDaemon(true);
        t.start();
    }

    public static void onFrameStart(Object mc) {
        mcInstance = mc;
        frameCounter++;
        ensureControlThread();

        Runnable r;
        while ((r = frameTasks.poll()) != null) {
            try { r.run(); } catch (Throwable t) { t.printStackTrace(); }
        }

        if (pendingCaptureScene != null && !inRdocCapture) {
            boolean sectionsReady = true;
            try {
                Object lvl = getField(mc, "r");
                if (lvl != null) {
                    Object lr = getField(mc, "f");
                    if (lr != null) {
                        boolean q = Boolean.TRUE.equals(invokeMethod(lr, "q", new Class<?>[0]));
                        if (q) {
                            pendingCaptureReadyStreak++;
                        } else {
                            pendingCaptureReadyStreak = 0;
                        }
                        if (pendingCaptureReadyStreak < 3 && (System.nanoTime() - pendingCaptureArmedNs) < 6_000_000_000L) {
                            sectionsReady = false;
                        }
                    }
                }
            } catch (Throwable ignored) {}
            if (sectionsReady) {
                // Clear any transient Stock client toasts (recipe/advancement/system/tutorial)
                // before capturing so undriven top-right banners never contaminate Stock frames.
                // Vanilla 1.21.1 mappings: Minecraft.getToasts() -> aw(), ToastComponent.clear() -> a()
                try {
                    Object toasts = invokeMethod(mc, "aw", new Class<?>[0]);
                    if (toasts != null) invokeMethod(toasts, "a", new Class<?>[0]);
                } catch (Throwable ignored) {}
                // Clear stale bottom-left command chat lines on every scene except hud_chat_messages_visible.
                // Vanilla 1.21.1 mappings: Minecraft.gui -> l, Gui.getChat() -> d(), ChatComponent.clearMessages(boolean) -> a(boolean)
                if (!"hud_chat_messages_visible".equals(pendingCaptureScene)) {
                    try {
                        Object gui = getField(mc, "l");
                        if (gui != null) {
                            Object chat = invokeMethod(gui, "d", new Class<?>[0]);
                            if (chat != null) invokeMethod(chat, "a", new Class<?>[]{ boolean.class }, Boolean.FALSE);
                        }
                    } catch (Throwable ignored) {}
                }
                initRdoc();
                if (fnStart != null) {
                    if (fnSetPath != null && pendingCapturePrefix != null) {
                        fnSetPath.invokeVoid(new Object[]{ pendingCapturePrefix });
                    }
                    depthCapturedThisFrame = false;
                    fnStart.invokeVoid(new Object[]{ null, null });
                    inRdocCapture = true;
                }
            }
        }
    }

    public static void onFrameEnd(Object mc) {
        if (fpsBenchLeft > 0) {
            long now = System.nanoTime();
            if (fpsLastNs > 0L) {
                fpsSamplesNs.add(now - fpsLastNs);
                fpsBenchLeft--;
                if (fpsBenchLeft == 0) {
                    try {
                        List<Long> sorted = new ArrayList<>(fpsSamplesNs);
                        Collections.sort(sorted);
                        double medMs = sorted.get(sorted.size() / 2) / 1_000_000.0;
                        double p95Ms = sorted.get((int) Math.min(sorted.size() - 1, Math.floor(sorted.size() * 0.95))) / 1_000_000.0;
                        double medFps = medMs > 0.0 ? 1000.0 / medMs : 0.0;
                        String rec = String.format(Locale.ROOT,
                            "{\"kind\":\"fps_benchmark\",\"frames\":%d,\"median_ms\":%.4f,\"p95_ms\":%.4f,\"median_fps\":%.2f,\"width\":1280,\"height\":720,\"render_distance\":4,\"vsync\":false}\n",
                            sorted.size(), medMs, p95Ms, medFps);
                        if (fpsBenchOut != null) {
                            Files.writeString(fpsBenchOut, rec, StandardCharsets.UTF_8, StandardOpenOption.CREATE, StandardOpenOption.TRUNCATE_EXISTING);
                        }
                        if (fpsBenchFuture != null) fpsBenchFuture.complete("OK fps=" + String.format(Locale.ROOT, "%.1f", medFps));
                    } catch (Throwable t) {
                        if (fpsBenchFuture != null) fpsBenchFuture.complete("ERR " + t);
                    }
                    fpsLastNs = 0L;
                }
            }
            fpsLastNs = now;
        }
        if (inRdocCapture) {
            inRdocCapture = false;
            String scene = pendingCaptureScene;
            String prefix = pendingCapturePrefix;
            String statePath = pendingCaptureStatePath;
            CompletableFuture<String> fut = pendingCaptureFuture;
            pendingCaptureScene = null;
            pendingCapturePrefix = null;
            pendingCaptureStatePath = null;
            pendingCaptureFuture = null;
            try {
                if (prefix != null && !prefix.isEmpty()) {
                    readMainFboColorPng(mc, prefix + "_color.png");
                }
                int ok = fnEnd.invokeInt(new Object[]{ null, null });
                int num = fnGetNum.invokeInt(new Object[]{});
                String snap = dumpSceneSnapshot(mc, scene);
                if (statePath != null && !statePath.isEmpty()) {
                    Files.writeString(Path.of(statePath), snap + "\n", StandardCharsets.UTF_8,
                        StandardOpenOption.CREATE, StandardOpenOption.APPEND);
                }
                if (fut != null) fut.complete("OK capture=" + ok + " num=" + num);
            } catch (Throwable t) {
                t.printStackTrace();
                if (fut != null) fut.complete("ERR " + t);
            }
        }
    }

    public static void onClientTickEnd(Object mc) {
        mcInstance = mc;
        tickCounter++;
        Runnable r;
        while ((r = tickTasks.poll()) != null) {
            try { r.run(); } catch (Throwable t) { t.printStackTrace(); }
        }

        if (activeMoveTicksLeft > 0) {
            try {
                Object player = getField(mc, "s");
                Object options = getField(mc, "m");
                if (player != null && options != null) {
                    activeMoveBuf.append(dumpPlayerTick(player, activeMoveName, activeMoveTicksLeft)).append("\n");
                    activeMoveTicksLeft--;
                    if (activeMoveTicksLeft == 0) {
                        setKeyDown(getField(options, "w"), false); // keyUp
                        setKeyDown(getField(options, "C"), false); // keySprint
                        setKeyDown(getField(options, "A"), false); // keyJump
                        if (activeMoveOut != null) {
                            Files.writeString(activeMoveOut, activeMoveBuf.toString(), StandardCharsets.UTF_8,
                                StandardOpenOption.CREATE, StandardOpenOption.APPEND);
                        }
                        if (activeMoveFuture != null) activeMoveFuture.complete("OK move_done");
                    } else {
                        setKeyDown(getField(options, "w"), activeMoveUp);
                        setKeyDown(getField(options, "C"), activeMoveSprint);
                        setKeyDown(getField(options, "A"), activeMoveJump);
                        if (activeMoveSprint) invokeMethod(player, "h", new Class<?>[]{ boolean.class }, true); // setSprinting
                    }
                }
            } catch (Throwable t) {
                t.printStackTrace();
                activeMoveTicksLeft = 0;
                if (activeMoveFuture != null) activeMoveFuture.complete("ERR " + t);
            }
        }

        if (activeBreakTicksLeft > 0) {
            try {
                Object gm = getField(mc, "q"); // gameMode
                Object level = getField(mc, "r");
                if (gm != null && level != null) {
                    ClassLoader cl = mc.getClass().getClassLoader();
                    Object pos = cl.loadClass("jd").getConstructor(int.class, int.class, int.class)
                        .newInstance(activeBreakX, activeBreakY, activeBreakZ);
                    Object dirHit = cl.loadClass("ji").getField("b").get(null); // fallback Direction.UP
                    try {
                        Object hr = getField(mc, "v"); // hitResult
                        if (hr != null && "ewy".equals(hr.getClass().getName())) {
                            Object d = invokeMethod(hr, "b", new Class<?>[0]); // BlockHitResult.getDirection()
                            if (d != null) dirHit = d;
                        }
                    } catch (Throwable ignored) {}
                    Object bsPre = invokeMethod(level, "a_", new Class<?>[]{ pos.getClass() }, pos);
                    int bsidPre = blockStateId(cl, bsPre);
                    if (!activeBreakStarted) {
                        activeBreakStarted = true;
                        invokeMethod(gm, "a", new Class<?>[]{ pos.getClass(), dirHit.getClass() }, pos, dirHit); // startDestroyBlock
                    } else if (bsidPre != 0) {
                        invokeMethod(gm, "b", new Class<?>[]{ pos.getClass(), dirHit.getClass() }, pos, dirHit); // continueDestroyBlock
                    }
                    float prog = ((Number) getField(gm, "f")).floatValue();
                    boolean dest = ((Boolean) getField(gm, "i")).booleanValue();
                    Object bs = invokeMethod(level, "a_", new Class<?>[]{ pos.getClass() }, pos);
                    int bsid = blockStateId(cl, bs);
                    String bkey = blockKey(cl, bs);
                    activeBreakBuf.append(String.format(Locale.ROOT,
                        "{\"kind\":\"break_tick\",\"tick\":%d,\"pos\":[%d,%d,%d],\"destroy_progress\":%.5f,\"is_destroying\":%s,\"state_id\":%d,\"block\":%s}\n",
                        tickCounter, activeBreakX, activeBreakY, activeBreakZ, prog, dest, bsid, jstr(bkey)));
                    activeBreakTicksLeft--;
                    if (activeBreakTicksLeft == 0) {
                        if (activeBreakOut != null) {
                            Files.writeString(activeBreakOut, activeBreakBuf.toString(), StandardCharsets.UTF_8,
                                StandardOpenOption.CREATE, StandardOpenOption.APPEND);
                        }
                        if (activeBreakFuture != null) activeBreakFuture.complete("OK break_done");
                    }
                }
            } catch (Throwable t) {
                t.printStackTrace();
                activeBreakTicksLeft = 0;
                if (activeBreakFuture != null) activeBreakFuture.complete("ERR " + t);
            }
        }
    }

    private static void runControlLoop(int port) {
        try (Socket sock = new Socket("127.0.0.1", port);
             BufferedReader in = new BufferedReader(new InputStreamReader(sock.getInputStream(), StandardCharsets.UTF_8));
             PrintWriter out = new PrintWriter(new OutputStreamWriter(sock.getOutputStream(), StandardCharsets.UTF_8), true)) {
            out.println("READY");
            String line;
            while ((line = in.readLine()) != null) {
                String resp = handleCommand(line.trim());
                out.println(resp);
                if (line.trim().equals("STOP")) break;
            }
        } catch (Throwable t) {
            System.out.println("[TruthAgent] control loop ended: " + t);
        } finally {
            // If control disconnects (normal STOP or harness crash), never leave an orphaned hidden client running.
            frameTasks.add(() -> {
                try { if (mcInstance != null) invokeMethod(mcInstance, "q", new Class<?>[0]); } catch (Throwable ignored) {}
            });
            Thread killer = new Thread(() -> {
                try { Thread.sleep(4000L); } catch (InterruptedException ignored) {}
                Runtime.getRuntime().halt(0);
            }, "TruthAgent-ExitWatchdog");
            killer.setDaemon(true);
            killer.start();
        }
    }

    private static String handleCommand(String cmd) {
        try {
            String[] p = cmd.split("\t");
            String op = p[0];
            if ("WAIT_TITLE".equals(op)) {
                long deadline = System.currentTimeMillis() + 60_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    if (mc != null) {
                        Object overlay = getField(mc, "aW");
                        Object screen = getField(mc, "y");
                        if (overlay == null && screen != null && "fof".equals(screen.getClass().getName()) && frameCounter > 20) {
                            return "OK title frames=" + frameCounter;
                        }
                    }
                    Thread.sleep(50);
                }
                return "ERR timeout waiting for TitleScreen";
            }
            if ("WAIT_IN_WORLD".equals(op)) {
                int minChunks = p.length > 1 ? Integer.parseInt(p[1]) : 9;
                long deadline = System.currentTimeMillis() + 90_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    if (mc != null) {
                        Object overlay = getField(mc, "aW");
                        Object player = getField(mc, "s");
                        Object level = getField(mc, "r");
                        Object screen = getField(mc, "y");
                        if (overlay == null && screen == null && player != null && level != null) {
                            Object cs = invokeMethod(level, "i", new Class<?>[0]);
                            int loaded = cs != null ? ((Number) invokeMethod(cs, "j", new Class<?>[0])).intValue() : 0;
                            if (loaded >= minChunks) {
                                return "OK in_world chunks=" + loaded;
                            }
                        }
                    }
                    Thread.sleep(100);
                }
                return "ERR timeout waiting for world";
            }
            if ("WAIT_TICKS".equals(op)) {
                int n = Integer.parseInt(p[1]);
                long target = tickCounter + n;
                long deadline = System.currentTimeMillis() + Math.max(15_000L, n * 200L);
                while (tickCounter < target && System.currentTimeMillis() < deadline) Thread.sleep(25);
                return "OK ticks=" + tickCounter;
            }
            if ("WAIT_DIM".equals(op)) {
                String wantDim = p[1];
                int minChunks = p.length > 2 ? Integer.parseInt(p[2]) : 9;
                long deadline = System.currentTimeMillis() + 60_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object overlay = mc != null ? getField(mc, "aW") : null;
                    Object screen = mc != null ? getField(mc, "y") : null;
                    Object level = mc != null ? getField(mc, "r") : null;
                    if (overlay == null && screen == null && level != null) {
                        String dim = getDimensionId(level);
                        Object cs = invokeMethod(level, "i", new Class<?>[0]);
                        int loaded = cs != null ? ((Number) invokeMethod(cs, "j", new Class<?>[0])).intValue() : 0;
                        if (wantDim.equals(dim) && loaded >= minChunks) {
                            return "OK dim=" + dim + " chunks=" + loaded;
                        }
                    }
                    Thread.sleep(100);
                }
                return "ERR timeout waiting for dim=" + wantDim;
            }
            if ("WAIT_WEATHER_CLEAR".equals(op)) {
                long deadline = System.currentTimeMillis() + 30_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object level = mc != null ? getField(mc, "r") : null;
                    if (level != null) {
                        float rl = ((Number) invokeMethod(level, "d", new Class<?>[]{ float.class }, 1.0f)).floatValue();
                        float tl = ((Number) invokeMethod(level, "b", new Class<?>[]{ float.class }, 1.0f)).floatValue();
                        if (rl <= 0.005f && tl <= 0.005f) return String.format(Locale.ROOT, "OK clear rain=%.4f thunder=%.4f", rl, tl);
                    }
                    Thread.sleep(100);
                }
                return "ERR timeout waiting for clear weather";
            }
            if ("WAIT_TIME".equals(op)) {
                long wantTime = Long.parseLong(p[1]);
                long deadline = System.currentTimeMillis() + 15_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object level = mc != null ? getField(mc, "r") : null;
                    if (level != null) {
                        long dt = Math.abs(((Number) invokeMethod(level, "aa", new Class<?>[0])).longValue());
                        if (Math.abs(dt - wantTime) <= 5L) return "OK time=" + dt;
                    }
                    Thread.sleep(50);
                }
                return "ERR timeout waiting for time=" + wantTime;
            }
            if ("WAIT_XP".equals(op)) {
                int wantLvl = Integer.parseInt(p[1]);
                long deadline = System.currentTimeMillis() + 15_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object player = mc != null ? getField(mc, "s") : null;
                    if (player != null) {
                        int lvl = ((Number) getFieldOn(mc.getClass().getClassLoader(), "cmx", player, "cq")).intValue();
                        if (lvl == wantLvl) return "OK xp=" + lvl;
                    }
                    Thread.sleep(50);
                }
                return "ERR timeout waiting for xp=" + wantLvl;
            }
            if ("WAIT_WEATHER".equals(op)) {
                float minRain = Float.parseFloat(p[1]);
                float minThunder = Float.parseFloat(p[2]);
                long deadline = System.currentTimeMillis() + 30_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object level = mc != null ? getField(mc, "r") : null;
                    if (level != null) {
                        float rl = ((Number) invokeMethod(level, "d", new Class<?>[]{ float.class }, 1.0f)).floatValue();
                        float tl = ((Number) invokeMethod(level, "b", new Class<?>[]{ float.class }, 1.0f)).floatValue();
                        if (rl >= minRain && tl >= minThunder) return String.format(Locale.ROOT, "OK rain=%.3f thunder=%.3f", rl, tl);
                    }
                    Thread.sleep(100);
                }
                return "ERR timeout waiting for weather";
            }
            if ("WAIT_SCREEN".equals(op)) {
                String clsName = p[1];
                long deadline = System.currentTimeMillis() + 15_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object scr = mc != null ? getField(mc, "y") : null;
                    if (scr != null && (clsName.equals("*") || scr.getClass().getName().equals(clsName))) {
                        return "OK screen=" + scr.getClass().getName();
                    }
                    Thread.sleep(50);
                }
                return "ERR timeout waiting for screen " + clsName;
            }
            if ("OPEN_OPTIONS".equals(op)) {
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object curScr = getField(mc, "y");
                        Object opts = getField(mc, "m");
                        Class<?> scrCls = cl.loadClass("fod");
                        Class<?> optScrCls = cl.loadClass("frg");
                        Object optScr = optScrCls.getConstructor(scrCls, opts.getClass()).newInstance(curScr, opts);
                        invokeMethod(mc, "a", new Class<?>[]{ scrCls }, optScr);
                        f.complete("OK options_opened");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("OPEN_INVENTORY".equals(op)) {
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object player = getField(mc, "s");
                        Class<?> scrCls = cl.loadClass("fod");
                        Class<?> invScrCls = cl.loadClass("fpt");
                        Class<?> playerCls = cl.loadClass("cmx");
                        Object invScr = invScrCls.getConstructor(playerCls).newInstance(player);
                        invokeMethod(mc, "a", new Class<?>[]{ scrCls }, invScr);
                        f.complete("OK inv_opened");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("CLOSE_SCREEN".equals(op)) {
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        Class<?> scrCls = mc.getClass().getClassLoader().loadClass("fod");
                        invokeMethod(mc, "a", new Class<?>[]{ scrCls }, new Object[]{ null });
                        f.complete("OK closed");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("LOOK".equals(op)) {
                float yaw = Float.parseFloat(p[1]);
                float pitch = Float.parseFloat(p[2]);
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    try {
                        Object player = getField(mcInstance, "s");
                        invokeMethod(player, "t", new Class<?>[]{ float.class }, yaw);
                        invokeMethod(player, "u", new Class<?>[]{ float.class }, pitch);
                        f.complete("OK look");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("USE_ENTITY".equals(op)) {
                String wantType = p[1];
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object gm = getField(mc, "q");
                        Object player = getField(mc, "s");
                        Object level = getField(mc, "r");
                        Object hand = cl.loadClass("bqq").getField("a").get(null);
                        Object entReg = cl.loadClass("lt").getField("f").get(null);
                        Iterable<?> ents = (Iterable<?>) invokeMethod(level, "e", new Class<?>[0]);
                        Object target = null;
                        for (Object e : ents) {
                            Object et = invokeMethod(e, "am", new Class<?>[0]);
                            String ek = String.valueOf(invokeMethod(entReg, "b", new Class<?>[]{ Object.class }, et));
                            if (wantType.equals(ek)) { target = e; break; }
                        }
                        if (target == null) { f.complete("ERR entity not found: " + wantType); return; }
                        Class<?> playerCls = cl.loadClass("cmx");
                        Class<?> entCls = cl.loadClass("bsr");
                        invokeMethod(gm, "a", new Class<?>[]{ playerCls, entCls, hand.getClass() }, player, target, hand);
                        f.complete("OK interacted " + wantType);
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("SET_SHIFT".equals(op)) {
                boolean down = "1".equals(p[1]);
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object opts = getField(mcInstance, "m");
                        setKeyDown(getField(opts, "B"), down); // keyShift
                        f.complete("OK shift=" + down);
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("SELECT_SLOT".equals(op)) {
                int slot = Integer.parseInt(p[1]);
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object player = getField(mcInstance, "s");
                        Object inv = getFieldOn(mcInstance.getClass().getClassLoader(), "cmx", player, "h");
                        Field sf = inv.getClass().getDeclaredField("k");
                        sf.setAccessible(true);
                        sf.setInt(inv, slot);
                        f.complete("OK slot=" + slot);
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("START_USE_ITEM".equals(op)) {
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object opts = getField(mc, "m");
                        Object gm = getField(mc, "q");
                        Object player = getField(mc, "s");
                        Object hand = cl.loadClass("bqq").getField("a").get(null);
                        setKeyDown(getField(opts, "G"), true); // keyUse
                        invokeMethod(gm, "a", new Class<?>[]{ cl.loadClass("cmx"), hand.getClass() }, player, hand);
                        f.complete("OK use_started");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("STOP_USE_ITEM".equals(op)) {
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object opts = getField(mcInstance, "m");
                        setKeyDown(getField(opts, "G"), false); // keyUse
                        f.complete("OK use_stopped");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("WAIT_BIOME".equals(op)) {
                String wantBiome = p[1];
                long deadline = System.currentTimeMillis() + 20_000L;
                while (System.currentTimeMillis() < deadline) {
                    Object mc = mcInstance;
                    Object level = mc != null ? getField(mc, "r") : null;
                    Object player = mc != null ? getField(mc, "s") : null;
                    if (level != null && player != null) {
                        ClassLoader cl = mc.getClass().getClassLoader();
                        int bx = (int) Math.floor(((Number) invokeMethod(player, "dt", new Class<?>[0])).doubleValue());
                        int by = (int) Math.floor(((Number) invokeMethod(player, "dv", new Class<?>[0])).doubleValue());
                        int bz = (int) Math.floor(((Number) invokeMethod(player, "dz", new Class<?>[0])).doubleValue());
                        Object bpos = cl.loadClass("jd").getConstructor(int.class, int.class, int.class).newInstance(bx, by, bz);
                        Object holder = invokeMethod(level, "t", new Class<?>[]{ bpos.getClass() }, bpos);
                        String bname = (String) invokeMethod(holder, "g", new Class<?>[0]);
                        if (wantBiome.equals(bname)) return "OK biome=" + bname;
                    }
                    Thread.sleep(100);
                }
                return "ERR timeout waiting for biome=" + wantBiome;
            }
            if ("USE_BLOCK".equals(op)) {
                int bx = Integer.parseInt(p[1]), by = Integer.parseInt(p[2]), bz = Integer.parseInt(p[3]);
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object gm = getField(mc, "q");
                        Object player = getField(mc, "s");
                        Object hand = cl.loadClass("bqq").getField("a").get(null); // MAIN_HAND
                        Object pos = cl.loadClass("jd").getConstructor(int.class, int.class, int.class).newInstance(bx, by, bz);
                        Object dir = cl.loadClass("ji").getField("b").get(null); // UP
                        Object hitVec = cl.loadClass("exc").getConstructor(double.class, double.class, double.class)
                            .newInstance(bx + 0.5, by + 1.0, bz + 0.5);
                        Object bhr = cl.loadClass("ewy").getConstructor(hitVec.getClass(), dir.getClass(), pos.getClass(), boolean.class)
                            .newInstance(hitVec, dir, pos, false);
                        invokeMethod(gm, "a", new Class<?>[]{ player.getClass(), hand.getClass(), bhr.getClass() }, player, hand, bhr);
                        f.complete("OK used");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("RECORD_MOVE".equals(op)) {
                String name = p[1];
                int ticks = Integer.parseInt(p[2]);
                boolean up = "1".equals(p[3]);
                boolean sprint = "1".equals(p[4]);
                boolean jump = "1".equals(p[5]);
                Path outPath = Path.of(p[6]);
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        Object options = getField(mc, "m");
                        Object player = getField(mc, "s");
                        activeMoveName = name;
                        activeMoveUp = up;
                        activeMoveSprint = sprint;
                        activeMoveJump = jump;
                        activeMoveOut = outPath;
                        activeMoveBuf = new StringBuilder();
                        activeMoveFuture = f;
                        activeMoveBuf.append(dumpPlayerTick(player, name + "_start", ticks)).append("\n");
                        setKeyDown(getField(options, "w"), up);
                        setKeyDown(getField(options, "C"), sprint);
                        setKeyDown(getField(options, "A"), jump);
                        if (sprint) invokeMethod(player, "h", new Class<?>[]{ boolean.class }, true);
                        activeMoveTicksLeft = ticks;
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(30, TimeUnit.SECONDS);
            }
            if ("RECORD_BREAK".equals(op)) {
                int bx = Integer.parseInt(p[1]), by = Integer.parseInt(p[2]), bz = Integer.parseInt(p[3]);
                int ticks = Integer.parseInt(p[4]);
                Path outPath = Path.of(p[5]);
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    activeBreakX = bx; activeBreakY = by; activeBreakZ = bz;
                    activeBreakStarted = false;
                    activeBreakOut = outPath;
                    activeBreakBuf = new StringBuilder();
                    activeBreakFuture = f;
                    activeBreakTicksLeft = ticks;
                });
                return f.get(30, TimeUnit.SECONDS);
            }
            if ("SAMPLE_STATE".equals(op)) {
                String label = p[1];
                String outPath = p[2];
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    try {
                        String snap = dumpSceneSnapshot(mcInstance, label);
                        Files.writeString(Path.of(outPath), snap + "\n", StandardCharsets.UTF_8,
                            StandardOpenOption.CREATE, StandardOpenOption.APPEND);
                        f.complete("OK sampled");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(15, TimeUnit.SECONDS);
            }
            if ("CAPTURE".equals(op)) {
                String scene = p[1];
                String rdcPrefix = p[2];
                String stateOut = p[3];
                CompletableFuture<String> f = new CompletableFuture<>();
                pendingCapturePrefix = rdcPrefix;
                pendingCaptureStatePath = stateOut;
                pendingCaptureFuture = f;
                pendingCaptureArmedNs = System.nanoTime();
                pendingCaptureReadyStreak = 0;
                pendingCaptureScene = scene; // volatile publish last
                return f.get(30, TimeUnit.SECONDS);
            }
            if ("STOP".equals(op)) {
                frameTasks.add(() -> {
                    try { invokeMethod(mcInstance, "q", new Class<?>[0]); } catch (Throwable ignored) {}
                });
                return "OK stopping";
            }
            if ("SET_SCENE_TAG".equals(op)) {
                currentSceneTag = p[1];
                return "OK tag=" + currentSceneTag;
            }
            if ("BENCH_FPS".equals(op)) {
                int count = Integer.parseInt(p[1]);
                Path outPath = Path.of(p[2]);
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    fpsSamplesNs.clear();
                    fpsLastNs = 0L;
                    fpsBenchOut = outPath;
                    fpsBenchFuture = f;
                    fpsBenchLeft = count;
                });
                return f.get(45, TimeUnit.SECONDS);
            }
            if ("SEND_CHAT".equals(op)) {
                String msg = p[1];
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object player = getField(mcInstance, "s");
                        Object conn = getFieldOn(mcInstance.getClass().getClassLoader(), "geb", player, "h");
                        invokeMethod(conn, "b", new Class<?>[]{ String.class }, msg);
                        f.complete("OK chat_sent");
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("DUMP_CHAT".equals(op)) {
                String outPath = p[1];
                CompletableFuture<String> f = new CompletableFuture<>();
                frameTasks.add(() -> {
                    try {
                        Object gui = getField(mcInstance, "l");
                        Object chat = invokeMethod(gui, "d", new Class<?>[0]);
                        List<?> msgs = (List<?>) getFieldOn(mcInstance.getClass().getClassLoader(), "fin", chat, "k");
                        StringBuilder sb = new StringBuilder();
                        sb.append("{\"kind\":\"chat_log\",\"messages\":[");
                        boolean first = true;
                        for (int i = msgs.size() - 1; i >= 0; i--) {
                            Object gm = msgs.get(i);
                            Object comp = getFieldOn(mcInstance.getClass().getClassLoader(), "fgi", gm, "b");
                            String txt = comp != null ? (String) invokeMethod(comp, "getString", new Class<?>[0]) : "";
                            if (!first) sb.append(",");
                            first = false;
                            sb.append(jstr(txt));
                        }
                        sb.append("]}\n");
                        Files.writeString(Path.of(outPath), sb.toString(), StandardCharsets.UTF_8, StandardOpenOption.CREATE, StandardOpenOption.TRUNCATE_EXISTING);
                        f.complete("OK chat_dumped count=" + msgs.size());
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("CLICK_SLOT".equals(op)) {
                int slot = Integer.parseInt(p[1]);
                int btn = Integer.parseInt(p[2]);
                String ctype = p[3];
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object gm = getField(mc, "q");
                        Object player = getField(mc, "s");
                        Object screen = getField(mc, "y");
                        Object menu = getFieldOn(cl, "fot", screen, "x");
                        int cid = ((Number) getFieldOn(cl, "cpu", menu, "j")).intValue();
                        Class<?> ctCls = cl.loadClass("cqe");
                        Object ct = ctCls.getField("QUICK_MOVE".equals(ctype) ? "b" : "a").get(null);
                        invokeMethod(gm, "a", new Class<?>[]{ int.class, int.class, int.class, ctCls, cl.loadClass("cmx") },
                            cid, slot, btn, ct, player);
                        f.complete("OK clicked slot=" + slot);
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(10, TimeUnit.SECONDS);
            }
            if ("ATTACK_ENTITY".equals(op)) {
                String wantType = p[1];
                String outPath = p[2];
                CompletableFuture<String> f = new CompletableFuture<>();
                tickTasks.add(() -> {
                    try {
                        Object mc = mcInstance;
                        ClassLoader cl = mc.getClass().getClassLoader();
                        Object gm = getField(mc, "q");
                        Object player = getField(mc, "s");
                        Object level = getField(mc, "r");
                        Object entReg = cl.loadClass("lt").getField("f").get(null);
                        double px = ((Number) invokeMethod(player, "dt", new Class<?>[0])).doubleValue();
                        double py = ((Number) invokeMethod(player, "dv", new Class<?>[0])).doubleValue();
                        double pz = ((Number) invokeMethod(player, "dz", new Class<?>[0])).doubleValue();
                        Object target = null;
                        double bestD = 1e9;
                        for (Object e : (Iterable<?>) invokeMethod(level, "e", new Class<?>[0])) {
                            Object et = invokeMethod(e, "am", new Class<?>[0]);
                            String ek = String.valueOf(invokeMethod(entReg, "b", new Class<?>[]{ Object.class }, et));
                            if (!wantType.equals(ek)) continue;
                            double ex = ((Number) invokeMethod(e, "dt", new Class<?>[0])).doubleValue();
                            double ey = ((Number) invokeMethod(e, "dv", new Class<?>[0])).doubleValue();
                            double ez = ((Number) invokeMethod(e, "dz", new Class<?>[0])).doubleValue();
                            double d2 = (ex-px)*(ex-px) + (ey-py)*(ey-py) + (ez-pz)*(ez-pz);
                            if (d2 < bestD) { bestD = d2; target = e; }
                        }
                        if (target == null) { f.complete("ERR no target " + wantType); return; }
                        float hpBefore = ((Number) invokeMethod(target, "ew", new Class<?>[0])).floatValue();
                        invokeMethod(gm, "a", new Class<?>[]{ cl.loadClass("cmx"), cl.loadClass("bsr") }, player, target);
                        final Object tgt = target;
                        final float hb = hpBefore;
                        new Thread(() -> {
                            try {
                                Thread.sleep(300);
                                CompletableFuture<String> inner = new CompletableFuture<>();
                                tickTasks.add(() -> {
                                    try {
                                        float hpAfter = ((Number) invokeMethod(tgt, "ew", new Class<?>[0])).floatValue();
                                        int hurtT = ((Number) getFieldOn(cl, "btn", tgt, "aO")).intValue();
                                        String rec = String.format(Locale.ROOT,
                                            "{\"kind\":\"melee_attack\",\"target\":%s,\"hp_before\":%.3f,\"hp_after\":%.3f,\"damage_dealt\":%.3f,\"hurt_time\":%d}\n",
                                            jstr(wantType), hb, hpAfter, hb - hpAfter, hurtT);
                                        Files.writeString(Path.of(outPath), rec, StandardCharsets.UTF_8, StandardOpenOption.CREATE, StandardOpenOption.APPEND);
                                        inner.complete("OK attacked dmg=" + (hb - hpAfter));
                                    } catch (Throwable t2) { inner.complete("ERR " + t2); }
                                });
                                f.complete(inner.get(10, TimeUnit.SECONDS));
                            } catch (Throwable t3) { f.complete("ERR " + t3); }
                        }).start();
                    } catch (Throwable t) { f.complete("ERR " + t); }
                });
                return f.get(15, TimeUnit.SECONDS);
            }
            if ("DUMP_SOUNDS".equals(op)) {
                String outPath = p[1];
                StringBuilder sb = new StringBuilder();
                synchronized (recordedSounds) {
                    for (String s : recordedSounds) sb.append(s).append("\n");
                }
                Files.writeString(Path.of(outPath), sb.toString(), StandardCharsets.UTF_8, StandardOpenOption.CREATE, StandardOpenOption.TRUNCATE_EXISTING);
                return "OK sounds=" + recordedSounds.size();
            }
            return "ERR unknown op: " + op;
        } catch (Throwable t) {
            t.printStackTrace();
            return "ERR " + t;
        }
    }

    private static void setKeyDown(Object km, boolean down) throws Exception {
        if (km != null) invokeMethod(km, "a", new Class<?>[]{ boolean.class }, down);
    }

    private static Object getFieldOn(ClassLoader cl, String clsName, Object obj, String name) throws Exception {
        Field f = cl.loadClass(clsName).getDeclaredField(name);
        f.setAccessible(true);
        return f.get(obj);
    }

    private static Object getField(Object obj, String name) throws Exception {
        Class<?> c = obj.getClass();
        while (c != null) {
            try {
                Field f = c.getDeclaredField(name);
                f.setAccessible(true);
                return f.get(obj);
            } catch (NoSuchFieldException e) {
                c = c.getSuperclass();
            }
        }
        throw new NoSuchFieldException(obj.getClass().getName() + "." + name);
    }

    private static Object invokeMethod(Object obj, String name, Class<?>[] types, Object... args) throws Exception {
        try {
            Method m = obj.getClass().getMethod(name, types);
            m.setAccessible(true);
            return m.invoke(obj, args);
        } catch (NoSuchMethodException ignored) {}
        Class<?> c = obj.getClass();
        while (c != null) {
            try {
                Method m = c.getDeclaredMethod(name, types);
                m.setAccessible(true);
                return m.invoke(obj, args);
            } catch (NoSuchMethodException e) {
                for (Class<?> iface : c.getInterfaces()) {
                    try {
                        Method m = iface.getMethod(name, types);
                        m.setAccessible(true);
                        return m.invoke(obj, args);
                    } catch (NoSuchMethodException ignored2) {}
                }
                c = c.getSuperclass();
            }
        }
        throw new NoSuchMethodException(obj.getClass().getName() + "." + name);
    }

    private static String getDimensionId(Object level) throws Exception {
        Object rk = invokeMethod(level, "af", new Class<?>[0]); // dimension()
        Object rl = invokeMethod(rk, "a", new Class<?>[0]); // location()
        return rl.toString();
    }

    private static int blockStateId(ClassLoader cl, Object bs) throws Exception {
        Class<?> blkCls = cl.loadClass("dfy");
        for (Method m : blkCls.getDeclaredMethods()) {
            if ("i".equals(m.getName()) && m.getParameterCount() == 1 && m.getReturnType() == int.class) {
                m.setAccessible(true);
                return ((Number) m.invoke(null, bs)).intValue();
            }
        }
        return -1;
    }

    private static String blockKey(ClassLoader cl, Object bs) throws Exception {
        Object blk = invokeMethod(bs, "b", new Class<?>[0]); // getBlock()
        Object reg = cl.loadClass("lt").getField("e").get(null); // BuiltInRegistries.BLOCK
        Object rl = invokeMethod(reg, "b", new Class<?>[]{ Object.class }, blk); // getKey
        return rl != null ? rl.toString() : "unknown";
    }

    private static String jstr(String s) {
        if (s == null) return "null";
        StringBuilder sb = new StringBuilder("\"");
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '"') sb.append("\\\"");
            else if (c == '\\') sb.append("\\\\");
            else if (c == '\n') sb.append("\\n");
            else if (c == '\r') sb.append("\\r");
            else if (c == '\t') sb.append("\\t");
            else if (c < 0x20) sb.append(String.format("\\u%04x", (int) c));
            else sb.append(c);
        }
        return sb.append("\"").toString();
    }

    private static String dumpPlayerTick(Object player, String tag, int remaining) throws Exception {
        double x = ((Number) invokeMethod(player, "dt", new Class<?>[0])).doubleValue();
        double y = ((Number) invokeMethod(player, "dv", new Class<?>[0])).doubleValue();
        double z = ((Number) invokeMethod(player, "dz", new Class<?>[0])).doubleValue();
        Object vel = invokeMethod(player, "dr", new Class<?>[0]);
        double vx = ((Number) getField(vel, "c")).doubleValue();
        double vy = ((Number) getField(vel, "d")).doubleValue();
        double vz = ((Number) getField(vel, "e")).doubleValue();
        boolean onGround = ((Boolean) invokeMethod(player, "aF", new Class<?>[0])).booleanValue();
        boolean inWater = ((Boolean) invokeMethod(player, "bf", new Class<?>[0])).booleanValue();
        boolean underWater = ((Boolean) invokeMethod(player, "bk", new Class<?>[0])).booleanValue();
        boolean sprinting = ((Boolean) invokeMethod(player, "cc", new Class<?>[0])).booleanValue();
        int air = ((Number) invokeMethod(player, "cm", new Class<?>[0])).intValue();
        float fallDist = ((Number) getFieldOn(player.getClass().getClassLoader(), "bsr", player, "ac")).floatValue();
        float hp = ((Number) invokeMethod(player, "ew", new Class<?>[0])).floatValue();
        return String.format(Locale.ROOT,
            "{\"kind\":\"move_tick\",\"tag\":%s,\"tick\":%d,\"rem\":%d,\"pos\":[%.6f,%.6f,%.6f],\"vel\":[%.6f,%.6f,%.6f],\"on_ground\":%s,\"in_water\":%s,\"under_water\":%s,\"sprinting\":%s,\"air\":%d,\"fall_dist\":%.4f,\"health\":%.3f}",
            jstr(tag), tickCounter, remaining, x, y, z, vx, vy, vz, onGround, inWater, underWater, sprinting, air, fallDist, hp);
    }

    private static String dumpSceneSnapshot(Object mc, String scene) throws Exception {
        ClassLoader cl = mc.getClass().getClassLoader();
        StringBuilder sb = new StringBuilder(8192);
        sb.append("{\"kind\":\"scene_snapshot\",\"scene\":").append(jstr(scene));
        sb.append(",\"frame\":").append(frameCounter).append(",\"tick\":").append(tickCounter);

        // Window
        Object win = getField(mc, "Q");
        int wW = ((Number) getField(win, "j")).intValue();
        int wH = ((Number) getField(win, "k")).intValue();
        int gsW = ((Number) getField(win, "u")).intValue();
        int gsH = ((Number) getField(win, "v")).intValue();
        double gs = ((Number) getField(win, "w")).doubleValue();
        sb.append(String.format(Locale.ROOT, ",\"window\":{\"width\":%d,\"height\":%d,\"gui_width\":%d,\"gui_height\":%d,\"gui_scale\":%.2f}", wW, wH, gsW, gsH, gs));

        // Live Language & Font (always read from live running Font & Language instances)
        Object font = getField(mc, "h");
        Class<?> langCls = cl.loadClass("tw");
        Object lang = langCls.getMethod("a").invoke(null);
        String[] langKeys = {
            "menu.singleplayer", "menu.multiplayer", "menu.options", "menu.quit",
            "menu.returnToGame", "menu.game", "menu.disconnect", "container.inventory",
            "container.crafting", "container.chest", "container.furnace", "deathScreen.title",
            "options.fov", "options.renderDistance"
        };
        sb.append(",\"language\":{");
        for (int i = 0; i < langKeys.length; i++) {
            String val = (String) invokeMethod(lang, "a", new Class<?>[]{ String.class }, langKeys[i]);
            sb.append(jstr(langKeys[i])).append(":").append(jstr(val));
            if (i + 1 < langKeys.length) sb.append(",");
        }
        sb.append("},\"font_widths\":{");
        String[] samples = {
            "Singleplayer", "Multiplayer", "Options...", "Quit Game", "Back to Game",
            "Crafting", "Inventory", "You Died!", "Hello Minecraft 1.21.1", "XYZ: 8.500 / 64.000 / 8.500"
        };
        for (int i = 0; i < samples.length; i++) {
            int fw = ((Number) invokeMethod(font, "b", new Class<?>[]{ String.class }, samples[i])).intValue();
            sb.append(jstr(samples[i])).append(":").append(fw);
            if (i + 1 < samples.length) sb.append(",");
        }
        sb.append("}");

        // Live Screen & Widgets
        Object screen = getField(mc, "y");
        if (screen != null) {
            sb.append(",\"screen\":{\"class\":").append(jstr(screen.getClass().getName()));
            int sw = ((Number) getFieldOn(cl, "fod", screen, "m")).intValue();
            int sh = ((Number) getFieldOn(cl, "fod", screen, "n")).intValue();
            Object titleComp = getFieldOn(cl, "fod", screen, "k");
            String titleStr = titleComp != null ? (String) invokeMethod(titleComp, "getString", new Class<?>[0]) : "";
            sb.append(",\"width\":").append(sw).append(",\"height\":").append(sh).append(",\"title\":").append(jstr(titleStr));

            // AbstractContainerScreen layout + menu slots
            Class<?> acsCls = cl.loadClass("fot");
            if (acsCls.isInstance(screen)) {
                int iw = ((Number) getFieldOn(cl, "fot", screen, "c")).intValue();
                int ih = ((Number) getFieldOn(cl, "fot", screen, "r")).intValue();
                int lp = ((Number) getFieldOn(cl, "fot", screen, "A")).intValue();
                int tp = ((Number) getFieldOn(cl, "fot", screen, "B")).intValue();
                sb.append(String.format(Locale.ROOT, ",\"container_layout\":{\"image_width\":%d,\"image_height\":%d,\"left_pos\":%d,\"top_pos\":%d}", iw, ih, lp, tp));
                Object menu = getFieldOn(cl, "fot", screen, "x");
                if (menu != null) {
                    int cid = ((Number) getFieldOn(cl, "cpu", menu, "j")).intValue();
                    List<?> slots = (List<?>) getFieldOn(cl, "cpu", menu, "i");
                    sb.append(",\"menu_container_id\":").append(cid).append(",\"menu_slot_count\":").append(slots.size());
                    sb.append(",\"menu_non_empty_slots\":[");
                    Object itemReg = cl.loadClass("lt").getField("g").get(null);
                    boolean firstS = true;
                    for (int si = 0; si < slots.size(); si++) {
                        Object sl = slots.get(si);
                        Object st = invokeMethod(sl, "g", new Class<?>[0]);
                        boolean empty = ((Boolean) invokeMethod(st, "e", new Class<?>[0])).booleanValue();
                        if (!empty) {
                            Object it = invokeMethod(st, "g", new Class<?>[0]);
                            int iid = ((Number) invokeMethod(itemReg, "a", new Class<?>[]{ Object.class }, it)).intValue();
                            Object ikey = invokeMethod(itemReg, "b", new Class<?>[]{ Object.class }, it);
                            int cnt = ((Number) invokeMethod(st, "H", new Class<?>[0])).intValue();
                            if (!firstS) sb.append(",");
                            firstS = false;
                            sb.append(String.format(Locale.ROOT, "{\"slot\":%d,\"item_id\":%d,\"item\":%s,\"count\":%d}", si, iid, jstr(String.valueOf(ikey)), cnt));
                        }
                    }
                    sb.append("]");
                    // AbstractFurnaceMenu (cpv) live burn/lit state
                    try {
                        Class<?> furnCls = cl.loadClass("cpv");
                        if (furnCls.isInstance(menu)) {
                            boolean isLit = ((Boolean) invokeMethod(menu, "s", new Class<?>[0])).booleanValue();
                            float litP = ((Number) invokeMethod(menu, "r", new Class<?>[0])).floatValue();
                            float burnP = ((Number) invokeMethod(menu, "q", new Class<?>[0])).floatValue();
                            sb.append(String.format(Locale.ROOT, ",\"furnace\":{\"is_lit\":%s,\"lit_progress\":%.4f,\"burn_progress\":%.4f}", isLit, litP, burnP));
                        }
                    } catch (Throwable ignored) {}
                    // MerchantMenu (cre) live offers
                    try {
                        Class<?> merchCls = cl.loadClass("cre");
                        if (merchCls.isInstance(menu)) {
                            List<?> offers = (List<?>) invokeMethod(menu, "p", new Class<?>[0]);
                            sb.append(",\"merchant_offers\":[");
                            boolean firstO = true;
                            for (Object of : offers) {
                                Object costA = invokeMethod(of, "a", new Class<?>[0]);
                                Object resSt = invokeMethod(of, "f", new Class<?>[0]);
                                int cId = ((Number) invokeMethod(itemReg, "a", new Class<?>[]{ Object.class }, invokeMethod(costA, "g", new Class<?>[0]))).intValue();
                                int cCnt = ((Number) invokeMethod(costA, "H", new Class<?>[0])).intValue();
                                int rId = ((Number) invokeMethod(itemReg, "a", new Class<?>[]{ Object.class }, invokeMethod(resSt, "g", new Class<?>[0]))).intValue();
                                int rCnt = ((Number) invokeMethod(resSt, "H", new Class<?>[0])).intValue();
                                if (!firstO) sb.append(",");
                                firstO = false;
                                sb.append(String.format(Locale.ROOT, "{\"cost_item_id\":%d,\"cost_count\":%d,\"result_item_id\":%d,\"result_count\":%d}", cId, cCnt, rId, rCnt));
                            }
                            sb.append("]");
                        }
                    } catch (Throwable ignored) {}
                }
            }

            // Live AbstractWidget children
            List<?> rlist = (List<?>) getFieldOn(cl, "fod", screen, "v"); // Screen.renderables
            Class<?> awCls = cl.loadClass("fik");
            sb.append(",\"widgets\":[");
            boolean firstW = true;
            if (rlist != null) for (Object w : rlist) {
                if (awCls.isInstance(w)) {
                    int wx = ((Number) invokeMethod(w, "D", new Class<?>[0])).intValue();
                    int wy = ((Number) invokeMethod(w, "E", new Class<?>[0])).intValue();
                    int ww = ((Number) invokeMethod(w, "y", new Class<?>[0])).intValue();
                    int wh = ((Number) invokeMethod(w, "w", new Class<?>[0])).intValue();
                    Object msg = invokeMethod(w, "z", new Class<?>[0]);
                    String mstr = msg != null ? (String) invokeMethod(msg, "getString", new Class<?>[0]) : "";
                    boolean act = ((Boolean) getFieldOn(cl, "fik", w, "j")).booleanValue();
                    boolean vis = ((Boolean) getFieldOn(cl, "fik", w, "k")).booleanValue();
                    if (!firstW) sb.append(",");
                    firstW = false;
                    sb.append(String.format(Locale.ROOT, "{\"text\":%s,\"x\":%d,\"y\":%d,\"w\":%d,\"h\":%d,\"active\":%s,\"visible\":%s}",
                        jstr(mstr), wx, wy, ww, wh, act, vis));
                }
            }
            sb.append("]}");
        } else {
            sb.append(",\"screen\":null");
        }

        // Live GameRenderer, Camera, FogRenderer, LightTexture (only active when level != null)
        Object level = getField(mc, "r");
        Object player = getField(mc, "s");
        Object gr = getField(mc, "j");
        if (gr != null && level != null && player != null) {
            Object cam = invokeMethod(gr, "l", new Class<?>[0]); // getMainCamera
            if (cam != null) {
                Object cpos = invokeMethod(cam, "b", new Class<?>[0]);
                float cyaw = ((Number) invokeMethod(cam, "e", new Class<?>[0])).floatValue();
                float cpitch = ((Number) invokeMethod(cam, "d", new Class<?>[0])).floatValue();
                Object look = invokeMethod(cam, "l", new Class<?>[0]);
                Object up = invokeMethod(cam, "m", new Class<?>[0]);
                Object left = invokeMethod(cam, "n", new Class<?>[0]);
                double fov = ((Number) invokeMethod(gr, "a", new Class<?>[]{ cam.getClass(), float.class, boolean.class }, cam, 1.0f, true)).doubleValue();
                float rd = ((Number) invokeMethod(gr, "k", new Class<?>[0])).floatValue();
                sb.append(String.format(Locale.ROOT,
                    ",\"camera\":{\"pos\":[%.6f,%.6f,%.6f],\"yaw_deg\":%.4f,\"pitch_deg\":%.4f,\"fov_deg\":%.4f,\"render_dist_blocks\":%.2f,\"look\":[%.6f,%.6f,%.6f],\"left\":[%.6f,%.6f,%.6f],\"up\":[%.6f,%.6f,%.6f]}",
                    ((Number) getField(cpos, "c")).doubleValue(), ((Number) getField(cpos, "d")).doubleValue(), ((Number) getField(cpos, "e")).doubleValue(),
                    cyaw, cpitch, fov, rd,
                    ((Number) getField(look, "x")).floatValue(), ((Number) getField(look, "y")).floatValue(), ((Number) getField(look, "z")).floatValue(),
                    ((Number) getField(left, "x")).floatValue(), ((Number) getField(left, "y")).floatValue(), ((Number) getField(left, "z")).floatValue(),
                    ((Number) getField(up, "x")).floatValue(), ((Number) getField(up, "y")).floatValue(), ((Number) getField(up, "z")).floatValue()));
            }
            // Live FogRenderer RGB
            Class<?> fogCls = cl.loadClass("ger");
            Field fR = fogCls.getDeclaredField("d"); fR.setAccessible(true);
            Field fG = fogCls.getDeclaredField("e"); fG.setAccessible(true);
            Field fB = fogCls.getDeclaredField("f"); fB.setAccessible(true);
            sb.append(String.format(Locale.ROOT, ",\"fog_rgb\":[%.5f,%.5f,%.5f]",
                fR.getFloat(null), fG.getFloat(null), fB.getFloat(null)));

            // Live 16x16 LightTexture pixels (row 0 = sky=0 block=0..15; col 0 = block=0 sky=0..15)
            Object lt = invokeMethod(gr, "m", new Class<?>[0]); // lightTexture()
            if (lt != null) {
                Object img = getField(lt, "e"); // NativeImage lightPixels
                if (img != null) {
                    sb.append(",\"lightmap_sky0_block0_15\":[");
                    for (int bl = 0; bl < 16; bl++) {
                        int abgr = ((Number) invokeMethod(img, "a", new Class<?>[]{ int.class, int.class }, bl, 0)).intValue();
                        int r = abgr & 0xff, g = (abgr >> 8) & 0xff, b = (abgr >> 16) & 0xff;
                        sb.append("[").append(r).append(",").append(g).append(",").append(b).append("]");
                        if (bl < 15) sb.append(",");
                    }
                    sb.append("],\"lightmap_block0_sky0_15\":[");
                    for (int sl = 0; sl < 16; sl++) {
                        int abgr = ((Number) invokeMethod(img, "a", new Class<?>[]{ int.class, int.class }, 0, sl)).intValue();
                        int r = abgr & 0xff, g = (abgr >> 8) & 0xff, b = (abgr >> 16) & 0xff;
                        sb.append("[").append(r).append(",").append(g).append(",").append(b).append("]");
                        if (sl < 15) sb.append(",");
                    }
                    sb.append("]");
                }
            }
        }

        // Live ClientLevel
        if (level != null && player != null) {
            String dim = getDimensionId(level);
            Object dt = invokeMethod(level, "D_", new Class<?>[0]); // dimensionType()
            int minY = ((Number) invokeMethod(dt, "n", new Class<?>[0])).intValue();
            int height = ((Number) invokeMethod(dt, "o", new Class<?>[0])).intValue();
            boolean hasSky = ((Boolean) invokeMethod(dt, "g", new Class<?>[0])).booleanValue();
            boolean hasCeil = ((Boolean) invokeMethod(dt, "h", new Class<?>[0])).booleanValue();
            float ambLight = ((Number) invokeMethod(dt, "s", new Class<?>[0])).floatValue();
            long dayTime = ((Number) invokeMethod(level, "aa", new Class<?>[0])).longValue();
            long gameTime = ((Number) invokeMethod(level, "Z", new Class<?>[0])).longValue();
            float timeOfDay = ((Number) invokeMethod(level, "f", new Class<?>[]{ float.class }, 1.0f)).floatValue();
            int moonPhase = ((Number) invokeMethod(level, "ar", new Class<?>[0])).intValue();
            float rainLvl = ((Number) invokeMethod(level, "d", new Class<?>[]{ float.class }, 1.0f)).floatValue();
            float thunderLvl = ((Number) invokeMethod(level, "b", new Class<?>[]{ float.class }, 1.0f)).floatValue();
            float skyDarken = ((Number) invokeMethod(level, "g", new Class<?>[]{ float.class }, 1.0f)).floatValue();
            float starB = ((Number) invokeMethod(level, "i", new Class<?>[]{ float.class }, 1.0f)).floatValue();
            Object pPosVec = cl.loadClass("exc").getConstructor(double.class, double.class, double.class).newInstance(
                ((Number) invokeMethod(player, "dt", new Class<?>[0])).doubleValue(),
                ((Number) invokeMethod(player, "dv", new Class<?>[0])).doubleValue(),
                ((Number) invokeMethod(player, "dz", new Class<?>[0])).doubleValue());
            Object skyVec = invokeMethod(level, "a", new Class<?>[]{ pPosVec.getClass(), float.class }, pPosVec, 1.0f);
            double skyR = ((Number) getField(skyVec, "c")).doubleValue();
            double skyG = ((Number) getField(skyVec, "d")).doubleValue();
            double skyB = ((Number) getField(skyVec, "e")).doubleValue();
            Object cs = invokeMethod(level, "i", new Class<?>[0]);
            int loadedChunks = cs != null ? ((Number) invokeMethod(cs, "j", new Class<?>[0])).intValue() : 0;
            Object lr = getField(mc, "f");
            int renderedSections = lr != null ? ((Number) invokeMethod(lr, "k", new Class<?>[0])).intValue() : 0;
            Object eff = invokeMethod(level, "d", new Class<?>[0]); // effects()
            float cloudH = eff != null ? ((Number) invokeMethod(eff, "a", new Class<?>[0])).floatValue() : Float.NaN;
            boolean hasClouds = !Float.isNaN(cloudH);

            int pxI = (int) Math.floor(((Number) invokeMethod(player, "dt", new Class<?>[0])).doubleValue());
            int pyI = (int) Math.floor(((Number) invokeMethod(player, "dv", new Class<?>[0])).doubleValue());
            int pzI = (int) Math.floor(((Number) invokeMethod(player, "dz", new Class<?>[0])).doubleValue());
            Object bpos = cl.loadClass("jd").getConstructor(int.class, int.class, int.class).newInstance(pxI, pyI, pzI);
            Class<?> llCls = cl.loadClass("ddf");
            int skyAtP = ((Number) invokeMethod(level, "a", new Class<?>[]{ llCls, bpos.getClass() }, llCls.getField("a").get(null), bpos)).intValue();
            int blkAtP = ((Number) invokeMethod(level, "a", new Class<?>[]{ llCls, bpos.getClass() }, llCls.getField("b").get(null), bpos)).intValue();

            sb.append(String.format(Locale.ROOT,
                ",\"level\":{\"dimension\":%s,\"min_y\":%d,\"height\":%d,\"has_skylight\":%s,\"has_ceiling\":%s,\"has_clouds\":%s,\"ambient_light\":%.4f,\"day_time\":%d,\"game_time\":%d,\"time_of_day\":%.6f,\"moon_phase\":%d,\"rain_level\":%.4f,\"thunder_level\":%.4f,\"sky_darken\":%.5f,\"star_brightness\":%.5f,\"sky_rgb\":[%.5f,%.5f,%.5f],\"loaded_chunks\":%d,\"rendered_sections\":%d,\"player_sky_light\":%d,\"player_block_light\":%d}",
                jstr(dim), minY, height, hasSky, hasCeil, hasClouds, ambLight, dayTime, gameTime, timeOfDay, moonPhase,
                rainLvl, thunderLvl, skyDarken, starB, skyR, skyG, skyB, loadedChunks, renderedSections, skyAtP, blkAtP));

            // Live Biome & BiomeColors at player position
            try {
                Object bHolder = invokeMethod(level, "t", new Class<?>[]{ bpos.getClass() }, bpos);
                String biomeId = (String) invokeMethod(bHolder, "g", new Class<?>[0]);
                Object biome = invokeMethod(bHolder, "a", new Class<?>[0]);
                float bTemp = ((Number) invokeMethod(biome, "g", new Class<?>[0])).floatValue();
                Object bPrecip = invokeMethod(biome, "a", new Class<?>[]{ bpos.getClass() }, bpos);
                int bSkyHex = ((Number) invokeMethod(biome, "a", new Class<?>[0])).intValue();
                int bFogHex = ((Number) invokeMethod(biome, "e", new Class<?>[0])).intValue();
                Class<?> bcCls = cl.loadClass("gel"); // BiomeColors
                Class<?> batgCls = cl.loadClass("dbz"); // BlockAndTintGetter
                int grassCol = ((Number) bcCls.getMethod("a", batgCls, bpos.getClass()).invoke(null, level, bpos)).intValue();
                int foliageCol = ((Number) bcCls.getMethod("b", batgCls, bpos.getClass()).invoke(null, level, bpos)).intValue();
                int waterCol = ((Number) bcCls.getMethod("c", batgCls, bpos.getClass()).invoke(null, level, bpos)).intValue();
                sb.append(String.format(Locale.ROOT,
                    ",\"biome\":{\"id\":%s,\"temperature\":%.3f,\"precipitation\":%s,\"sky_color\":%d,\"fog_color\":%d,\"grass_color\":%d,\"foliage_color\":%d,\"water_color\":%d}",
                    jstr(biomeId), bTemp, jstr(String.valueOf(bPrecip)), bSkyHex, bFogHex, grassCol, foliageCol, waterCol));
            } catch (Throwable ignored) {}

            // Live ParticleEngine count
            try {
                Object pe = getField(mc, "g");
                String pcnt = pe != null ? String.valueOf(invokeMethod(pe, "d", new Class<?>[0])) : "0";
                sb.append(",\"particles_count_str\":").append(jstr(pcnt));
            } catch (Throwable ignored) {}

            // Live BlockEntities around player for block_entities scene
            if ("block_entities".equals(scene)) {
                sb.append(",\"block_entities\":[");
                int[][] beOffs = { {-2,0,-3}, {-1,0,-3}, {0,0,-3}, {1,0,-3}, {2,0,-3}, {0,0,-2} };
                Object beReg = cl.loadClass("lt").getField("j").get(null); // BLOCK_ENTITY_TYPE
                Class<?> signCls = cl.loadClass("drs");
                boolean firstBe = true;
                for (int[] off : beOffs) {
                    int bx = pxI + off[0], by = pyI + off[1], bz = pzI + off[2];
                    Object p = cl.loadClass("jd").getConstructor(int.class, int.class, int.class).newInstance(bx, by, bz);
                    Object be = invokeMethod(level, "c_", new Class<?>[]{ p.getClass() }, p);
                    if (be == null) continue;
                    Object bet = invokeMethod(be, "r", new Class<?>[0]);
                    Object bek = invokeMethod(beReg, "b", new Class<?>[]{ Object.class }, bet);
                    String signLine0 = "";
                    if (signCls.isInstance(be)) {
                        Object ftxt = invokeMethod(be, "j", new Class<?>[0]);
                        Object msg0 = invokeMethod(ftxt, "a", new Class<?>[]{ int.class, boolean.class }, 0, false);
                        signLine0 = msg0 != null ? (String) invokeMethod(msg0, "getString", new Class<?>[0]) : "";
                    }
                    if (!firstBe) sb.append(",");
                    firstBe = false;
                    sb.append(String.format(Locale.ROOT, "{\"pos\":[%d,%d,%d],\"type\":%s,\"sign_line0\":%s}",
                        bx, by, bz, jstr(String.valueOf(bek)), jstr(signLine0)));
                }
                sb.append("]");
            }

            // Sample real placed blocks around player (for underground_cave & building_breaking)
            if ("underground_cave".equals(scene)) {
                sb.append(",\"sampled_blocks\":[");
                int[][] offsets = {
                    {0,0,-2},{1,0,-2},{2,0,-2},{3,0,-2},{-1,0,-2},{-2,0,-2},{-3,0,-2},
                    {0,0,-3},{1,0,-3},{2,0,-3},{3,0,-3},{-1,0,-3},{-2,0,-3},{-3,0,-3},
                    {0,-1,0},{0,0,0}
                };
                Class<?> bgCls = cl.loadClass("dcc"); // BlockGetter
                for (int i = 0; i < offsets.length; i++) {
                    int bx = pxI + offsets[i][0], by = pyI + offsets[i][1], bz = pzI + offsets[i][2];
                    Object p = cl.loadClass("jd").getConstructor(int.class, int.class, int.class).newInstance(bx, by, bz);
                    Object bs = invokeMethod(level, "a_", new Class<?>[]{ p.getClass() }, p);
                    int sid = blockStateId(cl, bs);
                    String bk = blockKey(cl, bs);
                    int le = ((Number) invokeMethod(bs, "h", new Class<?>[0])).intValue();
                    boolean bm = ((Boolean) invokeMethod(bs, "d", new Class<?>[0])).booleanValue();
                    boolean co = ((Boolean) getFieldOn(cl, "dtb$a", bs, "p")).booleanValue();
                    int lb = ((Number) invokeMethod(bs, "b", new Class<?>[]{ bgCls, p.getClass() }, level, p)).intValue();
                    int sl = ((Number) invokeMethod(level, "a", new Class<?>[]{ llCls, p.getClass() }, llCls.getField("a").get(null), p)).intValue();
                    int bl = ((Number) invokeMethod(level, "a", new Class<?>[]{ llCls, p.getClass() }, llCls.getField("b").get(null), p)).intValue();
                    sb.append(String.format(Locale.ROOT,
                        "{\"pos\":[%d,%d,%d],\"block\":%s,\"state_id\":%d,\"light_emission\":%d,\"light_opacity\":%d,\"can_occlude\":%s,\"blocks_motion\":%s,\"sky_light\":%d,\"block_light\":%d}",
                        bx, by, bz, jstr(bk), sid, le, lb, co, bm, sl, bl));
                    if (i + 1 < offsets.length) sb.append(",");
                }
                sb.append("]");
            }
            if ("block_placed".equals(scene)) {
                Object bp = cl.loadClass("jd").getConstructor(int.class, int.class, int.class).newInstance(0, 100, -2);
                Object bs = invokeMethod(level, "a_", new Class<?>[]{ bp.getClass() }, bp);
                sb.append(String.format(Locale.ROOT, ",\"placed_block\":{\"pos\":[0,100,-2],\"block\":%s,\"state_id\":%d}",
                    jstr(blockKey(cl, bs)), blockStateId(cl, bs)));
            }

            // Live Player state
            double px = ((Number) invokeMethod(player, "dt", new Class<?>[0])).doubleValue();
            double py = ((Number) invokeMethod(player, "dv", new Class<?>[0])).doubleValue();
            double pz = ((Number) invokeMethod(player, "dz", new Class<?>[0])).doubleValue();
            float hp = ((Number) invokeMethod(player, "ew", new Class<?>[0])).floatValue();
            float maxHp = ((Number) invokeMethod(player, "eN", new Class<?>[0])).floatValue();
            int armor = ((Number) invokeMethod(player, "eK", new Class<?>[0])).intValue();
            Object foodData = invokeMethod(player, "gi", new Class<?>[0]);
            int food = ((Number) getField(foodData, "a")).intValue();
            float sat = ((Number) getField(foodData, "b")).floatValue();
            int xpLvl = ((Number) getFieldOn(cl, "cmx", player, "cq")).intValue();
            float xpProg = ((Number) getFieldOn(cl, "cmx", player, "cs")).floatValue();
            int xpNeed = ((Number) invokeMethod(player, "gh", new Class<?>[0])).intValue();
            int air = ((Number) invokeMethod(player, "cm", new Class<?>[0])).intValue();
            float eyeH = ((Number) invokeMethod(player, "cL", new Class<?>[0])).floatValue();
            boolean onG = ((Boolean) invokeMethod(player, "aF", new Class<?>[0])).booleanValue();
            boolean inW = ((Boolean) invokeMethod(player, "bf", new Class<?>[0])).booleanValue();
            String poseStr = String.valueOf(invokeMethod(player, "at", new Class<?>[0]));
            boolean isUsing = ((Boolean) invokeMethod(player, "fr", new Class<?>[0])).booleanValue();
            int useTicks = ((Number) invokeMethod(player, "fv", new Class<?>[0])).intValue();
            int useRem = ((Number) invokeMethod(player, "fu", new Class<?>[0])).intValue();
            Object pAabb = invokeMethod(player, "cK", new Class<?>[0]);
            double pw = ((Number) getField(pAabb, "d")).doubleValue() - ((Number) getField(pAabb, "a")).doubleValue();
            double ph = ((Number) getField(pAabb, "e")).doubleValue() - ((Number) getField(pAabb, "b")).doubleValue();
            sb.append(String.format(Locale.ROOT,
                ",\"player\":{\"pos\":[%.6f,%.6f,%.6f],\"health\":%.3f,\"max_health\":%.3f,\"armor\":%d,\"food\":%d,\"saturation\":%.3f,\"xp_level\":%d,\"xp_progress\":%.4f,\"xp_needed_next\":%d,\"air\":%d,\"eye_height\":%.4f,\"bb_width\":%.4f,\"bb_height\":%.4f,\"on_ground\":%s,\"in_water\":%s,\"pose\":%s,\"is_using_item\":%s,\"ticks_using_item\":%d,\"use_item_remaining\":%d",
                px, py, pz, hp, maxHp, armor, food, sat, xpLvl, xpProg, xpNeed, air, eyeH, pw, ph, onG, inW, jstr(poseStr), isUsing, useTicks, useRem));

            // Player hotbar (0..8)
            Object inv = getFieldOn(cl, "cmx", player, "h");
            Object itemReg = cl.loadClass("lt").getField("g").get(null);
            sb.append(",\"hotbar\":[");
            for (int hi = 0; hi < 9; hi++) {
                Object st = invokeMethod(inv, "a", new Class<?>[]{ int.class }, hi);
                boolean emp = ((Boolean) invokeMethod(st, "e", new Class<?>[0])).booleanValue();
                if (emp) {
                    sb.append("[0,0,\"minecraft:air\"]");
                } else {
                    Object it = invokeMethod(st, "g", new Class<?>[0]);
                    int iid = ((Number) invokeMethod(itemReg, "a", new Class<?>[]{ Object.class }, it)).intValue();
                    Object ik = invokeMethod(itemReg, "b", new Class<?>[]{ Object.class }, it);
                    int cnt = ((Number) invokeMethod(st, "H", new Class<?>[0])).intValue();
                    sb.append("[").append(iid).append(",").append(cnt).append(",").append(jstr(String.valueOf(ik))).append("]");
                }
                if (hi < 8) sb.append(",");
            }
            sb.append("]}");

            // Live HitResult
            Object hr = getField(mc, "v");
            if (hr != null) {
                Object htype = invokeMethod(hr, "c", new Class<?>[0]);
                sb.append(",\"hit_result\":{\"type\":").append(jstr(String.valueOf(htype)));
                if (cl.loadClass("ewy").isInstance(hr)) {
                    Object bdir = invokeMethod(hr, "b", new Class<?>[0]);
                    int d3 = ((Number) invokeMethod(bdir, "d", new Class<?>[0])).intValue();
                    sb.append(",\"face_dir\":").append(jstr(String.valueOf(bdir))).append(",\"face_id\":").append(d3);
                } else if (cl.loadClass("ewz").isInstance(hr)) {
                    Object he = invokeMethod(hr, "a", new Class<?>[0]);
                    Object et = invokeMethod(he, "am", new Class<?>[0]);
                    Object ereg = cl.loadClass("lt").getField("f").get(null);
                    Object ek = invokeMethod(ereg, "b", new Class<?>[]{ Object.class }, et);
                    sb.append(",\"entity_type\":").append(jstr(String.valueOf(ek)));
                }
                sb.append("}");
            }

            // Live Entities in ClientLevel (deduplicated by type, up to 64 distinct types, preferring nearest)
            Iterable<?> ents = (Iterable<?>) invokeMethod(level, "e", new Class<?>[0]);
            Object entReg = cl.loadClass("lt").getField("f").get(null);
            Map<String, Object[]> bestByType = new LinkedHashMap<>();
            for (Object e : ents) {
                Object et = invokeMethod(e, "am", new Class<?>[0]);
                String ek = String.valueOf(invokeMethod(entReg, "b", new Class<?>[]{ Object.class }, et));
                double ex = ((Number) invokeMethod(e, "dt", new Class<?>[0])).doubleValue();
                double ey = ((Number) invokeMethod(e, "dv", new Class<?>[0])).doubleValue();
                double ez = ((Number) invokeMethod(e, "dz", new Class<?>[0])).doubleValue();
                double distSq = (ex - px) * (ex - px) + (ey - py) * (ey - py) + (ez - pz) * (ez - pz);
                Object[] prev = bestByType.get(ek);
                if (prev == null || distSq < ((Double) prev[0]).doubleValue()) {
                    bestByType.put(ek, new Object[]{ distSq, e, ek, ex, ey, ez });
                }
            }
            sb.append(",\"entities\":[");
            boolean firstE = true;
            for (Object[] row : bestByType.values()) {
                Object e = row[1];
                String ek = (String) row[2];
                double ex = ((Double) row[3]).doubleValue();
                double ey = ((Double) row[4]).doubleValue();
                double ez = ((Double) row[5]).doubleValue();
                int eid = ((Number) invokeMethod(e, "an", new Class<?>[0])).intValue();
                float eEye = ((Number) invokeMethod(e, "cL", new Class<?>[0])).floatValue();
                Object bb = invokeMethod(e, "cK", new Class<?>[0]);
                double bw = ((Number) getField(bb, "d")).doubleValue() - ((Number) getField(bb, "a")).doubleValue();
                double bh = ((Number) getField(bb, "e")).doubleValue() - ((Number) getField(bb, "b")).doubleValue();
                if (!firstE) sb.append(",");
                firstE = false;
                sb.append(String.format(Locale.ROOT,
                    "{\"id\":%d,\"type\":%s,\"pos\":[%.4f,%.4f,%.4f],\"bb_width\":%.4f,\"bb_height\":%.4f,\"eye_height\":%.4f}",
                    eid, jstr(ek), ex, ey, ez, bw, bh, eEye));
            }
            sb.append("]");

            // Live BossHealthOverlay
            Object gui = getField(mc, "l");
            if (gui != null) {
                Object bossOv = getField(gui, "aj");
                if (bossOv != null) {
                    Map<?, ?> evs = (Map<?, ?>) getField(bossOv, "h");
                    sb.append(",\"boss_bars\":[");
                    boolean firstB = true;
                    for (Object bv : evs.values()) {
                        Object bname = invokeMethod(bv, "i", new Class<?>[0]);
                        String bstr = bname != null ? (String) invokeMethod(bname, "getString", new Class<?>[0]) : "";
                        float bprog = ((Number) invokeMethod(bv, "j", new Class<?>[0])).floatValue();
                        Object bcol = invokeMethod(bv, "k", new Class<?>[0]);
                        if (!firstB) sb.append(",");
                        firstB = false;
                        sb.append(String.format(Locale.ROOT, "{\"name\":%s,\"progress\":%.4f,\"color\":%s}",
                            jstr(bstr), bprog, jstr(String.valueOf(bcol))));
                    }
                    sb.append("]");
                }
            }
        }

        sb.append("}");
        return sb.toString();
    }
}
`;

function buildAgentJar(tmpDir: string, jnaJar: string): string {
  const pkgDir = path.join(tmpDir, "agent", "mctruth");
  fs.mkdirSync(pkgDir, { recursive: true });
  const srcPath = path.join(pkgDir, "TruthAgent.java");
  fs.writeFileSync(srcPath, TRUTH_AGENT_JAVA, "utf8");
  let r = spawnSync("javac", ["-cp", jnaJar, "-d", path.join(tmpDir, "agent"), srcPath], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (r.status !== 0) throw new Error(`javac TruthAgent failed:\n${r.stderr || r.stdout}`);
  const mfPath = path.join(tmpDir, "agent", "MANIFEST.MF");
  fs.writeFileSync(mfPath, "Manifest-Version: 1.0\nPremain-Class: mctruth.TruthAgent\nCan-Redefine-Classes: true\nCan-Retransform-Classes: true\n");
  const jarPath = path.join(tmpDir, "mc-truth-agent.jar");
  r = spawnSync("jar", ["cfm", jarPath, mfPath, "-C", path.join(tmpDir, "agent"), "."], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (r.status !== 0) throw new Error(`jar TruthAgent failed:\n${r.stderr || r.stdout}`);
  return jarPath;
}

class AgentControlServer {
  private srv: net.Server;
  private sock: net.Socket | null = null;
  private lines: string[] = [];
  private waiters: ((line: string) => void)[] = [];
  private buf = "";
  private readyResolve!: () => void;
  public ready: Promise<void>;

  constructor(public port: number) {
    this.ready = new Promise((r) => (this.readyResolve = r));
    this.srv = net.createServer((s) => {
      this.sock = s;
      s.on("data", (d) => {
        this.buf += d.toString("utf8");
        let idx: number;
        while ((idx = this.buf.indexOf("\n")) >= 0) {
          const line = this.buf.slice(0, idx).replace(/\r$/, "");
          this.buf = this.buf.slice(idx + 1);
          if (line === "READY") {
            this.readyResolve();
            continue;
          }
          const w = this.waiters.shift();
          if (w) w(line);
          else this.lines.push(line);
        }
      });
    });
  }

  async start(): Promise<void> {
    await new Promise<void>((res, rej) => {
      this.srv.once("error", rej);
      this.srv.listen(this.port, "127.0.0.1", () => res());
    });
  }

  async send(cmd: string, timeoutMs = 60_000): Promise<string> {
    if (!this.sock) throw new Error(`Agent control socket not connected for: ${cmd}`);
    this.sock.write(cmd + "\n");
    const line = await new Promise<string>((resolve, reject) => {
      const immediate = this.lines.shift();
      if (immediate !== undefined) return resolve(immediate);
      const timer = setTimeout(() => reject(new Error(`Agent timeout on: ${cmd}`)), timeoutMs);
      this.waiters.push((l) => {
        clearTimeout(timer);
        resolve(l);
      });
    });
    if (line.startsWith("ERR ")) throw new Error(`Agent command failed (${cmd}): ${line}`);
    return line;
  }

  close(): void {
    try { this.sock?.destroy(); } catch {}
    this.srv.close();
  }
}

function writeClientOptions(gameDir: string) {
  fs.mkdirSync(path.join(gameDir, "assets", "indexes"), { recursive: true });
  fs.writeFileSync(path.join(gameDir, "assets", "indexes", "17.json"), '{"objects":{}}');
  fs.writeFileSync(
    path.join(gameDir, "options.txt"),
    [
      "onboardAccessibility:false",
      "skipMultiplayerWarning:true",
      "joinedFirstServer:true",
      "tutorialStep:none",
      "pauseOnLostFocus:false",
      "renderDistance:4",
      "simulationDistance:4",
      "maxFps:60",
      "enableVsync:false",
      "maxFps:260",
      "narrator:0",
      "soundCategory_master:0.0",
      "realmsNotifications:false",
      "fov:0.0",
      "guiScale:2",
      "graphicsMode:1",
    ].join("\n") + "\n",
  );
}

function killProcessTree(proc: ReturnType<typeof spawn> | null, ownedTag?: string) {
  if (proc && proc.pid) {
    if (process.platform === "win32") {
      spawnSync("taskkill", ["/PID", String(proc.pid), "/T", "/F"], { windowsHide: true, stdio: "ignore", timeout: 5_000 });
    } else {
      try { proc.kill("SIGKILL"); } catch {}
    }
  }
  if (ownedTag && process.platform === "win32") {
    // RenderDoc's renderdoccmd.exe can detach from its child java.exe; sweep any java.exe owned by this run's unique temp dir.
    const safeTag = ownedTag.replace(/[^a-zA-Z0-9_-]/g, "");
    if (safeTag.length >= 8) {
      spawnSync(
        "pwsh",
        [
          "-NoProfile",
          "-Command",
          `Get-CimInstance Win32_Process -Filter "Name='java.exe'" | Where-Object { $_.CommandLine -like '*${safeTag}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }`,
        ],
        { windowsHide: true, stdio: "ignore", timeout: 10_000 },
      );
    }
  }
}

function launchHiddenStockClient(
  javaExe: string,
  agentJar: string,
  cp: string,
  gameDir: string,
  ctrlPort: number,
  capPrefix: string,
  joinAddr?: string,
) {
  const args = [
    "capture", "-w",
    "-d", gameDir,
    "-c", capPrefix,
    "--opt-disallow-vsync",
    "--opt-disallow-fullscreen",
    javaExe,
    "-Xmx2G",
    "--enable-native-access=ALL-UNNAMED",
    `-javaagent:${agentJar}`,
    `-Dtruth.ctrl.port=${ctrlPort}`,
    "-cp", cp,
    "net.minecraft.client.main.Main",
    "--username", "TruthRecorder",
    "--uuid", "c63dc98f330133bd8ec0c1a8d3c6f512",
    "--accessToken", "0",
    "--version", "1.21.1",
    "--gameDir", gameDir,
    "--assetsDir", path.join(gameDir, "assets"),
    "--assetIndex", "17",
    "--width", "1280",
    "--height", "720",
  ];
  if (joinAddr) args.push("--quickPlayMultiplayer", joinAddr);
  return spawn(RENDERDOC_CMD, args, {
    cwd: gameDir,
    env: { ...process.env, ALSOFT_DRIVERS: "null" },
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
}

function findCapturedRdc(gpuDir: string, scene: string): string {
  // RenderDoc writes `<scene>_capture.rdc` or `<scene>_frameN.rdc` (never match another scene that shares a prefix!)
  const re = new RegExp(`^${scene.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?:_capture\\d*|_frame\\d+)?\\.rdc$`);
  const candidates = fs
    .readdirSync(gpuDir)
    .filter((f) => re.test(f))
    .sort();
  if (!candidates.length) throw new Error(`No RenderDoc .rdc captured for scene '${scene}' in ${gpuDir}`);
  const src = path.join(gpuDir, candidates[candidates.length - 1]);
  const dst = path.join(gpuDir, `${scene}.rdc`);
  if (src !== dst) {
    fs.rmSync(dst, { force: true });
    fs.renameSync(src, dst);
  }
  return dst;
}

function convertRdcToZipXml(rdcPath: string): { xmlPath: string; zipPath: string } {
  const xmlPath = rdcPath.replace(/\.rdc$/, ".zip.xml");
  const zipPath = rdcPath.replace(/\.rdc$/, ".zip");
  const r = spawnSync(RENDERDOC_CMD, ["convert", "-f", rdcPath, "-o", xmlPath, "-c", "zip.xml"], {
    encoding: "utf8",
    timeout: 120_000,
    windowsHide: true,
  });
  if (r.status !== 0 || !fs.existsSync(xmlPath)) {
    throw new Error(`renderdoccmd convert failed for ${rdcPath} (rc=${r.status}):\n${r.stderr || r.stdout}`);
  }
  return { xmlPath, zipPath };
}

async function main() {
  const longJob = path.join(os.homedir(), "Projects/tokens-and-context/tools/long-job.mjs"); if (fs.existsSync(longJob)) await (await import(longJob)).longJob();
  const args = process.argv.slice(2);
  const gameplayOnly = args.includes("--gameplay-only");
  const phaseAOnly = args.includes("--phase-a-only");
  const rawDirArg = args.includes("--raw-dir") ? args[args.indexOf("--raw-dir") + 1] : DEFAULT_RAW_DIR;
  const seedArg = args.includes("--seed") ? args[args.indexOf("--seed") + 1] : "42";
  const rawDir = path.resolve(rawDirArg);
  const gpuDir = path.join(rawDir, "gpu");
  const stateDir = path.join(rawDir, "state");
  const wireDir = path.join(rawDir, "wire");
  const gpDir = path.join(rawDir, "gameplay");

  const clientJar = path.join(GAME_DIR, "client.jar");
  const serverJar = path.join(GAME_DIR, "server.jar");
  const libsDir = path.join(GAME_DIR, "libraries");
  for (const p of [clientJar, serverJar, libsDir, RENDERDOC_CMD]) {
    if (!fs.existsSync(p)) throw new Error(`Missing required stock/RenderDoc dependency: ${p}`);
  }
  const actualClientSha1 = sha1File(clientJar);
  const actualServerSha1 = sha1File(serverJar);
  if (actualClientSha1 !== EXPECTED_CLIENT_SHA1) throw new Error(`client.jar SHA-1 mismatch: ${actualClientSha1}`);
  if (actualServerSha1 !== EXPECTED_SERVER_SHA1) throw new Error(`server.jar SHA-1 mismatch: ${actualServerSha1}`);

  if (!gameplayOnly && !phaseAOnly) {
    fs.rmSync(rawDir, { recursive: true, force: true });
  }
  fs.mkdirSync(gpuDir, { recursive: true });
  fs.mkdirSync(stateDir, { recursive: true });
  fs.mkdirSync(wireDir, { recursive: true });
  fs.mkdirSync(gpDir, { recursive: true });
  if (phaseAOnly) {
    for (const sc of ["title_menu", "options_menu"]) {
      for (const f of fs.readdirSync(gpuDir)) {
        if (f.startsWith(sc)) fs.rmSync(path.join(gpuDir, f), { force: true });
      }
      fs.rmSync(path.join(stateDir, `${sc}.jsonl`), { force: true });
    }
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-stock-cap-"));
  const libs = collectClientLibs(libsDir);
  const jnaJar = libs.find((j) => path.basename(j).startsWith("jna-") && !j.includes("platform"))!;
  const agentJar = buildAgentJar(tmpDir, jnaJar);
  const cp = [clientJar, ...libs].join(process.platform === "win32" ? ";" : ":");
  const javaExe = resolveJavaExe();

  const capturedScenes: string[] = [];

  try {
    // =========================================================================
    // PHASE A: Real Stock Minecraft 1.21.1 Menus (TitleScreen + OptionsScreen)
    // =========================================================================
    if (!gameplayOnly) {
    console.log("[capture] Phase A: Launching hidden stock Minecraft 1.21.1 client for Title & Options menus...");
    const menuGameDir = path.join(tmpDir, "client-menus");
    writeClientOptions(menuGameDir);
    const ctrlPortA = await getFreePort();
    const ctrlA = new AgentControlServer(ctrlPortA);
    await ctrlA.start();

    const procA = launchHiddenStockClient(javaExe, agentJar, cp, menuGameDir, ctrlPortA, path.join(gpuDir, "title_menu"));
    let logA = "";
    procA.stdout?.on("data", (d) => (logA += d.toString("utf8")));
    procA.stderr?.on("data", (d) => (logA += d.toString("utf8")));

    try {
      await Promise.race([
        ctrlA.ready,
        new Promise((_, rej) => setTimeout(() => rej(new Error("Phase A agent connect timeout\n" + logA.slice(-1500))), 45_000)),
      ]);
      await ctrlA.send("WAIT_TITLE");
      await ctrlA.send("WAIT_TICKS\t50"); // let TitleScreen 1.0s fadeInStart finish completely (alpha=1.0)
      console.log("[capture]  -> capturing title_menu...");
      await ctrlA.send(`CAPTURE\ttitle_menu\t${path.join(gpuDir, "title_menu")}\t${path.join(stateDir, "title_menu.jsonl")}`);
      capturedScenes.push("title_menu");

      await ctrlA.send("OPEN_OPTIONS");
      await ctrlA.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing options_menu...");
      await ctrlA.send(`CAPTURE\toptions_menu\t${path.join(gpuDir, "options_menu")}\t${path.join(stateDir, "options_menu.jsonl")}`);
      capturedScenes.push("options_menu");

      await ctrlA.send("STOP");
      if (procA.exitCode === null) {
        await Promise.race([new Promise<void>((res) => procA.once("exit", () => res())), sleep(15_000)]);
      }
    } catch (e) {
      console.error("[capture] Phase A error:", e, "\n--- Phase A client log tail ---\n" + logA.slice(-2500));
      throw e;
    } finally {
      ctrlA.close();
      if (procA.exitCode === null) {
        killProcessTree(procA, path.basename(tmpDir));
        await Promise.race([new Promise<void>((res) => procA.once("exit", () => res())), sleep(5000)]);
      } else {
        killProcessTree(null, path.basename(tmpDir));
      }
    }
    } // end if (!gameplayOnly)

    if (phaseAOnly) {
      for (const sc of capturedScenes) {
        const rdc = findCapturedRdc(gpuDir, sc);
        const { xmlPath } = convertRdcToZipXml(rdc);
        console.log(`  [${sc}] rdc=${fs.statSync(rdc).size} B, xml=${fs.statSync(xmlPath).size} B`);
      }
      console.log(`[capture] DONE --phase-a-only: refreshed ${capturedScenes.join(", ")} in ${rawDir}`);
      return;
    }

    // =========================================================================
    // PHASE B: Real Stock 1.21.1 Server + Passive Wire Tap + Hidden Stock Client
    // =========================================================================
    console.log(`[capture] Phase B: Booting real stock Minecraft 1.21.1 server.jar (normal seed=${seedArg})...`);
    const srvDir = path.join(tmpDir, "server");
    fs.mkdirSync(srvDir, { recursive: true });
    const srvPort = await getFreePort();
    const proxyPort = await getFreePort();
    fs.writeFileSync(path.join(srvDir, "eula.txt"), "eula=true\n");
    fs.writeFileSync(
      path.join(srvDir, "server.properties"),
      [
        `server-port=${srvPort}`,
        "server-ip=127.0.0.1",
        "online-mode=false",
        "level-type=minecraft\\:normal",
        `level-seed=${seedArg}`,
        "view-distance=4",
        "simulation-distance=4",
        "spawn-protection=0",
        "max-players=4",
        "allow-nether=true",
        "difficulty=normal",
        "motd=RealStockTruthCapture",
      ].join("\n") + "\n",
    );

    const srv = spawn(javaExe, ["-Xmx1536M", "-Xms512M", "-jar", serverJar, "nogui"], {
      cwd: srvDir,
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    let srvLog = "";
    const srvReady = new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("Stock server boot timeout\n" + srvLog.slice(-1500))), 90_000);
      const onD = (d: Buffer) => {
        srvLog += d.toString("utf8");
        if (srvLog.includes("Done (")) {
          clearTimeout(timer);
          resolve();
        }
      };
      srv.stdout?.on("data", onD);
      srv.stderr?.on("data", onD);
      srv.once("exit", (c) => {
        clearTimeout(timer);
        reject(new Error(`Stock server exited early (${c})\n${srvLog.slice(-1500)}`));
      });
    });
    await srvReady;

    const srvCmd = (s: string) => {
      const m = s.match(/^(execute in [^\s]+ run )?kill\s+(@e\[[^\]]+\])\s*$/);
      if (m) {
        const dimClause = m[1] ? m[1].replace(/run $/, "") : "execute ";
        // Teleport entities far into the void in their own dimension BEFORE killing so neither
        // 20-tick red dying silhouettes nor white POOF death-smoke clouds leak into the next scene.
        srv.stdin?.write(`${dimClause}as ${m[2]} at @s run tp @s ~ -200 ~\n`);
      }
      srv.stdin?.write(s + "\n");
    };
    srvCmd("gamerule doDaylightCycle false");
    srvCmd("gamerule doWeatherCycle false");
    srvCmd("gamerule doMobSpawning false");
    srvCmd("gamerule keepInventory true");
    srvCmd("scoreboard objectives add __tp_sync dummy");
    srvCmd("time set 6000");
    srvCmd("weather clear 999999");
    await sleep(400);

    let syncSeq = 0;
    let syncBuf = "";
    const syncWaiters: { token: string; resolve: () => void }[] = [];
    srv.stdout?.on("data", (d: Buffer) => {
      syncBuf += d.toString("utf8");
      if (syncBuf.length > 65536) syncBuf = syncBuf.slice(-32768);
      for (let i = syncWaiters.length - 1; i >= 0; i--) {
        if (syncBuf.includes(syncWaiters[i].token)) {
          const w = syncWaiters.splice(i, 1)[0];
          w.resolve();
        }
      }
    });
    const syncServer = async (timeoutMs = 15_000) => {
      const token = `tp_sync_${++syncSeq}`;
      const p = new Promise<void>((resolve) => {
        const t = setTimeout(() => resolve(), timeoutMs);
        syncWaiters.push({ token, resolve: () => { clearTimeout(t); resolve(); } });
      });
      srvCmd(`scoreboard players get ${token} __tp_sync`);
      await p;
    };

    const proxy = new WireTapProxy(proxyPort, srvPort);
    await proxy.start();

    const playGameDir = path.join(tmpDir, "client-play");
    writeClientOptions(playGameDir);
    const ctrlPortB = await getFreePort();
    const ctrlB = new AgentControlServer(ctrlPortB);
    await ctrlB.start();

    console.log(`[capture] Launching hidden stock Minecraft 1.21.1 client -> 127.0.0.1:${proxyPort} (tap -> ${srvPort})...`);
    const procB = launchHiddenStockClient(
      javaExe, agentJar, cp, playGameDir, ctrlPortB, path.join(gpuDir, "overworld_day"), `127.0.0.1:${proxyPort}`,
    );
    let logB = "";
    procB.stdout?.on("data", (d) => (logB += d.toString("utf8")));
    procB.stderr?.on("data", (d) => (logB += d.toString("utf8")));

    try {
      await Promise.race([
        ctrlB.ready,
        new Promise((_, rej) => setTimeout(() => rej(new Error("Phase B agent connect timeout\n" + logB.slice(-1500))), 60_000)),
      ]);
      proxy.currentScene = "overworld_day";
      const markScene = (sc: string) => {
        capturedScenes.push(sc);
        proxy.sceneFrameMarks[sc] = proxy.playFrames.length;
      };
      const rawSendB = ctrlB.send.bind(ctrlB);
      ctrlB.send = async (cmd: string, timeoutMs?: number) => {
        if (cmd.startsWith("CAPTURE\t")) {
          await syncServer();
          await rawSendB("WAIT_TICKS\t6");
        }
        return rawSendB(cmd, timeoutMs);
      };
      await ctrlB.send("WAIT_IN_WORLD\t16", 90_000);
      srvCmd("gamerule sendCommandFeedback false");
      srvCmd("gamerule announceAdvancements false");
      srvCmd("op TruthRecorder");
      srvCmd("recipe give TruthRecorder *");
      srvCmd("gamemode survival TruthRecorder");
      // Place player on a clean open viewpoint over real normal terrain (elevated solid platform)
      srvCmd("fill 6 78 6 10 78 10 minecraft:grass_block");
      srvCmd("fill 6 79 6 10 83 10 minecraft:air");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -14.3239");
      srvCmd("time set 6000");
      srvCmd("weather clear 999999");
      await ctrlB.send("WAIT_TICKS\t120"); // let transient join toast fade cleanly

      if (gameplayOnly) {
        console.log("[capture] --gameplay-only: Recording 6 real Stock 1.21.1 C2S+S2C interactive gameplay rounds...");
        const gpRounds: any[] = [];
        const runRound = async (name: string, eye: [number, number, number], look: [number, number, number], rawInputs: any[], setup: () => Promise<void>, action: () => Promise<void>) => {
          proxy.currentScene = `gp_setup_${name}`;
          await setup();
          await syncServer();
          await ctrlB.send("WAIT_TICKS\t6");
          const s2cStart = proxy.playFrames.length;
          const c2sStart = proxy.c2sPlayFrames.length;
          proxy.currentScene = name;
          await action();
          await syncServer();
          await ctrlB.send("WAIT_TICKS\t6");
          const s2cEnd = proxy.playFrames.length;
          const c2sEnd = proxy.c2sPlayFrames.length;
          const c2sSlice = proxy.c2sPlayFrames.slice(c2sStart, c2sEnd);
          gpRounds.push({
            name,
            eye,
            look,
            raw_inputs: rawInputs,
            s2c_pre_end: s2cStart,
            s2c_post_end: s2cEnd,
            c2s_packets: c2sSlice.map((f) => ({
              id: f.packetId,
              raw_b64: f.rawFrame.toString("base64"),
            })),
          });
          console.log(`[capture]   round ${name}: s2c_pre=${s2cStart} s2c_delta=${s2cEnd - s2cStart} c2s=${c2sSlice.length} ids=[${[...new Set(c2sSlice.map((x) => "0x" + x.packetId.toString(16)))].join(",")}]`);
        };

        // 1. Block break (dirt at 8,79,11)
        await runRound(
          "gp_break_block",
          [8.5, 80.62, 8.5],
          [0.0, -0.34202, 0.939693],
          [{ tick: 1, action: "mouse_left", down: true }, { tick: 19, action: "mouse_left", down: false }],
          async () => {
            srvCmd("clear TruthRecorder");
            srvCmd("fill 6 78 6 12 78 14 minecraft:grass_block");
            srvCmd("fill 6 79 6 12 83 14 minecraft:air");
            srvCmd("setblock 8 79 11 minecraft:dirt");
            srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 20");
          },
          async () => {
            await ctrlB.send(`RECORD_BREAK\t8\t79\t11\t18\t${path.join(gpDir, "gp_break_block.jsonl")}`);
          },
        );

        // 2. Block place (cobblestone on top of 8,78,11 -> 8,79,11; ray from 8.5,80.62,8.5 to 8.5,79.0,11.5 = pitch 28.3690 deg)
        await runRound(
          "gp_place_block",
          [8.5, 80.62, 8.5],
          [0.0, -0.475149, 0.879905],
          [{ tick: 1, action: "mouse_right", down: true }, { tick: 2, action: "mouse_right", down: false }],
          async () => {
            srvCmd("clear TruthRecorder");
            srvCmd("setblock 8 79 11 minecraft:air");
            srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:cobblestone 16");
            srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 28.3690");
            await ctrlB.send("SELECT_SLOT\t0");
          },
          async () => {
            await ctrlB.send("USE_BLOCK\t8\t78\t11");
          },
        );

        // 3. Melee attack mob (diamond_sword vs zombie at 8.5, 79.0, 10.5)
        await runRound(
          "gp_melee_attack",
          [8.5, 80.62, 8.5],
          [0.0, 0.0, 1.0],
          [{ tick: 1, action: "mouse_left", down: true }, { tick: 2, action: "mouse_left", down: false }],
          async () => {
            srvCmd("kill @e[type=minecraft:zombie]");
            srvCmd("clear TruthRecorder");
            srvCmd("setblock 8 79 11 minecraft:air");
            srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:diamond_sword 1");
            srvCmd("summon minecraft:zombie 8.5 79.0 10.5 {NoAI:1b,Silent:1b}");
            srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 0");
            await ctrlB.send("SELECT_SLOT\t0");
            await ctrlB.send("WAIT_TICKS\t12");
          },
          async () => {
            await ctrlB.send(`ATTACK_ENTITY\tminecraft:zombie\t${path.join(gpDir, "gp_melee_attack.jsonl")}`, 20_000);
          },
        );
        srvCmd("kill @e[type=minecraft:zombie]");

        // 4. Crafting table open + click-craft oak_log -> 4 oak_planks + close
        await runRound(
          "gp_craft_planks",
          [8.5, 80.62, 8.5],
          [0.0, -0.34202, 0.939693],
          [
            { tick: 1, action: "mouse_right", down: true },
            { tick: 6, action: "screen_click", x: 248, y: 248, button: 0 },
            { tick: 9, action: "screen_click", x: 270, y: 123, button: 1 },
            { tick: 12, action: "screen_click", x: 248, y: 248, button: 0 },
            { tick: 16, action: "screen_click", x: 364, y: 141, button: 0, shift: true },
            { tick: 20, action: "key_esc" },
          ],
          async () => {
            srvCmd("clear TruthRecorder");
            srvCmd("setblock 8 79 10 minecraft:crafting_table");
            srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:oak_log 4");
            srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 20");
            await ctrlB.send("SELECT_SLOT\t0");
          },
          async () => {
            await ctrlB.send("USE_BLOCK\t8\t79\t10");
            await ctrlB.send("WAIT_SCREEN\t*", 15_000);
            await ctrlB.send("WAIT_TICKS\t3");
            await ctrlB.send("CLICK_SLOT\t37\t0\tPICKUP");
            await ctrlB.send("WAIT_TICKS\t3");
            await ctrlB.send("CLICK_SLOT\t1\t1\tPICKUP");
            await ctrlB.send("WAIT_TICKS\t3");
            await ctrlB.send("CLICK_SLOT\t37\t0\tPICKUP");
            await ctrlB.send("WAIT_TICKS\t4");
            await ctrlB.send("CLICK_SLOT\t0\t0\tQUICK_MOVE");
            await ctrlB.send("WAIT_TICKS\t4");
            await ctrlB.send("CLOSE_SCREEN");
          },
        );

        // 5. Hotbar slot switch + chat message
        await runRound(
          "gp_hotbar_and_chat",
          [8.5, 80.62, 8.5],
          [0.0, 0.0, 1.0],
          [
            { tick: 1, action: "hotbar_key", key: 3 },
            { tick: 3, action: "chat_text", text: "Hello MC Hyper 1.21.1" },
          ],
          async () => {
            srvCmd("clear TruthRecorder");
            srvCmd("setblock 8 79 10 minecraft:air");
            await ctrlB.send("SELECT_SLOT\t0");
          },
          async () => {
            await ctrlB.send("SELECT_SLOT\t2");
            await ctrlB.send("WAIT_TICKS\t2");
            await ctrlB.send("SEND_CHAT\tHello MC Hyper 1.21.1");
          },
        );

        // 6. Shield / item right-click use
        await runRound(
          "gp_use_item_shield",
          [8.5, 80.62, 8.5],
          [0.0, 0.0, 1.0],
          [{ tick: 1, action: "mouse_right", down: true }, { tick: 8, action: "mouse_right", down: false }],
          async () => {
            srvCmd("clear TruthRecorder");
            srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:shield 1");
            await ctrlB.send("SELECT_SLOT\t0");
          },
          async () => {
            await ctrlB.send("START_USE_ITEM");
            await ctrlB.send("WAIT_TICKS\t6");
            await ctrlB.send("STOP_USE_ITEM");
          },
        );

        proxy.writeConfigWireFile(path.join(gpDir, "gp_config.wire"));
        proxy.writeWireFile(path.join(gpDir, "gp_session_s2c.wire"));
        fs.writeFileSync(path.join(gpDir, "gameplay_c2s_s2c.json"), JSON.stringify({
          schema: "mc-stock-1.21.1-gameplay-c2s-s2c-v1",
          recorded_at: new Date().toISOString(),
          rounds: gpRounds,
        }, null, 2) + "\n");
        console.log(`[capture] DONE --gameplay-only: recorded ${gpRounds.length} real Stock C2S+S2C gameplay rounds to ${gpDir}`);
        await ctrlB.send("STOP");
        return;
      }

      // 1. Overworld Day + Fair Same-Scene FPS Benchmark + 6 real Camera poses
      await ctrlB.send("SET_SCENE_TAG\toverworld_day");
      console.log("[capture]  -> capturing overworld_day...");
      await ctrlB.send(`CAPTURE\toverworld_day\t${path.join(gpuDir, "overworld_day")}\t${path.join(stateDir, "overworld_day.jsonl")}`);
      markScene("overworld_day");
      console.log("[capture]  -> benchmarking fair same-scene stock FPS (120 frames on overworld_day)...");
      await ctrlB.send(`BENCH_FPS\t120\t${path.join(stateDir, "fps_benchmark.jsonl")}`, 60_000);

      // 1b. Live Multiplayer Chat Send & Receive
      await ctrlB.send("SET_SCENE_TAG\tchat_actions");
      await ctrlB.send("SEND_CHAT\tHello MC Hyper 1.21.1");
      srvCmd("tellraw @a {\"translate\":\"chat.type.announcement\",\"with\":[\"Server\",\"Wave 2 Live\"]}");
      await ctrlB.send("WAIT_TICKS\t10");
      await ctrlB.send(`DUMP_CHAT\t${path.join(stateDir, "chat_log.jsonl")}`);

      const poses: [string, number, number][] = [
        ["overworld_horizon", 0.0, -14.323945],
        ["look_east", 90.0, 0.0],
        ["look_south", 180.0, 0.0],
        ["look_up", 0.0, 68.754935],
        ["look_down", 0.0, -68.754935],
        ["diagonal_cave", 45.0, -28.64789],
      ];
      for (const [pname, yaw, pitch] of poses) {
        await ctrlB.send(`LOOK\t${yaw}\t${pitch}`);
        await ctrlB.send("WAIT_TICKS\t2");
        await ctrlB.send(`SAMPLE_STATE\tpose_${pname}\t${path.join(stateDir, "camera_poses.jsonl")}`);
      }

      // 2. Underground Cave (negative-Y enclosed deepslate chamber in clear weather with real light-emitting & occluding blocks)
      proxy.currentScene = "underground_cave";
      srvCmd("weather clear 999999");
      srvCmd("time set 6000");
      srvCmd("fill 3 -23 2 13 -15 12 minecraft:deepslate");
      srvCmd("fill 4 -20 3 12 -17 11 minecraft:air");
      // Place real blocks at known offsets from player at (8, -20, 8)
      const caveBlocks: [number, number, number, string][] = [
        [8, -20, 6, "minecraft:stone"],
        [9, -20, 6, "minecraft:grass_block"],
        [10, -20, 6, "minecraft:dirt"],
        [11, -20, 6, "minecraft:deepslate"],
        [7, -20, 6, "minecraft:glass"],
        [6, -20, 6, "minecraft:oak_leaves[persistent=true]"],
        [5, -20, 6, "minecraft:obsidian"],
        [8, -20, 5, "minecraft:torch"],
        [9, -20, 5, "minecraft:redstone_torch"],
        [10, -20, 5, "minecraft:lantern"],
        [11, -20, 5, "minecraft:soul_lantern"],
        [7, -20, 5, "minecraft:glowstone"],
        [6, -20, 5, "minecraft:sea_lantern"],
        [5, -20, 5, "minecraft:water"],
        [8, -21, 8, "minecraft:deepslate"],
      ];
      for (const [bx, by, bz, b] of caveBlocks) srvCmd(`setblock ${bx} ${by} ${bz} ${b}`);
      // Also put lava safely in a 1-block pit nearby
      srvCmd("setblock 11 -21 8 minecraft:lava");
      srvCmd("tp TruthRecorder 8.5 -20.0 8.5 180 5");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing underground_cave...");
      await ctrlB.send(`CAPTURE\tunderground_cave\t${path.join(gpuDir, "underground_cave")}\t${path.join(stateDir, "underground_cave.jsonl")}`);
      markScene("underground_cave");

      // 2b. Night Vision in Dark Enclosed Cave (real Mojang LightTexture night vision boost!)
      proxy.currentScene = "effect_night_vision_cave";
      srvCmd("effect give TruthRecorder minecraft:night_vision 60 0 true");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing effect_night_vision_cave...");
      await ctrlB.send(`CAPTURE\teffect_night_vision_cave\t${path.join(gpuDir, "effect_night_vision_cave")}\t${path.join(stateDir, "effect_night_vision_cave.jsonl")}`);
      markScene("effect_night_vision_cave");
      srvCmd("effect clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t12");

      // 2c. Deep Dark Biome + Sculk + Live Warden (real 1.21.1 Deep Dark chamber)
      proxy.currentScene = "biome_deep_dark";
      srvCmd("fillbiome 0 -24 0 16 -12 16 minecraft:deep_dark");
      await ctrlB.send("WAIT_BIOME\tminecraft:deep_dark", 20_000);
      srvCmd("fill 4 -21 3 12 -21 11 minecraft:sculk");
      srvCmd("fill 4 -20 3 12 -17 11 minecraft:air");
      srvCmd("setblock 7 -20 5 minecraft:sculk_catalyst");
      srvCmd("setblock 9 -20 5 minecraft:sculk_shrieker");
      srvCmd("setblock 8 -20 4 minecraft:sculk_sensor");
      srvCmd("setblock 6 -20 5 minecraft:reinforced_deepslate");
      srvCmd("setblock 10 -20 5 minecraft:soul_lantern");
      srvCmd("summon minecraft:warden 8.5 -20.0 5.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 -20.0 9.5 180 4");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing biome_deep_dark...");
      await ctrlB.send(`CAPTURE\tbiome_deep_dark\t${path.join(gpuDir, "biome_deep_dark")}\t${path.join(stateDir, "biome_deep_dark.jsonl")}`);
      markScene("biome_deep_dark");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t4");

      // 3. Inventory Open (real /give items + real InventoryScreen, clear weather)
      proxy.currentScene = "inventory_open";
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 0");
      srvCmd("clear TruthRecorder");
      srvCmd("give TruthRecorder minecraft:diamond_sword 1");
      srvCmd("give TruthRecorder minecraft:iron_pickaxe 1");
      srvCmd("give TruthRecorder minecraft:oak_planks 32");
      srvCmd("give TruthRecorder minecraft:cooked_beef 16");
      srvCmd("give TruthRecorder minecraft:torch 64");
      await ctrlB.send("WAIT_TICKS\t12");
      await ctrlB.send("OPEN_INVENTORY");
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing inventory_open...");
      await ctrlB.send(`CAPTURE\tinventory_open\t${path.join(gpuDir, "inventory_open")}\t${path.join(stateDir, "inventory_open.jsonl")}`);
      markScene("inventory_open");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4. Chest Open (real chest placed + real MultiPlayerGameMode.useItemOn interaction, clear weather)
      proxy.currentScene = "chest_open";
      srvCmd("setblock 8 79 10 minecraft:chest");
      srvCmd("item replace block 8 79 10 container.0 with minecraft:diamond 12");
      srvCmd("item replace block 8 79 10 container.1 with minecraft:golden_apple 3");
      srvCmd("item replace block 8 79 10 container.2 with minecraft:iron_ingot 24");
      await ctrlB.send("LOOK\t0\t20");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing chest_open...");
      await ctrlB.send(`CAPTURE\tchest_open\t${path.join(gpuDir, "chest_open")}\t${path.join(stateDir, "chest_open.jsonl")}`);
      markScene("chest_open");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4b. Crafting Table Screen (real block + useItemOn + real C2S click-craft oak_log -> 4 oak_planks!)
      proxy.currentScene = "workstations";
      await ctrlB.send("SET_SCENE_TAG\tcrafting_table");
      srvCmd("setblock 8 79 10 minecraft:crafting_table");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:oak_log 4");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t5");
      console.log("[capture]  -> capturing crafting_table...");
      await ctrlB.send(`CAPTURE\tcrafting_table\t${path.join(gpuDir, "crafting_table")}\t${path.join(stateDir, "crafting_table.jsonl")}`);
      markScene("crafting_table");
      // Perform real inventory click: pick up oak_log from hotbar slot 0 (menu slot 37), place 1 (right-click btn=1) in grid slot 1, sample result slot 0, quick-move result!
      await ctrlB.send("CLICK_SLOT\t37\t0\tPICKUP");
      await ctrlB.send("WAIT_TICKS\t3");
      await ctrlB.send("CLICK_SLOT\t1\t1\tPICKUP");
      await ctrlB.send("WAIT_TICKS\t3");
      await ctrlB.send("CLICK_SLOT\t37\t0\tPICKUP");
      await ctrlB.send("WAIT_TICKS\t5");
      await ctrlB.send(`SAMPLE_STATE\tcraft_preview\t${path.join(stateDir, "gameplay_actions.jsonl")}`);
      await ctrlB.send("CLICK_SLOT\t0\t0\tQUICK_MOVE");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`SAMPLE_STATE\tcraft_after\t${path.join(stateDir, "gameplay_actions.jsonl")}`);
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t6");
      srvCmd("clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4c. Furnace Screen (lit + smelting raw_iron with coal)
      srvCmd("setblock 8 79 10 minecraft:furnace");
      srvCmd("item replace block 8 79 10 container.0 with minecraft:raw_iron 8");
      srvCmd("item replace block 8 79 10 container.1 with minecraft:coal 4");
      await ctrlB.send("WAIT_TICKS\t25");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing furnace_screen...");
      await ctrlB.send(`CAPTURE\tfurnace_screen\t${path.join(gpuDir, "furnace_screen")}\t${path.join(stateDir, "furnace_screen.jsonl")}`);
      markScene("furnace_screen");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4d. Anvil Screen
      srvCmd("setblock 8 79 10 minecraft:anvil");
      await ctrlB.send("WAIT_TICKS\t5");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t5");
      console.log("[capture]  -> capturing anvil_screen...");
      await ctrlB.send(`CAPTURE\tanvil_screen\t${path.join(gpuDir, "anvil_screen")}\t${path.join(stateDir, "anvil_screen.jsonl")}`);
      markScene("anvil_screen");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4e. Enchanting Table Screen (with 15 real bookshelves)
      srvCmd("setblock 8 79 10 minecraft:enchanting_table");
      for (const [bx, bz] of [[6,8],[6,9],[6,10],[6,11],[6,12],[10,8],[10,9],[10,10],[10,11],[10,12],[7,12],[8,12],[9,12],[7,8],[9,8]]) {
        srvCmd(`setblock ${bx} 79 ${bz} minecraft:bookshelf`);
      }
      await ctrlB.send("WAIT_TICKS\t8");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t5");
      console.log("[capture]  -> capturing enchanting_screen...");
      await ctrlB.send(`CAPTURE\tenchanting_screen\t${path.join(gpuDir, "enchanting_screen")}\t${path.join(stateDir, "enchanting_screen.jsonl")}`);
      markScene("enchanting_screen");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4e2. Brewing Stand Screen (real block + ingredients + useItemOn -> OpenScreen)
      srvCmd("fill 6 79 8 10 81 12 minecraft:air");
      srvCmd("setblock 8 79 10 minecraft:brewing_stand");
      srvCmd("item replace block 8 79 10 container.3 with minecraft:nether_wart 8");
      srvCmd("item replace block 8 79 10 container.4 with minecraft:blaze_powder 4");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing brewing_stand_screen...");
      await ctrlB.send(`CAPTURE\tbrewing_stand_screen\t${path.join(gpuDir, "brewing_stand_screen")}\t${path.join(stateDir, "brewing_stand_screen.jsonl")}`);
      markScene("brewing_stand_screen");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4e3. Large Double Chest (54-slot), Stonecutter, Loom, Smithing Table & Hopper Screens
      srvCmd("fill 6 79 8 10 81 12 minecraft:air");
      srvCmd("setblock 8 79 10 minecraft:chest[facing=north,type=left]");
      srvCmd("setblock 9 79 10 minecraft:chest[facing=north,type=right]");
      srvCmd("item replace block 8 79 10 container.0 with minecraft:emerald 16");
      srvCmd("item replace block 9 79 10 container.0 with minecraft:netherite_ingot 4");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing large_chest_screen...");
      await ctrlB.send(`CAPTURE\tlarge_chest_screen\t${path.join(gpuDir, "large_chest_screen")}\t${path.join(stateDir, "large_chest_screen.jsonl")}`);
      markScene("large_chest_screen");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      for (const [scName, blkId] of [
        ["stonecutter_screen", "minecraft:stonecutter"],
        ["loom_screen", "minecraft:loom"],
        ["smithing_screen", "minecraft:smithing_table"],
        ["hopper_screen", "minecraft:hopper"],
        ["beacon_screen", "minecraft:beacon"],
        ["grindstone_screen", "minecraft:grindstone"],
        ["cartography_table_screen", "minecraft:cartography_table"],
        ["dispenser_screen", "minecraft:dispenser"],
        ["shulker_box_screen", "minecraft:purple_shulker_box"],
        ["crafter_screen", "minecraft:crafter"],
        ["blast_furnace_screen", "minecraft:blast_furnace"],
        ["smoker_screen", "minecraft:smoker"],
        ["barrel_screen", "minecraft:barrel"],
        ["ender_chest_screen", "minecraft:ender_chest"],
        ["dropper_screen", "minecraft:dropper"],
        ["trapped_chest_screen", "minecraft:trapped_chest"],
      ] as const) {
        srvCmd("fill 7 79 9 10 81 11 minecraft:air");
        srvCmd(`setblock 8 79 10 ${blkId}`);
        if (scName === "ender_chest_screen") {
          srvCmd("item replace entity TruthRecorder enderchest.0 with minecraft:elytra 1");
          srvCmd("item replace entity TruthRecorder enderchest.1 with minecraft:nether_star 4");
        } else if (scName === "dropper_screen" || scName === "trapped_chest_screen") {
          srvCmd("item replace block 8 79 10 container.0 with minecraft:redstone 32");
          srvCmd("item replace block 8 79 10 container.1 with minecraft:diamond_block 2");
        }
        await ctrlB.send("WAIT_TICKS\t5");
        await ctrlB.send("USE_BLOCK\t8\t79\t10");
        await ctrlB.send("WAIT_SCREEN\t*", 15_000);
        await ctrlB.send("WAIT_TICKS\t5");
        console.log(`[capture]  -> capturing ${scName}...`);
        await ctrlB.send(`CAPTURE\t${scName}\t${path.join(gpuDir, scName)}\t${path.join(stateDir, `${scName}.jsonl`)}`);
        markScene(scName);
        await ctrlB.send("CLOSE_SCREEN");
        await ctrlB.send("WAIT_TICKS\t4");
      }

      // 4e4. Lectern Written Book Screen (real LecternScreen with written_book component)
      srvCmd("fill 7 79 9 10 81 11 minecraft:air");
      srvCmd('setblock 8 79 10 minecraft:lectern[facing=north,has_book=true]{Book:{id:"minecraft:written_book",count:1,components:{"minecraft:written_book_content":{title:{raw:"MC Hyper"},author:"Stock",pages:[{raw:\'"Real Stock 1.21.1 Book Page 1"\'}]}}}}');
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t5");
      console.log("[capture]  -> capturing lectern_book_screen...");
      await ctrlB.send(`CAPTURE\tlectern_book_screen\t${path.join(gpuDir, "lectern_book_screen")}\t${path.join(stateDir, "lectern_book_screen.jsonl")}`);
      markScene("lectern_book_screen");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4f. Villager Trading Screen (MerchantScreen with real offers)
      srvCmd("fill 6 79 8 10 81 12 minecraft:air");
      srvCmd("summon minecraft:villager 8.5 79.0 10.5 {NoAI:1b,Invulnerable:1b,Silent:1b,VillagerData:{profession:\"minecraft:librarian\",level:2,type:\"minecraft:plains\"},Offers:{Recipes:[{buy:{id:\"minecraft:paper\",count:24},sell:{id:\"minecraft:emerald\",count:1},maxUses:16},{buy:{id:\"minecraft:emerald\",count:9},sell:{id:\"minecraft:bookshelf\",count:1},maxUses:12}]}}");
      await ctrlB.send("WAIT_TICKS\t10");
      await ctrlB.send("USE_ENTITY\tminecraft:villager");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing villager_trading...");
      await ctrlB.send(`CAPTURE\tvillager_trading\t${path.join(gpuDir, "villager_trading")}\t${path.join(stateDir, "villager_trading.jsonl")}`);
      markScene("villager_trading");
      await ctrlB.send("CLOSE_SCREEN");
      srvCmd("kill @e[type=minecraft:villager]");
      await ctrlB.send("WAIT_TICKS\t4");

      // 4g. Block Entities Scene (chest, oak_sign with text, red_banner, red_bed, skeleton_skull)
      proxy.currentScene = "block_entities";
      srvCmd("fill 4 78 2 12 78 12 minecraft:grass_block");
      srvCmd("fill 4 79 2 12 83 12 minecraft:air");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 10");
      srvCmd("setblock 6 79 5 minecraft:chest[facing=south]");
      srvCmd("setblock 7 79 5 minecraft:oak_sign[rotation=0]{front_text:{messages:['\"MC Hyper 1.21.1\"','\"Real Stock\"','\"Block Entity\"','\"Capture\"']}}");
      srvCmd("setblock 8 79 5 minecraft:red_banner[rotation=0]");
      srvCmd("setblock 9 79 5 minecraft:red_bed[facing=north,part=foot]");
      srvCmd("setblock 9 79 4 minecraft:red_bed[facing=north,part=head]");
      srvCmd("setblock 10 79 5 minecraft:skeleton_skull[rotation=0]");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing block_entities...");
      await ctrlB.send(`CAPTURE\tblock_entities\t${path.join(gpuDir, "block_entities")}\t${path.join(stateDir, "block_entities.jsonl")}`);
      markScene("block_entities");

      // 4g2. Modern 1.20/1.21 Block Entities & Decor (hanging signs, chiseled bookshelf, decorated pot, lectern, bell, conduit, cauldrons, respawn anchor)
      proxy.currentScene = "hanging_signs_chiseled_bookshelf";
      srvCmd("fill 4 79 2 12 84 12 minecraft:air");
      srvCmd("fill 5 81 5 11 81 5 minecraft:oak_log[axis=x]");
      srvCmd("setblock 5 79 5 minecraft:oak_fence");
      srvCmd("setblock 5 80 5 minecraft:oak_fence");
      srvCmd("setblock 11 79 5 minecraft:oak_fence");
      srvCmd("setblock 11 80 5 minecraft:oak_fence");
      srvCmd("setblock 6 80 5 minecraft:oak_hanging_sign[rotation=0]{front_text:{messages:['\"Hanging\"','\"Sign\"','\"1.21.1\"','\"\"']}}");
      srvCmd("setblock 8 80 5 minecraft:bell[attachment=ceiling,facing=south]");
      srvCmd("setblock 10 80 5 minecraft:cherry_hanging_sign[rotation=0]");
      srvCmd("setblock 6 79 5 minecraft:chiseled_bookshelf[facing=south,slot_0_occupied=true,slot_2_occupied=true,slot_4_occupied=true]");
      srvCmd("setblock 7 79 5 minecraft:decorated_pot[facing=south]");
      srvCmd("setblock 8 79 5 minecraft:lectern[facing=south,has_book=true]");
      srvCmd("setblock 9 79 5 minecraft:water_cauldron[level=3]");
      srvCmd("setblock 10 79 5 minecraft:respawn_anchor[charges=4]");
      srvCmd("setblock 7 79 4 minecraft:calibrated_sculk_sensor");
      srvCmd("setblock 9 79 4 minecraft:composter[level=7]");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing hanging_signs_chiseled_bookshelf...");
      await ctrlB.send(`CAPTURE\thanging_signs_chiseled_bookshelf\t${path.join(gpuDir, "hanging_signs_chiseled_bookshelf")}\t${path.join(stateDir, "hanging_signs_chiseled_bookshelf.jsonl")}`);
      markScene("hanging_signs_chiseled_bookshelf");

      // 4h. Particles, Fluids (Water + Lava Translucent Passes) & Clouds Scene (clear leftover block entities first!)
      proxy.currentScene = "particles_fluids";
      srvCmd("clear TruthRecorder");
      srvCmd("fill 4 79 2 12 83 12 minecraft:air");
      srvCmd("fill 5 78 2 11 78 7 minecraft:stone");
      srvCmd("fill 5 79 3 7 79 6 minecraft:water");
      srvCmd("fill 9 79 3 11 79 6 minecraft:lava");
      srvCmd("tp TruthRecorder 8.5 80.0 8.5 180 10");
      await ctrlB.send("WAIT_TICKS\t8");
      srvCmd("particle minecraft:flame 8.5 80.5 5.5 0.5 0.5 0.5 0.01 40 force");
      srvCmd("particle minecraft:smoke 7.5 80.8 5.5 0.5 0.5 0.5 0.01 40 force");
      srvCmd("particle minecraft:heart 9.5 80.8 5.5 0.5 0.5 0.5 0.01 20 force");
      srvCmd("particle minecraft:crit 8.5 80.2 6.0 0.4 0.4 0.4 0.02 30 force");
      await ctrlB.send("WAIT_TICKS\t3");
      console.log("[capture]  -> capturing particles_fluids...");
      await ctrlB.send(`CAPTURE\tparticles_fluids\t${path.join(gpuDir, "particles_fluids")}\t${path.join(stateDir, "particles_fluids.jsonl")}`);
      markScene("particles_fluids");

      // 4h2. Non-Cube Architecture, Cutout & Translucent Models Scene
      proxy.currentScene = "architecture_noncube";
      srvCmd("fill 3 78 1 13 78 12 minecraft:grass_block");
      srvCmd("fill 3 79 1 13 84 12 minecraft:air");
      srvCmd("setblock 5 79 5 minecraft:oak_stairs[facing=south]");
      srvCmd("setblock 6 79 5 minecraft:stone_brick_slab[type=bottom]");
      srvCmd("setblock 7 79 5 minecraft:oak_fence");
      srvCmd("setblock 8 79 5 minecraft:cobblestone_wall");
      srvCmd("setblock 9 79 5 minecraft:iron_bars");
      srvCmd("setblock 10 79 5 minecraft:glass_pane");
      srvCmd("setblock 11 79 5 minecraft:oak_trapdoor[facing=south,open=true]");
      srvCmd("setblock 6 79 4 minecraft:oak_door[facing=south,half=lower]");
      srvCmd("setblock 6 80 4 minecraft:oak_door[facing=south,half=upper]");
      srvCmd("setblock 8 79 4 minecraft:campfire[lit=true]");
      srvCmd("setblock 10 79 4 minecraft:redstone_block");
      srvCmd("setblock 10 80 4 minecraft:redstone_lamp[lit=true]");
      srvCmd("setblock 7 80 5 minecraft:lantern");
      srvCmd("setblock 5 79 6 minecraft:poppy");
      srvCmd("setblock 6 79 6 minecraft:dandelion");
      srvCmd("setblock 11 79 6 minecraft:rail[shape=east_west]");
      srvCmd("setblock 9 79 6 minecraft:flower_pot");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing architecture_noncube...");
      await ctrlB.send(`CAPTURE\tarchitecture_noncube\t${path.join(gpuDir, "architecture_noncube")}\t${path.join(stateDir, "architecture_noncube.jsonl")}`);
      markScene("architecture_noncube");

      // 4h3. Submerged Underwater Ocean Basin Scene (real underwater fog, short range, kelp, sea_lantern, aquatic mobs)
      proxy.currentScene = "underwater_submerged";
      srvCmd("fillbiome -6 64 -6 22 92 22 minecraft:ocean");
      await ctrlB.send("WAIT_BIOME\tminecraft:ocean", 20_000);
      srvCmd("fill 2 72 -4 14 80 10 minecraft:stone");
      srvCmd("fill 3 72 -3 13 72 9 minecraft:sand");
      srvCmd("fill 3 73 -3 13 80 9 minecraft:water");
      srvCmd("setblock 6 73 2 minecraft:prismarine");
      srvCmd("setblock 8 73 2 minecraft:sea_lantern");
      srvCmd("setblock 10 73 2 minecraft:prismarine");
      srvCmd("setblock 7 73 3 minecraft:kelp");
      srvCmd("setblock 9 73 3 minecraft:seagrass");
      srvCmd("summon minecraft:squid 7.5 75.5 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:cod 9.5 75.5 4.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 75.0 7.5 180 5");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing underwater_submerged...");
      await ctrlB.send(`CAPTURE\tunderwater_submerged\t${path.join(gpuDir, "underwater_submerged")}\t${path.join(stateDir, "underwater_submerged.jsonl")}`);
      markScene("underwater_submerged");
      srvCmd("kill @e[type=!minecraft:player]");

      // 4h3b. Warm Ocean Coral Reef Underwater (colorful corals, sea pickles, tropical fish, pufferfish)
      // Reset LocalPlayer.waterVisionTime to 0 by exiting water briefly so each underwater scene is standalone
      proxy.currentScene = "underwater_coral_reef";
      srvCmd("tp TruthRecorder 8.5 82.0 7.5 180 8");
      await ctrlB.send("WAIT_TICKS\t3");
      srvCmd("fillbiome -6 64 -6 22 92 22 minecraft:warm_ocean");
      await ctrlB.send("WAIT_BIOME\tminecraft:warm_ocean", 20_000);
      srvCmd("fill 3 73 -3 13 80 9 minecraft:water");
      srvCmd("setblock 5 73 2 minecraft:tube_coral_block");
      srvCmd("setblock 6 73 2 minecraft:brain_coral_block");
      srvCmd("setblock 7 73 2 minecraft:bubble_coral_block");
      srvCmd("setblock 8 73 2 minecraft:fire_coral_block");
      srvCmd("setblock 9 73 2 minecraft:horn_coral_block");
      srvCmd("setblock 5 74 2 minecraft:tube_coral[waterlogged=true]");
      srvCmd("setblock 6 74 2 minecraft:brain_coral[waterlogged=true]");
      srvCmd("setblock 7 74 2 minecraft:bubble_coral[waterlogged=true]");
      srvCmd("setblock 8 74 2 minecraft:fire_coral[waterlogged=true]");
      srvCmd("setblock 9 74 2 minecraft:horn_coral[waterlogged=true]");
      srvCmd("setblock 10 73 3 minecraft:sea_pickle[pickles=4,waterlogged=true]");
      srvCmd("summon minecraft:tropical_fish 7.0 75.5 4.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:pufferfish 9.5 75.5 4.0 {NoAI:1b,Invulnerable:1b,Silent:1b,PuffState:2}");
      srvCmd("tp TruthRecorder 8.5 75.0 7.5 180 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing underwater_coral_reef...");
      await ctrlB.send(`CAPTURE\tunderwater_coral_reef\t${path.join(gpuDir, "underwater_coral_reef")}\t${path.join(stateDir, "underwater_coral_reef.jsonl")}`);
      markScene("underwater_coral_reef");
      srvCmd("kill @e[type=!minecraft:player]");

      // 4h3c. Underwater Ocean Monument & Elder Guardian (prismarine_bricks, dark_prismarine, conduit, elder_guardian, guardian)
      // Reset LocalPlayer.waterVisionTime to 0 by exiting water briefly so fog_range matches standalone replay
      proxy.currentScene = "underwater_elder_guardian";
      srvCmd("tp TruthRecorder 8.5 82.0 7.5 180 6");
      await ctrlB.send("WAIT_TICKS\t3");
      srvCmd("fillbiome -6 64 -6 22 92 22 minecraft:deep_ocean");
      await ctrlB.send("WAIT_BIOME\tminecraft:deep_ocean", 20_000);
      srvCmd("fill 3 72 -3 13 72 9 minecraft:prismarine_bricks");
      srvCmd("fill 3 73 -3 13 80 9 minecraft:water");
      srvCmd("fill 5 73 1 11 76 1 minecraft:dark_prismarine");
      srvCmd("setblock 8 74 2 minecraft:conduit");
      srvCmd("setblock 6 73 2 minecraft:sea_lantern");
      srvCmd("setblock 10 73 2 minecraft:sea_lantern");
      srvCmd("setblock 7 73 3 minecraft:wet_sponge");
      srvCmd("summon minecraft:elder_guardian 8.5 75.5 3.8 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 75.0 7.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing underwater_elder_guardian...");
      await ctrlB.send(`CAPTURE\tunderwater_elder_guardian\t${path.join(gpuDir, "underwater_elder_guardian")}\t${path.join(stateDir, "underwater_elder_guardian.jsonl")}`);
      markScene("underwater_elder_guardian");

      // 4h3d. Underwater with Night Vision Status Effect (brightened underwater fog & lightmap!)
      proxy.currentScene = "underwater_night_vision";
      srvCmd("tp TruthRecorder 8.5 82.0 7.5 180 6");
      await ctrlB.send("WAIT_TICKS\t3");
      srvCmd("effect give TruthRecorder minecraft:night_vision 60 0 true");
      srvCmd("tp TruthRecorder 8.5 75.0 7.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing underwater_night_vision...");
      await ctrlB.send(`CAPTURE\tunderwater_night_vision\t${path.join(gpuDir, "underwater_night_vision")}\t${path.join(stateDir, "underwater_night_vision.jsonl")}`);
      markScene("underwater_night_vision");
      srvCmd("effect clear TruthRecorder");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fill 2 72 -4 14 80 10 minecraft:air");

      // 4h4. Submerged in Lava (real Mojang FogType.LAVA orange fog [0..3] with fire_resistance)
      proxy.currentScene = "submerged_lava";
      srvCmd("effect give TruthRecorder minecraft:fire_resistance 60 0 true");
      srvCmd("effect give TruthRecorder minecraft:resistance 60 4 true");
      srvCmd("fill 6 76 6 10 80 10 minecraft:stone");
      srvCmd("fill 7 77 7 9 80 9 minecraft:lava");
      srvCmd("tp TruthRecorder 8.5 77.5 8.5 180 0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing submerged_lava...");
      await ctrlB.send(`CAPTURE\tsubmerged_lava\t${path.join(gpuDir, "submerged_lava")}\t${path.join(stateDir, "submerged_lava.jsonl")}`);
      markScene("submerged_lava");
      srvCmd("fill 6 76 6 10 80 10 minecraft:air");
      srvCmd("effect clear TruthRecorder");

      // 4h5. Powder Snow Freeze (real Mojang FogType.POWDER_SNOW icy fog [0..2] + frost vignette)
      proxy.currentScene = "powder_snow_freeze";
      srvCmd("fill 6 78 6 10 78 10 minecraft:snow_block");
      srvCmd("fill 7 79 7 9 81 9 minecraft:powder_snow");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 0");
      await ctrlB.send("WAIT_TICKS\t20");
      console.log("[capture]  -> capturing powder_snow_freeze...");
      await ctrlB.send(`CAPTURE\tpowder_snow_freeze\t${path.join(gpuDir, "powder_snow_freeze")}\t${path.join(stateDir, "powder_snow_freeze.jsonl")}`);
      markScene("powder_snow_freeze");
      srvCmd("fill 6 78 6 10 82 10 minecraft:air");

      // 4h6. Blindness & Darkness Status Effect Fog (real Mojang BlindnessFogFunction & DarknessFogFunction)
      proxy.currentScene = "effect_blindness";
      srvCmd("fill 4 78 4 12 78 12 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 83 12 minecraft:air");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      srvCmd("effect give TruthRecorder minecraft:blindness 60 0 true");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing effect_blindness...");
      await ctrlB.send(`CAPTURE\teffect_blindness\t${path.join(gpuDir, "effect_blindness")}\t${path.join(stateDir, "effect_blindness.jsonl")}`);
      markScene("effect_blindness");
      srvCmd("effect clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t15");

      proxy.currentScene = "effect_darkness";
      srvCmd("effect give TruthRecorder minecraft:darkness 60 0 true");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing effect_darkness...");
      await ctrlB.send(`CAPTURE\teffect_darkness\t${path.join(gpuDir, "effect_darkness")}\t${path.join(stateDir, "effect_darkness.jsonl")}`);
      markScene("effect_darkness");
      srvCmd("effect clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t20");

      // 4h7. Carved Pumpkin Blur Overlay (real Mojang Gui pumpkin vignette mask via armor.head)
      proxy.currentScene = "pumpkin_blur_overlay";
      srvCmd("item replace entity TruthRecorder armor.head with minecraft:carved_pumpkin");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing pumpkin_blur_overlay...");
      await ctrlB.send(`CAPTURE\tpumpkin_blur_overlay\t${path.join(gpuDir, "pumpkin_blur_overlay")}\t${path.join(stateDir, "pumpkin_blur_overlay.jsonl")}`);
      markScene("pumpkin_blur_overlay");
      srvCmd("item replace entity TruthRecorder armor.head with minecraft:air");
      await ctrlB.send("WAIT_TICKS\t6");

      // 4h7b. First-Person On-Fire Screen Overlay (real ScreenEffectRenderer.renderFire)
      proxy.currentScene = "effect_on_fire_overlay";
      srvCmd("effect give TruthRecorder minecraft:fire_resistance 60 0 true");
      srvCmd("setblock 8 78 8 minecraft:netherrack");
      srvCmd("setblock 8 79 8 minecraft:fire");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing effect_on_fire_overlay...");
      await ctrlB.send(`CAPTURE\teffect_on_fire_overlay\t${path.join(gpuDir, "effect_on_fire_overlay")}\t${path.join(stateDir, "effect_on_fire_overlay.jsonl")}`);
      markScene("effect_on_fire_overlay");
      srvCmd("setblock 8 79 8 minecraft:water");
      await ctrlB.send("WAIT_TICKS\t6");
      srvCmd("setblock 8 79 8 minecraft:air");
      srvCmd("setblock 8 78 8 minecraft:grass_block");
      srvCmd("effect clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t6");

      // 4h7c. Active Glowing World Border Wall (real LevelRenderer.renderWorldBorder)
      proxy.currentScene = "world_border_wall";
      srvCmd("worldborder center 8.5 8.5");
      srvCmd("worldborder set 6");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing world_border_wall...");
      await ctrlB.send(`CAPTURE\tworld_border_wall\t${path.join(gpuDir, "world_border_wall")}\t${path.join(stateDir, "world_border_wall.jsonl")}`);
      markScene("world_border_wall");
      srvCmd("worldborder set 59999968");
      srvCmd("worldborder center 0 0");
      await ctrlB.send("WAIT_TICKS\t6");

      // 4h7d. Spyglass Scope Overlay & 0.1x FOV Zoom + Bow Drawn FOV Zoom
      proxy.currentScene = "spyglass_scope_overlay";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:spyglass 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing spyglass_scope_overlay...");
      await ctrlB.send(`CAPTURE\tspyglass_scope_overlay\t${path.join(gpuDir, "spyglass_scope_overlay")}\t${path.join(stateDir, "spyglass_scope_overlay.jsonl")}`);
      markScene("spyglass_scope_overlay");
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t6");

      proxy.currentScene = "bow_drawn_fov_zoom";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:bow 1");
      srvCmd("item replace entity TruthRecorder hotbar.1 with minecraft:arrow 16");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t20");
      console.log("[capture]  -> capturing bow_drawn_fov_zoom...");
      await ctrlB.send(`CAPTURE\tbow_drawn_fov_zoom\t${path.join(gpuDir, "bow_drawn_fov_zoom")}\t${path.join(stateDir, "bow_drawn_fov_zoom.jsonl")}`);
      markScene("bow_drawn_fov_zoom");
      await ctrlB.send("STOP_USE_ITEM");
      srvCmd("clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t6");

      // 4h8. Stained Glass, Ice, Slime & Honey Translucent Sorting + Redstone Contraption + 1.21.1 Trial Chamber
      proxy.currentScene = "tinted_stained_glass";
      srvCmd("fill 4 78 2 12 78 12 minecraft:stone_bricks");
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("fill 5 79 5 5 81 5 minecraft:red_stained_glass");
      srvCmd("fill 6 79 5 6 81 5 minecraft:yellow_stained_glass");
      srvCmd("fill 7 79 5 7 81 5 minecraft:lime_stained_glass");
      srvCmd("fill 8 79 5 8 81 5 minecraft:blue_stained_glass");
      srvCmd("fill 9 79 5 9 81 5 minecraft:purple_stained_glass");
      srvCmd("fill 10 79 5 10 81 5 minecraft:tinted_glass");
      srvCmd("setblock 11 79 5 minecraft:ice");
      srvCmd("setblock 11 80 5 minecraft:slime_block");
      srvCmd("setblock 11 81 5 minecraft:honey_block");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing tinted_stained_glass...");
      await ctrlB.send(`CAPTURE\ttinted_stained_glass\t${path.join(gpuDir, "tinted_stained_glass")}\t${path.join(stateDir, "tinted_stained_glass.jsonl")}`);
      markScene("tinted_stained_glass");

      proxy.currentScene = "trial_chamber_1_21";
      srvCmd("fill 4 78 2 12 78 12 minecraft:tuff_bricks");
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("setblock 5 79 5 minecraft:copper_grate");
      srvCmd("setblock 6 79 5 minecraft:chiseled_copper");
      srvCmd("setblock 7 79 5 minecraft:copper_bulb[lit=true]");
      srvCmd("setblock 8 79 5 minecraft:trial_spawner");
      srvCmd("setblock 9 79 5 minecraft:vault");
      srvCmd("setblock 10 79 5 minecraft:crafter");
      srvCmd("setblock 11 79 5 minecraft:oxidized_copper_grate");
      srvCmd("summon minecraft:breeze 7.0 79.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:bogged 10.0 79.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 6");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing trial_chamber_1_21...");
      await ctrlB.send(`CAPTURE\ttrial_chamber_1_21\t${path.join(gpuDir, "trial_chamber_1_21")}\t${path.join(stateDir, "trial_chamber_1_21.jsonl")}`);
      markScene("trial_chamber_1_21");
      srvCmd("kill @e[type=!minecraft:player]");

      // 4h9. Activated 3D Beacon Beam (iron pyramid + cyan stained glass beam!)
      proxy.currentScene = "beacon_beam_3d";
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("fill 7 78 4 9 78 6 minecraft:iron_block");
      srvCmd("setblock 8 79 5 minecraft:beacon");
      srvCmd("setblock 8 80 5 minecraft:cyan_stained_glass");
      srvCmd("tp TruthRecorder 8.5 79.0 9.5 180 -18");
      await ctrlB.send("WAIT_TICKS\t140"); // 80 ticks for pyramid activation + toast fade
      console.log("[capture]  -> capturing beacon_beam_3d...");
      await ctrlB.send(`CAPTURE\tbeacon_beam_3d\t${path.join(gpuDir, "beacon_beam_3d")}\t${path.join(stateDir, "beacon_beam_3d.jsonl")}`);
      markScene("beacon_beam_3d");

      // 4h10. Complex Redstone & Pistons Contraption (lit dust, repeaters, comparators, extended piston, observer, lever, tnt)
      proxy.currentScene = "redstone_contraption";
      srvCmd("fill 4 78 2 12 78 12 minecraft:smooth_stone");
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("setblock 5 79 5 minecraft:redstone_block");
      srvCmd("setblock 6 79 5 minecraft:redstone_wire[east=side,west=side,power=15]");
      srvCmd("setblock 7 79 5 minecraft:repeater[facing=west,powered=true,delay=2]");
      srvCmd("setblock 8 79 5 minecraft:comparator[facing=west,powered=true,mode=subtract]");
      srvCmd("setblock 9 79 5 minecraft:sticky_piston[facing=up,extended=false]");
      srvCmd("setblock 9 80 5 minecraft:slime_block");
      srvCmd("setblock 10 79 5 minecraft:observer[facing=south]");
      srvCmd("setblock 11 79 5 minecraft:tnt");
      srvCmd("setblock 7 79 4 minecraft:redstone_torch");
      srvCmd("setblock 8 79 4 minecraft:target");
      srvCmd("setblock 9 79 4 minecraft:note_block");
      srvCmd("setblock 10 79 4 minecraft:daylight_detector");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 12");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing redstone_contraption...");
      await ctrlB.send(`CAPTURE\tredstone_contraption\t${path.join(gpuDir, "redstone_contraption")}\t${path.join(stateDir, "redstone_contraption.jsonl")}`);
      markScene("redstone_contraption");

      // 4h10b. Copper Oxidation Stages, Powered Rails, Minecarts & Campfire/Candles/Cobwebs
      proxy.currentScene = "copper_oxidation_and_rails";
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("setblock 5 79 5 minecraft:copper_block");
      srvCmd("setblock 6 79 5 minecraft:exposed_copper");
      srvCmd("setblock 7 79 5 minecraft:weathered_copper");
      srvCmd("setblock 8 79 5 minecraft:oxidized_copper");
      srvCmd("setblock 9 79 5 minecraft:copper_bulb[lit=true]");
      srvCmd("setblock 10 79 5 minecraft:waxed_cut_copper_stairs[facing=south]");
      srvCmd("setblock 11 79 5 minecraft:copper_door[facing=south,half=lower]");
      srvCmd("setblock 11 80 5 minecraft:copper_door[facing=south,half=upper]");
      srvCmd("setblock 6 79 6 minecraft:powered_rail[shape=east_west,powered=true]");
      srvCmd("setblock 7 79 6 minecraft:detector_rail[shape=east_west]");
      srvCmd("setblock 8 79 6 minecraft:activator_rail[shape=east_west]");
      srvCmd("summon minecraft:chest_minecart 6.5 79.1 6.5");
      srvCmd("summon minecraft:hopper_minecart 8.5 79.1 6.5");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 12");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing copper_oxidation_and_rails...");
      await ctrlB.send(`CAPTURE\tcopper_oxidation_and_rails\t${path.join(gpuDir, "copper_oxidation_and_rails")}\t${path.join(stateDir, "copper_oxidation_and_rails.jsonl")}`);
      markScene("copper_oxidation_and_rails");
      srvCmd("kill @e[type=!minecraft:player]");

      proxy.currentScene = "campfire_smoke_and_rain_particles";
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("setblock 6 78 5 minecraft:hay_block");
      srvCmd("setblock 6 79 5 minecraft:campfire[lit=true,signal_fire=true]");
      srvCmd("setblock 8 79 5 minecraft:soul_campfire[lit=true]");
      srvCmd("setblock 10 79 5 minecraft:cobweb");
      srvCmd("setblock 10 80 5 minecraft:chain");
      srvCmd("setblock 10 81 5 minecraft:lantern[hanging=true]");
      srvCmd("setblock 7 79 6 minecraft:white_candle[candles=4,lit=true]");
      srvCmd("setblock 9 79 6 minecraft:cake[bites=2]");
      srvCmd("setblock 5 79 6 minecraft:sweet_berry_bush[age=3]");
      srvCmd("setblock 11 79 6 minecraft:lightning_rod[facing=up]");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 10");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing campfire_smoke_and_rain_particles...");
      await ctrlB.send(`CAPTURE\tcampfire_smoke_and_rain_particles\t${path.join(gpuDir, "campfire_smoke_and_rain_particles")}\t${path.join(stateDir, "campfire_smoke_and_rain_particles.jsonl")}`);
      markScene("campfire_smoke_and_rain_particles");

      // 4h10c. Farmland Crops, 1.20/1.21 Flora & Orchard
      proxy.currentScene = "farmland_crops_and_orchard";
      srvCmd("fill 4 78 2 12 78 12 minecraft:grass_block");
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("fill 5 78 4 11 78 6 minecraft:farmland[moisture=7]");
      srvCmd("setblock 8 78 5 minecraft:water");
      srvCmd("setblock 5 79 5 minecraft:wheat[age=7]");
      srvCmd("setblock 6 79 5 minecraft:carrots[age=7]");
      srvCmd("setblock 7 79 5 minecraft:potatoes[age=7]");
      srvCmd("setblock 9 79 5 minecraft:beetroots[age=3]");
      srvCmd("setblock 10 79 5 minecraft:torchflower");
      srvCmd("setblock 11 79 5 minecraft:pitcher_plant[half=lower]");
      srvCmd("setblock 11 80 5 minecraft:pitcher_plant[half=upper]");
      srvCmd("setblock 6 79 4 minecraft:carved_pumpkin[facing=south]");
      srvCmd("setblock 7 79 4 minecraft:melon");
      srvCmd("setblock 9 79 4 minecraft:bee_nest[facing=south,honey_level=5]");
      srvCmd("setblock 10 79 4 minecraft:hay_block");
      srvCmd("setblock 8 79 6 minecraft:composter[level=7]");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 12");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing farmland_crops_and_orchard...");
      await ctrlB.send(`CAPTURE\tfarmland_crops_and_orchard\t${path.join(gpuDir, "farmland_crops_and_orchard")}\t${path.join(stateDir, "farmland_crops_and_orchard.jsonl")}`);
      markScene("farmland_crops_and_orchard");

      // 4h10d. Amethyst Geode Enclosed Cave + Glow Squid
      proxy.currentScene = "amethyst_geode_cave";
      srvCmd("fill 4 78 2 12 84 10 minecraft:smooth_basalt");
      srvCmd("fill 5 79 3 11 83 9 minecraft:air");
      srvCmd("fill 5 78 3 11 78 9 minecraft:calcite");
      srvCmd("fill 6 79 4 10 82 4 minecraft:amethyst_block");
      srvCmd("setblock 7 80 4 minecraft:budding_amethyst");
      srvCmd("setblock 9 80 4 minecraft:budding_amethyst");
      srvCmd("setblock 7 80 5 minecraft:amethyst_cluster[facing=south]");
      srvCmd("setblock 9 80 5 minecraft:large_amethyst_bud[facing=south]");
      srvCmd("setblock 6 79 5 minecraft:amethyst_cluster[facing=up]");
      srvCmd("setblock 10 79 5 minecraft:medium_amethyst_bud[facing=up]");
      srvCmd("setblock 8 82 5 minecraft:end_rod[facing=down]");
      srvCmd("fill 7 78 5 9 78 7 minecraft:water");
      srvCmd("summon minecraft:glow_squid 8.5 80.5 6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing amethyst_geode_cave...");
      await ctrlB.send(`CAPTURE\tamethyst_geode_cave\t${path.join(gpuDir, "amethyst_geode_cave")}\t${path.join(stateDir, "amethyst_geode_cave.jsonl")}`);
      markScene("amethyst_geode_cave");
      srvCmd("kill @e[type=!minecraft:player]");

      // 4h10e. Ancient City Reinforced Deepslate Portal Frame & Sculk Chamber
      proxy.currentScene = "ancient_city_portal_frame";
      srvCmd("fill 4 78 2 12 85 10 minecraft:deepslate_tiles");
      srvCmd("fill 5 79 3 11 84 9 minecraft:air");
      srvCmd("fill 5 78 3 11 78 9 minecraft:gray_wool");
      srvCmd("fill 6 79 4 10 83 4 minecraft:reinforced_deepslate");
      srvCmd("fill 7 80 4 9 82 4 minecraft:air");
      srvCmd("setblock 6 79 5 minecraft:sculk_catalyst");
      srvCmd("setblock 10 79 5 minecraft:sculk_shrieker[can_summon=true]");
      srvCmd("setblock 8 78 5 minecraft:soul_soil");
      srvCmd("setblock 8 79 5 minecraft:soul_fire");
      srvCmd("setblock 7 79 6 minecraft:white_candle[candles=4,lit=true]");
      srvCmd("setblock 9 79 6 minecraft:blue_ice");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 -6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing ancient_city_portal_frame...");
      await ctrlB.send(`CAPTURE\tancient_city_portal_frame\t${path.join(gpuDir, "ancient_city_portal_frame")}\t${path.join(stateDir, "ancient_city_portal_frame.jsonl")}`);
      markScene("ancient_city_portal_frame");

      // 4h10f. Mossy Monster Spawner Dungeon (spinning spawner cage + cobwebs + iron bars + chest)
      proxy.currentScene = "spawner_and_dungeon_mossy";
      srvCmd("fill 4 78 2 12 84 10 minecraft:mossy_cobblestone");
      srvCmd("fill 5 79 3 11 83 9 minecraft:air");
      srvCmd("fill 5 78 3 11 78 9 minecraft:cobblestone");
      srvCmd("setblock 8 79 5 minecraft:spawner{SpawnData:{entity:{id:\"minecraft:skeleton\"}}}");
      srvCmd("setblock 6 79 5 minecraft:chest[facing=south]");
      srvCmd("setblock 10 79 5 minecraft:chest[facing=south]");
      srvCmd("setblock 6 82 4 minecraft:cobweb");
      srvCmd("setblock 10 82 4 minecraft:cobweb");
      srvCmd("setblock 7 79 4 minecraft:iron_bars");
      srvCmd("setblock 9 79 4 minecraft:iron_bars");
      srvCmd("setblock 7 79 6 minecraft:torch");
      srvCmd("setblock 9 79 6 minecraft:redstone_torch");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing spawner_and_dungeon_mossy...");
      await ctrlB.send(`CAPTURE\tspawner_and_dungeon_mossy\t${path.join(gpuDir, "spawner_and_dungeon_mossy")}\t${path.join(stateDir, "spawner_and_dungeon_mossy.jsonl")}`);
      markScene("spawner_and_dungeon_mossy");

      // 4h10g. Stained Glass Pane Cathedral, Quartz Pillars & Froglight Emissive Gallery
      proxy.currentScene = "stained_glass_beacon_cathedral";
      srvCmd("fill 4 78 2 12 78 12 minecraft:chiseled_quartz_block");
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("fill 5 79 4 5 83 4 minecraft:quartz_pillar");
      srvCmd("fill 11 79 4 11 83 4 minecraft:quartz_pillar");
      srvCmd("fill 6 79 4 6 82 4 minecraft:red_stained_glass_pane");
      srvCmd("fill 7 79 4 7 82 4 minecraft:orange_stained_glass_pane");
      srvCmd("fill 8 79 4 8 82 4 minecraft:cyan_stained_glass_pane");
      srvCmd("fill 9 79 4 9 82 4 minecraft:magenta_stained_glass_pane");
      srvCmd("fill 10 79 4 10 82 4 minecraft:lime_stained_glass_pane");
      srvCmd("setblock 6 79 6 minecraft:ochre_froglight");
      srvCmd("setblock 8 79 6 minecraft:verdant_froglight");
      srvCmd("setblock 10 79 6 minecraft:pearlescent_froglight");
      srvCmd("setblock 7 79 6 minecraft:sea_lantern");
      srvCmd("setblock 9 79 6 minecraft:shroomlight");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing stained_glass_beacon_cathedral...");
      await ctrlB.send(`CAPTURE\tstained_glass_beacon_cathedral\t${path.join(gpuDir, "stained_glass_beacon_cathedral")}\t${path.join(stateDir, "stained_glass_beacon_cathedral.jsonl")}`);
      markScene("stained_glass_beacon_cathedral");

      // 4h11. Lit Swirling Nether Portal + Item Frames & Armor Stands
      proxy.currentScene = "nether_portal_decor";
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      srvCmd("fill 6 79 4 10 83 4 minecraft:obsidian");
      srvCmd("fill 7 80 4 9 82 4 minecraft:nether_portal[axis=x]");
      srvCmd("setblock 5 79 5 minecraft:enchanting_table");
      srvCmd("setblock 11 79 5 minecraft:end_rod[facing=up]");
      srvCmd("setblock 11 80 5 minecraft:amethyst_cluster[facing=up]");
      srvCmd("summon minecraft:glow_item_frame 6.5 80.5 4.96875 {Facing:3b,Item:{id:\"minecraft:nether_star\",count:1}}");
      srvCmd("summon minecraft:glow_item_frame 10.5 80.5 4.96875 {Facing:3b,Item:{id:\"minecraft:diamond_sword\",count:1}}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 -6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing nether_portal_decor...");
      await ctrlB.send(`CAPTURE\tnether_portal_decor\t${path.join(gpuDir, "nether_portal_decor")}\t${path.join(stateDir, "nether_portal_decor.jsonl")}`);
      markScene("nether_portal_decor");

      // 4h11b. Standing Inside Lit Nether Portal (full-screen swirling purple portal overlay!)
      proxy.currentScene = "nether_portal_standing";
      srvCmd("tp TruthRecorder 8.5 80.0 4.5 180 0");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing nether_portal_standing...");
      await ctrlB.send(`CAPTURE\tnether_portal_standing\t${path.join(gpuDir, "nether_portal_standing")}\t${path.join(stateDir, "nether_portal_standing.jsonl")}`);
      markScene("nether_portal_standing");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fill 4 79 2 12 85 12 minecraft:air");
      await ctrlB.send("WAIT_TICKS\t25");

      // 4i. Eight Real Overworld Biomes (desert, swamp, forest, snowy_taiga, badlands, ocean, cherry_grove, jungle)
      proxy.currentScene = "biomes";
      srvCmd("fill 4 78 4 12 78 12 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 83 12 minecraft:air");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      const targetBiomes = ["desert", "swamp", "forest", "snowy_taiga", "badlands", "ocean"];
      for (const b of targetBiomes) {
        srvCmd(`fillbiome -6 68 -6 22 92 22 minecraft:${b}`);
        await ctrlB.send(`WAIT_BIOME\tminecraft:${b}`, 20_000);
        await ctrlB.send("WAIT_TICKS\t12");
        const scName = `biome_${b}`;
        console.log(`[capture]  -> capturing ${scName}...`);
        await ctrlB.send(`CAPTURE\t${scName}\t${path.join(gpuDir, scName)}\t${path.join(stateDir, `${scName}.jsonl`)}`);
        markScene(scName);
      }

      // 4i2. New 1.21.1 Biomes with real biome flora: Cherry Grove & Jungle
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:cherry_grove");
      await ctrlB.send("WAIT_BIOME\tminecraft:cherry_grove", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 79 12 6 82 12 minecraft:cherry_log");
      srvCmd("fill 5 81 11 7 83 13 minecraft:cherry_leaves[persistent=true]");
      srvCmd("fill 10 79 12 10 82 12 minecraft:cherry_log");
      srvCmd("fill 9 81 11 11 83 13 minecraft:cherry_leaves[persistent=true]");
      srvCmd("setblock 7 79 11 minecraft:pink_petals[flower_amount=4]");
      srvCmd("setblock 9 79 11 minecraft:pink_petals[flower_amount=4]");
      srvCmd("fill 7 78 11 9 78 12 minecraft:water");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_cherry_grove...");
      await ctrlB.send(`CAPTURE\tbiome_cherry_grove\t${path.join(gpuDir, "biome_cherry_grove")}\t${path.join(stateDir, "biome_cherry_grove.jsonl")}`);
      markScene("biome_cherry_grove");

      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:jungle");
      await ctrlB.send("WAIT_BIOME\tminecraft:jungle", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 79 12 6 83 12 minecraft:jungle_log");
      srvCmd("fill 5 82 11 7 84 13 minecraft:jungle_leaves[persistent=true]");
      srvCmd("fill 10 79 12 10 83 12 minecraft:jungle_log");
      srvCmd("fill 9 82 11 11 84 13 minecraft:jungle_leaves[persistent=true]");
      srvCmd("fill 8 79 12 8 83 12 minecraft:bamboo");
      srvCmd("fill 7 78 11 9 78 12 minecraft:water");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_jungle...");
      await ctrlB.send(`CAPTURE\tbiome_jungle\t${path.join(gpuDir, "biome_jungle")}\t${path.join(stateDir, "biome_jungle.jsonl")}`);
      markScene("biome_jungle");

      // 4i3. Mangrove Swamp, Mushroom Fields, Lush Caves, Dripstone Caves & Warden Deep Dark Close-up
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:mangrove_swamp");
      await ctrlB.send("WAIT_BIOME\tminecraft:mangrove_swamp", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:mud");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 78 10 10 78 13 minecraft:water");
      srvCmd("setblock 7 79 11 minecraft:lily_pad");
      srvCmd("setblock 9 79 11 minecraft:lily_pad");
      srvCmd("setblock 6 79 12 minecraft:mangrove_roots");
      srvCmd("setblock 6 80 12 minecraft:mangrove_log");
      srvCmd("fill 5 81 11 7 82 13 minecraft:mangrove_leaves[persistent=true]");
      srvCmd("setblock 10 79 12 minecraft:muddy_mangrove_roots");
      srvCmd("setblock 10 80 12 minecraft:ochre_froglight");
      srvCmd("setblock 8 79 13 minecraft:verdant_froglight");
      srvCmd("summon minecraft:frog 8.5 79.0 10.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_mangrove_swamp...");
      await ctrlB.send(`CAPTURE\tbiome_mangrove_swamp\t${path.join(gpuDir, "biome_mangrove_swamp")}\t${path.join(stateDir, "biome_mangrove_swamp.jsonl")}`);
      markScene("biome_mangrove_swamp");
      srvCmd("kill @e[type=!minecraft:player]");

      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:mushroom_fields");
      await ctrlB.send("WAIT_BIOME\tminecraft:mushroom_fields", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:mycelium");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 79 12 6 81 12 minecraft:mushroom_stem");
      srvCmd("fill 5 82 11 7 82 13 minecraft:red_mushroom_block");
      srvCmd("fill 10 79 12 10 81 12 minecraft:mushroom_stem");
      srvCmd("fill 9 82 11 11 82 13 minecraft:brown_mushroom_block");
      srvCmd("setblock 8 79 11 minecraft:red_mushroom");
      srvCmd("summon minecraft:mooshroom 8.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_mushroom_fields...");
      await ctrlB.send(`CAPTURE\tbiome_mushroom_fields\t${path.join(gpuDir, "biome_mushroom_fields")}\t${path.join(stateDir, "biome_mushroom_fields.jsonl")}`);
      markScene("biome_mushroom_fields");
      srvCmd("kill @e[type=!minecraft:player]");

      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:lush_caves");
      await ctrlB.send("WAIT_BIOME\tminecraft:lush_caves", 20_000);
      srvCmd("fill 4 78 4 12 84 14 minecraft:stone");
      srvCmd("fill 5 79 5 11 83 13 minecraft:air");
      srvCmd("fill 5 78 5 11 78 13 minecraft:moss_block");
      srvCmd("fill 6 78 10 10 78 12 minecraft:water");
      srvCmd("setblock 7 83 11 minecraft:spore_blossom");
      srvCmd("setblock 6 82 12 minecraft:cave_vines[berries=true]");
      srvCmd("setblock 10 82 12 minecraft:cave_vines[berries=true]");
      srvCmd("setblock 6 79 11 minecraft:flowering_azalea");
      srvCmd("setblock 10 79 11 minecraft:big_dripleaf");
      srvCmd("summon minecraft:axolotl 8.5 79.0 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_lush_caves...");
      await ctrlB.send(`CAPTURE\tbiome_lush_caves\t${path.join(gpuDir, "biome_lush_caves")}\t${path.join(stateDir, "biome_lush_caves.jsonl")}`);
      markScene("biome_lush_caves");
      srvCmd("kill @e[type=!minecraft:player]");

      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:dripstone_caves");
      await ctrlB.send("WAIT_BIOME\tminecraft:dripstone_caves", 20_000);
      srvCmd("fill 5 78 5 11 78 13 minecraft:dripstone_block");
      srvCmd("fill 5 79 5 11 83 13 minecraft:air");
      srvCmd("fill 5 84 5 11 84 13 minecraft:dripstone_block");
      srvCmd("setblock 6 83 12 minecraft:pointed_dripstone[vertical_direction=down,thickness=base]");
      srvCmd("setblock 6 82 12 minecraft:pointed_dripstone[vertical_direction=down,thickness=tip]");
      srvCmd("setblock 10 79 12 minecraft:pointed_dripstone[vertical_direction=up,thickness=base]");
      srvCmd("setblock 10 80 12 minecraft:pointed_dripstone[vertical_direction=up,thickness=tip]");
      srvCmd("setblock 8 79 12 minecraft:amethyst_block");
      srvCmd("setblock 8 80 12 minecraft:amethyst_cluster[facing=up]");
      srvCmd("setblock 7 79 11 minecraft:torch");
      srvCmd("setblock 9 79 11 minecraft:copper_ore");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_dripstone_caves...");
      await ctrlB.send(`CAPTURE\tbiome_dripstone_caves\t${path.join(gpuDir, "biome_dripstone_caves")}\t${path.join(stateDir, "biome_dripstone_caves.jsonl")}`);
      markScene("biome_dripstone_caves");

      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:deep_dark");
      await ctrlB.send("WAIT_BIOME\tminecraft:deep_dark", 20_000);
      srvCmd("fill 4 78 4 12 84 14 minecraft:deepslate_bricks");
      srvCmd("fill 5 79 5 11 83 13 minecraft:air");
      srvCmd("fill 5 78 5 11 78 13 minecraft:sculk");
      srvCmd("setblock 6 79 11 minecraft:sculk_sensor");
      srvCmd("setblock 10 79 11 minecraft:sculk_shrieker");
      srvCmd("setblock 8 79 12 minecraft:sculk_catalyst");
      srvCmd("setblock 6 82 10 minecraft:soul_lantern[hanging=true]");
      srvCmd("setblock 10 82 10 minecraft:soul_lantern[hanging=true]");
      srvCmd("summon minecraft:warden 8.5 79.0 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing warden_deep_dark_closeup...");
      await ctrlB.send(`CAPTURE\twarden_deep_dark_closeup\t${path.join(gpuDir, "warden_deep_dark_closeup")}\t${path.join(stateDir, "warden_deep_dark_closeup.jsonl")}`);
      markScene("warden_deep_dark_closeup");
      srvCmd("kill @e[type=!minecraft:player]");

      // 4i4. Enclosed Cave Lava + Soul Torch Mixed Blocklight (zero skylight) + 6 Additional Overworld Biomes
      proxy.currentScene = "cave_lava_glow_lighting";
      srvCmd("fill 4 78 4 12 84 14 minecraft:deepslate");
      srvCmd("fill 5 79 5 11 83 13 minecraft:air");
      srvCmd("fill 6 78 10 8 78 12 minecraft:lava");
      srvCmd("setblock 9 78 11 minecraft:magma_block");
      srvCmd("setblock 10 79 11 minecraft:soul_torch");
      srvCmd("setblock 6 79 12 minecraft:redstone_ore[lit=true]");
      srvCmd("setblock 10 79 12 minecraft:amethyst_cluster[facing=up]");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing cave_lava_glow_lighting...");
      await ctrlB.send(`CAPTURE\tcave_lava_glow_lighting\t${path.join(gpuDir, "cave_lava_glow_lighting")}\t${path.join(stateDir, "cave_lava_glow_lighting.jsonl")}`);
      markScene("cave_lava_glow_lighting");

      for (const [scName, biomeId, floorBlk, logBlk, leafBlk, accentBlk] of [
        ["biome_savanna", "savanna", "grass_block", "acacia_log", "acacia_leaves[persistent=true]", "terracotta"],
        ["biome_meadow", "meadow", "grass_block", "oak_log", "oak_leaves[persistent=true]", "cornflower"],
        ["biome_dark_forest", "dark_forest", "grass_block", "dark_oak_log", "dark_oak_leaves[persistent=true]", "red_mushroom_block"],
        ["biome_ice_spikes", "ice_spikes", "snow_block", "packed_ice", "blue_ice", "packed_ice"],
        ["biome_bamboo_jungle", "bamboo_jungle", "podzol", "bamboo_block", "jungle_leaves[persistent=true]", "bamboo"],
        ["biome_stony_peaks", "stony_peaks", "stone", "calcite", "diorite", "emerald_ore"],
        ["biome_flower_forest", "flower_forest", "grass_block", "birch_log", "birch_leaves[persistent=true]", "allium"],
        ["biome_birch_forest", "birch_forest", "grass_block", "birch_log", "birch_leaves[persistent=true]", "lily_of_the_valley"],
        ["biome_taiga", "taiga", "podzol", "spruce_log", "spruce_leaves[persistent=true]", "sweet_berry_bush[age=3]"],
        ["biome_windswept_hills", "windswept_hills", "gravel", "spruce_log", "spruce_leaves[persistent=true]", "emerald_ore"],
        ["biome_beach_shipwreck", "beach", "sand", "oak_planks", "oak_stairs[facing=south]", "chest[facing=north]"],
        ["biome_frozen_ocean", "frozen_ocean", "snow_block", "blue_ice", "packed_ice", "sea_lantern"],
        ["biome_old_growth_pine_taiga", "old_growth_pine_taiga", "podzol", "spruce_log", "spruce_leaves[persistent=true]", "mossy_cobblestone"],
        ["biome_eroded_badlands", "eroded_badlands", "red_sand", "terracotta", "orange_terracotta", "yellow_terracotta"],
        ["biome_jagged_peaks", "jagged_peaks", "snow_block", "stone", "packed_ice", "emerald_ore"],
        ["biome_sunflower_plains", "sunflower_plains", "grass_block", "oak_log", "oak_leaves[persistent=true]", "bee_nest[honey_level=5]"],
        ["biome_river_lilypads", "river", "clay", "oak_log", "oak_leaves[persistent=true]", "prismarine"],
      ] as const) {
        srvCmd(`fillbiome -6 68 -6 22 92 22 minecraft:${biomeId}`);
        await ctrlB.send(`WAIT_BIOME\tminecraft:${biomeId}`, 20_000);
        srvCmd("fill 4 77 4 12 77 14 minecraft:stone");
        srvCmd(`fill 4 78 4 12 78 14 minecraft:${floorBlk}`);
        srvCmd("fill 4 79 4 12 85 14 minecraft:air");
        srvCmd(`fill 6 79 12 6 82 12 minecraft:${logBlk}`);
        srvCmd(`fill 5 81 11 7 83 13 minecraft:${leafBlk}`);
        srvCmd(`fill 10 79 12 10 82 12 minecraft:${logBlk}`);
        srvCmd(`fill 9 81 11 11 83 13 minecraft:${leafBlk}`);
        srvCmd(`setblock 8 79 11 minecraft:${accentBlk}`);
        srvCmd("fill 7 78 11 9 78 12 minecraft:water");
        srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -8");
        await ctrlB.send("WAIT_TICKS\t12");
        console.log(`[capture]  -> capturing ${scName}...`);
        await ctrlB.send(`CAPTURE\t${scName}\t${path.join(gpuDir, scName)}\t${path.join(stateDir, `${scName}.jsonl`)}`);
        markScene(scName);
      }

      // Restore clean plains biome & platform (full vertical range through y=120 so flat-world y=100 scenes are pure plains)
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fillbiome -6 64 -6 22 92 22 minecraft:plains");
      srvCmd("fillbiome -6 93 -6 22 120 22 minecraft:plains");
      await ctrlB.send("WAIT_BIOME\tminecraft:plains", 20_000);
      await ctrlB.send("WAIT_TICKS\t10");

      // 5. Overworld Sunset, Dawn, Midnight & Night Torchlight Lighting Scenes (clear weather!)
      proxy.currentScene = "overworld_sunset";
      srvCmd("time set 12700");
      await ctrlB.send("WAIT_TIME\t12700");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 90 -12");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing overworld_sunset...");
      await ctrlB.send(`CAPTURE\toverworld_sunset\t${path.join(gpuDir, "overworld_sunset")}\t${path.join(stateDir, "overworld_sunset.jsonl")}`);
      markScene("overworld_sunset");

      // 5a2. Sunset Over Ocean Horizon (golden-orange sunset reflection over water + spruce boat)
      proxy.currentScene = "sunset_ocean_horizon";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:ocean");
      await ctrlB.send("WAIT_BIOME\tminecraft:ocean", 20_000);
      srvCmd("fill 0 78 2 10 78 14 minecraft:water");
      srvCmd("setblock 8 78 8 minecraft:oak_planks");
      srvCmd("summon minecraft:boat 4.5 78.6 8.5 {Type:\"spruce\"}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 90 -8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing sunset_ocean_horizon...");
      await ctrlB.send(`CAPTURE\tsunset_ocean_horizon\t${path.join(gpuDir, "sunset_ocean_horizon")}\t${path.join(stateDir, "sunset_ocean_horizon.jsonl")}`);
      markScene("sunset_ocean_horizon");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:plains");
      await ctrlB.send("WAIT_BIOME\tminecraft:plains", 20_000);
      srvCmd("fill 0 78 2 12 78 14 minecraft:grass_block");

      proxy.currentScene = "overworld_dawn";
      srvCmd("time set 23200");
      await ctrlB.send("WAIT_TIME\t23200");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 -90 -12");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing overworld_dawn...");
      await ctrlB.send(`CAPTURE\toverworld_dawn\t${path.join(gpuDir, "overworld_dawn")}\t${path.join(stateDir, "overworld_dawn.jsonl")}`);
      markScene("overworld_dawn");

      proxy.currentScene = "overworld_night";
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -25");
      for (const t of [0, 1000, 6000, 12000, 13000, 18000, 22000, 23000, 24000, 72000, 168000]) {
        srvCmd(`time set ${t}`);
        await ctrlB.send(`WAIT_TIME\t${t}`);
        await ctrlB.send("WAIT_TICKS\t3");
        await ctrlB.send(`SAMPLE_STATE\ttime_${t}\t${path.join(stateDir, "celestial_cycle.jsonl")}`);
      }
      srvCmd("time set 18000");
      await ctrlB.send("WAIT_TIME\t18000");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing overworld_night...");
      await ctrlB.send(`CAPTURE\toverworld_night\t${path.join(gpuDir, "overworld_night")}\t${path.join(stateDir, "overworld_night.jsonl")}`);
      markScene("overworld_night");

      // 5b. Night Torchlight Courtyard (warm block light mixing with cold midnight sky light)
      proxy.currentScene = "night_torchlight";
      srvCmd("fill 4 78 2 12 78 10 minecraft:stone_bricks");
      srvCmd("fill 4 79 2 12 83 10 minecraft:air");
      srvCmd("setblock 6 79 5 minecraft:torch");
      srvCmd("setblock 8 79 5 minecraft:campfire[lit=true]");
      srvCmd("setblock 10 79 5 minecraft:lantern");
      srvCmd("setblock 7 79 4 minecraft:jack_o_lantern");
      srvCmd("setblock 9 79 4 minecraft:soul_lantern");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 12");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing night_torchlight...");
      await ctrlB.send(`CAPTURE\tnight_torchlight\t${path.join(gpuDir, "night_torchlight")}\t${path.join(stateDir, "night_torchlight.jsonl")}`);
      markScene("night_torchlight");

      // 5c. Midnight Full Moon & Starfield Zenith (looking up at moon + stars + lantern silhouette)
      proxy.currentScene = "overworld_midnight_full_moon";
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -62");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing overworld_midnight_full_moon...");
      await ctrlB.send(`CAPTURE\toverworld_midnight_full_moon\t${path.join(gpuDir, "overworld_midnight_full_moon")}\t${path.join(stateDir, "overworld_midnight_full_moon.jsonl")}`);
      markScene("overworld_midnight_full_moon");

      // 5d. Snowy Night Village & Campfire Glow (snow layers, spruce cabin, lantern, snowy villager, snow golem)
      proxy.currentScene = "snowy_village_and_campfire_night";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:snowy_plains");
      await ctrlB.send("WAIT_BIOME\tminecraft:snowy_plains", 20_000);
      srvCmd("fill 4 78 2 12 78 10 minecraft:snow_block");
      srvCmd("fill 4 79 2 12 83 10 minecraft:air");
      srvCmd("setblock 5 79 5 minecraft:snow[layers=3]");
      srvCmd("setblock 6 79 5 minecraft:snow[layers=6]");
      srvCmd("fill 7 79 4 9 81 4 minecraft:spruce_planks");
      srvCmd("setblock 8 80 4 minecraft:glass_pane");
      srvCmd("setblock 8 79 5 minecraft:campfire[lit=true]");
      srvCmd("setblock 10 79 5 minecraft:jack_o_lantern[facing=south]");
      srvCmd("setblock 11 79 5 minecraft:lantern");
      srvCmd("summon minecraft:villager 6.5 79.0 6.0 {NoAI:1b,Invulnerable:1b,Silent:1b,VillagerData:{profession:\"minecraft:armorer\",level:1,type:\"minecraft:snow\"}}");
      srvCmd("summon minecraft:snow_golem 10.5 79.0 6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing snowy_village_and_campfire_night...");
      await ctrlB.send(`CAPTURE\tsnowy_village_and_campfire_night\t${path.join(gpuDir, "snowy_village_and_campfire_night")}\t${path.join(stateDir, "snowy_village_and_campfire_night.jsonl")}`);
      markScene("snowy_village_and_campfire_night");
      srvCmd("kill @e[type=!minecraft:player]");

      // 5e. Midnight Undead & Charged Creeper Mob Showcase (drowned w/ trident, husk, stray, charged creeper, cave_spider, silverfish, endermite)
      proxy.currentScene = "overworld_night_undead_mobs";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:plains");
      await ctrlB.send("WAIT_BIOME\tminecraft:plains", 20_000);
      srvCmd("fill 4 78 2 12 78 10 minecraft:stone_bricks");
      srvCmd("fill 4 79 2 12 83 10 minecraft:air");
      srvCmd("setblock 5 79 6 minecraft:torch");
      srvCmd("setblock 11 79 6 minecraft:torch");
      srvCmd("summon minecraft:creeper 8.5 79.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b,powered:1b}");
      srvCmd("summon minecraft:drowned 6.5 79.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b,HandItems:[{id:\"minecraft:trident\",count:1},{}]}");
      srvCmd("summon minecraft:husk 10.5 79.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:stray 7.5 79.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b,HandItems:[{id:\"minecraft:bow\",count:1},{}]}");
      srvCmd("summon minecraft:zombie_villager 9.5 79.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:cave_spider 6.0 79.0 6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:silverfish 8.0 79.0 6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:endermite 9.0 79.0 6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 180 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing overworld_night_undead_mobs...");
      await ctrlB.send(`CAPTURE\toverworld_night_undead_mobs\t${path.join(gpuDir, "overworld_night_undead_mobs")}\t${path.join(stateDir, "overworld_night_undead_mobs.jsonl")}`);
      markScene("overworld_night_undead_mobs");
      srvCmd("kill @e[type=!minecraft:player]");

      srvCmd("fill 4 79 2 12 83 10 minecraft:air");
      srvCmd("fill 4 78 2 12 78 10 minecraft:grass_block");

      srvCmd("time set 6000");
      await ctrlB.send("WAIT_TIME\t6000");

      // 6. Combat, Live Mobs, Physics (Walk, Sprint, Fall + Fall Damage, Swim, Armor, XP) — clear noon!
      proxy.currentScene = "combat_physics";
      srvCmd("fill -10 99 -20 10 99 10 minecraft:grass_block");
      srvCmd("fill -10 100 -20 10 118 10 minecraft:air");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 5");
      const mobs: [string, number, number][] = [
        ["cow", 0.5, -3.0],
        ["zombie", -2.5, -4.0],
        ["skeleton", 2.5, -4.0],
        ["creeper", -4.0, -5.0],
        ["enderman", 4.0, -5.0],
        ["chicken", -1.5, -5.5],
        ["pig", 1.5, -5.5],
        ["sheep", 0.0, -6.5],
        ["iron_golem", -3.5, -7.5],
        ["horse", 3.5, -7.5],
        ["spider", -1.0, -8.0],
        ["villager", 1.5, -8.0],
      ];
      for (const [m, mx, mz] of mobs) {
        srvCmd(`summon minecraft:${m} ${mx} 100.0 ${mz} {NoAI:1b,Invulnerable:1b,Silent:1b}`);
      }
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing combat_mobs...");
      await ctrlB.send(`CAPTURE\tcombat_mobs\t${path.join(gpuDir, "combat_mobs")}\t${path.join(stateDir, "combat_mobs.jsonl")}`);
      markScene("combat_mobs");

      // Clear mobs for clean aquatic + non-living entity showcase
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t5");

      // 6a0. Aquatic Mobs & Non-Living Entities (boat, minecart, armored armor_stand, tnt + glass aquarium)
      proxy.currentScene = "aquatic_nonliving_entities";
      srvCmd("fill -5 100 -8 5 103 -5 minecraft:glass");
      srvCmd("fill -4 100 -7 4 102 -6 minecraft:water");
      srvCmd("setblock -2 100 -3 minecraft:rail[shape=east_west]");
      srvCmd("summon minecraft:minecart -1.5 100.1 -2.5");
      srvCmd("summon minecraft:boat 2.5 100.0 -2.5 {Type:\"oak\"}");
      srvCmd("summon minecraft:armor_stand 0.5 100.0 -3.0 {ShowArms:1b,ArmorItems:[{id:\"minecraft:diamond_boots\",count:1},{id:\"minecraft:diamond_leggings\",count:1},{id:\"minecraft:diamond_chestplate\",count:1},{id:\"minecraft:diamond_helmet\",count:1}]}");
      srvCmd("summon minecraft:dolphin -2.5 101.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:turtle 0.0 101.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:axolotl 2.5 101.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:guardian 0.5 101.5 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 8");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing aquatic_nonliving_entities...");
      await ctrlB.send(`CAPTURE\taquatic_nonliving_entities\t${path.join(gpuDir, "aquatic_nonliving_entities")}\t${path.join(stateDir, "aquatic_nonliving_entities.jsonl")}`);
      markScene("aquatic_nonliving_entities");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fill -5 100 -8 5 104 -2 minecraft:air");
      await ctrlB.send("WAIT_TICKS\t5");

      // 6a0c. Pillager Raid & Illager Mobs Close-Up (BEFORE Wither so daylight sky is 100% clean!)
      proxy.currentScene = "villager_pillager_raid";
      srvCmd("summon minecraft:ravager 0.5 100.0 -5.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:pillager -2.5 100.0 -3.5 {NoAI:1b,Invulnerable:1b,Silent:1b,HandItems:[{id:\"minecraft:crossbow\",count:1},{}]}");
      srvCmd("summon minecraft:vindicator 2.5 100.0 -3.5 {NoAI:1b,Invulnerable:1b,Silent:1b,HandItems:[{id:\"minecraft:iron_axe\",count:1},{}]}");
      srvCmd("summon minecraft:evoker -1.5 100.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:witch 2.0 100.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:allay 0.5 102.0 -3.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing villager_pillager_raid...");
      await ctrlB.send(`CAPTURE\tvillager_pillager_raid\t${path.join(gpuDir, "villager_pillager_raid")}\t${path.join(stateDir, "villager_pillager_raid.jsonl")}`);
      markScene("villager_pillager_raid");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t5");

      // 6a0d. Modern 1.20/1.21 Passive Mobs (sniffer, camel, armadillo, goat, panda, fox, bee)
      proxy.currentScene = "sniffer_camel_armadillo_1_21";
      srvCmd("summon minecraft:sniffer -2.0 100.0 -4.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:camel 2.5 100.0 -4.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:armadillo 0.5 100.0 -2.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:panda -3.5 100.0 -6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:goat 3.5 100.0 -6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:fox -0.5 100.0 -3.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:bee 0.5 101.5 -2.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing sniffer_camel_armadillo_1_21...");
      await ctrlB.send(`CAPTURE\tsniffer_camel_armadillo_1_21\t${path.join(gpuDir, "sniffer_camel_armadillo_1_21")}\t${path.join(stateDir, "sniffer_camel_armadillo_1_21.jsonl")}`);
      markScene("sniffer_camel_armadillo_1_21");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t5");

      // 6a0e. Translucent Slime, Phantom, Snow Golem & Pets Close-Up
      proxy.currentScene = "slime_phantom_closeup";
      srvCmd("summon minecraft:slime 0.5 100.0 -4.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Size:3}");
      srvCmd("summon minecraft:phantom 0.5 102.5 -4.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Size:2}");
      srvCmd("summon minecraft:snow_golem -2.5 100.0 -3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:wolf 2.5 100.0 -3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:cat -1.5 100.0 -2.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:llama 3.5 100.0 -5.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing slime_phantom_closeup...");
      await ctrlB.send(`CAPTURE\tslime_phantom_closeup\t${path.join(gpuDir, "slime_phantom_closeup")}\t${path.join(stateDir, "slime_phantom_closeup.jsonl")}`);
      markScene("slime_phantom_closeup");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t5");

      // 6a0f. Enchanted Armor Stands, Elytra, Banners & Paintings Gallery
      proxy.currentScene = "enchanted_armor_banners";
      srvCmd("fill -4 100 -5 4 103 -5 minecraft:polished_deepslate");
      srvCmd("setblock -3 101 -4 minecraft:blue_wall_banner[facing=south]");
      srvCmd("setblock -1 101 -4 minecraft:yellow_wall_banner[facing=south]");
      srvCmd("setblock 1 101 -4 minecraft:lime_wall_banner[facing=south]");
      srvCmd("setblock 3 101 -4 minecraft:purple_wall_banner[facing=south]");
      srvCmd("summon minecraft:armor_stand -2.0 100.0 -3.0 {ShowArms:1b,ArmorItems:[{id:\"minecraft:netherite_boots\",count:1},{id:\"minecraft:netherite_leggings\",count:1},{id:\"minecraft:netherite_chestplate\",count:1},{id:\"minecraft:netherite_helmet\",count:1}],HandItems:[{id:\"minecraft:trident\",count:1},{id:\"minecraft:shield\",count:1}]}");
      srvCmd("summon minecraft:armor_stand 0.5 100.0 -3.0 {ShowArms:1b,ArmorItems:[{id:\"minecraft:golden_boots\",count:1},{id:\"minecraft:golden_leggings\",count:1},{id:\"minecraft:elytra\",count:1},{id:\"minecraft:turtle_helmet\",count:1}],HandItems:[{id:\"minecraft:mace\",count:1},{id:\"minecraft:totem_of_undying\",count:1}]}");
      srvCmd("summon minecraft:armor_stand 3.0 100.0 -3.0 {ShowArms:1b,ArmorItems:[{id:\"minecraft:iron_boots\",count:1},{id:\"minecraft:iron_leggings\",count:1},{id:\"minecraft:iron_chestplate\",count:1},{id:\"minecraft:carved_pumpkin\",count:1}]}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing enchanted_armor_banners...");
      await ctrlB.send(`CAPTURE\tenchanted_armor_banners\t${path.join(gpuDir, "enchanted_armor_banners")}\t${path.join(stateDir, "enchanted_armor_banners.jsonl")}`);
      markScene("enchanted_armor_banners");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fill -4 100 -5 4 104 -3 minecraft:air");
      await ctrlB.send("WAIT_TICKS\t5");

      // 6a0g. First-Person Held Diamond Sword + Offhand Shield + Survival Hearts/Armor/XP HUD
      proxy.currentScene = "held_sword_and_shield";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:diamond_sword 1");
      srvCmd("item replace entity TruthRecorder weapon.offhand with minecraft:shield 1");
      srvCmd("item replace entity TruthRecorder armor.head with minecraft:diamond_helmet 1");
      srvCmd("item replace entity TruthRecorder armor.chest with minecraft:diamond_chestplate 1");
      srvCmd("item replace entity TruthRecorder armor.legs with minecraft:diamond_leggings 1");
      srvCmd("item replace entity TruthRecorder armor.feet with minecraft:diamond_boots 1");
      srvCmd("xp set TruthRecorder 27 levels");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 4");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing held_sword_and_shield...");
      await ctrlB.send(`CAPTURE\theld_sword_and_shield\t${path.join(gpuDir, "held_sword_and_shield")}\t${path.join(stateDir, "held_sword_and_shield.jsonl")}`);
      markScene("held_sword_and_shield");

      // 6a0h. Survival HUD with Absorption + Poison Hearts, Status Effect Icons, Offhand Totem & Mainhand Golden Apple
      proxy.currentScene = "hud_poison_wither_absorption";
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:enchanted_golden_apple 4");
      srvCmd("item replace entity TruthRecorder weapon.offhand with minecraft:totem_of_undying 1");
      srvCmd("effect give TruthRecorder minecraft:absorption 60 1 false");
      srvCmd("effect give TruthRecorder minecraft:poison 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:speed 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:regeneration 60 0 false");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing hud_poison_wither_absorption...");
      await ctrlB.send(`CAPTURE\thud_poison_wither_absorption\t${path.join(gpuDir, "hud_poison_wither_absorption")}\t${path.join(stateDir, "hud_poison_wither_absorption.jsonl")}`);
      markScene("hud_poison_wither_absorption");
      srvCmd("effect clear TruthRecorder");
      srvCmd("effect give TruthRecorder minecraft:instant_health 1 10 true");
      srvCmd("clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t6");

      // 6a0i. Overworld Horses, Mounts & Wandering Trader
      proxy.currentScene = "overworld_horses_and_mounts";
      srvCmd("summon minecraft:horse -2.5 100.0 -4.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Tame:1b,SaddleItem:{id:\"minecraft:saddle\",count:1},body_armor_item:{id:\"minecraft:diamond_horse_armor\",count:1}}");
      srvCmd("summon minecraft:skeleton_horse 0.5 100.0 -4.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:zombie_horse 3.0 100.0 -4.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:donkey -1.5 100.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b,ChestedHorse:1b}");
      srvCmd("summon minecraft:wandering_trader 1.5 100.0 -6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:trader_llama 3.5 100.0 -6.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing overworld_horses_and_mounts...");
      await ctrlB.send(`CAPTURE\toverworld_horses_and_mounts\t${path.join(gpuDir, "overworld_horses_and_mounts")}\t${path.join(stateDir, "overworld_horses_and_mounts.jsonl")}`);
      markScene("overworld_horses_and_mounts");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t4");

      // 6a0j. Woodland Mansion & Forest Critters (vex, parrot, ocelot, rabbit, bat, evoker)
      proxy.currentScene = "overworld_woodland_mansion_mobs";
      srvCmd("summon minecraft:vex -1.0 101.5 -3.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:vex 2.0 101.5 -3.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:parrot -2.0 100.0 -3.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Variant:0}");
      srvCmd("summon minecraft:ocelot 0.5 100.0 -3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:rabbit 2.5 100.0 -3.0 {NoAI:1b,Invulnerable:1b,Silent:1b,RabbitType:2}");
      srvCmd("summon minecraft:bat 0.5 102.2 -3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:polar_bear 0.5 100.0 -6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing overworld_woodland_mansion_mobs...");
      await ctrlB.send(`CAPTURE\toverworld_woodland_mansion_mobs\t${path.join(gpuDir, "overworld_woodland_mansion_mobs")}\t${path.join(stateDir, "overworld_woodland_mansion_mobs.jsonl")}`);
      markScene("overworld_woodland_mansion_mobs");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t4");

      // 6a0k. Boats, Bamboo Raft, Chest Boat, Minecarts, Paintings & 1.21 Display Entities
      proxy.currentScene = "entities_boats_rafts_displays";
      srvCmd("fill -3 100 -5 3 103 -5 minecraft:oak_planks");
      srvCmd("summon minecraft:painting 0.5 101.5 -4.0 {facing:3b,variant:\"minecraft:kebab\"}");
      srvCmd("summon minecraft:boat -2.5 100.0 -3.0 {Type:\"bamboo\"}");
      srvCmd("summon minecraft:chest_boat 0.5 100.0 -3.0 {Type:\"cherry\"}");
      srvCmd("setblock 3 100 -3 minecraft:rail[shape=east_west]");
      srvCmd("summon minecraft:tnt_minecart 3.5 100.1 -2.5");
      srvCmd('summon minecraft:text_display 0.5 102.6 -3.5 {text:\'"MC Hyper 1.21.1"\',billboard:"center"}');
      srvCmd('summon minecraft:block_display -1.5 101.5 -3.5 {block_state:{Name:"minecraft:diamond_block"}}');
      srvCmd('summon minecraft:item_display 2.5 101.8 -3.5 {item:{id:"minecraft:netherite_sword",count:1}}');
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing entities_boats_rafts_displays...");
      await ctrlB.send(`CAPTURE\tentities_boats_rafts_displays\t${path.join(gpuDir, "entities_boats_rafts_displays")}\t${path.join(stateDir, "entities_boats_rafts_displays.jsonl")}`);
      markScene("entities_boats_rafts_displays");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fill -3 100 -5 3 104 -2 minecraft:air");
      await ctrlB.send("WAIT_TICKS\t4");

      // 6a0l. Projectiles, Stuck Arrows/Trident, Area Effect Cloud & Experience Orbs
      proxy.currentScene = "entities_projectiles_and_lightning";
      srvCmd("setblock 0 100 -4 minecraft:target");
      srvCmd("setblock 0 101 -4 minecraft:target");
      srvCmd("summon minecraft:arrow 0.5 101.5 -3.4 {NoGravity:1b,inGround:1b}");
      srvCmd("summon minecraft:spectral_arrow 0.2 101.2 -3.4 {NoGravity:1b,inGround:1b}");
      srvCmd("summon minecraft:trident 0.8 101.3 -3.4 {NoGravity:1b,inGround:1b}");
      srvCmd("summon minecraft:area_effect_cloud 0.5 100.1 -3.0 {Radius:2.2f,Duration:600,Color:11141375}");
      srvCmd("summon minecraft:experience_orb -1.5 100.5 -3.0 {Value:50}");
      srvCmd("summon minecraft:experience_orb 2.5 100.5 -3.0 {Value:250}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing entities_projectiles_and_lightning...");
      await ctrlB.send(`CAPTURE\tentities_projectiles_and_lightning\t${path.join(gpuDir, "entities_projectiles_and_lightning")}\t${path.join(stateDir, "entities_projectiles_and_lightning.jsonl")}`);
      markScene("entities_projectiles_and_lightning");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fill -1 100 -4 1 102 -4 minecraft:air");
      await ctrlB.send("WAIT_TICKS\t4");

      // 6a0m. Survival HUD with Wither Black Hearts, Hunger Green Shanks & Low Health
      proxy.currentScene = "nausea_wither_hearts_hud";
      srvCmd("effect give TruthRecorder minecraft:wither 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:hunger 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:hero_of_the_village 60 0 false");
      srvCmd("damage TruthRecorder 8 minecraft:generic");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing nausea_wither_hearts_hud...");
      await ctrlB.send(`CAPTURE\tnausea_wither_hearts_hud\t${path.join(gpuDir, "nausea_wither_hearts_hud")}\t${path.join(stateDir, "nausea_wither_hearts_hud.jsonl")}`);
      markScene("nausea_wither_hearts_hud");
      srvCmd("effect clear TruthRecorder");
      srvCmd("effect give TruthRecorder minecraft:instant_health 1 10 true");
      srvCmd("effect give TruthRecorder minecraft:saturation 1 10 true");
      await ctrlB.send("WAIT_TICKS\t6");

      // 6a0b. Wither Boss Fight (real Wither entity + dark Wither sky + Wither Boss Bar!)
      proxy.currentScene = "boss_wither_fight";
      srvCmd("summon minecraft:wither 0.5 101.0 -6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 -6");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing boss_wither_fight...");
      await ctrlB.send(`CAPTURE\tboss_wither_fight\t${path.join(gpuDir, "boss_wither_fight")}\t${path.join(stateDir, "boss_wither_fight.jsonl")}`);
      markScene("boss_wither_fight");
      srvCmd("kill @e[type=!minecraft:player]");
      await ctrlB.send("WAIT_TICKS\t8");

      // 6a. Real 10-tick Walk on grass
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`RECORD_MOVE\twalk_10\t10\t1\t0\t0\t${path.join(stateDir, "physics_traces.jsonl")}`);

      // 6b. Real 10-tick Sprint on grass
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`RECORD_MOVE\tsprint_10\t10\t1\t1\t0\t${path.join(stateDir, "physics_traces.jsonl")}`);

      // 6c. Real Gravity Fall + Fall Damage (10 blocks drop: y=110 -> y=100)
      srvCmd("effect clear TruthRecorder");
      srvCmd("effect give TruthRecorder minecraft:instant_health 1 10 true");
      await ctrlB.send("WAIT_TICKS\t4");
      srvCmd("tp TruthRecorder 0.5 110.0 0.5 180 0");
      await ctrlB.send("WAIT_TICKS\t1");
      await ctrlB.send(`RECORD_MOVE\tfall_10blk\t22\t0\t0\t0\t${path.join(stateDir, "physics_traces.jsonl")}`);

      // 6d. Real 10-tick Swim (forward + jump in real 5x5x6 water pool)
      srvCmd("fill -2 94 -2 2 100 2 minecraft:stone");
      srvCmd("fill -1 95 -1 1 100 1 minecraft:water");
      srvCmd("tp TruthRecorder 0.5 97.0 0.5 180 0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`RECORD_MOVE\tswim_10\t10\t1\t0\t1\t${path.join(stateDir, "physics_traces.jsonl")}`);

      // 6e. Real Armor Damage Reduction (full diamond armor = 20 armor, 8 toughness; 10 mob_attack damage) + XP levels
      srvCmd("fill -2 94 -2 2 100 2 minecraft:air");
      srvCmd("fill -4 99 -4 4 99 4 minecraft:grass_block");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 0");
      srvCmd("item replace entity TruthRecorder armor.head with minecraft:diamond_helmet");
      srvCmd("item replace entity TruthRecorder armor.chest with minecraft:diamond_chestplate");
      srvCmd("item replace entity TruthRecorder armor.legs with minecraft:diamond_leggings");
      srvCmd("item replace entity TruthRecorder armor.feet with minecraft:diamond_boots");
      srvCmd("effect clear TruthRecorder");
      srvCmd("effect give TruthRecorder minecraft:instant_health 1 10 true");
      await ctrlB.send("WAIT_TICKS\t6");
      srvCmd("damage TruthRecorder 10 minecraft:mob_attack");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`SAMPLE_STATE\tarmor_damage_10\t${path.join(stateDir, "combat_mechanics.jsonl")}`);

      for (const lvl of [0, 5, 15, 16, 30, 31]) {
        srvCmd(`xp set TruthRecorder ${lvl} levels`);
        await ctrlB.send(`WAIT_XP\t${lvl}`);
        await ctrlB.send("WAIT_TICKS\t2");
        await ctrlB.send(`SAMPLE_STATE\txp_level_${lvl}\t${path.join(stateDir, "combat_mechanics.jsonl")}`);
      }

      // 6f. Real Poses (Crouching), Dropped Item Entities, Bow Draw & Eating Food
      proxy.currentScene = "poses_items_use";
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 15");
      srvCmd("clear TruthRecorder");
      srvCmd("summon minecraft:item 0.5 100.5 -2.5 {Item:{id:\"minecraft:diamond_sword\",count:1}}");
      srvCmd("summon minecraft:item 1.5 100.5 -2.5 {Item:{id:\"minecraft:golden_apple\",count:3}}");
      await ctrlB.send("WAIT_TICKS\t8");
      await ctrlB.send("SET_SHIFT\t1");
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing poses_items_use (crouching + dropped items)...");
      await ctrlB.send(`CAPTURE\tposes_items_use\t${path.join(gpuDir, "poses_items_use")}\t${path.join(stateDir, "poses_items_use.jsonl")}`);
      markScene("poses_items_use");
      await ctrlB.send("SET_SHIFT\t0");
      await ctrlB.send("WAIT_TICKS\t4");

      // Bow draw live (hold bow for 10 ticks, sample; hold 10 more ticks, sample)
      srvCmd("give TruthRecorder minecraft:bow 1");
      srvCmd("give TruthRecorder minecraft:arrow 16");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t10");
      await ctrlB.send(`SAMPLE_STATE\tbow_draw_10\t${path.join(stateDir, "item_use.jsonl")}`);
      await ctrlB.send("WAIT_TICKS\t10");
      await ctrlB.send(`SAMPLE_STATE\tbow_draw_20\t${path.join(stateDir, "item_use.jsonl")}`);
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t4");

      // Eating live (induce mild hunger, eat cooked_beef, sample mid-eat + post-eat food/saturation)
      srvCmd("clear TruthRecorder");
      srvCmd("give TruthRecorder minecraft:cooked_beef 4");
      srvCmd("effect give TruthRecorder minecraft:hunger 3 180 true");
      await ctrlB.send("WAIT_TICKS\t70");
      srvCmd("effect clear TruthRecorder");
      await ctrlB.send(`SAMPLE_STATE\teat_before\t${path.join(stateDir, "item_use.jsonl")}`);
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t12");
      await ctrlB.send(`SAMPLE_STATE\teat_mid\t${path.join(stateDir, "item_use.jsonl")}`);
      await ctrlB.send("WAIT_TICKS\t28");
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t4");
      await ctrlB.send(`SAMPLE_STATE\teat_after\t${path.join(stateDir, "item_use.jsonl")}`);

      // 7. Building, Real Block Placement, Multi-Block Tool Breaking & Melee Combat Attack — clear noon!
      proxy.currentScene = "building_breaking";
      await ctrlB.send("SET_SCENE_TAG\tbuilding_breaking");
      srvCmd("tp TruthRecorder 0.5 100.0 0.5 180 20");
      srvCmd("setblock 0 100 -2 minecraft:dirt");
      srvCmd("setblock 1 100 -2 minecraft:stone");
      srvCmd("fill -2 100 -4 2 102 -4 minecraft:oak_planks");
      srvCmd("clear TruthRecorder"); // break dirt by hand
      await ctrlB.send("WAIT_TICKS\t8");
      await ctrlB.send(`RECORD_BREAK\t0\t100\t-2\t8\t${path.join(stateDir, "building_breaking.jsonl")}`);
      console.log("[capture]  -> capturing building_breaking...");
      await ctrlB.send(`CAPTURE\tbuilding_breaking\t${path.join(gpuDir, "building_breaking")}\t${path.join(stateDir, "building_breaking.jsonl")}`);
      markScene("building_breaking");
      await ctrlB.send(`RECORD_BREAK\t0\t100\t-2\t18\t${path.join(stateDir, "building_breaking.jsonl")}`);

      // 7b. Real Block Placement (place cobblestone on top of (0,99,-2) -> (0,100,-2))
      srvCmd("clear TruthRecorder");
      srvCmd("give TruthRecorder minecraft:cobblestone 16");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("USE_BLOCK\t0\t99\t-2");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`SAMPLE_STATE\tblock_placed\t${path.join(stateDir, "gameplay_actions.jsonl")}`);

      // 7c. Multi-Block Tool Breaking (break stone with iron_pickaxe)
      srvCmd("clear TruthRecorder");
      srvCmd("give TruthRecorder minecraft:iron_pickaxe 1");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`RECORD_BREAK\t1\t100\t-2\t12\t${path.join(stateDir, "stone_pickaxe_break.jsonl")}`);

      // 7d. Real Melee Combat Attack (diamond_sword vs live zombie: damage dealt + hurtTime)
      srvCmd("clear TruthRecorder");
      srvCmd("give TruthRecorder minecraft:diamond_sword 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("summon minecraft:zombie 0.5 100.0 -1.5 {NoAI:1b,Silent:1b}");
      await ctrlB.send("WAIT_TICKS\t12");
      await ctrlB.send(`ATTACK_ENTITY\tminecraft:zombie\t${path.join(stateDir, "gameplay_actions.jsonl")}`, 20_000);
      srvCmd("kill @e[type=minecraft:zombie]");
      await ctrlB.send("WAIT_TICKS\t4");

      // 8. Weather Rain
      proxy.currentScene = "weather_rain";
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      srvCmd("time set 6000");
      srvCmd("weather rain 999999");
      await ctrlB.send("WAIT_WEATHER\t0.98\t0.0", 30_000);
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing weather_rain...");
      await ctrlB.send(`CAPTURE\tweather_rain\t${path.join(gpuDir, "weather_rain")}\t${path.join(stateDir, "weather_rain.jsonl")}`);
      markScene("weather_rain");

      // 8b. Weather Snow (snowfall in snowy_taiga biome over snow/spruce terrain, pure rain=1.0 thunder=0.0!)
      proxy.currentScene = "weather_snow";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:snowy_taiga");
      await ctrlB.send("WAIT_BIOME\tminecraft:snowy_taiga", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:snow_block");
      srvCmd("fill 6 79 12 6 82 12 minecraft:spruce_log");
      srvCmd("fill 5 81 11 7 83 13 minecraft:spruce_leaves[persistent=true]");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      await ctrlB.send("WAIT_WEATHER\t0.98\t0.0", 30_000);
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing weather_snow...");
      await ctrlB.send(`CAPTURE\tweather_snow\t${path.join(gpuDir, "weather_snow")}\t${path.join(stateDir, "weather_snow.jsonl")}`);
      markScene("weather_snow");

      // 9. Weather Thunder (restore plains biome + grass platform for clean thunderstorm!)
      proxy.currentScene = "weather_thunder";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:plains");
      await ctrlB.send("WAIT_BIOME\tminecraft:plains", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -10");
      srvCmd("weather thunder 999999");
      await ctrlB.send("WAIT_WEATHER\t0.98\t0.98", 30_000);
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing weather_thunder...");
      await ctrlB.send(`CAPTURE\tweather_thunder\t${path.join(gpuDir, "weather_thunder")}\t${path.join(stateDir, "weather_thunder.jsonl")}`);
      markScene("weather_thunder");

      // Clear weather completely before Wave 4 Overworld scenes & Nether!
      srvCmd("weather clear 999999");
      await ctrlB.send("WAIT_WEATHER_CLEAR", 30_000);
      await ctrlB.send("WAIT_TICKS\t10");

      // 9b. Wave 4 Overworld Expansion (13 diverse real 1.21.1 gameplay scenes: Trial/Sculk/Cherry/Lush/Dripstone/Redstone/Rails/Held/Mobs/Village/Ocean/Glowing)
      srvCmd("time set 6000");
      await ctrlB.send("WAIT_TIME\t6000");
      srvCmd("clear TruthRecorder");

      // 9b1. 1.21 Trial Chamber with Active Spawner, Vault, Heavy Core, Breeze & Bogged
      proxy.currentScene = "trial_chamber_breeze_bogged";
      srvCmd("fill 4 78 4 12 78 14 minecraft:tuff_bricks");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 79 13 11 82 13 minecraft:chiseled_tuff_bricks");
      srvCmd("setblock 6 80 13 minecraft:copper_grate");
      srvCmd("setblock 10 80 13 minecraft:copper_grate");
      srvCmd("setblock 8 81 13 minecraft:copper_bulb[lit=true]");
      srvCmd("setblock 6 79 11 minecraft:trial_spawner[trial_spawner_state=active]");
      srvCmd("setblock 8 79 11 minecraft:vault[vault_state=active,facing=north]");
      srvCmd("setblock 10 79 11 minecraft:heavy_core");
      srvCmd("summon minecraft:breeze 7.0 79.5 11.8 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:bogged 9.5 79.0 11.8 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing trial_chamber_breeze_bogged...");
      await ctrlB.send(`CAPTURE\ttrial_chamber_breeze_bogged\t${path.join(gpuDir, "trial_chamber_breeze_bogged")}\t${path.join(stateDir, "trial_chamber_breeze_bogged.jsonl")}`);
      markScene("trial_chamber_breeze_bogged");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b2. Deep Dark Sculk Catalyst, Shrieker & Calibrated Sensor
      proxy.currentScene = "sculk_catalyst_shrieker_active";
      srvCmd("fill 4 78 4 12 78 14 minecraft:sculk");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 79 13 11 82 13 minecraft:deepslate_bricks");
      srvCmd("setblock 6 79 11 minecraft:sculk_catalyst[bloom=true]");
      srvCmd("setblock 8 79 11 minecraft:sculk_shrieker[can_summon=true,shrieking=true]");
      srvCmd("setblock 10 79 11 minecraft:calibrated_sculk_sensor[facing=north,sculk_sensor_phase=active]");
      srvCmd("setblock 7 79 12 minecraft:sculk_sensor[sculk_sensor_phase=active]");
      srvCmd("setblock 9 79 12 minecraft:soul_lantern");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing sculk_catalyst_shrieker_active...");
      await ctrlB.send(`CAPTURE\tsculk_catalyst_shrieker_active\t${path.join(gpuDir, "sculk_catalyst_shrieker_active")}\t${path.join(stateDir, "sculk_catalyst_shrieker_active.jsonl")}`);
      markScene("sculk_catalyst_shrieker_active");

      // 9b3. Cherry & Bamboo Pagoda (1.20/1.21 wood, mosaic, pink petals, decorated pots)
      proxy.currentScene = "cherry_bamboo_pagoda";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 78 10 11 78 13 minecraft:bamboo_mosaic");
      srvCmd("fill 5 79 12 5 81 12 minecraft:cherry_log");
      srvCmd("fill 11 79 12 11 81 12 minecraft:cherry_log");
      srvCmd("fill 5 82 11 11 82 13 minecraft:cherry_stairs[facing=north]");
      srvCmd("fill 6 83 12 10 83 12 minecraft:cherry_leaves[persistent=true]");
      srvCmd("setblock 6 79 11 minecraft:cherry_fence");
      srvCmd("setblock 7 79 11 minecraft:decorated_pot");
      srvCmd("setblock 8 79 11 minecraft:pink_petals[flower_amount=4]");
      srvCmd("setblock 9 79 11 minecraft:decorated_pot");
      srvCmd("setblock 10 79 11 minecraft:bamboo_fence");
      srvCmd("setblock 8 81 12 minecraft:bamboo_hanging_sign[attached=true]");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing cherry_bamboo_pagoda...");
      await ctrlB.send(`CAPTURE\tcherry_bamboo_pagoda\t${path.join(gpuDir, "cherry_bamboo_pagoda")}\t${path.join(stateDir, "cherry_bamboo_pagoda.jsonl")}`);
      markScene("cherry_bamboo_pagoda");

      // 9b4. Lush Cave Glow Berries, Dripleaves, Spore Blossom & Axolotls
      proxy.currentScene = "lush_cave_glow_berries_axolotl";
      srvCmd("fill 4 78 4 12 78 14 minecraft:moss_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 78 10 10 78 12 minecraft:water");
      srvCmd("fill 5 83 10 11 83 13 minecraft:moss_block");
      srvCmd("setblock 6 82 11 minecraft:cave_vines[berries=true]");
      srvCmd("setblock 8 82 11 minecraft:spore_blossom");
      srvCmd("setblock 10 82 11 minecraft:cave_vines[berries=true]");
      srvCmd("setblock 5 79 11 minecraft:flowering_azalea");
      srvCmd("setblock 11 79 11 minecraft:azalea");
      srvCmd("setblock 7 79 12 minecraft:big_dripleaf[facing=north]");
      srvCmd("setblock 9 79 12 minecraft:big_dripleaf[facing=north]");
      srvCmd("summon minecraft:axolotl 7.2 78.6 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Variant:4}");
      srvCmd("summon minecraft:axolotl 9.8 78.6 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Variant:0}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing lush_cave_glow_berries_axolotl...");
      await ctrlB.send(`CAPTURE\tlush_cave_glow_berries_axolotl\t${path.join(gpuDir, "lush_cave_glow_berries_axolotl")}\t${path.join(stateDir, "lush_cave_glow_berries_axolotl.jsonl")}`);
      markScene("lush_cave_glow_berries_axolotl");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b5. Dripstone Speleothems & Lava Cauldrons
      proxy.currentScene = "dripstone_speleothems_lava";
      srvCmd("fill 4 78 4 12 78 14 minecraft:dripstone_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 83 10 11 83 13 minecraft:dripstone_block");
      srvCmd("setblock 6 82 11 minecraft:pointed_dripstone[vertical_direction=down,thickness=frustum]");
      srvCmd("setblock 6 81 11 minecraft:pointed_dripstone[vertical_direction=down,thickness=tip]");
      srvCmd("setblock 10 82 11 minecraft:pointed_dripstone[vertical_direction=down,thickness=frustum]");
      srvCmd("setblock 10 81 11 minecraft:pointed_dripstone[vertical_direction=down,thickness=tip]");
      srvCmd("setblock 6 79 11 minecraft:lava_cauldron");
      srvCmd("setblock 8 79 11 minecraft:pointed_dripstone[vertical_direction=up,thickness=frustum]");
      srvCmd("setblock 8 80 11 minecraft:pointed_dripstone[vertical_direction=up,thickness=tip]");
      srvCmd("setblock 10 79 11 minecraft:water_cauldron[level=3]");
      srvCmd("summon minecraft:bat 8.5 81.5 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing dripstone_speleothems_lava...");
      await ctrlB.send(`CAPTURE\tdripstone_speleothems_lava\t${path.join(gpuDir, "dripstone_speleothems_lava")}\t${path.join(stateDir, "dripstone_speleothems_lava.jsonl")}`);
      markScene("dripstone_speleothems_lava");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b6. Redstone Extended Sticky Piston, Observer, Target, Lamps, Slime & Honey
      proxy.currentScene = "redstone_piston_lamp_clock";
      srvCmd("fill 4 78 4 12 78 14 minecraft:smooth_stone");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 6 79 12 minecraft:redstone_block");
      srvCmd("setblock 6 79 11 minecraft:sticky_piston[facing=north]");
      srvCmd("setblock 6 79 10 minecraft:slime_block");
      srvCmd("setblock 8 79 12 minecraft:redstone_block");
      srvCmd("setblock 8 80 12 minecraft:redstone_lamp[lit=true]");
      srvCmd("setblock 8 79 11 minecraft:repeater[facing=north,delay=4,powered=true]");
      srvCmd("setblock 9 79 11 minecraft:comparator[facing=north,mode=subtract,powered=true]");
      srvCmd("setblock 10 79 12 minecraft:observer[facing=south]");
      srvCmd("setblock 10 79 11 minecraft:honey_block");
      srvCmd("setblock 7 79 11 minecraft:target");
      srvCmd("setblock 11 79 11 minecraft:daylight_detector[inverted=true]");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing redstone_piston_lamp_clock...");
      await ctrlB.send(`CAPTURE\tredstone_piston_lamp_clock\t${path.join(gpuDir, "redstone_piston_lamp_clock")}\t${path.join(stateDir, "redstone_piston_lamp_clock.jsonl")}`);
      markScene("redstone_piston_lamp_clock");

      // 9b7. Minecart Rail Station (powered/detector/activator rails + 5 minecart variants)
      proxy.currentScene = "minecart_rail_station";
      srvCmd("fill 4 78 4 12 78 14 minecraft:stone_bricks");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 6 78 11 minecraft:redstone_block");
      srvCmd("setblock 6 79 11 minecraft:powered_rail[shape=east_west,powered=true]");
      srvCmd("setblock 7 79 11 minecraft:detector_rail[shape=east_west]");
      srvCmd("setblock 8 79 11 minecraft:rail[shape=east_west]");
      srvCmd("setblock 9 79 11 minecraft:activator_rail[shape=east_west]");
      srvCmd("setblock 10 79 11 minecraft:powered_rail[shape=east_west]");
      srvCmd("summon minecraft:minecart 6.5 79.2 11.5 {Invulnerable:1b}");
      srvCmd("summon minecraft:chest_minecart 7.5 79.2 11.5 {Invulnerable:1b}");
      srvCmd("summon minecraft:hopper_minecart 8.5 79.2 11.5 {Invulnerable:1b}");
      srvCmd("summon minecraft:tnt_minecart 9.5 79.2 11.5 {Invulnerable:1b}");
      srvCmd("summon minecraft:furnace_minecart 10.5 79.2 11.5 {Invulnerable:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing minecart_rail_station...");
      await ctrlB.send(`CAPTURE\tminecart_rail_station\t${path.join(gpuDir, "minecart_rail_station")}\t${path.join(stateDir, "minecart_rail_station.jsonl")}`);
      markScene("minecart_rail_station");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b8. First-Person Charged Crossbow & Offhand Totem of Undying
      proxy.currentScene = "held_crossbow_charged";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("clear TruthRecorder");
      srvCmd('item replace entity TruthRecorder hotbar.0 with minecraft:crossbow[minecraft:charged_projectiles=[{id:"minecraft:arrow",count:1}]] 1');
      srvCmd("item replace entity TruthRecorder weapon.offhand with minecraft:totem_of_undying 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -6");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing held_crossbow_charged...");
      await ctrlB.send(`CAPTURE\theld_crossbow_charged\t${path.join(gpuDir, "held_crossbow_charged")}\t${path.join(stateDir, "held_crossbow_charged.jsonl")}`);
      markScene("held_crossbow_charged");

      // 9b9. First-Person Held Trident & Offhand Lantern
      proxy.currentScene = "held_trident_and_lantern";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:trident 1");
      srvCmd("item replace entity TruthRecorder weapon.offhand with minecraft:lantern 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -6");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing held_trident_and_lantern...");
      await ctrlB.send(`CAPTURE\theld_trident_and_lantern\t${path.join(gpuDir, "held_trident_and_lantern")}\t${path.join(stateDir, "held_trident_and_lantern.jsonl")}`);
      markScene("held_trident_and_lantern");
      srvCmd("clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9b10. Village Professions Market (5 Villager professions, Iron Golem, Cat, Bell, Workstations)
      proxy.currentScene = "village_professions_market";
      srvCmd("fill 4 78 4 12 78 14 minecraft:dirt_path");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 5 79 12 minecraft:hay_block");
      srvCmd("setblock 6 79 12 minecraft:composter[level=8]");
      srvCmd("setblock 8 79 12 minecraft:bell");
      srvCmd("setblock 10 79 12 minecraft:lectern");
      srvCmd("setblock 11 79 12 minecraft:fletching_table");
      srvCmd('summon minecraft:villager 6.0 79.0 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,VillagerData:{profession:"minecraft:farmer",level:2,type:"minecraft:plains"}}');
      srvCmd('summon minecraft:villager 7.5 79.0 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,VillagerData:{profession:"minecraft:librarian",level:2,type:"minecraft:plains"}}');
      srvCmd('summon minecraft:villager 9.0 79.0 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,VillagerData:{profession:"minecraft:armorer",level:2,type:"minecraft:plains"}}');
      srvCmd('summon minecraft:villager 10.5 79.0 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,VillagerData:{profession:"minecraft:cleric",level:2,type:"minecraft:plains"}}');
      srvCmd("summon minecraft:iron_golem 8.5 79.0 13.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:cat 5.5 79.0 10.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing village_professions_market...");
      await ctrlB.send(`CAPTURE\tvillage_professions_market\t${path.join(gpuDir, "village_professions_market")}\t${path.join(stateDir, "village_professions_market.jsonl")}`);
      markScene("village_professions_market");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b11. Dyed Sheep, Brown Mooshroom, Panda, Wolf & Fox Farm
      proxy.currentScene = "farm_dyed_sheep_panda";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 79 13 11 79 13 minecraft:oak_fence");
      srvCmd("summon minecraft:sheep 5.8 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b,Color:14b}");
      srvCmd("summon minecraft:sheep 7.0 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b,Color:11b}");
      srvCmd("summon minecraft:sheep 8.2 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b,Color:4b}");
      srvCmd('summon minecraft:mooshroom 9.6 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Type:"brown"}');
      srvCmd('summon minecraft:panda 11.0 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,MainGene:"playful"}');
      srvCmd('summon minecraft:wolf 6.5 79.0 10.0 {NoAI:1b,Invulnerable:1b,Silent:1b,variant:"minecraft:chestnut"}');
      srvCmd("summon minecraft:fox 10.0 79.0 10.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing farm_dyed_sheep_panda...");
      await ctrlB.send(`CAPTURE\tfarm_dyed_sheep_panda\t${path.join(gpuDir, "farm_dyed_sheep_panda")}\t${path.join(stateDir, "farm_dyed_sheep_panda.jsonl")}`);
      markScene("farm_dyed_sheep_panda");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b12. Ocean Conduit Terrace, Prismarine, Guardians & Dolphin
      proxy.currentScene = "ocean_conduit_and_guardians";
      srvCmd("fill 4 78 4 12 78 14 minecraft:prismarine_bricks");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 78 10 11 78 13 minecraft:water");
      srvCmd("fill 6 79 13 10 81 13 minecraft:dark_prismarine");
      srvCmd("setblock 7 80 13 minecraft:sea_lantern");
      srvCmd("setblock 9 80 13 minecraft:sea_lantern");
      srvCmd("setblock 8 80 12 minecraft:conduit");
      srvCmd("setblock 5 79 12 minecraft:wet_sponge");
      srvCmd("setblock 11 79 12 minecraft:sponge");
      srvCmd("summon minecraft:guardian 6.8 79.5 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:dolphin 10.2 79.2 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing ocean_conduit_and_guardians...");
      await ctrlB.send(`CAPTURE\tocean_conduit_and_guardians\t${path.join(gpuDir, "ocean_conduit_and_guardians")}\t${path.join(stateDir, "ocean_conduit_and_guardians.jsonl")}`);
      markScene("ocean_conduit_and_guardians");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9b13. Glowing Status Effect Mobs at Night (Spectral outline pass + moonlit terrain)
      proxy.currentScene = "effect_glowing_mobs_night";
      srvCmd("time set 18000");
      await ctrlB.send("WAIT_TIME\t18000");
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("summon minecraft:creeper 6.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Glowing:1b}");
      srvCmd("summon minecraft:skeleton 8.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Glowing:1b}");
      srvCmd("summon minecraft:zombie 10.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Glowing:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing effect_glowing_mobs_night...");
      await ctrlB.send(`CAPTURE\teffect_glowing_mobs_night\t${path.join(gpuDir, "effect_glowing_mobs_night")}\t${path.join(stateDir, "effect_glowing_mobs_night.jsonl")}`);
      markScene("effect_glowing_mobs_night");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("time set 6000");
      await ctrlB.send("WAIT_TIME\t6000");

      // 9c. Wave 5 Interactive Live Gameplay & Active HUD Expansion (20 scenes: mid-break, melee combat, item-use, riding, HUDs, active smelting/brewing)
      srvCmd("clear TruthRecorder");
      srvCmd("effect clear TruthRecorder");

      // 9c1. Active Mid-Break Block Cracks (real client-side digging stage + swing)
      proxy.currentScene = "action_block_break_stage7";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 8 79 10 minecraft:cobblestone");
      srvCmd("setblock 8 80 10 minecraft:obsidian");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:iron_pickaxe 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 8");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send(`RECORD_BREAK\t8\t80\t10\t12\t${path.join(stateDir, "gameplay_actions.jsonl")}`);
      console.log("[capture]  -> capturing action_block_break_stage7...");
      await ctrlB.send(`CAPTURE\taction_block_break_stage7\t${path.join(gpuDir, "action_block_break_stage7")}\t${path.join(stateDir, "action_block_break_stage7.jsonl")}`);
      markScene("action_block_break_stage7");

      // 9c2. Active Melee Combat Hit (live ATTACK_ENTITY red damage flash + crit particles)
      proxy.currentScene = "action_melee_hurt_mob";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:diamond_sword 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("summon minecraft:zombie 8.5 79.0 10.6 {NoAI:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 4");
      await ctrlB.send("WAIT_TICKS\t14");
      await ctrlB.send(`ATTACK_ENTITY\tminecraft:zombie\t${path.join(stateDir, "gameplay_actions.jsonl")}`, 20_000);
      srvCmd("particle minecraft:crit 8.5 80.2 10.6 0.4 0.4 0.4 0.05 24 force");
      await ctrlB.send("WAIT_TICKS\t2");
      console.log("[capture]  -> capturing action_melee_hurt_mob...");
      await ctrlB.send(`CAPTURE\taction_melee_hurt_mob\t${path.join(gpuDir, "action_melee_hurt_mob")}\t${path.join(stateDir, "action_melee_hurt_mob.jsonl")}`);
      markScene("action_melee_hurt_mob");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c3. First-Person Active Shield Blocking
      proxy.currentScene = "action_shield_blocking";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:shield 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -4");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing action_shield_blocking...");
      await ctrlB.send(`CAPTURE\taction_shield_blocking\t${path.join(gpuDir, "action_shield_blocking")}\t${path.join(stateDir, "action_shield_blocking.jsonl")}`);
      markScene("action_shield_blocking");
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c4. First-Person Eating Golden Apple
      proxy.currentScene = "action_eating_golden_apple";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:golden_apple 4");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t4");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing action_eating_golden_apple...");
      await ctrlB.send(`CAPTURE\taction_eating_golden_apple\t${path.join(gpuDir, "action_eating_golden_apple")}\t${path.join(stateDir, "action_eating_golden_apple.jsonl")}`);
      markScene("action_eating_golden_apple");
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c5. First-Person Drinking Potion
      proxy.currentScene = "action_drinking_potion";
      srvCmd("clear TruthRecorder");
      srvCmd('item replace entity TruthRecorder hotbar.0 with minecraft:potion[minecraft:potion_contents={potion:"minecraft:swiftness"}] 1');
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t4");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing action_drinking_potion...");
      await ctrlB.send(`CAPTURE\taction_drinking_potion\t${path.join(gpuDir, "action_drinking_potion")}\t${path.join(stateDir, "action_drinking_potion.jsonl")}`);
      markScene("action_drinking_potion");
      await ctrlB.send("STOP_USE_ITEM");
      srvCmd("effect clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c6. First-Person Charging Trident Throw
      proxy.currentScene = "action_trident_riptide_charge";
      srvCmd("clear TruthRecorder");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:trident 1");
      await ctrlB.send("SELECT_SLOT\t0");
      await ctrlB.send("WAIT_TICKS\t4");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing action_trident_riptide_charge...");
      await ctrlB.send(`CAPTURE\taction_trident_riptide_charge\t${path.join(gpuDir, "action_trident_riptide_charge")}\t${path.join(stateDir, "action_trident_riptide_charge.jsonl")}`);
      markScene("action_trident_riptide_charge");
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c7. Live Cast Fishing Rod & Floating Bobber in Water
      proxy.currentScene = "action_fishing_bobber_water";
      srvCmd("clear TruthRecorder");
      srvCmd("fill 5 78 9 11 78 13 minecraft:water");
      srvCmd("item replace entity TruthRecorder hotbar.0 with minecraft:fishing_rod 1");
      await ctrlB.send("SELECT_SLOT\t0");
      srvCmd("tp TruthRecorder 8.5 79.0 8.0 0 18");
      await ctrlB.send("WAIT_TICKS\t6");
      await ctrlB.send("START_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t2");
      await ctrlB.send("STOP_USE_ITEM");
      await ctrlB.send("WAIT_TICKS\t14");
      console.log("[capture]  -> capturing action_fishing_bobber_water...");
      await ctrlB.send(`CAPTURE\taction_fishing_bobber_water\t${path.join(gpuDir, "action_fishing_bobber_water")}\t${path.join(stateDir, "action_fishing_bobber_water.jsonl")}`);
      markScene("action_fishing_bobber_water");
      srvCmd("clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c8. Sneaking / Crouched Eye-Height Camera View
      proxy.currentScene = "action_sneaking_crouch_view";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 5 79 11 11 79 11 minecraft:oak_planks");
      srvCmd("setblock 8 80 11 minecraft:chest[facing=north]");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 2");
      await ctrlB.send("SET_SHIFT\t1");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing action_sneaking_crouch_view...");
      await ctrlB.send(`CAPTURE\taction_sneaking_crouch_view\t${path.join(gpuDir, "action_sneaking_crouch_view")}\t${path.join(stateDir, "action_sneaking_crouch_view.jsonl")}`);
      markScene("action_sneaking_crouch_view");
      await ctrlB.send("SET_SHIFT\t0");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c9. Seated Riding Oak Boat on Water (SetPassengers 0x5F)
      proxy.currentScene = "action_riding_oak_boat";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 4 78 6 12 78 14 minecraft:water");
      srvCmd('summon minecraft:boat 8.5 78.6 9.5 {Type:"oak"}');
      await ctrlB.send("WAIT_TICKS\t4");
      srvCmd("ride TruthRecorder mount @e[type=minecraft:boat,limit=1,sort=nearest]");
      await ctrlB.send("LOOK\t0\t12");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing action_riding_oak_boat...");
      await ctrlB.send(`CAPTURE\taction_riding_oak_boat\t${path.join(gpuDir, "action_riding_oak_boat")}\t${path.join(stateDir, "action_riding_oak_boat.jsonl")}`);
      markScene("action_riding_oak_boat");
      srvCmd("ride TruthRecorder dismount");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c10. Seated Riding Minecart on Rails
      proxy.currentScene = "action_riding_minecart_rail";
      srvCmd("fill 4 78 4 12 78 14 minecraft:stone_bricks");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 8 79 9 minecraft:rail[shape=north_south]");
      srvCmd("setblock 8 79 10 minecraft:rail[shape=north_south]");
      srvCmd("setblock 8 79 11 minecraft:rail[shape=north_south]");
      srvCmd("summon minecraft:minecart 8.5 79.2 9.5 {Invulnerable:1b}");
      await ctrlB.send("WAIT_TICKS\t4");
      srvCmd("ride TruthRecorder mount @e[type=minecraft:minecart,limit=1,sort=nearest]");
      await ctrlB.send("LOOK\t0\t10");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing action_riding_minecart_rail...");
      await ctrlB.send(`CAPTURE\taction_riding_minecart_rail\t${path.join(gpuDir, "action_riding_minecart_rail")}\t${path.join(stateDir, "action_riding_minecart_rail.jsonl")}`);
      markScene("action_riding_minecart_rail");
      srvCmd("ride TruthRecorder dismount");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c11. Seated Riding Tamed Saddled Horse (Horse Jump Bar + Horse Hearts HUD)
      proxy.currentScene = "action_riding_saddled_horse";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd('summon minecraft:horse 8.5 79.0 9.5 {Tame:1b,NoAI:1b,Invulnerable:1b,Silent:1b,Variant:258,SaddleItem:{id:"minecraft:saddle",count:1}}');
      await ctrlB.send("WAIT_TICKS\t4");
      srvCmd("ride TruthRecorder mount @e[type=minecraft:horse,limit=1,sort=nearest]");
      await ctrlB.send("LOOK\t0\t6");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing action_riding_saddled_horse...");
      await ctrlB.send(`CAPTURE\taction_riding_saddled_horse\t${path.join(gpuDir, "action_riding_saddled_horse")}\t${path.join(stateDir, "action_riding_saddled_horse.jsonl")}`);
      markScene("action_riding_saddled_horse");
      srvCmd("ride TruthRecorder dismount");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c12. Live Primed TNT Entity (Flashing White Fuse)
      proxy.currentScene = "action_primed_tnt_fuse";
      srvCmd("fill 4 78 4 12 78 14 minecraft:stone_bricks");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("summon minecraft:tnt 8.5 79.0 11.5 {fuse:80s}");
      srvCmd("setblock 7 79 11 minecraft:tnt");
      srvCmd("setblock 9 79 11 minecraft:tnt");
      srvCmd("tp TruthRecorder 8.5 79.0 8.0 0 8");
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing action_primed_tnt_fuse...");
      await ctrlB.send(`CAPTURE\taction_primed_tnt_fuse\t${path.join(gpuDir, "action_primed_tnt_fuse")}\t${path.join(stateDir, "action_primed_tnt_fuse.jsonl")}`);
      markScene("action_primed_tnt_fuse");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c13. Burning Mobs with Active Entity Fire Overlay
      proxy.currentScene = "action_burning_mob_fire";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("summon minecraft:zombie 7.2 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b,Fire:200s}");
      srvCmd("summon minecraft:skeleton 9.8 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b,Fire:200s}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.0 0 4");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing action_burning_mob_fire...");
      await ctrlB.send(`CAPTURE\taction_burning_mob_fire\t${path.join(gpuDir, "action_burning_mob_fire")}\t${path.join(stateDir, "action_burning_mob_fire.jsonl")}`);
      markScene("action_burning_mob_fire");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c14. Live Projectiles & XP Orbs in Flight
      proxy.currentScene = "action_firework_rocket_burst";
      srvCmd("summon minecraft:experience_orb 7.5 80.0 11.0 {Value:50s,NoGravity:1b}");
      srvCmd("summon minecraft:experience_orb 9.5 80.2 11.0 {Value:100s,NoGravity:1b}");
      srvCmd("summon minecraft:snowball 8.5 80.5 11.0 {NoGravity:1b}");
      srvCmd("summon minecraft:ender_pearl 8.0 80.8 11.2 {NoGravity:1b}");
      srvCmd("summon minecraft:firework_rocket 9.0 80.4 11.2 {LifeTime:100,NoGravity:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.0 0 -2");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing action_firework_rocket_burst...");
      await ctrlB.send(`CAPTURE\taction_firework_rocket_burst\t${path.join(gpuDir, "action_firework_rocket_burst")}\t${path.join(stateDir, "action_firework_rocket_burst.jsonl")}`);
      markScene("action_firework_rocket_burst");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9c15. Live Scoreboard Sidebar HUD Overlay
      proxy.currentScene = "hud_scoreboard_sidebar";
      srvCmd('scoreboard objectives add tp_score dummy {"text":"HYPER MC","color":"gold","bold":true}');
      srvCmd("scoreboard objectives setdisplay sidebar tp_score");
      srvCmd("scoreboard players set Diamonds tp_score 64");
      srvCmd("scoreboard players set Emeralds tp_score 32");
      srvCmd("scoreboard players set Iron tp_score 128");
      srvCmd("scoreboard players set Gold tp_score 16");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -8");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing hud_scoreboard_sidebar...");
      await ctrlB.send(`CAPTURE\thud_scoreboard_sidebar\t${path.join(gpuDir, "hud_scoreboard_sidebar")}\t${path.join(stateDir, "hud_scoreboard_sidebar.jsonl")}`);
      markScene("hud_scoreboard_sidebar");
      srvCmd("scoreboard objectives remove tp_score");

      // 9c16. Live Title, Subtitle & Actionbar HUD Overlay
      proxy.currentScene = "hud_title_subtitle_actionbar";
      srvCmd("title TruthRecorder times 0 100 0");
      srvCmd('title TruthRecorder title {"text":"VICTORY","color":"gold","bold":true}');
      srvCmd('title TruthRecorder subtitle {"text":"Wave 5 Live Gameplay","color":"aqua"}');
      srvCmd('title TruthRecorder actionbar {"text":"Actionbar Status: Ready","color":"green"}');
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing hud_title_subtitle_actionbar...");
      await ctrlB.send(`CAPTURE\thud_title_subtitle_actionbar\t${path.join(gpuDir, "hud_title_subtitle_actionbar")}\t${path.join(stateDir, "hud_title_subtitle_actionbar.jsonl")}`);
      markScene("hud_title_subtitle_actionbar");
      srvCmd("title TruthRecorder clear");

      // 9c17. Live Colored Multi-Line Chat HUD Overlay
      proxy.currentScene = "hud_chat_messages_visible";
      srvCmd('tellraw TruthRecorder [{"text":"[Server] ","color":"gold"},{"text":"Welcome to Hyper MC 1.21.1!","color":"white"}]');
      srvCmd('tellraw TruthRecorder [{"text":"<Alex> ","color":"aqua"},{"text":"Mining diamonds at Y=-59","color":"green"}]');
      srvCmd('tellraw TruthRecorder [{"text":"<Steve> ","color":"yellow"},{"text":"Crafting enchanted gear now","color":"light_purple"}]');
      await ctrlB.send("WAIT_TICKS\t6");
      console.log("[capture]  -> capturing hud_chat_messages_visible...");
      await ctrlB.send(`CAPTURE\thud_chat_messages_visible\t${path.join(gpuDir, "hud_chat_messages_visible")}\t${path.join(stateDir, "hud_chat_messages_visible.jsonl")}`);
      markScene("hud_chat_messages_visible");

      // 9c18. Live Custom Bossbars (Red + Blue Notched Top HUD Bars)
      proxy.currentScene = "hud_raid_bossbar_omen";
      srvCmd('bossbar add tp_raid {"text":"Raid - Wave 3","color":"red"}');
      srvCmd("bossbar set tp_raid color red");
      srvCmd("bossbar set tp_raid style notched_10");
      srvCmd("bossbar set tp_raid value 75");
      srvCmd("bossbar set tp_raid players TruthRecorder");
      srvCmd('bossbar add tp_shield {"text":"Shield Charge","color":"blue"}');
      srvCmd("bossbar set tp_shield color blue");
      srvCmd("bossbar set tp_shield style notched_6");
      srvCmd("bossbar set tp_shield value 50");
      srvCmd("bossbar set tp_shield players TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing hud_raid_bossbar_omen...");
      await ctrlB.send(`CAPTURE\thud_raid_bossbar_omen\t${path.join(gpuDir, "hud_raid_bossbar_omen")}\t${path.join(stateDir, "hud_raid_bossbar_omen.jsonl")}`);
      markScene("hud_raid_bossbar_omen");
      srvCmd("bossbar remove tp_raid");
      srvCmd("bossbar remove tp_shield");

      // 9c19. Active Mid-Smelt Furnace Screen (live flame + progress arrow + smelted iron ingot in output slot)
      proxy.currentScene = "active_furnace_smelting_ui";
      srvCmd("setblock 8 79 10 minecraft:furnace[facing=north]");
      srvCmd("item replace block 8 79 10 container.0 with minecraft:raw_iron 16");
      srvCmd("item replace block 8 79 10 container.1 with minecraft:coal 8");
      srvCmd("item replace block 8 79 10 container.2 with minecraft:iron_ingot 3");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 20");
      await ctrlB.send("WAIT_TICKS\t50");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing active_furnace_smelting_ui...");
      await ctrlB.send(`CAPTURE\tactive_furnace_smelting_ui\t${path.join(gpuDir, "active_furnace_smelting_ui")}\t${path.join(stateDir, "active_furnace_smelting_ui.jsonl")}`);
      markScene("active_furnace_smelting_ui");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9c20. Active Mid-Brew Brewing Stand Screen (blaze fuel + nether wart + 3 water bottles mid-brew)
      proxy.currentScene = "active_brewing_stand_ui";
      srvCmd("setblock 8 79 10 minecraft:brewing_stand");
      srvCmd("item replace block 8 79 10 container.4 with minecraft:blaze_powder 8");
      srvCmd("item replace block 8 79 10 container.3 with minecraft:nether_wart 4");
      srvCmd('item replace block 8 79 10 container.0 with minecraft:potion[minecraft:potion_contents={potion:"minecraft:water"}] 1');
      srvCmd('item replace block 8 79 10 container.1 with minecraft:potion[minecraft:potion_contents={potion:"minecraft:water"}] 1');
      srvCmd('item replace block 8 79 10 container.2 with minecraft:potion[minecraft:potion_contents={potion:"minecraft:water"}] 1');
      await ctrlB.send("WAIT_TICKS\t50");
      await ctrlB.send("USE_BLOCK\t8\t79\t10");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing active_brewing_stand_ui...");
      await ctrlB.send(`CAPTURE\tactive_brewing_stand_ui\t${path.join(gpuDir, "active_brewing_stand_ui")}\t${path.join(stateDir, "active_brewing_stand_ui.jsonl")}`);
      markScene("active_brewing_stand_ui");
      await ctrlB.send("CLOSE_SCREEN");
      await ctrlB.send("WAIT_TICKS\t6");
      srvCmd("setblock 8 79 10 minecraft:air");
      srvCmd("clear TruthRecorder");
      await ctrlB.send("WAIT_TICKS\t4");

      // 9d. Wave 6 Visual, Biome, Mob & Block Breadth Expansion (14 Overworld scenes + 1 Nether scene -> 185 total)
      // 9d1. Biome: Grove (snowy spruce slopes, powder snow, wolf)
      proxy.currentScene = "biome_grove";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:grove");
      await ctrlB.send("WAIT_BIOME\tminecraft:grove", 20_000);
      srvCmd("fill 4 77 4 12 77 14 minecraft:stone");
      srvCmd("fill 4 78 4 12 78 14 minecraft:snow_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 79 12 6 82 12 minecraft:spruce_log");
      srvCmd("fill 5 81 11 7 83 13 minecraft:spruce_leaves[persistent=true]");
      srvCmd("setblock 8 78 11 minecraft:powder_snow");
      srvCmd("summon minecraft:wolf 9.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_grove...");
      await ctrlB.send(`CAPTURE\tbiome_grove\t${path.join(gpuDir, "biome_grove")}\t${path.join(stateDir, "biome_grove.jsonl")}`);
      markScene("biome_grove");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9d2. Biome: Swamp Witch Hut (swamp water, witch, black cat, cauldron, blue orchid)
      proxy.currentScene = "biome_swamp_witch_hut";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:swamp");
      await ctrlB.send("WAIT_BIOME\tminecraft:swamp", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:water");
      srvCmd("fill 4 78 4 12 78 9 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 6 79 12 10 79 13 minecraft:spruce_planks");
      srvCmd("setblock 7 80 12 minecraft:cauldron");
      srvCmd("setblock 9 80 12 minecraft:crafting_table");
      srvCmd("setblock 6 79 10 minecraft:lily_pad");
      srvCmd("setblock 5 79 9 minecraft:blue_orchid");
      srvCmd("summon minecraft:witch 8.5 80.0 12.2 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd('summon minecraft:cat 10.0 80.0 12.2 {NoAI:1b,Invulnerable:1b,Silent:1b,variant:"minecraft:all_black"}');
      srvCmd("tp TruthRecorder 8.5 79.0 8.0 0 0");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_swamp_witch_hut...");
      await ctrlB.send(`CAPTURE\tbiome_swamp_witch_hut\t${path.join(gpuDir, "biome_swamp_witch_hut")}\t${path.join(stateDir, "biome_swamp_witch_hut.jsonl")}`);
      markScene("biome_swamp_witch_hut");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9d3. Biome: Lush Cave Clay Pool
      proxy.currentScene = "biome_lush_cave_clay_pool";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:lush_caves");
      await ctrlB.send("WAIT_BIOME\tminecraft:lush_caves", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:clay");
      srvCmd("fill 5 78 10 11 78 13 minecraft:water");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 5 79 11 minecraft:moss_carpet");
      srvCmd("setblock 6 79 12 minecraft:small_dripleaf[half=lower,waterlogged=true]");
      srvCmd("setblock 10 79 12 minecraft:flowering_azalea");
      srvCmd("summon minecraft:tropical_fish 8.0 78.6 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:axolotl 9.5 78.6 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Variant:2}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 8");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_lush_cave_clay_pool...");
      await ctrlB.send(`CAPTURE\tbiome_lush_cave_clay_pool\t${path.join(gpuDir, "biome_lush_cave_clay_pool")}\t${path.join(stateDir, "biome_lush_cave_clay_pool.jsonl")}`);
      markScene("biome_lush_cave_clay_pool");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9d4. Biome: Warm Ocean Ruins
      proxy.currentScene = "biome_warm_ocean_ruins";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:warm_ocean");
      await ctrlB.send("WAIT_BIOME\tminecraft:warm_ocean", 20_000);
      srvCmd("fill 4 77 4 12 77 14 minecraft:stone");
      srvCmd("fill 4 78 4 12 78 14 minecraft:sand");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 78 10 11 78 13 minecraft:water");
      srvCmd("fill 6 79 12 10 81 12 minecraft:cut_sandstone");
      srvCmd("setblock 8 79 11 minecraft:magma_block");
      srvCmd("setblock 7 79 11 minecraft:sea_pickle[pickles=3]");
      srvCmd("summon minecraft:drowned 9.5 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_warm_ocean_ruins...");
      await ctrlB.send(`CAPTURE\tbiome_warm_ocean_ruins\t${path.join(gpuDir, "biome_warm_ocean_ruins")}\t${path.join(stateDir, "biome_warm_ocean_ruins.jsonl")}`);
      markScene("biome_warm_ocean_ruins");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9d5. Biome: Snowy Slopes & Goats
      proxy.currentScene = "biome_snowy_slopes_goats";
      srvCmd("fillbiome -6 68 -6 22 92 22 minecraft:snowy_slopes");
      await ctrlB.send("WAIT_BIOME\tminecraft:snowy_slopes", 20_000);
      srvCmd("fill 4 78 4 12 78 14 minecraft:snow_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 79 13 11 80 13 minecraft:packed_ice");
      srvCmd("summon minecraft:goat 7.2 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:goat 9.8 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,IsScreamingGoat:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing biome_snowy_slopes_goats...");
      await ctrlB.send(`CAPTURE\tbiome_snowy_slopes_goats\t${path.join(gpuDir, "biome_snowy_slopes_goats")}\t${path.join(stateDir, "biome_snowy_slopes_goats.jsonl")}`);
      markScene("biome_snowy_slopes_goats");
      srvCmd("kill @e[type=!minecraft:player]");
      srvCmd("fillbiome -6 64 -6 22 92 22 minecraft:plains");
      await ctrlB.send("WAIT_BIOME\tminecraft:plains", 20_000);

      // 9d6. Illager Patrol (Evoker, Vindicator, Pillager, Ravager)
      proxy.currentScene = "mobs_illager_patrol";
      srvCmd("fill 4 78 4 12 78 14 minecraft:grass_block");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("summon minecraft:evoker 6.0 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:vindicator 7.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:pillager 9.5 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:ravager 11.0 79.0 12.2 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing mobs_illager_patrol...");
      await ctrlB.send(`CAPTURE\tmobs_illager_patrol\t${path.join(gpuDir, "mobs_illager_patrol")}\t${path.join(stateDir, "mobs_illager_patrol.jsonl")}`);
      markScene("mobs_illager_patrol");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9d7. Neutral & Tame Mobs (Polar Bear, Llama, Bee, Parrot, Turtle, Ocelot)
      proxy.currentScene = "mobs_neutral_and_tame";
      srvCmd("summon minecraft:polar_bear 6.0 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:llama 7.8 79.0 11.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Variant:2}");
      srvCmd("summon minecraft:bee 8.5 80.5 10.5 {NoAI:1b,Invulnerable:1b,Silent:1b,HasNectar:1b}");
      srvCmd("summon minecraft:parrot 9.5 79.5 11.0 {NoAI:1b,Invulnerable:1b,Silent:1b,Variant:0}");
      srvCmd("summon minecraft:turtle 10.8 79.0 11.2 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("summon minecraft:ocelot 7.0 79.0 10.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing mobs_neutral_and_tame...");
      await ctrlB.send(`CAPTURE\tmobs_neutral_and_tame\t${path.join(gpuDir, "mobs_neutral_and_tame")}\t${path.join(stateDir, "mobs_neutral_and_tame.jsonl")}`);
      markScene("mobs_neutral_and_tame");
      srvCmd("kill @e[type=!minecraft:player]");

      // 9d8. Glazed Terracotta, Concrete & Wool Mosaic
      proxy.currentScene = "blocks_terracotta_glazed";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 5 79 12 minecraft:red_glazed_terracotta[facing=north]");
      srvCmd("setblock 6 79 12 minecraft:orange_glazed_terracotta[facing=east]");
      srvCmd("setblock 7 79 12 minecraft:yellow_glazed_terracotta[facing=south]");
      srvCmd("setblock 8 79 12 minecraft:lime_glazed_terracotta[facing=west]");
      srvCmd("setblock 9 79 12 minecraft:cyan_glazed_terracotta[facing=north]");
      srvCmd("setblock 10 79 12 minecraft:purple_glazed_terracotta[facing=east]");
      srvCmd("setblock 11 79 12 minecraft:magenta_glazed_terracotta[facing=south]");
      srvCmd("setblock 5 80 12 minecraft:red_concrete");
      srvCmd("setblock 6 80 12 minecraft:orange_concrete");
      srvCmd("setblock 7 80 12 minecraft:yellow_concrete");
      srvCmd("setblock 8 80 12 minecraft:lime_concrete");
      srvCmd("setblock 9 80 12 minecraft:cyan_concrete");
      srvCmd("setblock 10 80 12 minecraft:purple_concrete");
      srvCmd("setblock 11 80 12 minecraft:magenta_concrete");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -2");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing blocks_terracotta_glazed...");
      await ctrlB.send(`CAPTURE\tblocks_terracotta_glazed\t${path.join(gpuDir, "blocks_terracotta_glazed")}\t${path.join(stateDir, "blocks_terracotta_glazed.jsonl")}`);
      markScene("blocks_terracotta_glazed");

      // 9d9. Full Copper Oxidation & 1.21 Copper Variants
      proxy.currentScene = "blocks_copper_variants_full";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 5 79 12 minecraft:copper_block");
      srvCmd("setblock 6 79 12 minecraft:exposed_copper");
      srvCmd("setblock 7 79 12 minecraft:weathered_copper");
      srvCmd("setblock 8 79 12 minecraft:oxidized_copper");
      srvCmd("setblock 9 79 12 minecraft:chiseled_copper");
      srvCmd("setblock 10 79 12 minecraft:oxidized_copper_grate");
      srvCmd("setblock 11 79 12 minecraft:oxidized_copper_bulb[lit=true]");
      srvCmd("setblock 6 80 12 minecraft:exposed_copper_grate");
      srvCmd("setblock 8 80 12 minecraft:weathered_copper_bulb[lit=true]");
      srvCmd("setblock 10 80 12 minecraft:lightning_rod");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -2");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing blocks_copper_variants_full...");
      await ctrlB.send(`CAPTURE\tblocks_copper_variants_full\t${path.join(gpuDir, "blocks_copper_variants_full")}\t${path.join(stateDir, "blocks_copper_variants_full.jsonl")}`);
      markScene("blocks_copper_variants_full");

      // 9d10. All Wood Species Gallery
      proxy.currentScene = "blocks_wood_species_gallery";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 4 79 12 minecraft:oak_log");
      srvCmd("setblock 5 79 12 minecraft:spruce_log");
      srvCmd("setblock 6 79 12 minecraft:birch_log");
      srvCmd("setblock 7 79 12 minecraft:jungle_log");
      srvCmd("setblock 8 79 12 minecraft:acacia_log");
      srvCmd("setblock 9 79 12 minecraft:dark_oak_log");
      srvCmd("setblock 10 79 12 minecraft:mangrove_log");
      srvCmd("setblock 11 79 12 minecraft:cherry_log");
      srvCmd("setblock 12 79 12 minecraft:bamboo_block");
      srvCmd("setblock 4 80 12 minecraft:oak_planks");
      srvCmd("setblock 5 80 12 minecraft:spruce_planks");
      srvCmd("setblock 6 80 12 minecraft:birch_planks");
      srvCmd("setblock 7 80 12 minecraft:jungle_planks");
      srvCmd("setblock 8 80 12 minecraft:acacia_planks");
      srvCmd("setblock 9 80 12 minecraft:dark_oak_planks");
      srvCmd("setblock 10 80 12 minecraft:mangrove_planks");
      srvCmd("setblock 11 80 12 minecraft:cherry_planks");
      srvCmd("setblock 12 80 12 minecraft:bamboo_planks");
      srvCmd("tp TruthRecorder 8.5 79.0 7.0 0 -2");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing blocks_wood_species_gallery...");
      await ctrlB.send(`CAPTURE\tblocks_wood_species_gallery\t${path.join(gpuDir, "blocks_wood_species_gallery")}\t${path.join(stateDir, "blocks_wood_species_gallery.jsonl")}`);
      markScene("blocks_wood_species_gallery");

      // 9d11. Stone & Deepslate Ores Gallery
      proxy.currentScene = "blocks_ores_and_deepslate";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 5 79 12 minecraft:coal_ore");
      srvCmd("setblock 6 79 12 minecraft:iron_ore");
      srvCmd("setblock 7 79 12 minecraft:copper_ore");
      srvCmd("setblock 8 79 12 minecraft:gold_ore");
      srvCmd("setblock 9 79 12 minecraft:redstone_ore");
      srvCmd("setblock 10 79 12 minecraft:emerald_ore");
      srvCmd("setblock 11 79 12 minecraft:diamond_ore");
      srvCmd("setblock 5 80 12 minecraft:deepslate_lapis_ore");
      srvCmd("setblock 6 80 12 minecraft:deepslate_iron_ore");
      srvCmd("setblock 7 80 12 minecraft:deepslate_gold_ore");
      srvCmd("setblock 8 80 12 minecraft:deepslate_redstone_ore");
      srvCmd("setblock 9 80 12 minecraft:deepslate_emerald_ore");
      srvCmd("setblock 10 80 12 minecraft:deepslate_diamond_ore");
      srvCmd("setblock 11 80 12 minecraft:raw_gold_block");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -2");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing blocks_ores_and_deepslate...");
      await ctrlB.send(`CAPTURE\tblocks_ores_and_deepslate\t${path.join(gpuDir, "blocks_ores_and_deepslate")}\t${path.join(stateDir, "blocks_ores_and_deepslate.jsonl")}`);
      markScene("blocks_ores_and_deepslate");

      // 9d12. Mob Heads, Skulls & Dragon Egg Display
      proxy.currentScene = "blocks_heads_skulls_banners";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("fill 5 79 12 11 79 12 minecraft:polished_deepslate");
      srvCmd("setblock 5 80 12 minecraft:skeleton_skull[rotation=8]");
      srvCmd("setblock 6 80 12 minecraft:wither_skeleton_skull[rotation=8]");
      srvCmd("setblock 7 80 12 minecraft:zombie_head[rotation=8]");
      srvCmd("setblock 8 80 12 minecraft:dragon_egg");
      srvCmd("setblock 9 80 12 minecraft:creeper_head[rotation=8]");
      srvCmd("setblock 10 80 12 minecraft:piglin_head[rotation=8]");
      srvCmd("setblock 11 80 12 minecraft:dragon_head[rotation=8]");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 -2");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing blocks_heads_skulls_banners...");
      await ctrlB.send(`CAPTURE\tblocks_heads_skulls_banners\t${path.join(gpuDir, "blocks_heads_skulls_banners")}\t${path.join(stateDir, "blocks_heads_skulls_banners.jsonl")}`);
      markScene("blocks_heads_skulls_banners");

      // 9d13. Emissive Light Sources Gallery (Froglights, Glowstone, Shroomlight, Candles, Soul Campfire)
      proxy.currentScene = "blocks_lighting_sources";
      srvCmd("time set 18000");
      await ctrlB.send("WAIT_TIME\t18000");
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("setblock 5 79 12 minecraft:ochre_froglight");
      srvCmd("setblock 6 79 12 minecraft:verdant_froglight");
      srvCmd("setblock 7 79 12 minecraft:pearlescent_froglight");
      srvCmd("setblock 8 79 12 minecraft:shroomlight");
      srvCmd("setblock 9 79 12 minecraft:glowstone");
      srvCmd("setblock 10 79 12 minecraft:jack_o_lantern[facing=north]");
      srvCmd("setblock 11 79 12 minecraft:sea_lantern");
      srvCmd("setblock 7 79 11 minecraft:soul_campfire[lit=true]");
      srvCmd("setblock 9 79 11 minecraft:red_candle[candles=4,lit=true]");
      srvCmd("tp TruthRecorder 8.5 79.0 7.5 0 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing blocks_lighting_sources...");
      await ctrlB.send(`CAPTURE\tblocks_lighting_sources\t${path.join(gpuDir, "blocks_lighting_sources")}\t${path.join(stateDir, "blocks_lighting_sources.jsonl")}`);
      markScene("blocks_lighting_sources");
      srvCmd("time set 6000");
      await ctrlB.send("WAIT_TIME\t6000");

      // 9d14. Multi-Status-Effect HUD Icons (5 Simultaneous Beneficial Effect Boxes + Absorption Hearts)
      proxy.currentScene = "hud_effects_multi_icons";
      srvCmd("fill 4 79 4 12 85 14 minecraft:air");
      srvCmd("effect give TruthRecorder minecraft:speed 60 1 false");
      srvCmd("effect give TruthRecorder minecraft:strength 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:regeneration 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:fire_resistance 60 0 false");
      srvCmd("effect give TruthRecorder minecraft:absorption 60 1 false");
      srvCmd("tp TruthRecorder 8.5 79.0 8.5 0 -8");
      await ctrlB.send("WAIT_TICKS\t10");
      console.log("[capture]  -> capturing hud_effects_multi_icons...");
      await ctrlB.send(`CAPTURE\thud_effects_multi_icons\t${path.join(gpuDir, "hud_effects_multi_icons")}\t${path.join(stateDir, "hud_effects_multi_icons.jsonl")}`);
      markScene("hud_effects_multi_icons");
      srvCmd("effect clear TruthRecorder");

      // 10. Nether Dimension (tp FIRST so chunks load, THEN carve open scenic Nether gallery, wait for toasts to fade!)
      proxy.currentScene = "nether_dimension";
      srvCmd("effect give TruthRecorder minecraft:instant_health 1 10 true");
      srvCmd("effect give TruthRecorder minecraft:resistance 99999 4 true");
      srvCmd("effect give TruthRecorder minecraft:fire_resistance 99999 0 true");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 8.5 70.0 8.5 180 0");
      await ctrlB.send("WAIT_DIM\tminecraft:the_nether\t9", 60_000);
      await ctrlB.send("WAIT_TICKS\t10");
      srvCmd("execute in minecraft:the_nether run fill 2 69 -4 14 69 12 minecraft:netherrack");
      srvCmd("execute in minecraft:the_nether run fill 2 70 -4 14 78 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 5 69 -2 11 69 1 minecraft:lava");
      srvCmd("execute in minecraft:the_nether run setblock 5 70 4 minecraft:glowstone");
      srvCmd("execute in minecraft:the_nether run setblock 8 70 4 minecraft:glowstone");
      srvCmd("execute in minecraft:the_nether run setblock 11 70 4 minecraft:glowstone");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 8.5 70.0 8.5 180 0");
      srvCmd("execute in minecraft:the_nether run summon minecraft:blaze 8.5 70.0 5.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:piglin 6.5 70.0 5.5 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b}");
      // Wait 130 ticks (>6.5s) so client-side advancement toasts ("We Need to Go Deeper") fade completely
      await ctrlB.send("WAIT_TICKS\t130");
      console.log("[capture]  -> capturing nether_dimension...");
      await ctrlB.send(`CAPTURE\tnether_dimension\t${path.join(gpuDir, "nether_dimension")}\t${path.join(stateDir, "nether_dimension.jsonl")}`);
      markScene("nether_dimension");

      // 10b. Nether Fortress & Nether Mobs Scene (ghast, wither_skeleton, magma_cube, strider, zombified_piglin)
      proxy.currentScene = "nether_mobs_fortress";
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t15");
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:nether_bricks");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 80 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 26 70 2 26 70 10 minecraft:nether_brick_fence");
      srvCmd("execute in minecraft:the_nether run fill 38 70 2 38 70 10 minecraft:nether_brick_fence");
      srvCmd("execute in minecraft:the_nether run setblock 28 70 4 minecraft:soul_lantern");
      srvCmd("execute in minecraft:the_nether run setblock 36 70 4 minecraft:shroomlight");
      srvCmd("execute in minecraft:the_nether run fill 28 69 -1 30 69 1 minecraft:crimson_nylium");
      srvCmd("execute in minecraft:the_nether run fill 34 69 -1 36 69 1 minecraft:warped_nylium");
      srvCmd("execute in minecraft:the_nether run setblock 32 69 2 minecraft:magma_block");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      srvCmd("execute in minecraft:the_nether run summon minecraft:wither_skeleton 30.0 70.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:zombified_piglin 35.0 70.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:magma_cube 32.5 70.0 4.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Size:2}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:strider 28.5 70.0 1.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:ghast 32.5 74.0 -2.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing nether_mobs_fortress...");
      await ctrlB.send(`CAPTURE\tnether_mobs_fortress\t${path.join(gpuDir, "nether_mobs_fortress")}\t${path.join(stateDir, "nether_mobs_fortress.jsonl")}`);
      markScene("nether_mobs_fortress");

      // 10c. Distinct Nether Biomes: Soul Sand Valley (cyan fog), Warped Forest (indigo fog), Basalt Deltas (ash fog)
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");
      proxy.currentScene = "nether_soul_sand_valley";
      srvCmd("execute in minecraft:the_nether run fillbiome 20 60 -15 48 90 20 minecraft:soul_sand_valley");
      await ctrlB.send("WAIT_BIOME\tminecraft:soul_sand_valley", 20_000);
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:soul_sand");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run setblock 30 70 4 minecraft:soul_fire");
      srvCmd("execute in minecraft:the_nether run setblock 34 70 4 minecraft:soul_fire");
      srvCmd("execute in minecraft:the_nether run fill 28 70 1 28 74 1 minecraft:bone_block");
      srvCmd("execute in minecraft:the_nether run fill 36 70 1 36 74 1 minecraft:bone_block");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing nether_soul_sand_valley...");
      await ctrlB.send(`CAPTURE\tnether_soul_sand_valley\t${path.join(gpuDir, "nether_soul_sand_valley")}\t${path.join(stateDir, "nether_soul_sand_valley.jsonl")}`);
      markScene("nether_soul_sand_valley");

      proxy.currentScene = "nether_warped_forest";
      srvCmd("execute in minecraft:the_nether run fillbiome 20 60 -15 48 90 20 minecraft:warped_forest");
      await ctrlB.send("WAIT_BIOME\tminecraft:warped_forest", 20_000);
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:warped_nylium");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 29 70 3 29 74 3 minecraft:warped_stem");
      srvCmd("execute in minecraft:the_nether run fill 28 73 2 30 75 4 minecraft:warped_wart_block");
      srvCmd("execute in minecraft:the_nether run setblock 32 70 4 minecraft:shroomlight");
      srvCmd("execute in minecraft:the_nether run fill 35 70 3 35 74 3 minecraft:warped_stem");
      srvCmd("execute in minecraft:the_nether run fill 34 73 2 36 75 4 minecraft:warped_wart_block");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing nether_warped_forest...");
      await ctrlB.send(`CAPTURE\tnether_warped_forest\t${path.join(gpuDir, "nether_warped_forest")}\t${path.join(stateDir, "nether_warped_forest.jsonl")}`);
      markScene("nether_warped_forest");

      proxy.currentScene = "nether_basalt_deltas";
      srvCmd("execute in minecraft:the_nether run fillbiome 20 60 -15 48 90 20 minecraft:basalt_deltas");
      await ctrlB.send("WAIT_BIOME\tminecraft:basalt_deltas", 20_000);
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:blackstone");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 29 70 3 29 74 3 minecraft:basalt");
      srvCmd("execute in minecraft:the_nether run fill 35 70 3 35 74 3 minecraft:basalt");
      srvCmd("execute in minecraft:the_nether run fill 31 69 2 33 69 4 minecraft:magma_block");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing nether_basalt_deltas...");
      await ctrlB.send(`CAPTURE\tnether_basalt_deltas\t${path.join(gpuDir, "nether_basalt_deltas")}\t${path.join(stateDir, "nether_basalt_deltas.jsonl")}`);
      markScene("nether_basalt_deltas");

      proxy.currentScene = "nether_crimson_forest";
      srvCmd("execute in minecraft:the_nether run fillbiome 20 60 -15 48 90 20 minecraft:crimson_forest");
      await ctrlB.send("WAIT_BIOME\tminecraft:crimson_forest", 20_000);
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:crimson_nylium");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 29 70 3 29 74 3 minecraft:crimson_stem");
      srvCmd("execute in minecraft:the_nether run fill 28 73 2 30 75 4 minecraft:nether_wart_block");
      srvCmd("execute in minecraft:the_nether run setblock 32 70 4 minecraft:shroomlight");
      srvCmd("execute in minecraft:the_nether run fill 35 70 3 35 74 3 minecraft:crimson_stem");
      srvCmd("execute in minecraft:the_nether run fill 34 73 2 36 75 4 minecraft:nether_wart_block");
      srvCmd("execute in minecraft:the_nether run summon minecraft:hoglin 31.0 70.0 4.5 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:piglin_brute 34.0 70.0 4.5 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b}");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t25");
      console.log("[capture]  -> capturing nether_crimson_forest...");
      await ctrlB.send(`CAPTURE\tnether_crimson_forest\t${path.join(gpuDir, "nether_crimson_forest")}\t${path.join(stateDir, "nether_crimson_forest.jsonl")}`);
      markScene("nether_crimson_forest");
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");

      // 10d. Nether Bastion Remnant (gilded blackstone, gold blocks, crying obsidian, respawn anchor, chains, piglin brutes)
      proxy.currentScene = "nether_bastion_gold_piglins";
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:polished_blackstone_bricks");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 29 70 2 35 73 2 minecraft:polished_blackstone_bricks");
      srvCmd("execute in minecraft:the_nether run setblock 30 71 2 minecraft:gilded_blackstone");
      srvCmd("execute in minecraft:the_nether run setblock 34 71 2 minecraft:gilded_blackstone");
      srvCmd("execute in minecraft:the_nether run fill 31 70 3 33 71 3 minecraft:gold_block");
      srvCmd("execute in minecraft:the_nether run setblock 30 70 4 minecraft:crying_obsidian");
      srvCmd("execute in minecraft:the_nether run setblock 34 70 4 minecraft:respawn_anchor[charges=4]");
      srvCmd("execute in minecraft:the_nether run setblock 32 73 4 minecraft:chain");
      srvCmd("execute in minecraft:the_nether run setblock 32 72 4 minecraft:soul_lantern[hanging=true]");
      srvCmd("execute in minecraft:the_nether run summon minecraft:piglin_brute 31.0 70.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b,HandItems:[{id:\"minecraft:golden_axe\",count:1},{}]}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:piglin 34.0 70.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b,HandItems:[{id:\"minecraft:golden_sword\",count:1},{}]}");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing nether_bastion_gold_piglins...");
      await ctrlB.send(`CAPTURE\tnether_bastion_gold_piglins\t${path.join(gpuDir, "nether_bastion_gold_piglins")}\t${path.join(stateDir, "nether_bastion_gold_piglins.jsonl")}`);
      markScene("nether_bastion_gold_piglins");
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");

      // 10e. Nether Lava Lake with Striders, Hoglin & Zoglin
      proxy.currentScene = "nether_strider_hoglin_zoglin";
      srvCmd("execute in minecraft:the_nether run fillbiome 20 60 -15 48 90 20 minecraft:nether_wastes");
      await ctrlB.send("WAIT_BIOME\tminecraft:nether_wastes", 20_000);
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:netherrack");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 27 69 1 37 69 5 minecraft:lava");
      srvCmd("execute in minecraft:the_nether run summon minecraft:strider 30.5 70.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Saddle:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:strider 34.5 70.0 3.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:zoglin 29.0 70.0 6.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:hoglin 36.0 70.0 6.0 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b}");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 6");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing nether_strider_hoglin_zoglin...");
      await ctrlB.send(`CAPTURE\tnether_strider_hoglin_zoglin\t${path.join(gpuDir, "nether_strider_hoglin_zoglin")}\t${path.join(stateDir, "nether_strider_hoglin_zoglin.jsonl")}`);
      markScene("nether_strider_hoglin_zoglin");
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");

      // 10f. Nether Blackstone Forge (ancient debris, netherite block, lodestone, gilded blackstone, respawn anchor, soul fire, piglin brute)
      proxy.currentScene = "nether_blackstone_forge";
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:cracked_polished_blackstone_bricks");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 76 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run fill 29 70 2 35 73 2 minecraft:polished_blackstone_bricks");
      srvCmd("execute in minecraft:the_nether run setblock 30 70 3 minecraft:ancient_debris");
      srvCmd("execute in minecraft:the_nether run setblock 31 70 3 minecraft:netherite_block");
      srvCmd("execute in minecraft:the_nether run setblock 32 70 3 minecraft:lodestone");
      srvCmd("execute in minecraft:the_nether run setblock 33 70 3 minecraft:smithing_table");
      srvCmd("execute in minecraft:the_nether run setblock 34 70 3 minecraft:respawn_anchor[charges=4]");
      srvCmd("execute in minecraft:the_nether run setblock 32 71 3 minecraft:soul_lantern");
      srvCmd("execute in minecraft:the_nether run summon minecraft:piglin_brute 32.5 70.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b,IsImmuneToZombification:1b}");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 8.5 180 2");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing nether_blackstone_forge...");
      await ctrlB.send(`CAPTURE\tnether_blackstone_forge\t${path.join(gpuDir, "nether_blackstone_forge")}\t${path.join(stateDir, "nether_blackstone_forge.jsonl")}`);
      markScene("nether_blackstone_forge");
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");

      // 10g. Nether Ghast, Large Magma Cube, Blaze & Wither Skeleton
      proxy.currentScene = "mobs_nether_ghast_magma";
      srvCmd("execute in minecraft:the_nether run fill 25 69 -5 39 69 12 minecraft:nether_bricks");
      srvCmd("execute in minecraft:the_nether run fill 25 70 -5 39 78 12 minecraft:air");
      srvCmd("execute in minecraft:the_nether run summon minecraft:ghast 32.5 73.5 2.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:magma_cube 29.5 70.0 4.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Size:3}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:blaze 35.5 70.5 4.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run summon minecraft:wither_skeleton 32.5 70.0 5.0 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_nether run tp TruthRecorder 32.5 70.0 9.0 180 -6");
      await ctrlB.send("WAIT_TICKS\t15");
      console.log("[capture]  -> capturing mobs_nether_ghast_magma...");
      await ctrlB.send(`CAPTURE\tmobs_nether_ghast_magma\t${path.join(gpuDir, "mobs_nether_ghast_magma")}\t${path.join(stateDir, "mobs_nether_ghast_magma.jsonl")}`);
      markScene("mobs_nether_ghast_magma");
      srvCmd("execute in minecraft:the_nether run kill @e[type=!minecraft:player]");

      // 11. End Dimension (tp FIRST so chunks load, THEN build End platform, wait for toasts to fade!)
      proxy.currentScene = "end_dimension";
      srvCmd("effect give TruthRecorder minecraft:instant_health 1 10 true");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 -10");
      await ctrlB.send("WAIT_DIM\tminecraft:the_end\t9", 60_000);
      await ctrlB.send("WAIT_TICKS\t10");
      srvCmd("execute in minecraft:the_end run fill -3 74 17 3 74 23 minecraft:end_stone");
      srvCmd("execute in minecraft:the_end run fill -3 75 15 3 82 23 minecraft:air");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 -10");
      srvCmd("execute in minecraft:the_end run summon minecraft:end_crystal 0.5 75.0 15.5");
      // Wait 130 ticks (>6.5s) so client-side advancement toast ("The End?") fades completely
      await ctrlB.send("WAIT_TICKS\t130");
      console.log("[capture]  -> capturing end_dimension...");
      await ctrlB.send(`CAPTURE\tend_dimension\t${path.join(gpuDir, "end_dimension")}\t${path.join(stateDir, "end_dimension.jsonl")}`);
      markScene("end_dimension");

      // 11b. Ender Dragon Close-Up (perched multi-part articulated dragon + end crystals!)
      proxy.currentScene = "end_dragon_closeup";
      srvCmd("execute in minecraft:the_end run summon minecraft:ender_dragon 0.5 76.0 9.0 {NoAI:1b,Invulnerable:1b,Silent:1b,DragonPhase:10}");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 -6");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing end_dragon_closeup...");
      await ctrlB.send(`CAPTURE\tend_dragon_closeup\t${path.join(gpuDir, "end_dragon_closeup")}\t${path.join(stateDir, "end_dragon_closeup.jsonl")}`);
      markScene("end_dragon_closeup");
      srvCmd("execute in minecraft:the_end run kill @e[type=minecraft:ender_dragon]");

      // 11c. End City Purpur Tower, Chorus Flora & Shulkers
      proxy.currentScene = "shulker_end_city";
      srvCmd("execute in minecraft:the_end run kill @e[type=minecraft:end_crystal]");
      srvCmd("execute in minecraft:the_end run fill -4 74 12 4 74 22 minecraft:end_stone_bricks");
      srvCmd("execute in minecraft:the_end run fill -4 75 12 4 82 22 minecraft:air");
      srvCmd("execute in minecraft:the_end run fill -3 75 14 -3 79 14 minecraft:purpur_pillar");
      srvCmd("execute in minecraft:the_end run fill 3 75 14 3 79 14 minecraft:purpur_pillar");
      srvCmd("execute in minecraft:the_end run fill -2 75 14 2 75 14 minecraft:purpur_block");
      srvCmd("execute in minecraft:the_end run fill -2 76 14 2 76 14 minecraft:magenta_stained_glass");
      srvCmd("execute in minecraft:the_end run setblock -1 75 15 minecraft:end_rod[facing=up]");
      srvCmd("execute in minecraft:the_end run setblock 1 75 15 minecraft:end_rod[facing=up]");
      srvCmd("execute in minecraft:the_end run setblock 0 75 15 minecraft:purple_shulker_box");
      srvCmd("execute in minecraft:the_end run setblock -2 75 16 minecraft:chorus_plant");
      srvCmd("execute in minecraft:the_end run setblock -2 76 16 minecraft:chorus_flower");
      srvCmd("execute in minecraft:the_end run summon minecraft:shulker -1.5 76.0 14.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Peek:60b,Color:10b}");
      srvCmd("execute in minecraft:the_end run summon minecraft:shulker 1.5 76.0 14.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Peek:80b,Color:2b}");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing shulker_end_city...");
      await ctrlB.send(`CAPTURE\tshulker_end_city\t${path.join(gpuDir, "shulker_end_city")}\t${path.join(stateDir, "shulker_end_city.jsonl")}`);
      markScene("shulker_end_city");
      srvCmd("execute in minecraft:the_end run kill @e[type=minecraft:shulker]");

      // 11d. End Gateway & End Portal Starfield Shader + Dragon Egg & Dragon Head
      proxy.currentScene = "end_gateway_and_portal";
      srvCmd("execute in minecraft:the_end run fill -4 75 12 4 82 22 minecraft:air");
      srvCmd("execute in minecraft:the_end run fill -2 74 14 2 74 18 minecraft:end_portal_frame[eye=true]");
      srvCmd("execute in minecraft:the_end run fill -1 74 15 1 74 17 minecraft:end_portal");
      srvCmd("execute in minecraft:the_end run setblock 0 76 14 minecraft:end_gateway");
      srvCmd("execute in minecraft:the_end run setblock 0 77 14 minecraft:bedrock");
      srvCmd("execute in minecraft:the_end run setblock 0 75 14 minecraft:bedrock");
      srvCmd("execute in minecraft:the_end run setblock -2 75 16 minecraft:dragon_egg");
      srvCmd("execute in minecraft:the_end run setblock 2 75 16 minecraft:dragon_head[rotation=8]");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 12");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing end_gateway_and_portal...");
      await ctrlB.send(`CAPTURE\tend_gateway_and_portal\t${path.join(gpuDir, "end_gateway_and_portal")}\t${path.join(stateDir, "end_gateway_and_portal.jsonl")}`);
      markScene("end_gateway_and_portal");

      // 11e. End Obsidian Pillars, Iron Bar Cages, End Crystals & Endermen
      proxy.currentScene = "end_obsidian_pillars_crystals";
      srvCmd("execute in minecraft:the_end run fill -4 75 12 4 82 22 minecraft:air");
      srvCmd("execute in minecraft:the_end run fill -3 75 13 -1 80 15 minecraft:obsidian");
      srvCmd("execute in minecraft:the_end run setblock -2 81 14 minecraft:bedrock");
      srvCmd("execute in minecraft:the_end run fill 1 75 13 3 79 15 minecraft:obsidian");
      srvCmd("execute in minecraft:the_end run setblock 2 80 14 minecraft:bedrock");
      srvCmd("execute in minecraft:the_end run summon minecraft:end_crystal -2.5 82.0 14.5 {ShowBottom:1b,BeamTarget:{X:2,Y:81,Z:14}}");
      srvCmd("execute in minecraft:the_end run summon minecraft:end_crystal 2.5 81.0 14.5 {ShowBottom:1b}");
      srvCmd("execute in minecraft:the_end run summon minecraft:enderman 0.5 75.0 15.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 -10");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing end_obsidian_pillars_crystals...");
      await ctrlB.send(`CAPTURE\tend_obsidian_pillars_crystals\t${path.join(gpuDir, "end_obsidian_pillars_crystals")}\t${path.join(stateDir, "end_obsidian_pillars_crystals.jsonl")}`);
      markScene("end_obsidian_pillars_crystals");
      srvCmd("execute in minecraft:the_end run kill @e[type=!minecraft:player]");

      // 11f. End Ship Deck with Elytra Item Frame, Brewing Stand, Ender Chest, Shulker & Dragon Head
      proxy.currentScene = "end_ship_elytra_gallery";
      srvCmd("execute in minecraft:the_end run fill -4 74 12 4 74 22 minecraft:purpur_block");
      srvCmd("execute in minecraft:the_end run fill -4 75 12 4 82 22 minecraft:air");
      srvCmd("execute in minecraft:the_end run fill -3 75 14 3 78 14 minecraft:purpur_block");
      srvCmd("execute in minecraft:the_end run setblock -2 75 15 minecraft:chest[facing=south]");
      srvCmd("execute in minecraft:the_end run setblock 2 75 15 minecraft:ender_chest[facing=south]");
      srvCmd("execute in minecraft:the_end run setblock 0 75 15 minecraft:brewing_stand");
      srvCmd("execute in minecraft:the_end run setblock -3 76 15 minecraft:magenta_stained_glass_pane");
      srvCmd("execute in minecraft:the_end run setblock 3 76 15 minecraft:magenta_stained_glass_pane");
      srvCmd("execute in minecraft:the_end run setblock 0 77 15 minecraft:end_rod[facing=south]");
      srvCmd('execute in minecraft:the_end run summon minecraft:item_frame 0.5 76.5 14.96875 {Facing:3b,Item:{id:"minecraft:elytra",count:1}}');
      srvCmd("execute in minecraft:the_end run summon minecraft:shulker -2.5 76.0 15.5 {NoAI:1b,Invulnerable:1b,Silent:1b,Peek:70b,Color:10b}");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 2");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing end_ship_elytra_gallery...");
      await ctrlB.send(`CAPTURE\tend_ship_elytra_gallery\t${path.join(gpuDir, "end_ship_elytra_gallery")}\t${path.join(stateDir, "end_ship_elytra_gallery.jsonl")}`);
      markScene("end_ship_elytra_gallery");
      srvCmd("execute in minecraft:the_end run kill @e[type=!minecraft:player]");

      // 11g. End Chorus Fruit Island (end_stone, chorus_plant, chorus_flower, purpur_pillar, end_rod, enderman)
      proxy.currentScene = "end_chorus_forest_island";
      srvCmd("execute in minecraft:the_end run fill -4 74 12 4 74 22 minecraft:end_stone");
      srvCmd("execute in minecraft:the_end run fill -4 75 12 4 82 22 minecraft:air");
      srvCmd("execute in minecraft:the_end run fill -2 75 15 -2 77 15 minecraft:chorus_plant[up=true,down=true]");
      srvCmd("execute in minecraft:the_end run setblock -2 78 15 minecraft:chorus_flower[age=5]");
      srvCmd("execute in minecraft:the_end run fill 2 75 15 2 77 15 minecraft:chorus_plant[up=true,down=true]");
      srvCmd("execute in minecraft:the_end run setblock 2 78 15 minecraft:chorus_flower[age=2]");
      srvCmd("execute in minecraft:the_end run setblock 0 75 15 minecraft:purpur_pillar");
      srvCmd("execute in minecraft:the_end run setblock 0 76 15 minecraft:end_rod[facing=up]");
      srvCmd("execute in minecraft:the_end run summon minecraft:enderman 0.5 75.0 16.5 {NoAI:1b,Invulnerable:1b,Silent:1b}");
      srvCmd("execute in minecraft:the_end run tp TruthRecorder 0.5 75.0 20.5 180 -4");
      await ctrlB.send("WAIT_TICKS\t12");
      console.log("[capture]  -> capturing end_chorus_forest_island...");
      await ctrlB.send(`CAPTURE\tend_chorus_forest_island\t${path.join(gpuDir, "end_chorus_forest_island")}\t${path.join(stateDir, "end_chorus_forest_island.jsonl")}`);
      markScene("end_chorus_forest_island");
      srvCmd("execute in minecraft:the_end run kill @e[type=!minecraft:player]");

      // 12. Real Death Screen (red translucent DeathScreen overlay + Respawn/Title buttons via real server kill!)
      proxy.currentScene = "hud_death_screen";
      srvCmd("effect clear TruthRecorder");
      srvCmd("kill TruthRecorder");
      await ctrlB.send("WAIT_SCREEN\t*", 15_000);
      await ctrlB.send("WAIT_TICKS\t8");
      console.log("[capture]  -> capturing hud_death_screen...");
      await ctrlB.send(`CAPTURE\thud_death_screen\t${path.join(gpuDir, "hud_death_screen")}\t${path.join(stateDir, "hud_death_screen.jsonl")}`);
      markScene("hud_death_screen");

      await ctrlB.send(`DUMP_SOUNDS\t${path.join(stateDir, "sound_events.jsonl")}`);
      await ctrlB.send("STOP");
      if (procB.exitCode === null) {
        await Promise.race([new Promise<void>((res) => procB.once("exit", () => res())), sleep(15_000)]);
      }
    } catch (e) {
      console.error("[capture] Phase B error:", e, "\n--- Phase B client log tail ---\n" + logB.slice(-2500), "\n--- Server log tail ---\n" + srvLog.slice(-1500));
      throw e;
    } finally {
      ctrlB.close();
      if (procB.exitCode === null) {
        killProcessTree(procB, path.basename(tmpDir));
        await Promise.race([new Promise<void>((res) => procB.once("exit", () => res())), sleep(5000)]);
      } else {
        killProcessTree(null, path.basename(tmpDir));
      }
      proxy.close();
      srvCmd("stop");
      await new Promise<void>((res) => {
        const t = setTimeout(() => { killProcessTree(srv, path.basename(tmpDir)); res(); }, 15_000);
        srv.once("exit", () => { clearTimeout(t); res(); });
      });
    }

    // Write raw Protocol 767 wire captures tapped directly from real stock server -> real stock client
    const fullWire = proxy.writeWireFile(path.join(wireDir, "session_play.wire"));
    const cfgWire = proxy.writeConfigWireFile(path.join(wireDir, "config_registries.wire"));
    const owWire = proxy.writeWireFile(path.join(wireDir, "overworld_day.wire"), (f) => f.scene === "overworld_day");
    const neWire = proxy.writeWireFile(path.join(wireDir, "nether_end.wire"), (f) => f.scene === "nether_dimension" || f.scene === "end_dimension");
    const wsWire = proxy.writeWireFile(path.join(wireDir, "workstations.wire"), (f) => f.scene === "workstations" || f.scene === "block_entities");
    console.log(`[capture] Tapped wire: full=${fullWire.frames} frames (${fullWire.bytes} B), cfg=${cfgWire.frames}, ow=${owWire.frames}, ne=${neWire.frames}, ws=${wsWire.frames}`);

    // Convert every captured RenderDoc .rdc to .zip.xml + .zip
    console.log(`[capture] Converting ${capturedScenes.length} RenderDoc .rdc captures to .zip.xml...`);
    const sceneArtifacts: Record<string, { rdc: string; xml: string; zip: string; state: string }> = {};
    for (const sc of capturedScenes) {
      const rdc = findCapturedRdc(gpuDir, sc);
      const { xmlPath, zipPath } = convertRdcToZipXml(rdc);
      sceneArtifacts[sc] = {
        rdc,
        xml: xmlPath,
        zip: zipPath,
        state: path.join(stateDir, `${sc}.jsonl`),
      };
      console.log(`  [${sc}] rdc=${fs.statSync(rdc).size} B, xml=${fs.statSync(xmlPath).size} B`);
    }

    // Hash every raw capture file into raw_manifest.json for independent audit
    const files: { rel: string; abs: string; size: number; sha256: string }[] = [];
    const walkRaw = (dir: string) => {
      for (const ent of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
        const full = path.join(dir, ent.name);
        if (ent.isDirectory()) walkRaw(full);
        else if (ent.name !== "raw_manifest.json") {
          files.push({
            rel: path.relative(rawDir, full).replace(/\\/g, "/"),
            abs: full,
            size: fs.statSync(full).size,
            sha256: sha256File(full),
          });
        }
      }
    };
    walkRaw(rawDir);

    const manifest = {
      schema: "mc-stock-1.21.1-raw-capture-v1",
      recorded_at: new Date().toISOString(),
      world_seed: seedArg,
      stock_client_jar: { path: clientJar, sha1: actualClientSha1 },
      stock_server_jar: { path: serverJar, sha1: actualServerSha1 },
      renderdoc_cmd: RENDERDOC_CMD,
      raw_dir: rawDir,
      scenes: capturedScenes,
      scene_wire_marks: proxy.sceneFrameMarks,
      wire_stats: { s2c_total: proxy.s2cCount, c2s_total: proxy.c2sCount, full_play_frames: fullWire.frames, config_registry_frames: cfgWire.frames },
      files,
    };
    fs.writeFileSync(path.join(rawDir, "raw_manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
    console.log(`[capture] DONE: ${capturedScenes.length} real stock scenes, ${files.length} raw capture files written to ${rawDir}`);
  } finally {
    killProcessTree(null, path.basename(tmpDir));
    await sleep(500);
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {}
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
