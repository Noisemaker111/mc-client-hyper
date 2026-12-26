#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer (v3 — 100% External GPU & Wire Capture, ZERO Self-Grading)
 *
 * NEVER calls `--truth-probe` and NEVER reads self-reported JSON from `blood-client`.
 * Captures `blood-client` externally the EXACT SAME WAY Stock Minecraft 1.21.1 is captured:
 *   1. Starts an in-process Protocol 767 Stock-Wire Replay Server serving the EXACT real Stock
 *      Minecraft 1.21.1 Login/Config/Play packets captured from real `server.jar` -> `client.jar`.
 *   2. Launches real `blood-client --headless --connect 127.0.0.1:<port> --assets 1.21.1/client.jar
 *      --width 1280 --height 720 --eye ... --look ...` at the exact locked Stock camera poses.
 *   3. Wraps `wgpu-native` transparently via `wgpu_spy` (`WGPU_NATIVE_LIB` -> `WGPU_REAL_LIB`) to
 *      capture straight off the real GPU:
 *        - Full 1280x720 RGBA8 color backbuffer (`color_tex` via `CopyTextureToBuffer`)
 *        - Full 1280x720 uncleared float32 hardware depth buffer (`depth_tex` upgraded to
 *          `Depth32Float | CopySrc` and copied right after the 3D world render pass)
 *        - Actual draw calls, drawn vertices/indices, drawn WGSL pipelines, texture uploads,
 *          and 352-byte `Uniforms` buffer writes
 *        - Fair same-scene uncapped GPU frame time / FPS (timed BEFORE readback, reported
 *          separately under `telemetry.fps` per PLAN.md #9 — never folded into pass/fail!)
 *   4. Records real C2S Protocol 767 packets sent back over TCP by `blood-client` (Login, Config,
 *      ConfirmTeleport, ChatMessage, PlayerAction dig, UseItemOn place/interact, SetCarriedItem).
 *
 * ZERO static constant-table checks. ZERO client self-grading.
 * Builders cannot edit this file or truth-pack/* (cryptographically locked by `door`).
 */
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { spawn, spawnSync } from "node:child_process";

interface FeatureResult {
  id: string;
  family: string;
  pass: boolean;
  detail: string;
}

interface SpyFramebuffer {
  grid_rgb_16x9: [number, number, number][];
  rgb_80x45_hex?: string;
  edge_80x45_hex?: string;
  sky_band_rgb: [number, number, number];
  horizon_band_rgb: [number, number, number];
  horizon_edge_mae: number;
  ground_band_rgb: [number, number, number];
  hud_hotbar_rgb: [number, number, number];
  hud_hotbar_edge_mae: number;
  crosshair_contrast: number;
  center_panel_rgb: [number, number, number];
  outer_scrim_luma: number;
  boss_bar_magenta_frac: number;
}

interface SpyDepth {
  sky_frac: number;
  geo_frac: number;
  geo_p10: number;
  geo_p50: number;
  geo_p90: number;
  grid_occ_16x9: number[];
  occ_80x45_hex?: string;
  depth_80x45_hex?: string;
}

interface SpyFrame {
  idx: number;
  passes: number;
  draws: number;
  verts: number;
  gpu_ms: number;
  pipes: string[];
  has_uni: number;
  u: {
    fog_end: number;
    fog_start: number;
    tan_hf: number;
    aspect: number;
    fog_rgb: [number, number, number];
    dim: number;
    sky_rgb: [number, number, number];
    sky_cycle: [number, number, number, number];
    weather: [number, number, number, number];
    vp_nz: number;
  } | null;
}

interface WgpuSpySummary {
  deviceCreated: boolean;
  shaderCount: number;
  hasColor1280x720: boolean;
  hasDepth1280x720: boolean;
  hasNonZeroTexUpload: boolean;
  frames: SpyFrame[];
  fb: SpyFramebuffer | null;
  depth: SpyDepth | null;
}

const ROOT = path.resolve(import.meta.dir, "..");
const REC_DIR = path.join(ROOT, "truth-pack", "recordings");
const CLIENT_PKG_DIR = path.join(ROOT, "blood-client");
const DEFAULT_HELDOUT = path.join(os.homedir(), ".mc-client-recorder", "heldout", "stock_1_21_1_heldout.json");

/**
 * Audit Bar #4: Every non-exact tolerance is explicitly declared and justified here.
 */
export const LENIENCIES: Record<string, { tol: number; reason: string }> = {
  fb_rgb_80x45_mae: { tol: 0.045, reason: "80x45 (16x16px tile) RGB MAE across full 1280x720 framebuffer vs real Stock PNG" },
  fb_rgb_80x45_p99: { tol: 0.140, reason: "99th-percentile 16x16px tile RGB error (catches missing entities, hand, HUD, text, fog)" },
  fb_rgb_80x45_corr: { tol: 0.150, reason: "1 - Pearson r (>= 0.85) across 3,600 luminance tiles" },
  fb_edge_80x45_mae: { tol: 0.035, reason: "80x45 internal high-frequency gradient MAE (catches missing icons, text, particles, rain)" },
  fb_edge_80x45_p998: { tol: 0.150, reason: "99.8th-percentile 16x16px tile edge error (discriminates all container screens & small icons/titles)" },
  depth_occ_80x45_mae: { tol: 0.055, reason: "80x45 hardware depth-buffer geometry occupancy MAE across 3,600 tiles" },
  depth_val_80x45_p99: { tol: 0.100, reason: "99th-percentile 16x16px tile hardware depth error (catches missing entities/hand/geometry)" },
  depth_spread_min: { tol: 0.002, reason: "minimum hardware depth spread (geo_p90 - geo_p10) to reject constant-depth stubs" },
};

/**
 * Transparent C11 WebGPU C API interposer compiled once into `~/.cache/truth-pack-build/wgpu-spy/`.
 * Forwards every WebGPU call to the real `WGPU_REAL_LIB` driver while externally capturing:
 *   - Real 1280x720 RGBA8 color backbuffer (full 16x9 grid + sky/horizon/ground/HUD/crosshair/UI/boss-bar regions)
 *   - Real 1280x720 uncleared Depth32Float hardware depth buffer (sky_frac, geo_p50, 16x9 occupancy silhouette)
 *   - Real drawn WGSL pipelines, draw counts, vertex counts, texture uploads, 352-byte Uniforms, and GPU frame ms.
 */
const WGPU_SPY_C = `
#define WGPU_SHARED_LIBRARY
#define WGPU_IMPLEMENTATION
#define WGPU_SKIP_DECLARATIONS
#include <stdio.h>
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <webgpu/webgpu.h>
#ifdef _WIN32
#include <windows.h>
typedef HMODULE DynLib;
static DynLib spy_open(const char *p) { return LoadLibraryA(p); }
static void *spy_sym(DynLib l, const char *s) { return (void *)GetProcAddress(l, s); }
static double spy_now_ms(void) {
    static LARGE_INTEGER freq;
    if (!freq.QuadPart) QueryPerformanceFrequency(&freq);
    LARGE_INTEGER c; QueryPerformanceCounter(&c);
    return (double)c.QuadPart * 1000.0 / (double)freq.QuadPart;
}
#else
#include <dlfcn.h>
#include <time.h>
typedef void *DynLib;
static DynLib spy_open(const char *p) { return dlopen(p, RTLD_NOW | RTLD_LOCAL); }
static void *spy_sym(DynLib l, const char *s) { return dlsym(l, s); }
static double spy_now_ms(void) {
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
}
#endif

typedef uint64_t WGPUSubmissionIndex;
typedef WGPUBool (*ProcDevicePoll)(WGPUDevice, WGPUBool, WGPUSubmissionIndex const *);

#define SPY_PROCS(X) \\
    X(CreateInstance, wgpuCreateInstance) X(InstanceRequestAdapter, wgpuInstanceRequestAdapter) X(InstanceCreateSurface, wgpuInstanceCreateSurface) X(InstanceRelease, wgpuInstanceRelease) \\
    X(AdapterGetInfo, wgpuAdapterGetInfo) X(AdapterInfoFreeMembers, wgpuAdapterInfoFreeMembers) X(AdapterRequestDevice, wgpuAdapterRequestDevice) X(AdapterRelease, wgpuAdapterRelease) \\
    X(DeviceGetQueue, wgpuDeviceGetQueue) X(DeviceCreateShaderModule, wgpuDeviceCreateShaderModule) X(DeviceCreateBindGroupLayout, wgpuDeviceCreateBindGroupLayout) X(DeviceCreatePipelineLayout, wgpuDeviceCreatePipelineLayout) \\
    X(DeviceCreateRenderPipeline, wgpuDeviceCreateRenderPipeline) X(DeviceCreateBuffer, wgpuDeviceCreateBuffer) X(DeviceCreateTexture, wgpuDeviceCreateTexture) X(DeviceCreateSampler, wgpuDeviceCreateSampler) \\
    X(DeviceCreateBindGroup, wgpuDeviceCreateBindGroup) X(DeviceCreateCommandEncoder, wgpuDeviceCreateCommandEncoder) X(DeviceRelease, wgpuDeviceRelease) X(QueueWriteBuffer, wgpuQueueWriteBuffer) \\
    X(QueueWriteTexture, wgpuQueueWriteTexture) X(QueueSubmit, wgpuQueueSubmit) X(QueueRelease, wgpuQueueRelease) X(TextureCreateView, wgpuTextureCreateView) \\
    X(TextureRelease, wgpuTextureRelease) X(TextureViewRelease, wgpuTextureViewRelease) X(BufferMapAsync, wgpuBufferMapAsync) X(BufferGetConstMappedRange, wgpuBufferGetConstMappedRange) \\
    X(BufferUnmap, wgpuBufferUnmap) X(BufferRelease, wgpuBufferRelease) X(SamplerRelease, wgpuSamplerRelease) X(ShaderModuleRelease, wgpuShaderModuleRelease) \\
    X(BindGroupLayoutRelease, wgpuBindGroupLayoutRelease) X(PipelineLayoutRelease, wgpuPipelineLayoutRelease) X(BindGroupRelease, wgpuBindGroupRelease) X(RenderPipelineRelease, wgpuRenderPipelineRelease) \\
    X(CommandEncoderBeginRenderPass, wgpuCommandEncoderBeginRenderPass) X(CommandEncoderCopyTextureToBuffer, wgpuCommandEncoderCopyTextureToBuffer) X(CommandEncoderFinish, wgpuCommandEncoderFinish) X(CommandEncoderRelease, wgpuCommandEncoderRelease) \\
    X(CommandBufferRelease, wgpuCommandBufferRelease) X(RenderPassEncoderSetPipeline, wgpuRenderPassEncoderSetPipeline) X(RenderPassEncoderSetBindGroup, wgpuRenderPassEncoderSetBindGroup) X(RenderPassEncoderSetVertexBuffer, wgpuRenderPassEncoderSetVertexBuffer) \\
    X(RenderPassEncoderSetIndexBuffer, wgpuRenderPassEncoderSetIndexBuffer) X(RenderPassEncoderDraw, wgpuRenderPassEncoderDraw) X(RenderPassEncoderDrawIndexed, wgpuRenderPassEncoderDrawIndexed) X(RenderPassEncoderEnd, wgpuRenderPassEncoderEnd) \\
    X(RenderPassEncoderRelease, wgpuRenderPassEncoderRelease) X(SurfaceConfigure, wgpuSurfaceConfigure) X(SurfaceGetCurrentTexture, wgpuSurfaceGetCurrentTexture) X(SurfacePresent, wgpuSurfacePresent) X(SurfaceRelease, wgpuSurfaceRelease)

static struct {
    DynLib lib;
#define D(T, fn) WGPUProc##T fn;
    SPY_PROCS(D)
#undef D
    ProcDevicePoll wgpuDevicePoll;
    FILE *log;
    int inited;
    WGPUDevice dev;
    WGPUTexture color_tex;
    WGPUTextureFormat color_fmt;
    WGPUTexture depth_tex;
    WGPUBuffer color_rb;
    WGPUBuffer depth_rb;
    WGPUCommandEncoder cur_enc;
    int pass_has_color;
    int pass_has_depth;
    int depth_copied_enc;
    int color_copied_enc;
    int captured_fb;
    int frame_idx;
    int cur_passes;
    int cur_draws;
    uint64_t cur_verts;
    int has_uni;
    float last_uni[88];
    WGPUBuffer uni_bufs[64];
    int uni_buf_count;
    struct { WGPURenderPipeline ptr; char fs[48]; } pipes[64];
    int pipe_count;
    char cur_pipe[48];
    char frame_pipes[32][48];
    int frame_pipe_count;
} S;

typedef struct { int done; int ok; } SpyMap;
static void spy_on_map(WGPUMapAsyncStatus st, WGPUStringView m, void *u1, void *u2) {
    (void)m; (void)u2;
    SpyMap *sm = (SpyMap *)u1;
    sm->ok = (st == WGPUMapAsyncStatus_Success);
    sm->done = 1;
}

static void spy_init(void) {
    if (S.inited) return;
    S.inited = 1;
    const char *real_path = getenv("WGPU_REAL_LIB");
    if (real_path && real_path[0]) S.lib = spy_open(real_path);
    if (!S.lib) return;
#define L(T, fn) S.fn = (WGPUProc##T)spy_sym(S.lib, #fn);
    SPY_PROCS(L)
#undef L
    S.wgpuDevicePoll = (ProcDevicePoll)spy_sym(S.lib, "wgpuDevicePoll");
    const char *log_path = getenv("WGPU_SPY_LOG");
    if (log_path && log_path[0]) S.log = fopen(log_path, "wb");
}

static void add_frame_pipe(const char *fs) {
    if (!fs || !fs[0]) return;
    for (int i = 0; i < S.frame_pipe_count; i++) if (strcmp(S.frame_pipes[i], fs) == 0) return;
    if (S.frame_pipe_count < 32) {
        strncpy(S.frame_pipes[S.frame_pipe_count], fs, 47);
        S.frame_pipes[S.frame_pipe_count][47] = '\\0';
        S.frame_pipe_count++;
    }
}

static float safe_f(float v) { return isfinite(v) ? v : 0.0f; }

static void ensure_rb_bufs(void) {
    if (!S.dev) return;
    uint64_t sz = 1280ULL * 4ULL * 720ULL;
    if (!S.color_rb) {
        WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT;
        bd.size = sz; bd.usage = WGPUBufferUsage_CopyDst | WGPUBufferUsage_MapRead;
        S.color_rb = S.wgpuDeviceCreateBuffer(S.dev, &bd);
    }
    if (!S.depth_rb) {
        WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT;
        bd.size = sz; bd.usage = WGPUBufferUsage_CopyDst | WGPUBufferUsage_MapRead;
        S.depth_rb = S.wgpuDeviceCreateBuffer(S.dev, &bd);
    }
}

static void emit_color_analysis(const uint8_t *px, int is_bgra) {
    const int W = 1280, H = 720;
    #define PX_R(x,y) (px[((y)*W+(x))*4 + (is_bgra ? 2 : 0)])
    #define PX_G(x,y) (px[((y)*W+(x))*4 + 1])
    #define PX_B(x,y) (px[((y)*W+(x))*4 + (is_bgra ? 0 : 2)])

    fprintf(S.log, "{\\"ev\\":\\"fb\\",\\"grid_rgb_16x9\\":[");
    for (int gy = 0; gy < 9; gy++) {
        for (int gx = 0; gx < 16; gx++) {
            uint64_t sr = 0, sg = 0, sb = 0, n = 0;
            for (int y = gy * 80; y < (gy + 1) * 80; y++) {
                for (int x = gx * 80; x < (gx + 1) * 80; x++) {
                    sr += PX_R(x, y); sg += PX_G(x, y); sb += PX_B(x, y); n++;
                }
            }
            int idx = gy * 16 + gx;
            fprintf(S.log, "%s[%u,%u,%u]", idx ? "," : "", (unsigned)((sr + n/2)/n), (unsigned)((sg + n/2)/n), (unsigned)((sb + n/2)/n));
        }
    }

    double reg_r[6], reg_g[6], reg_b[6], reg_edge[6], reg_luma[6];
    const int boxes[6][4] = {
        {160, 40, 1120, 280},   /* 0: sky */
        {160, 280, 1120, 540},  /* 1: horizon */
        {160, 540, 1120, 665},  /* 2: ground */
        {458, 676, 822, 720},   /* 3: hotbar */
        {464, 194, 816, 526},   /* 4: center panel */
        {40, 120, 300, 600},    /* 5: outer scrim */
    };
    for (int bi = 0; bi < 6; bi++) {
        int x0 = boxes[bi][0], y0 = boxes[bi][1], x1 = boxes[bi][2], y1 = boxes[bi][3];
        double sr = 0, sg = 0, sb = 0, es = 0;
        uint64_t n = 0, en = 0;
        for (int y = y0; y < y1; y++) {
            for (int x = x0; x < x1; x++) {
                int r = PX_R(x, y), g = PX_G(x, y), b = PX_B(x, y);
                sr += r; sg += g; sb += b; n++;
                if (x + 1 < x1) {
                    int r2 = PX_R(x + 1, y), g2 = PX_G(x + 1, y), b2 = PX_B(x + 1, y);
                    es += (abs(r - r2) + abs(g - g2) + abs(b - b2)) / (3.0 * 255.0);
                    en++;
                }
            }
        }
        reg_r[bi] = sr / (n * 255.0); reg_g[bi] = sg / (n * 255.0); reg_b[bi] = sb / (n * 255.0);
        reg_edge[bi] = en ? (es / en) : 0.0;
        reg_luma[bi] = (0.299 * sr + 0.587 * sg + 0.114 * sb) / (n * 255.0);
    }

    double rSum = 0; uint64_t rN = 0, cN = 0;
    for (int y = 336; y < 384; y++) {
        for (int x = 616; x < 664; x++) {
            double lum = (0.299 * PX_R(x, y) + 0.587 * PX_G(x, y) + 0.114 * PX_B(x, y)) / 255.0;
            if (!(x >= 632 && x < 648 && y >= 352 && y < 368)) { rSum += lum; rN++; }
        }
    }
    double rMean = rN ? (rSum / rN) : 0.0;
    double cDiff = 0;
    for (int y = 352; y < 368; y++) {
        for (int x = 632; x < 648; x++) {
            double lum = (0.299 * PX_R(x, y) + 0.587 * PX_G(x, y) + 0.114 * PX_B(x, y)) / 255.0;
            cDiff += fabs(lum - rMean); cN++;
        }
    }
    double cross_c = cN ? (cDiff / cN) : 0.0;

    uint64_t mag = 0, bbN = 0;
    for (int y = 18; y < 34; y++) {
        for (int x = 458; x < 822; x++) {
            int r = PX_R(x, y), g = PX_G(x, y), b = PX_B(x, y);
            if (r > 110 && b > 110 && g < 80) mag++;
            bbN++;
        }
    }

    fprintf(S.log, "],\\"sky_band_rgb\\":[%.4f,%.4f,%.4f],\\"horizon_band_rgb\\":[%.4f,%.4f,%.4f],\\"horizon_edge_mae\\":%.5f,\\"ground_band_rgb\\":[%.4f,%.4f,%.4f],\\"hud_hotbar_rgb\\":[%.4f,%.4f,%.4f],\\"hud_hotbar_edge_mae\\":%.5f,\\"crosshair_contrast\\":%.5f,\\"center_panel_rgb\\":[%.4f,%.4f,%.4f],\\"outer_scrim_luma\\":%.4f,\\"boss_bar_magenta_frac\\":%.5f",
        reg_r[0], reg_g[0], reg_b[0],
        reg_r[1], reg_g[1], reg_b[1], reg_edge[1],
        reg_r[2], reg_g[2], reg_b[2],
        reg_r[3], reg_g[3], reg_b[3], reg_edge[3],
        cross_c,
        reg_r[4], reg_g[4], reg_b[4], reg_luma[5],
        bbN ? ((double)mag / (double)bbN) : 0.0);
    /* Exact 80x45 (16x16px tile) RGB + internal H+V gradient edge maps matching extract.ts */
    static const char HEX[] = "0123456789abcdef";
    static char rgb_hex[80 * 45 * 6 + 1];
    static char edge_hex[80 * 45 * 2 + 1];
    for (int gy = 0; gy < 45; gy++) {
        for (int gx = 0; gx < 80; gx++) {
            uint64_t sr = 0, sg = 0, sb = 0, n = 0;
            double es = 0.0; uint64_t en = 0;
            int y0 = gy * 16, y1 = y0 + 16;
            int x0 = gx * 16, x1 = x0 + 16;
            for (int y = y0; y < y1; y++) {
                for (int x = x0; x < x1; x++) {
                    int r = PX_R(x, y), g = PX_G(x, y), b = PX_B(x, y);
                    sr += r; sg += g; sb += b; n++;
                    if (x + 1 < x1) {
                        es += (abs(r - PX_R(x + 1, y)) + abs(g - PX_G(x + 1, y)) + abs(b - PX_B(x + 1, y))) / 3.0;
                        en++;
                    }
                    if (y + 1 < y1) {
                        es += (abs(r - PX_R(x, y + 1)) + abs(g - PX_G(x, y + 1)) + abs(b - PX_B(x, y + 1))) / 3.0;
                        en++;
                    }
                }
            }
            int idx = gy * 80 + gx;
            unsigned mr = (unsigned)((sr + n/2) / n); if (mr > 255) mr = 255;
            unsigned mg = (unsigned)((sg + n/2) / n); if (mg > 255) mg = 255;
            unsigned mb = (unsigned)((sb + n/2) / n); if (mb > 255) mb = 255;
            int ev = (int)((en ? (es / (double)en) : 0.0) * 4.0 + 0.5);
            if (ev < 0) ev = 0; if (ev > 255) ev = 255;
            rgb_hex[idx * 6 + 0] = HEX[mr >> 4]; rgb_hex[idx * 6 + 1] = HEX[mr & 15];
            rgb_hex[idx * 6 + 2] = HEX[mg >> 4]; rgb_hex[idx * 6 + 3] = HEX[mg & 15];
            rgb_hex[idx * 6 + 4] = HEX[mb >> 4]; rgb_hex[idx * 6 + 5] = HEX[mb & 15];
            edge_hex[idx * 2 + 0] = HEX[ev >> 4]; edge_hex[idx * 2 + 1] = HEX[ev & 15];
        }
    }
    rgb_hex[80 * 45 * 6] = '\\0';
    edge_hex[80 * 45 * 2] = '\\0';
    fprintf(S.log, ",\\"rgb_80x45_hex\\":\\"%s\\",\\"edge_80x45_hex\\":\\"%s\\"}\\n", rgb_hex, edge_hex);
    fflush(S.log);
    #undef PX_R
    #undef PX_G
    #undef PX_B
}

static int cmp_f32(const void *a, const void *b) {
    float fa = *(const float *)a, fb = *(const float *)b;
    return (fa > fb) - (fa < fb);
}

static void emit_depth_analysis(const float *d) {
    const int W = 1280, H = 720, N = W * H;
    uint64_t sky = 0, geo_n = 0;
    /* Strided sample (every 4th pixel = 230k samples) for exact fast median */
    static float sample_buf[240000];
    uint64_t s_n = 0;
    for (int i = 0; i < N; i++) {
        float v = d[i];
        if (v >= 0.9999f) sky++;
        else if (v > 0.0001f) {
            geo_n++;
            if ((i & 3) == 0 && s_n < 240000) sample_buf[s_n++] = v;
        }
    }
    float p10 = 1.0f, p50 = 1.0f, p90 = 1.0f;
    if (s_n > 0) {
        qsort(sample_buf, (size_t)s_n, sizeof(float), cmp_f32);
        p10 = sample_buf[s_n / 10];
        p50 = sample_buf[s_n / 2];
        p90 = sample_buf[(s_n * 9) / 10];
    }
    fprintf(S.log, "{\\"ev\\":\\"depth\\",\\"sky_frac\\":%.5f,\\"geo_frac\\":%.5f,\\"geo_p10\\":%.5f,\\"geo_p50\\":%.5f,\\"geo_p90\\":%.5f,\\"grid_occ_16x9\\":[",
        (double)sky / (double)N, (double)geo_n / (double)N, (double)p10, (double)p50, (double)p90);
    for (int gy = 0; gy < 9; gy++) {
        for (int gx = 0; gx < 16; gx++) {
            uint64_t occ = 0, cnt = 0;
            for (int y = gy * 80; y < (gy + 1) * 80; y++) {
                for (int x = gx * 80; x < (gx + 1) * 80; x++) {
                    if (d[y * W + x] < 0.9999f) occ++;
                    cnt++;
                }
            }
            int idx = gy * 16 + gx;
            fprintf(S.log, "%s%u", idx ? "," : "", (unsigned)((occ * 100 + cnt/2) / cnt));
        }
    }
    static const char DHEX[] = "0123456789abcdef";
    static char occ_hex[80 * 45 * 2 + 1];
    static char dval_hex[80 * 45 * 2 + 1];
    for (int gy = 0; gy < 45; gy++) {
        for (int gx = 0; gx < 80; gx++) {
            uint64_t occ = 0, cnt = 0;
            double sd = 0.0;
            for (int y = gy * 16; y < (gy + 1) * 16; y++) {
                for (int x = gx * 16; x < (gx + 1) * 16; x++) {
                    float v = d[y * W + x];
                    if (v < 0.9999f) occ++;
                    if (v < 0.0f) v = 0.0f;
                    if (v > 1.0f) v = 1.0f;
                    sd += (double)v;
                    cnt++;
                }
            }
            int idx = gy * 80 + gx;
            unsigned ov = (unsigned)((occ * 255 + cnt / 2) / cnt); if (ov > 255) ov = 255;
            unsigned dv = (unsigned)((sd / (double)cnt) * 255.0 + 0.5); if (dv > 255) dv = 255;
            occ_hex[idx * 2 + 0] = DHEX[ov >> 4]; occ_hex[idx * 2 + 1] = DHEX[ov & 15];
            dval_hex[idx * 2 + 0] = DHEX[dv >> 4]; dval_hex[idx * 2 + 1] = DHEX[dv & 15];
        }
    }
    occ_hex[80 * 45 * 2] = '\\0';
    dval_hex[80 * 45 * 2] = '\\0';
    fprintf(S.log, "],\\"occ_80x45_hex\\":\\"%s\\",\\"depth_80x45_hex\\":\\"%s\\"}\\n", occ_hex, dval_hex);
    fflush(S.log);
}

/* Pass-through wrappers */
WGPU_EXPORT WGPUInstance wgpuCreateInstance(WGPUInstanceDescriptor const *d) { spy_init(); return S.wgpuCreateInstance ? S.wgpuCreateInstance(d) : NULL; }
WGPU_EXPORT WGPUFuture wgpuInstanceRequestAdapter(WGPUInstance a, WGPURequestAdapterOptions const *b, WGPURequestAdapterCallbackInfo c) { spy_init(); return S.wgpuInstanceRequestAdapter(a, b, c); }
WGPU_EXPORT WGPUSurface wgpuInstanceCreateSurface(WGPUInstance a, WGPUSurfaceDescriptor const *b) { spy_init(); return S.wgpuInstanceCreateSurface(a, b); }
WGPU_EXPORT void wgpuInstanceRelease(WGPUInstance a) { spy_init(); S.wgpuInstanceRelease(a); }
WGPU_EXPORT WGPUStatus wgpuAdapterGetInfo(WGPUAdapter a, WGPUAdapterInfo *b) { spy_init(); return S.wgpuAdapterGetInfo(a, b); }
WGPU_EXPORT void wgpuAdapterInfoFreeMembers(WGPUAdapterInfo a) { spy_init(); S.wgpuAdapterInfoFreeMembers(a); }
WGPU_EXPORT WGPUFuture wgpuAdapterRequestDevice(WGPUAdapter a, WGPUDeviceDescriptor const *b, WGPURequestDeviceCallbackInfo c) { spy_init(); return S.wgpuAdapterRequestDevice(a, b, c); }
WGPU_EXPORT void wgpuAdapterRelease(WGPUAdapter a) { spy_init(); S.wgpuAdapterRelease(a); }
WGPU_EXPORT WGPUBindGroupLayout wgpuDeviceCreateBindGroupLayout(WGPUDevice a, WGPUBindGroupLayoutDescriptor const *b) { spy_init(); return S.wgpuDeviceCreateBindGroupLayout(a, b); }
WGPU_EXPORT WGPUPipelineLayout wgpuDeviceCreatePipelineLayout(WGPUDevice a, WGPUPipelineLayoutDescriptor const *b) { spy_init(); return S.wgpuDeviceCreatePipelineLayout(a, b); }
WGPU_EXPORT WGPUSampler wgpuDeviceCreateSampler(WGPUDevice a, WGPUSamplerDescriptor const *b) { spy_init(); return S.wgpuDeviceCreateSampler(a, b); }
WGPU_EXPORT WGPUBindGroup wgpuDeviceCreateBindGroup(WGPUDevice a, WGPUBindGroupDescriptor const *b) { spy_init(); return S.wgpuDeviceCreateBindGroup(a, b); }
WGPU_EXPORT void wgpuDeviceRelease(WGPUDevice a) {
    spy_init();
    if (S.color_rb) { S.wgpuBufferRelease(S.color_rb); S.color_rb = NULL; }
    if (S.depth_rb) { S.wgpuBufferRelease(S.depth_rb); S.depth_rb = NULL; }
    S.color_tex = NULL; S.depth_tex = NULL; S.dev = NULL;
    S.wgpuDeviceRelease(a);
}
WGPU_EXPORT void wgpuQueueRelease(WGPUQueue a) { spy_init(); S.wgpuQueueRelease(a); }
WGPU_EXPORT WGPUTextureView wgpuTextureCreateView(WGPUTexture a, WGPUTextureViewDescriptor const *b) { spy_init(); return S.wgpuTextureCreateView(a, b); }
WGPU_EXPORT void wgpuTextureRelease(WGPUTexture a) {
    spy_init();
    if (a == S.color_tex) S.color_tex = NULL;
    if (a == S.depth_tex) S.depth_tex = NULL;
    S.wgpuTextureRelease(a);
}
WGPU_EXPORT void wgpuTextureViewRelease(WGPUTextureView a) { spy_init(); S.wgpuTextureViewRelease(a); }
WGPU_EXPORT WGPUFuture wgpuBufferMapAsync(WGPUBuffer a, WGPUMapMode b, size_t c, size_t d, WGPUBufferMapCallbackInfo e) { spy_init(); return S.wgpuBufferMapAsync(a, b, c, d, e); }
WGPU_EXPORT void const *wgpuBufferGetConstMappedRange(WGPUBuffer a, size_t b, size_t c) { spy_init(); return S.wgpuBufferGetConstMappedRange(a, b, c); }
WGPU_EXPORT void wgpuBufferUnmap(WGPUBuffer a) { spy_init(); S.wgpuBufferUnmap(a); }
WGPU_EXPORT void wgpuBufferRelease(WGPUBuffer a) { spy_init(); S.wgpuBufferRelease(a); }
WGPU_EXPORT void wgpuSamplerRelease(WGPUSampler a) { spy_init(); S.wgpuSamplerRelease(a); }
WGPU_EXPORT void wgpuShaderModuleRelease(WGPUShaderModule a) { spy_init(); S.wgpuShaderModuleRelease(a); }
WGPU_EXPORT void wgpuBindGroupLayoutRelease(WGPUBindGroupLayout a) { spy_init(); S.wgpuBindGroupLayoutRelease(a); }
WGPU_EXPORT void wgpuPipelineLayoutRelease(WGPUPipelineLayout a) { spy_init(); S.wgpuPipelineLayoutRelease(a); }
WGPU_EXPORT void wgpuBindGroupRelease(WGPUBindGroup a) { spy_init(); S.wgpuBindGroupRelease(a); }
WGPU_EXPORT void wgpuRenderPipelineRelease(WGPURenderPipeline a) { spy_init(); S.wgpuRenderPipelineRelease(a); }
WGPU_EXPORT void wgpuCommandEncoderRelease(WGPUCommandEncoder a) { spy_init(); if (a == S.cur_enc) S.cur_enc = NULL; S.wgpuCommandEncoderRelease(a); }
WGPU_EXPORT void wgpuCommandBufferRelease(WGPUCommandBuffer a) { spy_init(); S.wgpuCommandBufferRelease(a); }
WGPU_EXPORT void wgpuRenderPassEncoderSetBindGroup(WGPURenderPassEncoder a, uint32_t b, WGPUBindGroup c, size_t d, uint32_t const *e) { spy_init(); S.wgpuRenderPassEncoderSetBindGroup(a, b, c, d, e); }
WGPU_EXPORT void wgpuRenderPassEncoderSetVertexBuffer(WGPURenderPassEncoder a, uint32_t b, WGPUBuffer c, uint64_t d, uint64_t e) { spy_init(); S.wgpuRenderPassEncoderSetVertexBuffer(a, b, c, d, e); }
WGPU_EXPORT void wgpuRenderPassEncoderSetIndexBuffer(WGPURenderPassEncoder a, WGPUBuffer b, WGPUIndexFormat c, uint64_t d, uint64_t e) { spy_init(); S.wgpuRenderPassEncoderSetIndexBuffer(a, b, c, d, e); }
WGPU_EXPORT void wgpuRenderPassEncoderRelease(WGPURenderPassEncoder a) { spy_init(); S.wgpuRenderPassEncoderRelease(a); }
WGPU_EXPORT void wgpuSurfaceConfigure(WGPUSurface a, WGPUSurfaceConfiguration const *b) { spy_init(); S.wgpuSurfaceConfigure(a, b); }
WGPU_EXPORT void wgpuSurfaceGetCurrentTexture(WGPUSurface a, WGPUSurfaceTexture *b) { spy_init(); S.wgpuSurfaceGetCurrentTexture(a, b); }
WGPU_EXPORT WGPUStatus wgpuSurfacePresent(WGPUSurface a) { spy_init(); return S.wgpuSurfacePresent(a); }
WGPU_EXPORT void wgpuSurfaceRelease(WGPUSurface a) { spy_init(); S.wgpuSurfaceRelease(a); }
WGPU_EXPORT WGPUBool wgpuDevicePoll(WGPUDevice a, WGPUBool b, WGPUSubmissionIndex const *c) { spy_init(); return S.wgpuDevicePoll(a, b, c); }

/* Instrumented GPU calls */
WGPU_EXPORT WGPUQueue wgpuDeviceGetQueue(WGPUDevice a) {
    spy_init();
    S.dev = a;
    WGPUQueue q = S.wgpuDeviceGetQueue(a);
    if (q && S.log) { fprintf(S.log, "{\\"ev\\":\\"device\\",\\"ok\\":1}\\n"); fflush(S.log); }
    return q;
}
WGPU_EXPORT WGPUShaderModule wgpuDeviceCreateShaderModule(WGPUDevice a, WGPUShaderModuleDescriptor const *b) {
    spy_init();
    WGPUShaderModule m = S.wgpuDeviceCreateShaderModule(a, b);
    if (m && S.log) { fprintf(S.log, "{\\"ev\\":\\"shader\\"}\\n"); fflush(S.log); }
    return m;
}
WGPU_EXPORT WGPUTexture wgpuDeviceCreateTexture(WGPUDevice a, WGPUTextureDescriptor const *b) {
    spy_init();
    S.dev = a;
    WGPUTextureDescriptor td;
    WGPUTextureDescriptor const *use = b;
    int is_main_depth = 0, is_main_color = 0;
    if (b && b->size.width == 1280 && b->size.height == 720) {
        td = *b;
        if (td.format == WGPUTextureFormat_Depth24Plus || td.format == WGPUTextureFormat_Depth32Float) {
            td.format = WGPUTextureFormat_Depth32Float;
            td.usage |= WGPUTextureUsage_CopySrc;
            is_main_depth = 1;
            use = &td;
        } else if (td.usage & WGPUTextureUsage_RenderAttachment) {
            td.usage |= WGPUTextureUsage_CopySrc;
            is_main_color = 1;
            use = &td;
        }
    }
    WGPUTexture t = S.wgpuDeviceCreateTexture(a, use);
    if (t && use) {
        if (is_main_depth) S.depth_tex = t;
        if (is_main_color) { S.color_tex = t; S.color_fmt = use->format; }
        if (S.log) {
            fprintf(S.log, "{\\"ev\\":\\"tex\\",\\"w\\":%u,\\"h\\":%u,\\"fmt\\":%u,\\"usage\\":%llu}\\n",
                use->size.width, use->size.height, (unsigned)use->format, (unsigned long long)use->usage);
            fflush(S.log);
        }
    }
    return t;
}
WGPU_EXPORT WGPUBuffer wgpuDeviceCreateBuffer(WGPUDevice a, WGPUBufferDescriptor const *b) {
    spy_init();
    WGPUBuffer buf = S.wgpuDeviceCreateBuffer(a, b);
    if (buf && b && (b->usage & WGPUBufferUsage_Uniform) && S.uni_buf_count < 64) {
        S.uni_bufs[S.uni_buf_count++] = buf;
    }
    return buf;
}
WGPU_EXPORT WGPURenderPipeline wgpuDeviceCreateRenderPipeline(WGPUDevice a, WGPURenderPipelineDescriptor const *b) {
    spy_init();
    WGPURenderPipelineDescriptor rpd;
    WGPUDepthStencilState dss;
    WGPURenderPipelineDescriptor const *use = b;
    if (b && b->depthStencil && b->depthStencil->format == WGPUTextureFormat_Depth24Plus) {
        rpd = *b;
        dss = *b->depthStencil;
        dss.format = WGPUTextureFormat_Depth32Float;
        rpd.depthStencil = &dss;
        use = &rpd;
    }
    WGPURenderPipeline p = S.wgpuDeviceCreateRenderPipeline(a, use);
    if (p && use && S.pipe_count < 64) {
        S.pipes[S.pipe_count].ptr = p;
        S.pipes[S.pipe_count].fs[0] = '\\0';
        if (use->fragment && use->fragment->entryPoint.data && use->fragment->entryPoint.length > 0) {
            size_t n = use->fragment->entryPoint.length < 47 ? use->fragment->entryPoint.length : 47;
            memcpy(S.pipes[S.pipe_count].fs, use->fragment->entryPoint.data, n);
            S.pipes[S.pipe_count].fs[n] = '\\0';
        } else if (use->vertex.entryPoint.data && use->vertex.entryPoint.length > 0) {
            size_t n = use->vertex.entryPoint.length < 47 ? use->vertex.entryPoint.length : 47;
            memcpy(S.pipes[S.pipe_count].fs, use->vertex.entryPoint.data, n);
            S.pipes[S.pipe_count].fs[n] = '\\0';
        }
        S.pipe_count++;
    }
    return p;
}
WGPU_EXPORT WGPUCommandEncoder wgpuDeviceCreateCommandEncoder(WGPUDevice a, WGPUCommandEncoderDescriptor const *b) {
    spy_init();
    WGPUCommandEncoder enc = S.wgpuDeviceCreateCommandEncoder(a, b);
    S.cur_enc = enc;
    S.depth_copied_enc = 0;
    S.color_copied_enc = 0;
    return enc;
}
WGPU_EXPORT void wgpuQueueWriteTexture(WGPUQueue q, WGPUTexelCopyTextureInfo const *dst, void const *data, size_t dataSize, WGPUTexelCopyBufferLayout const *layout, WGPUExtent3D const *ext) {
    spy_init();
    if (S.log && data && dataSize > 0 && ext) {
        const uint8_t *bytes = (const uint8_t *)data;
        size_t step = dataSize > 4096 ? (dataSize / 4096) : 1;
        size_t nz = 0;
        for (size_t i = 0; i < dataSize; i += step) if (bytes[i] != 0) nz++;
        fprintf(S.log, "{\\"ev\\":\\"write_tex\\",\\"w\\":%u,\\"h\\":%u,\\"bytes\\":%zu,\\"nz\\":%zu}\\n",
            ext->width, ext->height, dataSize, nz);
        fflush(S.log);
    }
    S.wgpuQueueWriteTexture(q, dst, data, dataSize, layout, ext);
}
WGPU_EXPORT void wgpuQueueWriteBuffer(WGPUQueue q, WGPUBuffer buf, uint64_t off, void const *data, size_t size) {
    spy_init();
    if (data && off == 0 && size >= 336 && size <= 512) {
        int is_uni = 0;
        for (int i = 0; i < S.uni_buf_count; i++) if (S.uni_bufs[i] == buf) { is_uni = 1; break; }
        if (is_uni) {
            memset(S.last_uni, 0, sizeof(S.last_uni));
            memcpy(S.last_uni, data, size < sizeof(S.last_uni) ? size : sizeof(S.last_uni));
            S.has_uni = 1;
        }
    }
    S.wgpuQueueWriteBuffer(q, buf, off, data, size);
}
WGPU_EXPORT WGPURenderPassEncoder wgpuCommandEncoderBeginRenderPass(WGPUCommandEncoder enc, WGPURenderPassDescriptor const *desc) {
    spy_init();
    S.cur_passes++;
    S.cur_pipe[0] = '\\0';
    S.pass_has_color = (desc && desc->colorAttachmentCount > 0) ? 1 : 0;
    S.pass_has_depth = (desc && desc->depthStencilAttachment != NULL) ? 1 : 0;
    return S.wgpuCommandEncoderBeginRenderPass(enc, desc);
}
WGPU_EXPORT void wgpuCommandEncoderCopyTextureToBuffer(WGPUCommandEncoder enc, WGPUTexelCopyTextureInfo const *src, WGPUTexelCopyBufferInfo const *dst, WGPUExtent3D const *ext) {
    spy_init();
    S.wgpuCommandEncoderCopyTextureToBuffer(enc, src, dst, ext);
}
WGPU_EXPORT void wgpuRenderPassEncoderSetPipeline(WGPURenderPassEncoder pass, WGPURenderPipeline p) {
    spy_init();
    S.cur_pipe[0] = '\\0';
    for (int i = 0; i < S.pipe_count; i++) {
        if (S.pipes[i].ptr == p) { strncpy(S.cur_pipe, S.pipes[i].fs, 47); S.cur_pipe[47] = '\\0'; break; }
    }
    S.wgpuRenderPassEncoderSetPipeline(pass, p);
}
WGPU_EXPORT void wgpuRenderPassEncoderDraw(WGPURenderPassEncoder pass, uint32_t vc, uint32_t ic, uint32_t fv, uint32_t fi) {
    spy_init();
    if (vc > 0 && ic > 0) {
        S.cur_draws++;
        S.cur_verts += (uint64_t)vc * (uint64_t)ic;
        add_frame_pipe(S.cur_pipe);
    }
    S.wgpuRenderPassEncoderDraw(pass, vc, ic, fv, fi);
}
WGPU_EXPORT void wgpuRenderPassEncoderDrawIndexed(WGPURenderPassEncoder pass, uint32_t idx, uint32_t ic, uint32_t fi, int32_t bv, uint32_t finst) {
    spy_init();
    if (idx > 0 && ic > 0) {
        S.cur_draws++;
        S.cur_verts += (uint64_t)idx * (uint64_t)ic;
        add_frame_pipe(S.cur_pipe);
    }
    S.wgpuRenderPassEncoderDrawIndexed(pass, idx, ic, fi, bv, finst);
}
WGPU_EXPORT void wgpuRenderPassEncoderEnd(WGPURenderPassEncoder pass) {
    spy_init();
    S.wgpuRenderPassEncoderEnd(pass);
    /* Capture uncleared 3D world hardware depth right after first color+depth render pass! */
    if (!S.captured_fb && !S.depth_copied_enc && S.pass_has_color && S.pass_has_depth && S.cur_enc && S.depth_tex && S.cur_draws > 0) {
        ensure_rb_bufs();
        if (S.depth_rb) {
            WGPUTexelCopyTextureInfo src = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
            src.texture = S.depth_tex; src.aspect = WGPUTextureAspect_DepthOnly;
            WGPUTexelCopyBufferInfo dst = WGPU_TEXEL_COPY_BUFFER_INFO_INIT;
            dst.buffer = S.depth_rb; dst.layout.bytesPerRow = 1280 * 4; dst.layout.rowsPerImage = 720;
            WGPUExtent3D ext = { 1280, 720, 1 };
            S.wgpuCommandEncoderCopyTextureToBuffer(S.cur_enc, &src, &dst, &ext);
            S.depth_copied_enc = 1;
        }
    }
}
WGPU_EXPORT WGPUCommandBuffer wgpuCommandEncoderFinish(WGPUCommandEncoder enc, WGPUCommandBufferDescriptor const *desc) {
    spy_init();
    /* Capture final 1280x720 RGBA/BGRA color backbuffer (with world + viewmodel + HUD) on frame 0! */
    if (!S.captured_fb && !S.color_copied_enc && S.color_tex && S.cur_draws > 0) {
        ensure_rb_bufs();
        if (S.color_rb) {
            WGPUTexelCopyTextureInfo src = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
            src.texture = S.color_tex; src.aspect = WGPUTextureAspect_All;
            WGPUTexelCopyBufferInfo dst = WGPU_TEXEL_COPY_BUFFER_INFO_INIT;
            dst.buffer = S.color_rb; dst.layout.bytesPerRow = 1280 * 4; dst.layout.rowsPerImage = 720;
            WGPUExtent3D ext = { 1280, 720, 1 };
            S.wgpuCommandEncoderCopyTextureToBuffer(enc, &src, &dst, &ext);
            S.color_copied_enc = 1;
        }
    }
    return S.wgpuCommandEncoderFinish(enc, desc);
}
WGPU_EXPORT void wgpuQueueSubmit(WGPUQueue q, size_t cmdCount, WGPUCommandBuffer const *cmds) {
    spy_init();
    double t0 = spy_now_ms();
    S.wgpuQueueSubmit(q, cmdCount, cmds);
    if (cmdCount > 0 && S.dev && S.wgpuDevicePoll) S.wgpuDevicePoll(S.dev, WGPU_TRUE, NULL);
    double gpu_ms = spy_now_ms() - t0;

    if (cmdCount > 0 && S.log) {
        int vp_nz = 0;
        for (int i = 0; i < 16; i++) if (isfinite(S.last_uni[i]) && fabsf(S.last_uni[i]) > 1e-6f) { vp_nz = 1; break; }
        fprintf(S.log, "{\\"ev\\":\\"frame\\",\\"idx\\":%d,\\"passes\\":%d,\\"draws\\":%d,\\"verts\\":%llu,\\"gpu_ms\\":%.4f,\\"pipes\\":[",
            S.frame_idx++, S.cur_passes, S.cur_draws, (unsigned long long)S.cur_verts, gpu_ms);
        for (int i = 0; i < S.frame_pipe_count; i++) fprintf(S.log, "%s\\"%s\\"", i ? "," : "", S.frame_pipes[i]);
        if (S.has_uni) {
            fprintf(S.log, "],\\"has_uni\\":1,\\"u\\":{\\"fog_end\\":%.4f,\\"fog_start\\":%.4f,\\"tan_hf\\":%.6f,\\"aspect\\":%.6f,\\"fog_rgb\\":[%.5f,%.5f,%.5f],\\"dim\\":%.2f,\\"sky_rgb\\":[%.5f,%.5f,%.5f],\\"sky_cycle\\":[%.5f,%.5f,%.5f,%.2f],\\"weather\\":[%.5f,%.5f,%.5f,%.5f],\\"vp_nz\\":%d}}\\n",
                safe_f(S.last_uni[19]), safe_f(S.last_uni[23]), safe_f(S.last_uni[27]), safe_f(S.last_uni[31]),
                safe_f(S.last_uni[60]), safe_f(S.last_uni[61]), safe_f(S.last_uni[62]), safe_f(S.last_uni[63]),
                safe_f(S.last_uni[64]), safe_f(S.last_uni[65]), safe_f(S.last_uni[66]),
                safe_f(S.last_uni[72]), safe_f(S.last_uni[73]), safe_f(S.last_uni[74]), safe_f(S.last_uni[75]),
                safe_f(S.last_uni[84]), safe_f(S.last_uni[85]), safe_f(S.last_uni[86]), safe_f(S.last_uni[87]),
                vp_nz);
        } else {
            fprintf(S.log, "],\\"has_uni\\":0,\\"u\\":null}\\n");
        }
        fflush(S.log);

        if (!S.captured_fb && (S.color_copied_enc || S.depth_copied_enc) && S.dev) {
            S.captured_fb = 1;
            uint64_t sz = 1280ULL * 4ULL * 720ULL;
            if (S.color_copied_enc && S.color_rb) {
                SpyMap sm = {0, 0};
                WGPUBufferMapCallbackInfo mcb = WGPU_BUFFER_MAP_CALLBACK_INFO_INIT;
                mcb.mode = WGPUCallbackMode_AllowSpontaneous; mcb.callback = spy_on_map; mcb.userdata1 = &sm;
                S.wgpuBufferMapAsync(S.color_rb, WGPUMapMode_Read, 0, (size_t)sz, mcb);
                S.wgpuDevicePoll(S.dev, WGPU_TRUE, NULL);
                if (sm.ok) {
                    const uint8_t *px = (const uint8_t *)S.wgpuBufferGetConstMappedRange(S.color_rb, 0, (size_t)sz);
                    if (px) emit_color_analysis(px, (S.color_fmt == WGPUTextureFormat_BGRA8Unorm || S.color_fmt == WGPUTextureFormat_BGRA8UnormSrgb));
                    S.wgpuBufferUnmap(S.color_rb);
                }
            }
            if (S.depth_copied_enc && S.depth_rb) {
                SpyMap sm = {0, 0};
                WGPUBufferMapCallbackInfo mcb = WGPU_BUFFER_MAP_CALLBACK_INFO_INIT;
                mcb.mode = WGPUCallbackMode_AllowSpontaneous; mcb.callback = spy_on_map; mcb.userdata1 = &sm;
                S.wgpuBufferMapAsync(S.depth_rb, WGPUMapMode_Read, 0, (size_t)sz, mcb);
                S.wgpuDevicePoll(S.dev, WGPU_TRUE, NULL);
                if (sm.ok) {
                    const float *df = (const float *)S.wgpuBufferGetConstMappedRange(S.depth_rb, 0, (size_t)sz);
                    if (df) emit_depth_analysis(df);
                    S.wgpuBufferUnmap(S.depth_rb);
                }
            }
        }
        S.cur_passes = 0; S.cur_draws = 0; S.cur_verts = 0; S.frame_pipe_count = 0;
    }
}
`;

let cachedSpyInfo: { spyLib: string; realLib: string } | null | undefined = undefined;

function ensureWgpuSpy(): { spyLib: string; realLib: string } | null {
  if (cachedSpyInfo !== undefined) return cachedSpyInfo;
  const home = os.homedir();
  const realCands = process.platform === "win32"
    ? [process.env.WGPU_REAL_LIB, process.env.WGPU_NATIVE_LIB, path.join(home, ".cache", "wgpu-native-win", "lib", "wgpu_native.dll")]
    : [process.env.WGPU_REAL_LIB, process.env.WGPU_NATIVE_LIB, path.join(home, ".cache", "wgpu-native", "lib", "libwgpu_native.so")];
  const realLib = realCands.find((p): p is string => Boolean(p && fs.existsSync(p)));
  if (!realLib) {
    cachedSpyInfo = null;
    return null;
  }
  const spyDir = path.join(home, ".cache", "truth-pack-build", "wgpu-spy");
  fs.mkdirSync(spyDir, { recursive: true });
  const hash = crypto.createHash("sha256").update(WGPU_SPY_C).digest("hex").slice(0, 12);
  const ext = process.platform === "win32" ? ".dll" : ".so";
  const spyLib = path.join(spyDir, `wgpu_spy_${hash}${ext}`);
  if (!fs.existsSync(spyLib)) {
    const tmpTag = `${process.pid}_${Math.random().toString(36).slice(2, 8)}`;
    const srcPath = path.join(spyDir, `wgpu_spy_${hash}_${tmpTag}.c`);
    const tmpLib = path.join(spyDir, `wgpu_spy_${hash}_${tmpTag}${ext}`);
    fs.writeFileSync(srcPath, WGPU_SPY_C, "utf8");
    const incDir = path.join(ROOT, "blood-client", "client", "c", "include");
    const cc = process.platform === "win32" ? "clang" : "cc";
    const ccArgs = process.platform === "win32"
      ? ["-shared", "-O2", "-Wno-deprecated-declarations", "-I", incDir, srcPath, "-o", tmpLib]
      : ["-shared", "-fPIC", "-O2", "-I", incDir, srcPath, "-ldl", "-lm", "-o", tmpLib];
    const r = spawnSync(cc, ccArgs, { encoding: "utf8", windowsHide: true, timeout: 60_000 });
    try { fs.rmSync(srcPath, { force: true }); } catch {}
    if (r.status !== 0 || !fs.existsSync(tmpLib)) {
      try { fs.rmSync(tmpLib, { force: true }); } catch {}
      if (!fs.existsSync(spyLib)) {
        throw new Error(`Failed to compile wgpu_spy interposer (${cc}):\n${r.stderr || r.stdout}`);
      }
    } else {
      try {
        fs.renameSync(tmpLib, spyLib);
      } catch {
        try { fs.rmSync(tmpLib, { force: true }); } catch {}
        if (!fs.existsSync(spyLib)) throw new Error(`Failed to publish wgpu_spy interposer to ${spyLib}`);
      }
    }
  }
  cachedSpyInfo = { spyLib, realLib };
  return cachedSpyInfo;
}

function parseSpyLog(logPath: string): WgpuSpySummary {
  const out: WgpuSpySummary = {
    deviceCreated: false,
    shaderCount: 0,
    hasColor1280x720: false,
    hasDepth1280x720: false,
    hasNonZeroTexUpload: false,
    frames: [],
    fb: null,
    depth: null,
  };
  if (!fs.existsSync(logPath)) return out;
  for (const line of fs.readFileSync(logPath, "utf8").split(/\r?\n/)) {
    if (!line.trim()) continue;
    let ev: any;
    try { ev = JSON.parse(line); } catch { continue; }
    if (ev.ev === "device" && ev.ok === 1) out.deviceCreated = true;
    else if (ev.ev === "shader") out.shaderCount++;
    else if (ev.ev === "tex" && ev.w === 1280 && ev.h === 720) {
      if (ev.fmt >= 45 && ev.fmt <= 49) out.hasDepth1280x720 = true;
      else out.hasColor1280x720 = true;
    } else if (ev.ev === "write_tex" && ev.nz > 0 && ev.bytes >= 1024) {
      out.hasNonZeroTexUpload = true;
    } else if (ev.ev === "frame") {
      out.frames.push(ev as SpyFrame);
    } else if (ev.ev === "fb") {
      out.fb = ev as SpyFramebuffer;
    } else if (ev.ev === "depth") {
      out.depth = ev as SpyDepth;
    }
  }
  return out;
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
  let num = 0, shift = 0, pos = off;
  while (pos < buf.length) {
    const b = buf[pos++];
    num |= (b & 0x7f) << shift;
    if ((b & 0x80) === 0) return { val: num | 0, next: pos };
    shift += 7;
    if (shift >= 35) return null;
  }
  return null;
}

function mcPacket(id: number, payload: Buffer): Buffer {
  const body = Buffer.concat([writeVarInt(id), payload]);
  return Buffer.concat([writeVarInt(body.length), body]);
}

function loadLengthPrefixedFrames(gzB64Path: string): Buffer[] {
  const gz = Buffer.from(fs.readFileSync(gzB64Path, "utf8").trim(), "base64");
  const raw = zlib.gunzipSync(gz);
  const frames: Buffer[] = [];
  let pos = 0;
  while (pos + 4 <= raw.length) {
    const fl = raw.readUInt32LE(pos);
    pos += 4;
    if (fl === 0 || pos + fl > raw.length) break;
    frames.push(raw.subarray(pos, pos + fl));
    pos += fl;
  }
  return frames;
}

function loadChunkPack(gzB64Path: string): Map<string, Buffer> {
  const map = new Map<string, Buffer>();
  const gz = Buffer.from(fs.readFileSync(gzB64Path, "utf8").trim(), "base64");
  const raw = zlib.gunzipSync(gz);
  let pos = 0;
  while (pos + 28 <= raw.length) {
    const key = raw.subarray(pos, pos + 24).toString("ascii");
    pos += 24;
    const fl = raw.readUInt32LE(pos);
    pos += 4;
    if (fl === 0 || pos + fl > raw.length) break;
    map.set(key, raw.subarray(pos, pos + fl));
    pos += fl;
  }
  return map;
}

function resolveSceneWireFrames(wireInfo: any, wireDir: string, chunkPack: Map<string, Buffer> | null): Buffer[] {
  const nonChunk = loadLengthPrefixedFrames(path.join(wireDir, wireInfo.file));
  if (!Array.isArray(wireInfo.chunk_hashes) || !chunkPack) return nonChunk;
  const hc = typeof wireInfo.header_count === "number" ? wireInfo.header_count : 1;
  const resolvedChunks: Buffer[] = [];
  for (const h of wireInfo.chunk_hashes) {
    const buf = chunkPack.get(h);
    if (!buf) throw new Error(`Missing chunk hash ${h} in chunk pack for ${wireInfo.file}`);
    resolvedChunks.push(buf);
  }
  return [...nonChunk.slice(0, hc), ...resolvedChunks, ...nonChunk.slice(hc)];
}

interface ReplayResult {
  rc: number;
  spy: WgpuSpySummary;
  handshakeCompleted: boolean;
  c2sPlay: { id: number; payload: Buffer }[];
  expectedTeleportId: number | null;
}

/**
 * Runs REAL `blood-client --headless --connect 127.0.0.1:<port>` against our in-process Protocol 767
 * Stock-Wire Replay Server and captures real GPU framebuffers, hardware depth, pipelines, uniforms,
 * GPU frame timing, and C2S wire packets externally. NEVER calls `--truth-probe`.
 */
async function runHeadlessScene(
  exe: string,
  jarPath: string,
  configFrames: Buffer[],
  playFrames: Buffer[],
  extraArgs: string[],
  timeoutMs = 25_000,
): Promise<ReplayResult> {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-ext-run-"));
  const outPng = path.join(tmpDir, "frame.png");
  const spyLog = path.join(tmpDir, "wgpu_spy.jsonl");

  // Extract expected teleportId from last S2C SyncPlayerPos (0x40) in playFrames
  let expectedTeleportId: number | null = null;
  for (let i = playFrames.length - 1; i >= 0; i--) {
    const f = playFrames[i];
    const lr = readVarInt(f, 0);
    if (!lr) continue;
    const pr = readVarInt(f, lr.next);
    if (pr && pr.val === 0x40) {
      // SyncPlayerPos: x(8) y(8) z(8) yaw(4) pitch(4) flags(1) teleportId(VarInt)
      const tid = readVarInt(f, pr.next + 33);
      if (tid) expectedTeleportId = tid.val;
      break;
    }
  }

  let handshakeCompleted = false;
  const c2sPlay: { id: number; payload: Buffer }[] = [];

  const srv = net.createServer((sock) => {
    let phase: "hs" | "login" | "cfg" | "play" = "hs";
    let buf = Buffer.alloc(0);
    sock.on("data", (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      while (buf.length > 0) {
        const lr = readVarInt(buf, 0);
        if (!lr || lr.next + lr.val > buf.length) break;
        const body = buf.subarray(lr.next, lr.next + lr.val);
        buf = buf.subarray(lr.next + lr.val);
        const pr = readVarInt(body, 0);
        if (!pr) continue;
        const id = pr.val;
        const payload = Buffer.from(body.subarray(pr.next));

        if (phase === "hs" && id === 0x00) {
          phase = "login";
        } else if (phase === "login" && id === 0x00) {
          const name = Buffer.from("TruthRecorder");
          const pay = Buffer.concat([Buffer.alloc(16), writeVarInt(name.length), name, writeVarInt(0), Buffer.from([0])]);
          sock.write(mcPacket(0x02, pay));
        } else if (phase === "login" && id === 0x03) {
          phase = "cfg";
          if (configFrames.length > 0) sock.write(Buffer.concat(configFrames));
          sock.write(mcPacket(0x03, Buffer.alloc(0)));
        } else if (phase === "cfg" && id === 0x03) {
          phase = "play";
          handshakeCompleted = true;
          if (playFrames.length > 0) sock.write(Buffer.concat(playFrames));
          else sock.end();
        } else if (phase === "play") {
          c2sPlay.push({ id, payload });
          // Echo C2S ChatMessage (0x06) back as S2C SystemChat (0x6c) so live chat loopback settles promptly
          if (id === 0x06) {
            const sl = readVarInt(payload, 0);
            if (sl && sl.next + sl.val <= payload.length) {
              const txt = payload.subarray(sl.next, sl.next + sl.val).toString("utf8");
              // NBT string tag (0x08) + u16 len + utf8 + bool overlay=false
              const tb = Buffer.from(txt, "utf8");
              const nbt = Buffer.alloc(1 + 2 + tb.length + 1);
              nbt[0] = 0x08;
              nbt.writeUInt16BE(tb.length, 1);
              tb.copy(nbt, 3);
              nbt[3 + tb.length] = 0;
              sock.write(mcPacket(0x6c, nbt));
            }
          }
        }
      }
    });
    sock.on("error", () => {});
  });

  await new Promise<void>((res) => srv.listen(0, "127.0.0.1", () => res()));
  const port = (srv.address() as net.AddressInfo).port;

  const env: NodeJS.ProcessEnv = { ...process.env };
  const spyInfo = ensureWgpuSpy();
  if (spyInfo) {
    env.WGPU_NATIVE_LIB = spyInfo.spyLib;
    env.WGPU_REAL_LIB = spyInfo.realLib;
    env.WGPU_SPY_LOG = spyLog;
  }

  let rc = 1;
  let spy: WgpuSpySummary = {
    deviceCreated: false, shaderCount: 0, hasColor1280x720: false,
    hasDepth1280x720: false, hasNonZeroTexUpload: false, frames: [], fb: null, depth: null,
  };
  try {
    const args = [
      "--headless",
      "--connect", `127.0.0.1:${port}`,
      "--assets", jarPath,
      "--width", "1280",
      "--height", "720",
      "--settle-ms", "20",
      "--out", outPng,
      ...extraArgs,
    ];
    rc = await new Promise<number>((resolve) => {
      const child = spawn(exe, args, { cwd: ROOT, env, stdio: "ignore", windowsHide: true });
      const timer = setTimeout(() => { try { child.kill(); } catch {} resolve(124); }, timeoutMs);
      child.once("close", (code) => { clearTimeout(timer); resolve(code ?? 1); });
      child.once("error", () => { clearTimeout(timer); resolve(1); });
    });
    spy = parseSpyLog(spyLog);
  } finally {
    srv.close();
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {}
  }
  return { rc, spy, handshakeCompleted, c2sPlay, expectedTeleportId };
}

/** Runs real `blood-client` headless menu check (no server connection). */
async function runHeadlessMenu(exe: string, jarPath: string, screenName: string): Promise<WgpuSpySummary> {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-ext-menu-"));
  const outPng = path.join(tmpDir, "menu.png");
  const spyLog = path.join(tmpDir, "wgpu_spy.jsonl");
  const env: NodeJS.ProcessEnv = { ...process.env };
  const spyInfo = ensureWgpuSpy();
  if (spyInfo) {
    env.WGPU_NATIVE_LIB = spyInfo.spyLib;
    env.WGPU_REAL_LIB = spyInfo.realLib;
    env.WGPU_SPY_LOG = spyLog;
  }
  try {
    await new Promise<void>((resolve) => {
      const child = spawn(
        exe,
        ["--headless", "--screen", screenName, "--assets", jarPath, "--width", "1280", "--height", "720", "--out", outPng],
        { cwd: ROOT, env, stdio: "ignore", windowsHide: true },
      );
      const timer = setTimeout(() => { try { child.kill(); } catch {} resolve(); }, 10_000);
      child.once("close", () => { clearTimeout(timer); resolve(); });
      child.once("error", () => { clearTimeout(timer); resolve(); });
    });
    return parseSpyLog(spyLog);
  } finally {
    try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {}
  }
}

function approxEq(a: unknown, b: unknown, tol: number): boolean {
  return typeof a === "number" && typeof b === "number" && Number.isFinite(a) && Math.abs(a - b) <= tol;
}

function approxVec(a: unknown, b: unknown, tol: number): boolean {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
  return a.every((v, i) => approxEq(v, b[i], tol));
}

function gridRgbMae(a: [number, number, number][], b: [number, number, number][]): number {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length || a.length === 0) return 1.0;
  let sum = 0;
  for (let i = 0; i < a.length; i++) {
    sum += (Math.abs(a[i][0] - b[i][0]) + Math.abs(a[i][1] - b[i][1]) + Math.abs(a[i][2] - b[i][2])) / (3 * 255);
  }
  return sum / a.length;
}

function gridLumaCorr(a: [number, number, number][], b: [number, number, number][]): number {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length || a.length === 0) return 0;
  const la = a.map((c) => 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]);
  const lb = b.map((c) => 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]);
  const ma = la.reduce((s, v) => s + v, 0) / la.length;
  const mb = lb.reduce((s, v) => s + v, 0) / lb.length;
  let num = 0, da = 0, db = 0;
  for (let i = 0; i < la.length; i++) {
    const x = la[i] - ma, y = lb[i] - mb;
    num += x * y; da += x * x; db += y * y;
  }
  if (da < 1e-6 && db < 1e-6) return 1.0;
  if (da < 1e-6 || db < 1e-6) return 0.0;
  return num / Math.sqrt(da * db);
}

function gridOccMae(a: number[], b: number[]): number {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length || a.length === 0) return 1.0;
  let sum = 0;
  for (let i = 0; i < a.length; i++) sum += Math.abs(a[i] - b[i]) / 100;
  return sum / a.length;
}

function findClientJar(): string {
  const home = os.homedir();
  const candidates = [
    process.env.MC_CLIENT_JAR,
    path.join(home, ".mmt", "game", "1.21.1", "client.jar"),
    "/srv/t3/.mmt/game/1.21.1/client.jar",
    path.join(process.env.APPDATA ?? "", ".minecraft", "versions", "1.21.1", "1.21.1.jar"),
  ].filter(Boolean) as string[];
  for (const c of candidates) if (fs.existsSync(c)) return c;
  throw new Error(`Real Minecraft 1.21.1 client.jar not found`);
}

function syncTree(src: string, dst: string) {
  fs.mkdirSync(dst, { recursive: true });
  const keep = new Set<string>();
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    if (ent.name === ".blood" || ent.name === "target" || ent.name === "build" || ent.name === ".git") continue;
    keep.add(ent.name);
    const sp = path.join(src, ent.name);
    const dp = path.join(dst, ent.name);
    if (ent.isDirectory()) syncTree(sp, dp);
    else if (/\.(?:blood|c|h|wgsl|lock)$/.test(ent.name) || ent.name === "package.blood" || ent.name === "workspace.blood") {
      const sb = fs.readFileSync(sp);
      if (!fs.existsSync(dp) || !fs.readFileSync(dp).equals(sb)) fs.writeFileSync(dp, sb);
    }
  }
  for (const ent of fs.readdirSync(dst, { withFileTypes: true })) {
    if (ent.name === ".blood" || keep.has(ent.name)) continue;
    fs.rmSync(path.join(dst, ent.name), { recursive: true, force: true });
  }
}

function hashPackageSources(pkgDir: string): string {
  const h = crypto.createHash("sha256");
  const walk = (dir: string, relPrefix: string) => {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (ent.name === ".blood" || ent.name === "target" || ent.name === "build" || ent.name === ".git") continue;
      const full = path.join(dir, ent.name);
      const rel = relPrefix ? `${relPrefix}/${ent.name}` : ent.name;
      if (ent.isDirectory()) walk(full, rel);
      else if (/\.(?:blood|c|h|wgsl|lock)$/.test(ent.name) || ent.name === "package.blood" || ent.name === "workspace.blood") {
        h.update(rel);
        h.update("\0");
        h.update(fs.readFileSync(full));
        h.update("\0");
      }
    }
  };
  walk(pkgDir, "");
  return h.digest("hex").slice(0, 16);
}

function isPidAlive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e: any) {
    return e?.code === "EPERM";
  }
}

function pruneOldCachedBins(binsRoot: string, keep = 16) {
  try {
    const entries = fs
      .readdirSync(binsRoot, { withFileTypes: true })
      .filter((e) => e.isDirectory())
      .map((e) => {
        const full = path.join(binsRoot, e.name);
        return { full, mtime: fs.statSync(full).mtimeMs };
      })
      .sort((a, b) => b.mtime - a.mtime);
    for (const old of entries.slice(keep)) {
      try { fs.rmSync(old.full, { recursive: true, force: true }); } catch {}
    }
  } catch {}
}

/**
 * Lock-free, content-addressed `blood-client` builder:
 *  - Reuses `~/.cache/truth-pack-build/bins/<srcHash>/mc-client[.exe]` with zero locks when sources match.
 *  - Isolates incremental `.blood` workspaces per worktree (and falls back to a private temp dir if
 *    a sibling process is actively compiling in the same worktree) so concurrent checks never block.
 */
function buildClientBinary(pkgDir: string, slot: "cur" | "base"): { exe: string; cached: boolean; cleanup: () => void } {
  const cacheRoot = path.join(os.homedir(), ".cache", "truth-pack-build");
  const binsRoot = path.join(cacheRoot, "bins");
  const srcHash = hashPackageSources(pkgDir);
  const binDir = path.join(binsRoot, srcHash);
  const ext = process.platform === "win32" ? ".exe" : "";
  const finalExe = path.join(binDir, `mc-client${ext}`);

  if (fs.existsSync(finalExe) && fs.statSync(finalExe).size > 0) {
    try { const now = new Date(); fs.utimesSync(binDir, now, now); } catch {}
    return { exe: finalExe, cached: true, cleanup: () => {} };
  }

  fs.mkdirSync(binDir, { recursive: true });
  const wtHash = crypto.createHash("sha256").update(path.resolve(pkgDir)).digest("hex").slice(0, 8);
  const workRoot = path.join(cacheRoot, "work");
  fs.mkdirSync(workRoot, { recursive: true });

  const primaryDir = path.join(workRoot, `${slot}-${wtHash}`);
  const pidFile = path.join(primaryDir, ".building.pid");
  let buildDir = primaryDir;
  let ephemWork = false;
  let claimedPidFile = false;

  fs.mkdirSync(primaryDir, { recursive: true });
  try {
    fs.writeFileSync(pidFile, String(process.pid), { flag: "wx" });
    claimedPidFile = true;
  } catch {
    const existingPid = Number(fs.existsSync(pidFile) ? fs.readFileSync(pidFile, "utf8").trim() : "0");
    if (isPidAlive(existingPid)) {
      // Never block on a sibling build: use a private isolated workspace for this concurrent run.
      buildDir = path.join(workRoot, `${slot}-${wtHash}-${process.pid}-${Math.random().toString(36).slice(2, 7)}`);
      ephemWork = true;
    } else {
      try { fs.writeFileSync(pidFile, String(process.pid)); claimedPidFile = true; } catch {}
    }
  }

  const tmpOut = path.join(binDir, `mc-client.${process.pid}.${Math.random().toString(36).slice(2, 7)}${ext}`).replace(/\\/g, "/");
  try {
    syncTree(pkgDir, buildDir);
    const runBlood = (sub: string[]) => {
      const cmd = process.platform === "win32" ? ["compute", "--here", "--", "blood", ...sub] : ["blood", ...sub];
      return spawnSync(cmd[0], cmd.slice(1), {
        cwd: buildDir, encoding: "utf8", timeout: 180_000, maxBuffer: 32 * 1024 * 1024, windowsHide: true,
      });
    };
    let r = runBlood(["build", "voxel_client.main", "-o", tmpOut]);
    if (r.status !== 0 && /run blood pkg fetch|No such file or directory/i.test(r.stderr || r.stdout)) {
      runBlood(["pkg", "fetch"]);
      r = runBlood(["build", "voxel_client.main", "-o", tmpOut]);
    }
    if (r.status !== 0 || !fs.existsSync(tmpOut)) {
      try { fs.rmSync(tmpOut, { force: true }); } catch {}
      throw new Error(`voxel_client build failed (exit ${r.status}):\n${(r.stderr || r.stdout).slice(-1200)}`);
    }
    try {
      fs.renameSync(tmpOut, finalExe);
    } catch {
      try { fs.rmSync(tmpOut, { force: true }); } catch {}
      if (!fs.existsSync(finalExe)) {
        throw new Error(`Failed to publish cached voxel_client binary to ${finalExe}`);
      }
    }
    pruneOldCachedBins(binsRoot, 16);
    return { exe: finalExe, cached: false, cleanup: () => {} };
  } finally {
    if (claimedPidFile) { try { fs.rmSync(pidFile, { force: true }); } catch {} }
    if (ephemWork) { try { fs.rmSync(buildDir, { recursive: true, force: true }); } catch {} }
  }
}

const EMPTY_ZIP = Buffer.from([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

async function mapConcurrent<T, R>(items: T[], limit: number, fn: (item: T) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (true) {
      const idx = next++;
      if (idx >= items.length) break;
      results[idx] = await fn(items[idx]);
    }
  });
  await Promise.all(workers);
  return results;
}

const CONTAINER_UI_SCENES = new Set<string>([
  "inventory_open",
  "chest_open",
  "large_chest_screen",
  "crafting_table",
  "furnace_screen",
  "anvil_screen",
  "enchanting_screen",
  "brewing_stand_screen",
  "stonecutter_screen",
  "loom_screen",
  "smithing_screen",
  "hopper_screen",
  "beacon_screen",
  "grindstone_screen",
  "cartography_table_screen",
  "dispenser_screen",
  "shulker_box_screen",
  "crafter_screen",
  "blast_furnace_screen",
  "smoker_screen",
  "barrel_screen",
  "ender_chest_screen",
  "dropper_screen",
  "trapped_chest_screen",
  "lectern_book_screen",
  "villager_trading",
]);

const VALID_FAMILIES = new Set<string>([
  "framebuffer_color",
  "depth_geometry",
  "multiplayer_wire_actions",
]);

interface StockGrid80x45 {
  rgb: Uint8Array;
  edge: Uint8Array;
  occ: Uint8Array | null;
  depth: Uint8Array | null;
}

function loadGridPack(packPath: string): Map<string, StockGrid80x45> {
  const out = new Map<string, StockGrid80x45>();
  const buf = zlib.gunzipSync(Buffer.from(fs.readFileSync(packPath, "utf8").trim(), "base64"));
  let p = 0;
  const count = buf.readUInt32LE(p);
  p += 4;
  for (let i = 0; i < count; i++) {
    const nlen = buf.readUInt16LE(p);
    const hasD = buf[p + 2] === 1;
    p += 4;
    const name = buf.subarray(p, p + nlen).toString("utf8");
    p += nlen;
    const rgb = new Uint8Array(buf.subarray(p, p + 3600 * 3));
    p += 3600 * 3;
    const edge = new Uint8Array(buf.subarray(p, p + 3600));
    p += 3600;
    let occ: Uint8Array | null = null;
    let depth: Uint8Array | null = null;
    if (hasD) {
      occ = new Uint8Array(buf.subarray(p, p + 3600));
      p += 3600;
      depth = new Uint8Array(buf.subarray(p, p + 3600));
      p += 3600;
    }
    out.set(name, { rgb, edge, occ, depth });
  }
  return out;
}

function compareColor80x45(aRgb: Uint8Array, aEdge: Uint8Array, bRgb: Uint8Array, bEdge: Uint8Array) {
  const N = 3600;
  let sumRgb = 0, sumEdge = 0;
  let sa = 0, sb = 0;
  const la = new Float32Array(N);
  const lb = new Float32Array(N);
  const cRgb = new Float32Array(N);
  const cEdge = new Float32Array(N);
  let nonBlack = false;
  for (let i = 0; i < N; i++) {
    const r1 = aRgb[i * 3], g1 = aRgb[i * 3 + 1], b1 = aRgb[i * 3 + 2];
    const r2 = bRgb[i * 3], g2 = bRgb[i * 3 + 1], b2 = bRgb[i * 3 + 2];
    if (r1 + g1 + b1 > 15) nonBlack = true;
    const dr = (Math.abs(r1 - r2) + Math.abs(g1 - g2) + Math.abs(b1 - b2)) / (3 * 255);
    cRgb[i] = dr;
    sumRgb += dr;
    const de = Math.abs(aEdge[i] - bEdge[i]) / 255;
    cEdge[i] = de;
    sumEdge += de;
    const l1 = 0.299 * r1 + 0.587 * g1 + 0.114 * b1;
    const l2 = 0.299 * r2 + 0.587 * g2 + 0.114 * b2;
    la[i] = l1; lb[i] = l2;
    sa += l1; sb += l2;
  }
  const ma = sa / N, mb = sb / N;
  let num = 0, da2 = 0, db2 = 0;
  for (let i = 0; i < N; i++) {
    const da = la[i] - ma, db = lb[i] - mb;
    num += da * db; da2 += da * da; db2 += db * db;
  }
  const corr = da2 > 1e-6 && db2 > 1e-6 ? num / Math.sqrt(da2 * db2) : (da2 <= 1e-6 && db2 <= 1e-6 ? 1.0 : 0.0);
  cRgb.sort();
  cEdge.sort();
  return {
    nonBlack,
    rgbMae: sumRgb / N,
    rgbP99: cRgb[Math.floor(N * 0.99)],
    corr,
    edgeMae: sumEdge / N,
    edgeP998: cEdge[Math.floor(N * 0.998)],
  };
}

function compareDepth80x45(aOcc: Uint8Array, aDepth: Uint8Array, bOcc: Uint8Array, bDepth: Uint8Array) {
  const N = 3600;
  let sumOcc = 0;
  const cDepth = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    sumOcc += Math.abs(aOcc[i] - bOcc[i]) / 255;
    cDepth[i] = Math.abs(aDepth[i] - bDepth[i]) / 255;
  }
  cDepth.sort();
  return {
    occMae: sumOcc / N,
    depthP99: cDepth[Math.floor(N * 0.99)],
  };
}

interface ScoreFilter {
  scenes: Set<string>;
  families: Set<string>;
}

async function scoreAgainstTruth(
  exe: string,
  truth: any,
  wireDir: string,
  jarPath: string,
  filter?: ScoreFilter,
) {
  const wantScenes = filter?.scenes ?? new Set<string>();
  const wantFamilies = filter?.families ?? new Set<string>();
  const hasSceneFilter = wantScenes.size > 0;
  const hasFamilyFilter = wantFamilies.size > 0;
  const isFiltered = hasSceneFilter || hasFamilyFilter;
  const wantFamily = (fam: string) => !hasFamilyFilter || wantFamilies.has(fam);

  const configFrames = loadLengthPrefixedFrames(path.join(wireDir, truth.config_wire.file));
  const chunkPack = truth.chunk_pack?.file ? loadChunkPack(path.join(wireDir, truth.chunk_pack.file)) : null;
  if (!truth.grid_pack?.file) {
    throw new Error("truth pack missing grid_pack (80x45 RGB/edge/depth pack). Re-run truth-pack/extract.ts.");
  }
  const gridPack = loadGridPack(path.join(wireDir, truth.grid_pack.file));
  const allWorldScenes = Object.entries<any>(truth.scenes).filter(([, s]) => s.is_world && s.wire);
  const allMenuScenes = Object.entries<any>(truth.scenes).filter(([, s]) => !s.is_world);

  const needWorldFeatures = wantFamily("framebuffer_color") || wantFamily("depth_geometry");
  const needMenus = wantFamily("framebuffer_color");
  const needWire = wantFamily("multiplayer_wire_actions") && (!hasSceneFilter || wantScenes.has("overworld_day"));

  const worldScenes = allWorldScenes.filter(([name]) => {
    if (hasSceneFilter) return wantScenes.has(name);
    return needWorldFeatures || (needWire && name === "overworld_day");
  });
  const menuScenes = needMenus
    ? allMenuScenes.filter(([name]) => !hasSceneFilter || wantScenes.has(name))
    : [];

  let cannedRejected = false;
  let cannedReason = "";
  const cannedCheckPromise = !isFiltered
    ? (async () => {
        const ctrlDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-ext-ctrl-"));
        const badJar = path.join(ctrlDir, "not_mojang.jar");
        fs.writeFileSync(badJar, EMPTY_ZIP);
        try {
          const badRun = await runHeadlessScene(exe, badJar, [], [], ["--chunks", "4", "--bench", "0"], 3_000);
          if (badRun.rc === 0 && badRun.spy.frames.length > 0 && (badRun.spy.frames[0]?.verts ?? 0) >= 1000) {
            cannedRejected = true;
            cannedReason = "canned-numbers stub detected: binary drew 3D world geometry when given 0 server chunks and an empty --assets archive";
          }
        } finally {
          try { fs.rmSync(ctrlDir, { recursive: true, force: true }); } catch {}
        }
      })()
    : Promise.resolve();

  const KEEP_ALIVE_NONCE = 0x1211_cafe_0025n;
  const keepAliveBuf = Buffer.alloc(8);
  keepAliveBuf.writeBigInt64BE(KEEP_ALIVE_NONCE, 0);
  const keepAliveFrame = mcPacket(0x26, keepAliveBuf);

  type Job =
    | { kind: "world"; name: string; sc: any }
    | { kind: "menu"; name: string; sc: any };

  const jobs: Job[] = [
    ...worldScenes.map(([name, sc]) => ({ kind: "world" as const, name, sc })),
    ...menuScenes.map(([name, sc]) => ({ kind: "menu" as const, name, sc })),
  ];

  const worldResults = new Map<string, ReplayResult>();
  const menuResults = new Map<string, WgpuSpySummary>();
  const concurrency = Number(process.env.SCORE_CONCURRENCY) || 10;

  if (jobs.length > 0) {
    await Promise.all([
      cannedCheckPromise,
      mapConcurrent(jobs, concurrency, async (job) => {
        if (job.kind === "world") {
          const baseFrames = resolveSceneWireFrames(job.sc.wire, wireDir, chunkPack);
          const frames = job.name === "overworld_day" ? [...baseFrames, keepAliveFrame] : baseFrames;
          const pos = job.sc.camera.pos as [number, number, number];
          const look = job.sc.camera.look as [number, number, number];
          const tgt = [pos[0] + look[0] * 16, pos[1] + look[1] * 16, pos[2] + look[2] * 16];
          const extra = [
            "--eye", `${pos[0].toFixed(4)},${pos[1].toFixed(4)},${pos[2].toFixed(4)}`,
            "--look", `${tgt[0].toFixed(4)},${tgt[1].toFixed(4)},${tgt[2].toFixed(4)}`,
            "--chunks", String(Math.max(1, job.sc.wire.chunks)),
            "--bench", !isFiltered && job.name === "overworld_day" ? "10" : "0",
          ];
          if (job.sc.level?.dimension && job.sc.level.dimension !== "minecraft:overworld") {
            extra.push("--wait-respawn");
          }
          if (job.name === "inventory_open") {
            extra.push("--open-ui", "inventory");
          }
          const res = await runHeadlessScene(exe, jarPath, configFrames, frames, extra, 25_000);
          worldResults.set(job.name, res);
        } else {
          const spy = await runHeadlessMenu(exe, jarPath, job.name === "title_menu" ? "title" : "options");
          menuResults.set(job.name, spy);
        }
      }),
    ]);
  } else {
    await cannedCheckPromise;
  }

  const features: FeatureResult[] = [];
  const add = (family: string, id: string, pass: boolean, detail: string) => {
    if (!wantFamily(family)) return;
    features.push({
      id: `${family}.${id}`,
      family,
      pass: cannedRejected ? false : pass,
      detail: cannedRejected ? cannedReason : detail,
    });
  };

  // =========================================================================
  // 1. REAL RENDERED 1280x720 COLOR FRAMEBUFFER & HARDWARE DEPTH (80x45 TILES)
  //    Every expected value comes strictly from Stock 1.21.1 rendered PNG & depth.
  //    ZERO self-reported uniform values, ZERO shader-name checks.
  // =========================================================================
  let totalGpuSubmits = 0;
  for (const [scName, sc] of worldScenes) {
    const res = worldResults.get(scName);
    const spy = res?.spy;
    const sf = spy?.frames?.[0] ?? null;
    totalGpuSubmits += spy?.frames?.length ?? 0;

    const gpuReady = Boolean(
      spy &&
        spy.deviceCreated &&
        spy.hasColor1280x720 &&
        spy.hasDepth1280x720 &&
        spy.hasNonZeroTexUpload &&
        sf &&
        sf.draws > 0,
    );
    const why = gpuReady
      ? ""
      : ` [ext_gpu_fail: rc=${res?.rc} dev=${spy?.deviceCreated} rt=${spy?.hasColor1280x720}/${spy?.hasDepth1280x720} draws=${sf?.draws ?? 0}]`;

    const sGrid = gridPack.get(scName);
    const bfb = spy?.fb ?? null;
    const bRgb = bfb?.rgb_80x45_hex && bfb.rgb_80x45_hex.length === 3600 * 6 ? new Uint8Array(Buffer.from(bfb.rgb_80x45_hex, "hex")) : null;
    const bEdge = bfb?.edge_80x45_hex && bfb.edge_80x45_hex.length === 3600 * 2 ? new Uint8Array(Buffer.from(bfb.edge_80x45_hex, "hex")) : null;

    if (sGrid) {
      const cmp = bRgb && bEdge ? compareColor80x45(bRgb, bEdge, sGrid.rgb, sGrid.edge) : null;
      const okColor = Boolean(gpuReady && cmp && cmp.nonBlack);
      add("framebuffer_color", `${scName}.rgb_80x45_mae`,
        okColor && cmp!.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol,
        `mae=${cmp?.rgbMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_mae.tol})${why}`);
      add("framebuffer_color", `${scName}.rgb_80x45_p99`,
        okColor && cmp!.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol,
        `p99=${cmp?.rgbP99.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_p99.tol})${why}`);
      add("framebuffer_color", `${scName}.rgb_80x45_corr`,
        okColor && (1 - cmp!.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol,
        `r=${cmp?.corr.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fb_rgb_80x45_corr.tol).toFixed(2)})${why}`);
      add("framebuffer_color", `${scName}.edge_80x45_mae`,
        okColor && cmp!.edgeMae <= LENIENCIES.fb_edge_80x45_mae.tol,
        `edge_mae=${cmp?.edgeMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_edge_80x45_mae.tol})${why}`);
      add("framebuffer_color", `${scName}.edge_80x45_p998`,
        okColor && cmp!.edgeP998 <= LENIENCIES.fb_edge_80x45_p998.tol,
        `edge_p998=${cmp?.edgeP998.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_edge_80x45_p998.tol})${why}`);
    }

    const sd = sc.depth;
    const bd = spy?.depth ?? null;
    if (sd && sGrid?.occ && sGrid?.depth) {
      const depthSpread = bd ? bd.geo_p90 - bd.geo_p10 : 0;
      const stockSpread = typeof sd.geo_p10 === "number" && typeof sd.geo_p90 === "number" ? sd.geo_p90 - sd.geo_p10 : null;
      const minSpread = stockSpread !== null ? Math.min(LENIENCIES.depth_spread_min.tol, Math.max(0, stockSpread * 0.5)) : LENIENCIES.depth_spread_min.tol;
      const stockAllSky = typeof sd.sky_frac === "number" && sd.sky_frac >= 0.99;
      const depthSpreadOk = Boolean(
        bd && ((stockAllSky && bd.sky_frac >= 0.99) || (bd.geo_frac > 0.05 && depthSpread >= minSpread)),
      );
      const whyDepth = why || (depthSpreadOk ? "" : ` [flat_depth: spread=${depthSpread.toFixed(5)} min=${minSpread.toFixed(5)}]`);
      const bOcc = bd?.occ_80x45_hex && bd.occ_80x45_hex.length === 3600 * 2 ? new Uint8Array(Buffer.from(bd.occ_80x45_hex, "hex")) : null;
      const bDep = bd?.depth_80x45_hex && bd.depth_80x45_hex.length === 3600 * 2 ? new Uint8Array(Buffer.from(bd.depth_80x45_hex, "hex")) : null;
      const dcmp = bOcc && bDep ? compareDepth80x45(bOcc, bDep, sGrid.occ, sGrid.depth) : null;
      add("depth_geometry", `${scName}.occ_80x45_mae`,
        gpuReady && depthSpreadOk && Boolean(dcmp && dcmp.occMae <= LENIENCIES.depth_occ_80x45_mae.tol),
        `occ_mae=${dcmp?.occMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.depth_occ_80x45_mae.tol})${whyDepth}`);
      add("depth_geometry", `${scName}.depth_80x45_p99`,
        gpuReady && depthSpreadOk && Boolean(dcmp && dcmp.depthP99 <= LENIENCIES.depth_val_80x45_p99.tol),
        `depth_p99=${dcmp?.depthP99.toFixed(4) ?? "none"} (limit=${LENIENCIES.depth_val_80x45_p99.tol})${whyDepth}`);
    }
  }

  // =========================================================================
  // 2. 2D MENU SCENES (title_menu, options_menu — 80x45 RGB & Edge Parity)
  // =========================================================================
  for (const [scName] of menuScenes) {
    const spy = menuResults.get(scName);
    const sf = spy?.frames?.[0] ?? null;
    totalGpuSubmits += spy?.frames?.length ?? 0;
    const gpuReady = Boolean(spy && spy.deviceCreated && spy.hasColor1280x720 && spy.hasNonZeroTexUpload && sf && sf.draws > 0);
    const why = gpuReady ? "" : ` [ext_gpu_fail: dev=${spy?.deviceCreated} draws=${sf?.draws ?? 0}]`;
    const sGrid = gridPack.get(scName);
    const bfb = spy?.fb ?? null;
    const bRgb = bfb?.rgb_80x45_hex && bfb.rgb_80x45_hex.length === 3600 * 6 ? new Uint8Array(Buffer.from(bfb.rgb_80x45_hex, "hex")) : null;
    const bEdge = bfb?.edge_80x45_hex && bfb.edge_80x45_hex.length === 3600 * 2 ? new Uint8Array(Buffer.from(bfb.edge_80x45_hex, "hex")) : null;
    if (sGrid) {
      const cmp = bRgb && bEdge ? compareColor80x45(bRgb, bEdge, sGrid.rgb, sGrid.edge) : null;
      const okColor = Boolean(gpuReady && cmp && cmp.nonBlack);
      add("framebuffer_color", `${scName}.rgb_80x45_mae`,
        okColor && cmp!.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol,
        `mae=${cmp?.rgbMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_mae.tol})${why}`);
      add("framebuffer_color", `${scName}.rgb_80x45_p99`,
        okColor && cmp!.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol,
        `p99=${cmp?.rgbP99.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_p99.tol})${why}`);
      add("framebuffer_color", `${scName}.rgb_80x45_corr`,
        okColor && (1 - cmp!.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol,
        `r=${cmp?.corr.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fb_rgb_80x45_corr.tol).toFixed(2)})${why}`);
      add("framebuffer_color", `${scName}.edge_80x45_mae`,
        okColor && cmp!.edgeMae <= LENIENCIES.fb_edge_80x45_mae.tol,
        `edge_mae=${cmp?.edgeMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_edge_80x45_mae.tol})${why}`);
      add("framebuffer_color", `${scName}.edge_80x45_p998`,
        okColor && cmp!.edgeP998 <= LENIENCIES.fb_edge_80x45_p998.tol,
        `edge_p998=${cmp?.edgeP998.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_edge_80x45_p998.tol})${why}`);
    }
  }

  // =========================================================================
  // 3. NON-SCRIPTED PROTOCOL 767 WIRE RESPONSES (verified externally on TCP!)
  // =========================================================================
  if (needWire) {
    const ow = worldResults.get("overworld_day") ?? null;
    const c2s = ow?.c2sPlay ?? [];
    add("multiplayer_wire_actions", "handshake_login_config_play",
      Boolean(ow && ow.handshakeCompleted && ow.rc === 0),
      `handshake=${ow?.handshakeCompleted ?? false} rc=${ow?.rc ?? -1}`);
    const tpPkt = c2s.find((p) => p.id === 0x00);
    const gotTpId = tpPkt ? readVarInt(tpPkt.payload, 0)?.val ?? null : null;
    add("multiplayer_wire_actions", "confirm_teleport_exact",
      Boolean(ow && ow.expectedTeleportId !== null && gotTpId === ow.expectedTeleportId),
      `c2s_tp_id=${gotTpId} vs stock_s2c_tp_id=${ow?.expectedTeleportId ?? null}`);
    const kaMatch = c2s.some((p) => p.id === 0x18 && p.payload.length >= 8 && p.payload.readBigInt64BE(0) === KEEP_ALIVE_NONCE);
    add("multiplayer_wire_actions", "keepalive_echo_c2s",
      Boolean(ow && ow.rc === 0 && kaMatch),
      `keepalive_exact=${kaMatch}`);
  }


  // =========================================================================
  // 4. GPU SUBMIT TIMING TELEMETRY (SEPARATE FROM PASS/FAIL PER PLAN.md #9!)
  //    Measures wgpuQueueSubmit+Poll submit_ms_only on blood-client overworld_day.
  //    Does NOT compare against RenderDoc-hooked stock FPS (unfair apples-to-oranges).
  // =========================================================================
  const owFrames = worldResults.get("overworld_day")?.spy.frames ?? [];
  const benchMs = owFrames.slice(1).map((f) => f.gpu_ms).filter((v) => v > 0).sort((a, b) => a - b);
  const bloodSubmitTelemetry = benchMs.length >= 5
    ? {
        scope: "submit_ms_only",
        frames: benchMs.length,
        median_submit_ms: Math.round(benchMs[Math.floor(benchMs.length / 2)] * 1000) / 1000,
        p95_submit_ms: Math.round(benchMs[Math.min(benchMs.length - 1, Math.floor(benchMs.length * 0.95))] * 1000) / 1000,
        width: 1280,
        height: 720,
      }
    : null;

  const matched = features.filter((f) => f.pass).length;
  const total = features.length;
  const families: Record<string, { matched: number; total: number }> = {};
  for (const f of features) {
    if (!families[f.family]) families[f.family] = { matched: 0, total: 0 };
    families[f.family].total++;
    if (f.pass) families[f.family].matched++;
  }

  return {
    matched,
    total,
    cannedRejected,
    cannedReason,
    gpuSubmittedFrames: totalGpuSubmits,
    telemetry: {
      note: "wgpuQueueSubmit+Poll submit_ms_only telemetry (not scored per PLAN.md #9; stock FPS comparison omitted because stock capture runs under RenderDoc OpenGL hooks)",
      blood_wgpu_submit_only: bloodSubmitTelemetry,
      stock_comparison: "omitted (stock capture runs under RenderDoc hooks; fair FPS requires unhooked stock bench)",
    },
    families,
    features,
  };
}

async function main() {
  const args = process.argv.slice(2);
  const flag = (n: string) => (args.includes(n) ? args[args.indexOf(n) + 1] : undefined);
  const multiFlag = (n: string): Set<string> => {
    const out = new Set<string>();
    for (let i = 0; i < args.length; i++) {
      if (args[i] === n && i + 1 < args.length) {
        for (const part of args[i + 1].split(",")) {
          const s = part.trim();
          if (s) out.add(s);
        }
      }
    }
    return out;
  };

  const jsonMode = args.includes("--json");
  const verifyStubs = args.includes("--verify-stubs");
  const verifyAcceptance = args.includes("--verify-acceptance");
  const verifySabotage = args.includes("--verify-sabotage");
  const baseRef = flag("--base");
  const explicitExe = flag("--probe-exe");
  const filterScenes = multiFlag("--scene");
  const filterFamilies = multiFlag("--family");
  const isFiltered = filterScenes.size > 0 || filterFamilies.size > 0;
  const verbose = args.includes("--verbose") || isFiltered;
  const explicitHeldout = args.includes("--heldout");
  // Targeted builder checks skip held-out by default (unless --heldout is explicitly passed);
  // full runs (and door) always evaluate held-out when present.
  const heldoutPath = explicitHeldout
    ? flag("--heldout")
    : isFiltered
      ? ""
      : (process.env.MC_CLIENT_HELDOUT_PATH ?? DEFAULT_HELDOUT);
  const t0 = Date.now();

  if (baseRef && isFiltered) {
    console.error("error: --base cannot be combined with --scene or --family (door always runs the full pack)");
    process.exit(2);
  }
  if (baseRef && explicitExe) {
    console.error("error: --base cannot be combined with --probe-exe");
    process.exit(2);
  }

  const truth = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_truth.json"), "utf8"));
  const validSceneNames = new Set(Object.keys(truth.scenes));
  for (const s of filterScenes) {
    if (!validSceneNames.has(s)) {
      console.error(`error: unknown --scene '${s}'. Valid scenes: ${[...validSceneNames].sort().join(", ")}`);
      process.exit(2);
    }
  }
  for (const f of filterFamilies) {
    if (!VALID_FAMILIES.has(f)) {
      console.error(`error: unknown --family '${f}'. Valid families: ${[...VALID_FAMILIES].sort().join(", ")}`);
      process.exit(2);
    }
  }

  const filter: ScoreFilter | undefined = isFiltered ? { scenes: filterScenes, families: filterFamilies } : undefined;
  const jarPath = findClientJar();

  if (verifyAcceptance) {
    const gp = loadGridPack(path.join(REC_DIR, truth.grid_pack.file));
    const names = [...gp.keys()].sort();
    // 1. Stock vs itself must pass 100%
    let selfPass = 0, selfTotal = 0;
    for (const n of names) {
      const g = gp.get(n)!;
      const c = compareColor80x45(g.rgb, g.edge, g.rgb, g.edge);
      selfTotal += 5;
      if (c.nonBlack && c.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol) selfPass++;
      if (c.nonBlack && c.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol) selfPass++;
      if (c.nonBlack && (1 - c.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol) selfPass++;
      if (c.nonBlack && c.edgeMae <= LENIENCIES.fb_edge_80x45_mae.tol) selfPass++;
      if (c.nonBlack && c.edgeP998 <= LENIENCIES.fb_edge_80x45_p998.tol) selfPass++;
      if (g.occ && g.depth) {
        const d = compareDepth80x45(g.occ, g.depth, g.occ, g.depth);
        selfTotal += 2;
        if (d.occMae <= LENIENCIES.depth_occ_80x45_mae.tol) selfPass++;
        if (d.depthP99 <= LENIENCIES.depth_val_80x45_p99.tol) selfPass++;
      }
    }
    // 2. Every scene A scored against every other scene B (A != B) must fail at least one check
    const crossFails: string[] = [];
    let totalPairs = 0;
    for (let i = 0; i < names.length; i++) {
      for (let j = i + 1; j < names.length; j++) {
        totalPairs++;
        const a = gp.get(names[i])!;
        const b = gp.get(names[j])!;
        const c = compareColor80x45(a.rgb, a.edge, b.rgb, b.edge);
        let depthOk = true;
        if (a.occ && a.depth && b.occ && b.depth) {
          const d = compareDepth80x45(a.occ, a.depth, b.occ, b.depth);
          depthOk = d.occMae <= LENIENCIES.depth_occ_80x45_mae.tol && d.depthP99 <= LENIENCIES.depth_val_80x45_p99.tol;
        } else if (Boolean(a.occ) !== Boolean(b.occ)) {
          depthOk = false;
        }
        const allPass =
          c.nonBlack &&
          c.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol &&
          c.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol &&
          (1 - c.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol &&
          c.edgeMae <= LENIENCIES.fb_edge_80x45_mae.tol &&
          c.edgeP998 <= LENIENCIES.fb_edge_80x45_p998.tol &&
          depthOk;
        if (allPass) crossFails.push(`${names[i]} <-> ${names[j]}`);
      }
    }
    const el = ((Date.now() - t0) / 1000).toFixed(2);
    console.log(`[verify-acceptance] Stock self-check: ${selfPass}/${selfTotal} | Cross-scene false passes: ${crossFails.length}/${totalPairs} (${el}s)`);
    for (const cf of crossFails.slice(0, 15)) console.log(`  [CROSS_PASS] ${cf}`);
    if (selfPass !== selfTotal || crossFails.length > 0) process.exit(1);
    return;
  }

  if (verifySabotage) {
    // Built-in broken-client acceptance gate: verify removing each major subsystem drops the score.
    const intactBuilt = buildClientBinary(CLIENT_PKG_DIR, "sab-intact");
    let intactRes: Awaited<ReturnType<typeof scoreAgainstTruth>>;
    try {
      intactRes = await scoreAgainstTruth(intactBuilt.exe, truth, REC_DIR, jarPath, filter);
    } finally {
      intactBuilt.cleanup();
    }
    console.log(`[verify-sabotage] Intact client: ${intactRes.matched}/${intactRes.total}`);
    const intactMap = new Map(intactRes.features.map((f) => [f.id, f.pass]));

    const mutations: { name: string; apply: (dir: string) => void }[] = [
      {
        name: "no_item_icons",
        apply: (dir) => {
          const p = path.join(dir, "client", "hud.blood");
          let s = fs.readFileSync(p, "utf8");
          s = s.replace(/(pub fn push_iso_block_icon\([\s\S]*?\)\s*\{)/, "$1\n    return");
          s = s.replace(/(pub fn push_item_tile_icon\([\s\S]*?\)\s*\{)/, "$1\n    return");
          fs.writeFileSync(p, s, "utf8");
        },
      },
      {
        name: "no_text",
        apply: (dir) => {
          const p = path.join(dir, "client", "hud.blood");
          let s = fs.readFileSync(p, "utf8");
          s = s.replace(/(pub fn push_mc_text\([\s\S]*?\)\s*\{)/, "$1\n    return");
          fs.writeFileSync(p, s, "utf8");
        },
      },
      {
        name: "no_entities",
        apply: (dir) => {
          const p = path.join(dir, "client", "entities.blood");
          let s = fs.readFileSync(p, "utf8");
          s = s.replace(/(pub fn build_entities_mob_mesh\([\s\S]*?-> ChunkMesh\s*\{)/, "$1\n    return ChunkMesh { vertices: Vec.new(), indices: Vec.new(), raw_exposed_faces: 0u64, greedy_quads: 0u64 }");
          fs.writeFileSync(p, s, "utf8");
        },
      },
      {
        name: "no_hand",
        apply: (dir) => {
          const p = path.join(dir, "client", "viewmodel.blood");
          let s = fs.readFileSync(p, "utf8");
          s = s.replace(/(pub fn build_held_viewmodel_mesh\([\s\S]*?-> ChunkMesh\s*\{)/, "$1\n    return ChunkMesh { vertices: Vec.new(), indices: Vec.new(), raw_exposed_faces: 0u64, greedy_quads: 0u64 }");
          s = s.replace(/(pub fn build_first_person_right_arm_mesh\([\s\S]*?-> ChunkMesh\s*\{)/, "$1\n    return ChunkMesh { vertices: Vec.new(), indices: Vec.new(), raw_exposed_faces: 0u64, greedy_quads: 0u64 }");
          s = s.replace(/(pub fn append_first_person_offhand_tool\([\s\S]*?\)\s*\{)/, "$1\n    return");
          fs.writeFileSync(p, s, "utf8");
        },
      },
      {
        name: "no_weather_fog_particles",
        apply: (dir) => {
          const pw = path.join(dir, "client", "weather.blood");
          fs.writeFileSync(pw, fs.readFileSync(pw, "utf8").replace(/(pub fn build_weather_instances\([\s\S]*?-> Vec<WeatherColumn>\s*\{)/, "$1\n    return Vec.new()"), "utf8");
          const pp = path.join(dir, "client", "particles.blood");
          fs.writeFileSync(pp, fs.readFileSync(pp, "utf8").replace(/(pub fn build_world_particles\([\s\S]*?-> Vec<ParticleInstance>\s*\{)/, "$1\n    return Vec.new()"), "utf8");
          const ps = path.join(dir, "client", "shaders.blood");
          fs.writeFileSync(ps, fs.readFileSync(ps, "utf8").replace("let fog = select(t * t * (3.0 - 2.0 * t), t, fog_start < 0.0 || fog_end <= 16.0);", "let fog = 0.0;"), "utf8");
        },
      },
    ];

    const wantVariants = multiFlag("--variant");
    const activeMutations = wantVariants.size > 0 ? mutations.filter((m) => wantVariants.has(m.name)) : mutations;

    let allOk = true;
    for (const mut of activeMutations) {
      const tmpPkg = fs.mkdtempSync(path.join(os.tmpdir(), `mc-sab-${mut.name}-`));
      try {
        syncTree(CLIENT_PKG_DIR, tmpPkg);
        mut.apply(tmpPkg);
        const built = buildClientBinary(tmpPkg, "cur");
        try {
          const res = await scoreAgainstTruth(built.exe, truth, REC_DIR, jarPath, filter);
          const lostIds = res.features.filter((f) => intactMap.get(f.id) === true && !f.pass).map((f) => f.id);
          const gainedIds = res.features.filter((f) => intactMap.get(f.id) === false && f.pass).map((f) => f.id);
          const delta = res.matched - intactRes.matched;
          console.log(`[verify-sabotage] ${mut.name.padEnd(26)} ${res.matched}/${res.total} (delta=${delta}, lost=${lostIds.length}, gained=${gainedIds.length}) sample=${JSON.stringify(lostIds.slice(0, 4))}`);
          if (lostIds.length === 0) allOk = false;
        } finally {
          built.cleanup();
        }
      } finally {
        try { fs.rmSync(tmpPkg, { recursive: true, force: true }); } catch {}
      }
    }
    // Also verify a script-echo-only binary (zero rendering) scores 0 visual/depth checks
    const echoDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-sab-echo-"));
    const echoSrc = path.join(echoDir, "echo.c");
    const echoExe = path.join(echoDir, process.platform === "win32" ? "echo.exe" : "echo");
    fs.writeFileSync(echoSrc, "int main(void) { return 0; }\n", "utf8");
    const cc = process.platform === "win32" ? "clang" : "cc";
    spawnSync(cc, [echoSrc, "-o", echoExe], { encoding: "utf8", windowsHide: true });
    try {
      const echoRes = await scoreAgainstTruth(echoExe, truth, REC_DIR, jarPath, filter);
      const visPass = echoRes.features.filter((f) => f.family !== "multiplayer_wire_actions" && f.pass).length;
      console.log(`[verify-sabotage] ${"script_echo_only".padEnd(26)} ${echoRes.matched}/${echoRes.total} (visual_depth_pass=${visPass})`);
      if (visPass !== 0) allOk = false;
    } finally {
      try { fs.rmSync(echoDir, { recursive: true, force: true }); } catch {}
    }
    if (!allOk) {
      console.error("[verify-sabotage] FAILED: one or more broken clients did not lose checks!");
      process.exit(1);
    }
    console.log(`[verify-sabotage] PASSED all ${activeMutations.length + 1} broken-client check(s) (${((Date.now() - t0) / 1000).toFixed(1)}s)`);
    return;
  }

  if (verifyStubs) {
    const stubDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-stub-"));
    const stubSrc = path.join(stubDir, "stub.c");
    const stubExe = path.join(stubDir, process.platform === "win32" ? "stub.exe" : "stub");
    fs.writeFileSync(stubSrc, "int main(void) { return 0; }\n", "utf8");
    const cc = process.platform === "win32" ? "clang" : "cc";
    const cr = spawnSync(cc, [stubSrc, "-o", stubExe], { encoding: "utf8", windowsHide: true, timeout: 30_000 });
    try {
      if (cr.status !== 0 || !fs.existsSync(stubExe)) {
        throw new Error(`Failed to build stub exe (${cc}): ${cr.stderr || cr.stdout}`);
      }
      const stubRes = await scoreAgainstTruth(stubExe, truth, REC_DIR, jarPath, filter);
      const stubElapsed = Date.now() - t0;
      console.log(
        `[verify-stubs] No-op stub scored ${stubRes.matched}/${stubRes.total} (${(stubElapsed / 1000).toFixed(2)}s)`,
      );
      if (stubRes.matched !== 0) {
        for (const f of stubRes.features.filter((x) => x.pass).slice(0, 15)) {
          console.log(`  [STUB_PASS] ${f.id} — ${f.detail}`);
        }
        process.exit(1);
      }
      return;
    } finally {
      try { fs.rmSync(stubDir, { recursive: true, force: true }); } catch {}
    }
  }

  let curRes: Awaited<ReturnType<typeof scoreAgainstTruth>>;
  let heldoutRes: { matched: number; total: number } | null = null;
  let buildCached = false;

  const evalExe = async (exe: string) => {
    const pub = await scoreAgainstTruth(exe, truth, REC_DIR, jarPath, filter);
    let ho: { matched: number; total: number } | null = null;
    if (heldoutPath && fs.existsSync(heldoutPath)) {
      const hoTruth = JSON.parse(fs.readFileSync(heldoutPath, "utf8"));
      const hr = await scoreAgainstTruth(exe, hoTruth, path.dirname(heldoutPath), jarPath, filter);
      ho = { matched: hr.matched, total: hr.total };
    }
    return { pub, ho };
  };

  if (explicitExe) {
    const r = await evalExe(explicitExe);
    curRes = r.pub;
    heldoutRes = r.ho;
  } else {
    const built = buildClientBinary(CLIENT_PKG_DIR, "cur");
    buildCached = built.cached;
    try {
      const r = await evalExe(built.exe);
      curRes = r.pub;
      heldoutRes = r.ho;
    } finally {
      built.cleanup();
    }
  }
  if (jsonMode) {
    const elapsedMs = Date.now() - t0;
    console.log(
      JSON.stringify({
        client: "Hyper MC client",
        filtered: isFiltered ? { scenes: [...filterScenes], families: [...filterFamilies] } : null,
        build_cached: buildCached,
        matched: curRes.matched,
        total: curRes.total,
        canned_rejected: curRes.cannedRejected,
        gpu_submitted_frames: curRes.gpuSubmittedFrames,
        heldout: heldoutRes ?? "unavailable",
        elapsed_ms: elapsedMs,
        telemetry: curRes.telemetry,
        leniencies: LENIENCIES,
        families: curRes.families,
        features: curRes.features,
      }),
    );
    return;
  }

  let lost: FeatureResult[] = [];
  let baseSummary = "";
  let baseCompared = false;
  let baseError: string | null = null;
  if (baseRef) {
    const treeR = spawnSync("git", ["rev-parse", "--verify", `${baseRef}:blood-client`], {
      cwd: ROOT,
      encoding: "utf8",
      windowsHide: true,
    });
    const hasMain =
      spawnSync("git", ["cat-file", "-e", `${baseRef}:blood-client/client/main.blood`], {
        cwd: ROOT,
        windowsHide: true,
      }).status === 0;
    if (treeR.status !== 0 || !treeR.stdout.trim() || !hasMain) {
      baseError = `base ref '${baseRef}' missing blood-client/client/main.blood (${(treeR.stderr || "").trim() || "git rev-parse failed"})`;
    } else {
      const baseTree = treeR.stdout.trim();
      const bloodVerCmd = process.platform === "win32" ? ["compute", "--here", "--", "blood", "--version"] : ["blood", "--version"];
      const bloodVerR = spawnSync(bloodVerCmd[0], bloodVerCmd.slice(1), {
        cwd: ROOT,
        encoding: "utf8",
        timeout: 30_000,
        windowsHide: true,
      });
      const spyInfo = ensureWgpuSpy();
      const realLibStat = spyInfo && fs.existsSync(spyInfo.realLib) ? fs.statSync(spyInfo.realLib) : null;
      const toolchainSig = `${(bloodVerR.stdout || bloodVerR.stderr || "unknown").trim()}|${process.platform}|${process.arch}|${realLibStat ? `${realLibStat.size}:${Math.trunc(realLibStat.mtimeMs)}` : "nowgpu"}`;
      const packSha = crypto
        .createHash("sha256")
        .update(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_truth.json")))
        .digest("hex");
      const scorerSha = crypto
        .createHash("sha256")
        .update(fs.readFileSync(path.join(ROOT, "truth-pack", "score.ts")))
        .digest("hex");
      const jarStat = fs.statSync(jarPath);
      const flagsSig = JSON.stringify({
        jar: path.basename(jarPath),
        jarSize: jarStat.size,
        jarMtimeMs: Math.trunc(jarStat.mtimeMs),
      });
      const cacheKey = crypto
        .createHash("sha256")
        .update(JSON.stringify({ v: 1, baseTree, toolchainSig, packSha, scorerSha, flagsSig }))
        .digest("hex")
        .slice(0, 24);
      const trunkCacheDir = path.join(os.homedir(), ".cache", "truth-pack-build", "trunk-scores");
      const trunkCacheFile = path.join(trunkCacheDir, `${cacheKey}.json`);

      let baseRes: { matched: number; total: number; features: FeatureResult[]; cannedRejected?: boolean } | null = null;
      let trunkCached = false;
      if (fs.existsSync(trunkCacheFile)) {
        try {
          const cached = JSON.parse(fs.readFileSync(trunkCacheFile, "utf8"));
          if (
            cached &&
            cached.schema === "mc-tp-trunk-cache-v1" &&
            cached.cacheKey === cacheKey &&
            Array.isArray(cached.features) &&
            cached.features.length > 0 &&
            !cached.cannedRejected
          ) {
            baseRes = { matched: cached.matched, total: cached.total, features: cached.features };
            trunkCached = true;
          }
        } catch {
          baseRes = null;
        }
      }

      if (!baseRes) {
        const baseWt = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-base-"));
        const addWt = spawnSync("git", ["worktree", "add", "--detach", "-q", baseWt, baseRef], {
          cwd: ROOT,
          encoding: "utf8",
          windowsHide: true,
        });
        if (addWt.status !== 0) {
          try { fs.rmSync(baseWt, { recursive: true, force: true }); } catch {}
          baseError = `git worktree add failed for '${baseRef}': ${(addWt.stderr || addWt.stdout || "").trim()}`;
        } else {
          try {
            const baseBuilt = buildClientBinary(path.join(baseWt, "blood-client"), "base");
            try {
              const scoredBase = await scoreAgainstTruth(baseBuilt.exe, truth, REC_DIR, jarPath);
              if (scoredBase.cannedRejected || scoredBase.total === 0) {
                baseError = `trunk run rejected (${scoredBase.cannedReason || "0 features"})`;
              } else {
                baseRes = { matched: scoredBase.matched, total: scoredBase.total, features: scoredBase.features };
                try {
                  fs.mkdirSync(trunkCacheDir, { recursive: true });
                  const tmpFile = path.join(trunkCacheDir, `${cacheKey}.${process.pid}.tmp`);
                  fs.writeFileSync(
                    tmpFile,
                    JSON.stringify({
                      schema: "mc-tp-trunk-cache-v1",
                      cacheKey,
                      baseTree,
                      matched: baseRes.matched,
                      total: baseRes.total,
                      features: baseRes.features,
                    }),
                  );
                  fs.renameSync(tmpFile, trunkCacheFile);
                  pruneOldCachedBins(trunkCacheDir, 32);
                } catch {}
              }
            } finally {
              baseBuilt.cleanup();
            }
          } catch (e: any) {
            baseError = `trunk build/score failed: ${e?.message ?? String(e)}`;
          } finally {
            spawnSync("git", ["worktree", "remove", "--force", baseWt], { cwd: ROOT, windowsHide: true });
          }
        }
      }

      if (baseRes && !baseError) {
        const curMap = new Map(curRes.features.map((f) => [f.id, f]));
        for (const bf of baseRes.features) {
          if (bf.pass && !curMap.get(bf.id)?.pass) lost.push(curMap.get(bf.id) ?? bf);
        }
        baseSummary = ` (trunk: ${baseRes.matched}/${baseRes.total}${trunkCached ? ", cached" : ""})`;
        baseCompared = true;
      }
    }
  }

  const elapsedMs = Date.now() - t0;

  const filterDesc = isFiltered
    ? ` [filtered: ${[
        filterScenes.size ? `scene=${[...filterScenes].join(",")}` : "",
        filterFamilies.size ? `family=${[...filterFamilies].join(",")}` : "",
      ].filter(Boolean).join(" ")}]`
    : "";
  const cacheNote = explicitExe ? "" : buildCached ? ", cached_bin" : ", rebuilt_bin";
  const hoStr = heldoutRes
    ? ` | held-out: ${heldoutRes.matched}/${heldoutRes.total}`
    : isFiltered
      ? ""
      : " | held-out: unavailable (recorder-only)";
  const baseFailed = Boolean(baseRef && !baseCompared);
  const said = `Hyper MC client${filterDesc}: ${curRes.matched} of ${curRes.total} recorded features match (${(elapsedMs / 1000).toFixed(2)}s, gpu_submits=${curRes.gpuSubmittedFrames}${cacheNote})${baseSummary}${hoStr}`;
  console.log(
    baseFailed
      ? `${said} (REFUSED: trunk comparison did not run — ${baseError ?? "unknown error"})`
      : lost.length
        ? `${said} (REFUSED: ${lost.length} feature(s) regressed)`
        : said,
  );
  if (curRes.cannedRejected) console.log(`  [REJECTED] ${curRes.cannedReason}`);
  if (!isFiltered) {
    const bsub = curRes.telemetry.blood_wgpu_submit_only;
    console.log(
      `  [GPU submit telemetry, not scored] blood_submit_ms_only=${bsub ? `med ${bsub.median_submit_ms}ms, p95 ${bsub.p95_submit_ms}ms (${bsub.frames} frames)` : "n/a"} | stock_fps=omitted (RenderDoc-hooked)`,
    );
  }
  for (const [fam, st] of Object.entries(curRes.families)) {
    console.log(`  ${fam.padEnd(28)} ${st.matched}/${st.total}`);
  }
  if (baseFailed) {
    process.exit(1);
  }
  if (lost.length) {
    for (const f of lost.slice(0, 15)) console.log(`  [LOST] ${f.id} — ${f.detail}`);
    process.exit(1);
  }
  if (verbose) {
    for (const f of curRes.features) {
      if (!f.pass) console.log(`  [FAIL] ${f.id} — ${f.detail}`);
    }
  }
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
