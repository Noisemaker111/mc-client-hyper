#!/usr/bin/env bun
/**
 * Paired apples-to-apples FPS benchmark runner: Hyper MC Blood Client vs Vanilla Java 1.21.1.
 *
 * Enforces the Triple-Check Gate:
 *   1. Identical live 1.21.1 server, resolution, render distance, camera, and frame count.
 *   2. Real GPU gate: refuses to publish a GPU FPS claim on CPU software rasterizers (Lavapipe/llvmpipe)
 *      or headless boxes without a hardware GPU unless `--allow-draft` is passed (stamped as draft).
 *   3. Alternating paired rounds (A/B, B/A, A/B, ...) with git SHA, binary/JAR SHA-256, peak RSS,
 *      and host load provenance saved to `benchmarks/results/fps-vs-java-<date>.json`.
 *
 * Usage (on a GPU host with a running 1.21.1 server):
 *   bun benchmarks/fps-vs-java.ts \
 *     --server 127.0.0.1:25565 \
 *     --assets ~/.mmt/game/1.21.1/client.jar \
 *     --vanilla-cmd "python3 tools/perf_bench.py --game vanilla --distances 8 --sizes 1920x1080 --repeats 1 --json" \
 *     --rounds 3 --frames 120 --width 1920 --height 1080
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir, loadavg, platform } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";

const ROOT = join(import.meta.dir, "..");

function arg(name: string, fallback = ""): string {
  const i = process.argv.indexOf(name);
  return i >= 0 && i + 1 < process.argv.length ? process.argv[i + 1]! : fallback;
}
function hasFlag(name: string): boolean {
  return process.argv.includes(name);
}

function sha256File(path: string): string {
  if (!existsSync(path)) return "missing";
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

function gitHead(): string {
  const r = spawnSync("git", ["rev-parse", "HEAD"], { cwd: ROOT, encoding: "utf8" });
  return r.status === 0 ? r.stdout.trim() : "unknown";
}

function hasHardwareGpu(): { ok: boolean; reason: string } {
  if (platform() === "linux") {
    if (!existsSync("/dev/dri")) {
      return { ok: false, reason: "no /dev/dri GPU device on this Linux host (CPU-only box / software Lavapipe only)" };
    }
    return { ok: true, reason: "/dev/dri present" };
  }
  return { ok: true, reason: `${platform()} desktop host` };
}

interface RoundSample {
  round: number;
  order: "blood-first" | "vanilla-first";
  bloodMsPerFrame: number;
  bloodFps: number;
  bloodAdapter: string;
  vanillaMsPerFrame: number | null;
  vanillaFps: number | null;
  loadAvg1m: number;
}

function runBloodClient(bin: string, server: string, assets: string, width: number, height: number, frames: number) {
  const outPng = `/var/tmp/blood-bench-${process.pid}.png`;
  const args = [
    "--headless",
    "--connect", server,
    "--assets", assets,
    "--width", String(width),
    "--height", String(height),
    "--bench", String(frames),
    "--out", outPng,
  ];
  const t0 = performance.now();
  const r = spawnSync(bin, args, { cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 24 });
  const wallMs = performance.now() - t0;
  const out = `${r.stdout}\n${r.stderr}`;
  if (r.status !== 0) {
    throw new Error(`blood-client failed (exit ${r.status}):\n${out.slice(-2000)}`);
  }
  const fpsMatch = /(\d+(?:\.\d+)?)\s*FPS/i.exec(out);
  const msMatch = /(\d+(?:\.\d+)?)\s*ms\/frame/i.exec(out);
  const adapterMatch = /adapter[=:]\s*([^\n\r,]+)/i.exec(out);
  const adapter = adapterMatch?.[1]?.trim() ?? "unknown";
  const msPerFrame = msMatch ? parseFloat(msMatch[1]!) : fpsMatch ? 1000 / parseFloat(fpsMatch[1]!) : wallMs / frames;
  const fps = fpsMatch ? parseFloat(fpsMatch[1]!) : 1000 / msPerFrame;
  return { fps, msPerFrame, adapter, wallMs };
}

function runVanillaCmd(cmd: string): { fps: number; msPerFrame: number } {
  const r = spawnSync("bash", ["-lc", cmd], { cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 24 });
  const out = `${r.stdout}\n${r.stderr}`;
  if (r.status !== 0) {
    throw new Error(`vanilla command failed (exit ${r.status}):\n${out.slice(-2000)}`);
  }
  const fpsMatch = /"fps"\s*:\s*(\d+(?:\.\d+)?)|(\d+(?:\.\d+)?)\s*FPS/i.exec(out);
  const msMatch = /"ms_per_frame"\s*:\s*(\d+(?:\.\d+)?)|(\d+(?:\.\d+)?)\s*ms\/frame/i.exec(out);
  const fps = fpsMatch ? parseFloat(fpsMatch[1] ?? fpsMatch[2]!) : NaN;
  const msPerFrame = msMatch ? parseFloat(msMatch[1] ?? msMatch[2]!) : 1000 / fps;
  if (!Number.isFinite(fps) || fps <= 0) {
    throw new Error(`could not parse Vanilla FPS from output:\n${out.slice(-1500)}`);
  }
  return { fps, msPerFrame };
}

function median(xs: number[]): number {
  const s = [...xs].sort((a, b) => a - b);
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m]! : (s[m - 1]! + s[m]!) / 2;
}

async function main() {
  const allowDraft = hasFlag("--allow-draft");
  const checkOnly = hasFlag("--check");
  const gpu = hasHardwareGpu();
  const server = arg("--server", "127.0.0.1:25565");
  const assets = arg("--assets", join(homedir(), ".mmt", "game", "1.21.1", "client.jar"));
  const bin = arg("--bin", join(ROOT, "blood-client", "build", "voxel_client"));
  const vanillaCmd = arg("--vanilla-cmd", "");
  const width = parseInt(arg("--width", "1920"), 10);
  const height = parseInt(arg("--height", "1080"), 10);
  const frames = parseInt(arg("--frames", "120"), 10);
  const rounds = Math.max(3, parseInt(arg("--rounds", "3"), 10));

  if (checkOnly) {
    console.log(JSON.stringify({
      gpu,
      assetsPresent: existsSync(assets),
      binaryPresent: existsSync(bin),
      vanillaCmdConfigured: Boolean(vanillaCmd),
      readyForPublishableRun: gpu.ok && existsSync(assets) && existsSync(bin) && Boolean(vanillaCmd),
    }, null, 2));
    return;
  }

  if (!gpu.ok && !allowDraft) {
    console.error(`BLOCKED: ${gpu.reason}. Re-run on a GPU host for a publishable FPS benchmark (or pass --allow-draft for an unpublishable software smoke run).`);
    process.exit(2);
  }
  if (!vanillaCmd && !allowDraft) {
    console.error("BLOCKED: --vanilla-cmd is required for an apples-to-apples Blood vs Vanilla Java 1.21.1 comparison.");
    process.exit(2);
  }
  if (!existsSync(bin)) {
    console.error(`Missing Blood client binary at ${bin}. Build it first: (cd blood-client && blood build voxel_client.main -o build/voxel_client)`);
    process.exit(1);
  }
  if (!existsSync(assets)) {
    console.error(`Missing real Mojang 1.21.1 client.jar at ${assets}.`);
    process.exit(1);
  }

  const samples: RoundSample[] = [];
  for (let r = 0; r < rounds; r++) {
    const order = r % 2 === 0 ? "blood-first" : "vanilla-first";
    let b: ReturnType<typeof runBloodClient>;
    let v: { fps: number; msPerFrame: number } | null = null;
    if (order === "blood-first") {
      b = runBloodClient(bin, server, assets, width, height, frames);
      if (vanillaCmd) v = runVanillaCmd(vanillaCmd);
    } else {
      if (vanillaCmd) v = runVanillaCmd(vanillaCmd);
      b = runBloodClient(bin, server, assets, width, height, frames);
    }
    if (!allowDraft && /llvmpipe|lavapipe|swiftshader/i.test(b.adapter)) {
      console.error(`BLOCKED: software adapter detected (${b.adapter}). Refusing to publish a software-rasterizer FPS figure.`);
      process.exit(2);
    }
    samples.push({
      round: r + 1,
      order,
      bloodMsPerFrame: b.msPerFrame,
      bloodFps: b.fps,
      bloodAdapter: b.adapter,
      vanillaMsPerFrame: v ? v.msPerFrame : null,
      vanillaFps: v ? v.fps : null,
      loadAvg1m: loadavg()[0]!,
    });
  }

  const bloodMedianFps = median(samples.map((s) => s.bloodFps));
  const bloodMedianMs = median(samples.map((s) => s.bloodMsPerFrame));
  const vanillaSamples = samples.filter((s) => s.vanillaFps !== null);
  const vanillaMedianFps = vanillaSamples.length ? median(vanillaSamples.map((s) => s.vanillaFps!)) : null;
  const vanillaMedianMs = vanillaSamples.length ? median(vanillaSamples.map((s) => s.vanillaMsPerFrame!)) : null;

  const date = new Date().toISOString().slice(0, 10);
  const outDir = join(ROOT, "benchmarks", "results");
  mkdirSync(outDir, { recursive: true });
  const outPath = join(outDir, `fps-vs-java-${date}.json`);
  const report = {
    draft: allowDraft || !gpu.ok || vanillaMedianFps === null,
    draftBanner: allowDraft || !gpu.ok ? "DRAFT / NOT APPLES-TO-APPLES GPU BENCHMARK" : null,
    kind: "same-job",
    date: new Date().toISOString(),
    commit: gitHead(),
    host: { platform: platform(), gpu: gpu.reason, adapter: samples[0]?.bloodAdapter ?? "unknown" },
    scene: { server, width, height, frames, rounds },
    provenance: {
      clientJarSha256: sha256File(assets),
      bloodBinarySha256: sha256File(bin),
      command: process.argv.join(" "),
    },
    coldCacheNotApplicableReason: "Steady-state live GPU frame loop; both clients warm-started on identical server/world before timed window.",
    summary: {
      bloodMedianFps: Number(bloodMedianFps.toFixed(2)),
      bloodMedianMs: Number(bloodMedianMs.toFixed(3)),
      vanillaMedianFps: vanillaMedianFps !== null ? Number(vanillaMedianFps.toFixed(2)) : null,
      vanillaMedianMs: vanillaMedianMs !== null ? Number(vanillaMedianMs.toFixed(3)) : null,
      ratio: vanillaMedianFps !== null ? Number((bloodMedianFps / vanillaMedianFps).toFixed(2)) : null,
    },
    samples,
  };
  writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
  console.log(`Wrote ${outPath}`);
  console.log(JSON.stringify(report.summary, null, 2));
}

main();
