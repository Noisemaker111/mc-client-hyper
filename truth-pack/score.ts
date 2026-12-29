#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer (v4 — numbers for the world, pictures for screens and HUD only)
 *
 * What the world must look like is numbers from vanilla's own code (`numbers/`). A picture judges only a screen or the
 * HUD, where the pixels are the design: no picture of the world can refuse a change that brings the numbers closer.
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

import { addAnswerer, answererHash, NUMBER_FAMILIES, numbersHash, scoreAllNumbers } from "./numbers";
import type { Report } from "./numbers/report";
import { familiesTouched } from "./touched";

interface FeatureResult {
  id: string;
  family: string;
  pass: boolean;
  detail: string;
}

interface SpyFramebuffer {
  rgb_80x45?: Uint8Array;
  fine_rec?: number;
  fine_min_cell?: number;
  fine_mae?: number;
  fine_cells?: number;
}

interface SpyDepth {
  sky_frac: number;
  geo_frac: number;
  geo_p10: number;
  geo_p50: number;
  geo_p90: number;
  occ_80x45?: Uint8Array;
  depth_80x45?: Uint8Array;
}

interface SpyFrame {
  idx: number;
  passes: number;
  draws: number;
  verts: number;
  gpu_ms: number;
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
  fb_rgb_80x45_p99: { tol: 0.140, reason: "99th-percentile 16x16px tile RGB error (catches missing entities, hand, HUD, fog)" },
  fb_rgb_80x45_corr: { tol: 0.150, reason: "1 - Pearson r (>= 0.85) across 3,600 luminance tiles" },
  fine_1x1_recall: { tol: 0.280, reason: "1 - 1:1 GUI-pixel (640x360) high-contrast detail recall (>= 0.72; catches missing text, icons, glyphs)" },
  fine_1x1_cell_min: { tol: 0.550, reason: "1 - worst 8x8 GUI-px cell recall (>= 0.45; distinguishes all 27 container titles/slots & localized icons/text)" },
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

    static uint8_t rgb80[80 * 45 * 3];
    for (int gy = 0; gy < 45; gy++) {
        for (int gx = 0; gx < 80; gx++) {
            uint32_t sr = 0, sg = 0, sb = 0;
            int y0 = gy * 16, x0 = gx * 16;
            for (int y = y0; y < y0 + 16; y++) {
                const uint8_t *row = px + (y * W + x0) * 4;
                for (int x = 0; x < 16; x++) {
                    sr += row[x * 4 + (is_bgra ? 2 : 0)];
                    sg += row[x * 4 + 1];
                    sb += row[x * 4 + (is_bgra ? 0 : 2)];
                }
            }
            int idx = (gy * 80 + gx) * 3;
            rgb80[idx + 0] = (uint8_t)((sr + 128) >> 8);
            rgb80[idx + 1] = (uint8_t)((sg + 128) >> 8);
            rgb80[idx + 2] = (uint8_t)((sb + 128) >> 8);
        }
    }
    const char *cbin = getenv("WGPU_SPY_COLOR_BIN");
    if (cbin && cbin[0]) {
        FILE *f = fopen(cbin, "wb");
        if (f) { fwrite(rgb80, 1, sizeof(rgb80), f); fclose(f); }
    }

    /* 1:1 Minecraft GUI-pixel (640x360) fine detail evaluation against Stock high-contrast 8x8 cells */
    double fine_rec = 0.0, fine_min_cell = 0.0, fine_mae = 1.0;
    int fine_cells = 0;
    const char *fine_path = getenv("WGPU_SPY_FINE");
    const char *fine_off_s = getenv("WGPU_SPY_FINE_OFF");
    const char *fine_len_s = getenv("WGPU_SPY_FINE_LEN");
    if (fine_path && fine_path[0] && fine_off_s && fine_len_s) {
        long foff = atol(fine_off_s);
        size_t flen = (size_t)atol(fine_len_s);
        if (flen >= 2 && flen <= 262144) {
            static uint8_t fbuf[262144];
            FILE *ff = fopen(fine_path, "rb");
            if (ff) {
                fseek(ff, foff, SEEK_SET);
                size_t nr = fread(fbuf, 1, flen, ff);
                fclose(ff);
                if (nr == flen) {
                    static uint8_t g640[640 * 360 * 3];
                    static uint8_t lum[640 * 360];
                    for (int y = 0; y < 360; y++) {
                        const uint8_t *r0 = px + (y * 2) * W * 4;
                        const uint8_t *r1 = r0 + W * 4;
                        for (int x = 0; x < 640; x++) {
                            int x0 = x * 8, x1 = x0 + 4;
                            int ri = is_bgra ? 2 : 0, bi = is_bgra ? 0 : 2;
                            uint32_t r = r0[x0+ri] + r0[x1+ri] + r1[x0+ri] + r1[x1+ri];
                            uint32_t g = r0[x0+1]  + r0[x1+1]  + r1[x0+1]  + r1[x1+1];
                            uint32_t b = r0[x0+bi] + r0[x1+bi] + r1[x0+bi] + r1[x1+bi];
                            int o = (y * 640 + x) * 3;
                            g640[o] = (uint8_t)(r >> 2); g640[o+1] = (uint8_t)(g >> 2); g640[o+2] = (uint8_t)(b >> 2);
                            lum[y * 640 + x] = (uint8_t)((g640[o] * 77 + g640[o+1] * 150 + g640[o+2] * 29) >> 8);
                        }
                    }
                    uint16_t ncells = (uint16_t)(fbuf[0] | (fbuf[1] << 8));
                    size_t p = 2;
                    uint64_t tot_hit = 0, tot_n = 0;
                    double sum_rgb = 0.0;
                    double min_rec = 1.0;
                    int valid_cells = 0;
                    for (int ci = 0; ci < ncells && p + 3 <= flen; ci++) {
                        int cx = fbuf[p++]; int cy = fbuf[p++]; int pn = fbuf[p++];
                        if (p + (size_t)pn * 4 > flen) break;
                        int hit = 0;
                        for (int k = 0; k < pn; k++) {
                            uint8_t dxy = fbuf[p++];
                            int sr = fbuf[p++], sg = fbuf[p++], sb = fbuf[p++];
                            int gx = cx * 8 + (dxy & 7);
                            int gy = cy * 8 + ((dxy >> 4) & 7);
                            int idx = gy * 640 + gx;
                            int o = idx * 3;
                            double dr = (abs(sr - (int)g640[o]) + abs(sg - (int)g640[o+1]) + abs(sb - (int)g640[o+2])) / (3.0 * 255.0);
                            sum_rgb += dr;
                            int bg = 0;
                            for (int dy = -1; dy <= 1; dy++) {
                                int ny = gy + dy;
                                if (ny < 0 || ny >= 359) continue;
                                for (int dx = -1; dx <= 1; dx++) {
                                    int nx = gx + dx;
                                    if (nx < 0 || nx >= 639) continue;
                                    int nidx = ny * 640 + nx;
                                    int g1 = abs((int)lum[nidx] - (int)lum[nidx + 1]);
                                    int g2 = abs((int)lum[nidx] - (int)lum[nidx + 640]);
                                    if (g1 > bg) bg = g1;
                                    if (g2 > bg) bg = g2;
                                }
                            }
                            if (bg >= 16 && dr <= 0.14) hit++;
                        }
                        if (pn > 0) {
                            double cr = (double)hit / (double)pn;
                            if (cr < min_rec) min_rec = cr;
                            tot_hit += (uint64_t)hit;
                            tot_n += (uint64_t)pn;
                            valid_cells++;
                        }
                    }
                    fine_cells = valid_cells;
                    fine_rec = tot_n ? ((double)tot_hit / (double)tot_n) : 1.0;
                    fine_min_cell = valid_cells ? min_rec : 1.0;
                    fine_mae = tot_n ? (sum_rgb / (double)tot_n) : 0.0;
                }
            }
        }
    }
    fprintf(S.log, "{\\"ev\\":\\"fb\\",\\"fine_rec\\":%.5f,\\"fine_min_cell\\":%.5f,\\"fine_mae\\":%.5f,\\"fine_cells\\":%d}\\n",
        fine_rec, fine_min_cell, fine_mae, fine_cells);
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
    static float sample_buf[60000];
    uint64_t s_n = 0;
    for (int i = 0; i < N; i++) {
        float v = d[i];
        if (v >= 0.9999f) sky++;
        else if (v > 0.0001f) {
            geo_n++;
            if ((i & 15) == 0 && s_n < 60000) sample_buf[s_n++] = v;
        }
    }
    float p10 = 1.0f, p50 = 1.0f, p90 = 1.0f;
    if (s_n > 0) {
        qsort(sample_buf, (size_t)s_n, sizeof(float), cmp_f32);
        p10 = sample_buf[s_n / 10];
        p50 = sample_buf[s_n / 2];
        p90 = sample_buf[(s_n * 9) / 10];
    }
    static uint8_t dbin[80 * 45 * 2];
    for (int gy = 0; gy < 45; gy++) {
        for (int gx = 0; gx < 80; gx++) {
            uint32_t occ = 0;
            double sd = 0.0;
            int y0 = gy * 16, x0 = gx * 16;
            for (int y = y0; y < y0 + 16; y++) {
                const float *row = d + y * W + x0;
                for (int x = 0; x < 16; x++) {
                    float v = row[x];
                    if (v < 0.9999f) occ++;
                    if (v < 0.0f) v = 0.0f; else if (v > 1.0f) v = 1.0f;
                    sd += (double)v;
                }
            }
            int idx = gy * 80 + gx;
            unsigned ov = (occ * 255 + 128) >> 8; if (ov > 255) ov = 255;
            unsigned dv = (unsigned)((sd / 256.0) * 255.0 + 0.5); if (dv > 255) dv = 255;
            dbin[idx] = (uint8_t)ov;
            dbin[3600 + idx] = (uint8_t)dv;
        }
    }
    const char *dbp = getenv("WGPU_SPY_DEPTH_BIN");
    if (dbp && dbp[0]) {
        FILE *f = fopen(dbp, "wb");
        if (f) { fwrite(dbin, 1, sizeof(dbin), f); fclose(f); }
    }
    fprintf(S.log, "{\\"ev\\":\\"depth\\",\\"sky_frac\\":%.5f,\\"geo_frac\\":%.5f,\\"geo_p10\\":%.5f,\\"geo_p50\\":%.5f,\\"geo_p90\\":%.5f}\\n",
        (double)sky / (double)N, (double)geo_n / (double)N, (double)p10, (double)p50, (double)p90);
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

function parseSpyLog(logPath: string, colorBinPath?: string, depthBinPath?: string): WgpuSpySummary {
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
  if (out.fb && colorBinPath && fs.existsSync(colorBinPath)) {
    const cb = fs.readFileSync(colorBinPath);
    if (cb.length === 80 * 45 * 3) out.fb.rgb_80x45 = new Uint8Array(cb);
  }
  if (out.depth && depthBinPath && fs.existsSync(depthBinPath)) {
    const db = fs.readFileSync(depthBinPath);
    if (db.length === 80 * 45 * 2) {
      out.depth.occ_80x45 = new Uint8Array(db.subarray(0, 3600));
      out.depth.depth_80x45 = new Uint8Array(db.subarray(3600, 7200));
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

/**
 * A client that no longer draws is named within seconds, with its own last lines. Every scene trunk's client runs draws a
 * frame, so this many without one (in a row, or in all) is not a score to finish: waiting out each scene's time limit
 * took longer than the landing tool allows the whole score, and it was killed with the client's errors unsaid.
 */
const NO_FRAME_IN_A_ROW = 8;
const NO_FRAME_IN_ALL = 24;
/** The landing tool kills a scorer at 300 s, saying nothing about why; under it, this one says why first. */
const SCORER_LIMIT_MS = 270_000;

interface ClientRun {
  scene: string;
  drew: boolean;
  how: string;
  said: string[];
}

/** Every client now running: only one client is scored at a time, so whichever is given up on takes them all. */
const running = new Set<ReturnType<typeof spawn>>();
/** Whether a client was stopped at its time limit: that says how busy the machine was, so nothing from this run is kept. */
let stoppedLate = false;

class ClientHealth {
  /** Why the client counts as not drawing; null while it draws. */
  dead: string | null = null;
  ran = 0;
  private inARow = 0;
  private none = 0;
  /** The first scene that gave no frame, and what the client said there. */
  first: ClientRun | null = null;
  latest: ClientRun | null = null;

  constructor(private scored = true) {}

  note(run: ClientRun) {
    if (this.dead) return;
    this.ran++;
    this.latest = run;
    if (run.drew) {
      this.inARow = 0;
      return;
    }
    this.first ??= run;
    this.inARow++;
    this.none++;
    if (this.inARow >= NO_FRAME_IN_A_ROW) this.stop(`${this.inARow} scenes in a row gave no frame`);
    else if (this.none >= NO_FRAME_IN_ALL) this.stop(`${this.none} of ${this.ran} scenes gave no frame`);
  }

  stop(why: string) {
    this.dead ??= why;
    for (const c of running) c.kill("SIGKILL");
  }

  /** Runs the client once, keeping the end of what it prints; code 124 is one still running at its time limit. */
  run(exe: string, args: string[], env: NodeJS.ProcessEnv, timeoutMs: number): Promise<{ code: number; how: string; said: string[] }> {
    return new Promise((resolve) => {
      const child = spawn(exe, args, { cwd: ROOT, env, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
      running.add(child);
      let text = "";
      for (const s of [child.stdout, child.stderr]) s?.on("data", (d) => (text = (text + d).slice(-4_000)));
      let late = false;
      let done = false;
      const finish = (code: number, how: string) => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        running.delete(child);
        child.stdout?.destroy();
        child.stderr?.destroy();
        resolve({ code, how, said: text.split(/\r?\n/).filter((l) => l.trim()).slice(-6).map((l) => l.slice(0, 200)) });
      };
      const timer = setTimeout(() => {
        late = true;
        if (this.scored) stoppedLate = true;
        child.kill("SIGKILL");
      }, timeoutMs);
      child.once("close", (code, signal) => {
        if (late) finish(124, `was still running after ${timeoutMs / 1000} s`);
        else finish(code ?? 1, code === null ? `was killed by ${signal}` : `ended with exit ${code}`);
      });
      child.once("error", (e) => finish(1, `did not start (${e.message})`));
    });
  }

  /** What to tell whoever's change this is: how it stopped, and the client's own last lines. */
  report(): string[] {
    const run = this.first ?? this.latest;
    if (!run || (!this.dead && run.drew)) return [];
    return [
      `  [CLIENT] ${this.dead ?? "a scene gave no frame"}. Scene ${run.scene}: the client ${run.how}; ${run.said.length ? "its last lines:" : "it printed nothing."}`,
      ...run.said.map((l) => `  [CLIENT]   ${l}`),
    ];
  }
}

interface ReplayResult {
  how: string;
  said: string[];
  rc: number;
  spy: WgpuSpySummary;
  handshakeCompleted: boolean;
  c2sPlay: { id: number; payload: Buffer }[];
  expectedTeleportId: number | null;
}

interface FineSlice {
  filePath: string;
  off: number;
  len: number;
}

function loadFinePackToTemp(packPath: string): { filePath: string; slices: Map<string, FineSlice>; cleanup: () => void } {
  const raw = zlib.gunzipSync(Buffer.from(fs.readFileSync(packPath, "utf8").trim(), "base64"));
  const tmpFile = path.join(os.tmpdir(), `mc-fine-pack-${process.pid}-${Math.random().toString(36).slice(2, 7)}.bin`);
  const slices = new Map<string, FineSlice>();
  const judged: Buffer[] = [];
  let written = 0;
  let p = 0;
  const count = raw.readUInt32LE(p);
  p += 4;
  for (let i = 0; i < count; i++) {
    const nlen = raw.readUInt16LE(p);
    const plen = raw.readUInt32LE(p + 2);
    p += 6;
    const name = raw.subarray(p, p + nlen).toString("utf8");
    p += nlen;
    const points = isScreen(name) ? ownPoints(name, raw.subarray(p, p + plen)) : raw.subarray(p, p + plen);
    slices.set(name, { filePath: tmpFile, off: written, len: points.length });
    judged.push(points);
    written += points.length;
    p += plen;
  }
  fs.writeFileSync(tmpFile, Buffer.concat(judged));
  return {
    filePath: tmpFile,
    slices,
    cleanup: () => { try { fs.rmSync(tmpFile, { force: true }); } catch {} },
  };
}

/**
 * Runs REAL `blood-client --headless --connect 127.0.0.1:<port>` against our in-process Protocol 767
 * Stock-Wire Replay Server and captures real GPU framebuffers, hardware depth, 1:1 fine detail,
 * GPU frame timing, and C2S wire packets externally. NEVER calls `--truth-probe`.
 */
async function runHeadlessScene(
  exe: string,
  jarPath: string,
  configFrames: Buffer[],
  playFrames: Buffer[],
  extraArgs: string[],
  timeoutMs: number,
  fineSlice: FineSlice | null,
  reuseDir: string | undefined,
  health: ClientHealth,
): Promise<ReplayResult> {
  const ownTmp = !reuseDir;
  const tmpDir = reuseDir ?? fs.mkdtempSync(path.join(os.tmpdir(), "mc-ext-run-"));
  const outPng = path.join(tmpDir, "frame.png");
  const spyLog = path.join(tmpDir, "wgpu_spy.jsonl");
  const colorBin = path.join(tmpDir, "color.bin");
  const depthBin = path.join(tmpDir, "depth.bin");
  try { fs.rmSync(spyLog, { force: true }); fs.rmSync(colorBin, { force: true }); fs.rmSync(depthBin, { force: true }); } catch {}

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
          // Matches Java UUID.nameUUIDFromBytes("OfflinePlayer:TruthRecorder") (356c95ca-3b5f-3f4e-b434-a747da7d0340)
          const uuid = crypto.createHash("md5").update("OfflinePlayer:TruthRecorder", "utf8").digest();
          uuid[6] = (uuid[6] & 0x0f) | 0x30;
          uuid[8] = (uuid[8] & 0x3f) | 0x80;
          const pay = Buffer.concat([uuid, writeVarInt(name.length), name, writeVarInt(0), Buffer.from([0])]);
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
    env.WGPU_SPY_COLOR_BIN = colorBin;
    env.WGPU_SPY_DEPTH_BIN = depthBin;
    if (fineSlice) {
      env.WGPU_SPY_FINE = fineSlice.filePath;
      env.WGPU_SPY_FINE_OFF = String(fineSlice.off);
      env.WGPU_SPY_FINE_LEN = String(fineSlice.len);
    }
  }

  let rc = 1;
  let how = "did not run";
  let said: string[] = [];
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
    ({ code: rc, how, said } = await health.run(exe, args, env, timeoutMs));
    spy = parseSpyLog(spyLog, colorBin, depthBin);
  } finally {
    srv.close();
    if (ownTmp) { try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {} }
  }
  return { rc, how, said, spy, handshakeCompleted, c2sPlay, expectedTeleportId };
}

/** Runs real `blood-client` headless menu check (no server connection). */
async function runHeadlessMenu(
  exe: string,
  jarPath: string,
  screenName: string,
  fineSlice: FineSlice | null,
  reuseDir: string | undefined,
  health: ClientHealth,
): Promise<{ spy: WgpuSpySummary; how: string; said: string[] }> {
  const ownTmp = !reuseDir;
  const tmpDir = reuseDir ?? fs.mkdtempSync(path.join(os.tmpdir(), "mc-ext-menu-"));
  const outPng = path.join(tmpDir, "menu.png");
  const spyLog = path.join(tmpDir, "wgpu_spy.jsonl");
  const colorBin = path.join(tmpDir, "color.bin");
  try { fs.rmSync(spyLog, { force: true }); fs.rmSync(colorBin, { force: true }); } catch {}
  const env: NodeJS.ProcessEnv = { ...process.env };
  const spyInfo = ensureWgpuSpy();
  if (spyInfo) {
    env.WGPU_NATIVE_LIB = spyInfo.spyLib;
    env.WGPU_REAL_LIB = spyInfo.realLib;
    env.WGPU_SPY_LOG = spyLog;
    env.WGPU_SPY_COLOR_BIN = colorBin;
    if (fineSlice) {
      env.WGPU_SPY_FINE = fineSlice.filePath;
      env.WGPU_SPY_FINE_OFF = String(fineSlice.off);
      env.WGPU_SPY_FINE_LEN = String(fineSlice.len);
    }
  }
  try {
    const { how, said } = await health.run(
      exe,
      ["--headless", "--screen", screenName, "--assets", jarPath, "--width", "1280", "--height", "720", "--out", outPng],
      env,
      10_000,
    );
    return { spy: parseSpyLog(spyLog, colorBin), how, said };
  } finally {
    if (ownTmp) { try { fs.rmSync(tmpDir, { recursive: true, force: true }); } catch {} }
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

export function syncTree(src: string, dst: string) {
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

/** Waits until no other run holds `file`, then holds it. A run that died holds nothing. Returns what lets go of it. */
function turn(file: string, what: string): () => void {
  for (let told = false; ; Bun.sleepSync(200)) {
    try {
      fs.writeFileSync(file, String(process.pid), { flag: "wx" });
      return () => fs.rmSync(file, { force: true });
    } catch {
      let owner = 0;
      try { owner = Number(fs.readFileSync(file, "utf8").trim()); } catch { continue; }
      if (owner && !isPidAlive(owner)) fs.rmSync(file, { force: true });
      else if (!told) { console.error(`${what} is running; waiting for it`); told = true; }
    }
  }
}

/** What the merge queue keeps on the `score` branch of each trunk commit it made. */
type Published = { commit: string; matched: number; total: number; passed?: string[] };

/** Trunk's kept score of the newest commit that this checkout has in its history. */
function published(): Published | null {
  const git = (...a: string[]) => { const g = spawnSync("git", a, { cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 28, windowsHide: true }); return g.status === 0 ? g.stdout.trim() : null; };
  git("fetch", "-q", "--depth", "60", "origin", "+refs/heads/score:refs/remotes/origin/score");
  for (const at of git("log", "--format=%H", "origin/score")?.split("\n") ?? []) {
    const score = JSON.parse(git("show", `${at}:score.json`) ?? "null") as Published | null;
    if (score && git("merge-base", "--is-ancestor", score.commit, "HEAD") !== null) return score;
  }
  return null;
}

function pruneOldCachedBins(binsRoot: string, keep = 16) {
  try {
    const entries = fs
      .readdirSync(binsRoot, { withFileTypes: true })
      .filter((e) => !e.name.endsWith(".pid") && !e.name.endsWith(".new") && !e.name.endsWith(".tmp"))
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

/** A build takes one to three minutes, and several times that on a machine that builds for others too. */
const BUILD_LIMIT_MS = 900_000;

// syncTree deletes anything absent from the source. Keep ownership outside that tree.
export function takeBuildTurn(buildDir: string) {
  return turn(`${buildDir}.building.pid`, "another build of the client");
}

/** Reuse a finished client immediately. One process at a time updates each worktree's incremental store. */
function buildClientBinary(pkgDir: string, slot: "cur" | "base"): { exe: string; cached: boolean; cleanup: () => void } {
  const cacheRoot = path.join(os.homedir(), ".cache", "truth-pack-build");
  const binsRoot = path.join(cacheRoot, "bins");
  const srcHash = crypto.createHash("sha256").update(hashPackageSources(pkgDir)).update(answererHash()).digest("hex").slice(0, 16);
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

  // Always the same folder, one build at a time: there a change compiles only itself, and a second run of the same source finds
  // it built. A folder of its own for whoever came second compiled the whole client again.
  const buildDir = path.join(workRoot, `${slot}-${wtHash}`);
  fs.mkdirSync(buildDir, { recursive: true });
  const done = takeBuildTurn(buildDir);

  const tmpOut = path.join(binDir, `mc-client.${process.pid}.${Math.random().toString(36).slice(2, 7)}${ext}`).replace(/\\/g, "/");
  try {
    if (fs.existsSync(finalExe) && fs.statSync(finalExe).size > 0) {
      return { exe: finalExe, cached: true, cleanup: () => {} };
    }
    syncTree(pkgDir, buildDir);
    addAnswerer(buildDir);
    const runBlood = (sub: string[]) => {
      const cmd = process.platform === "win32" ? ["compute", "--here", "--", "blood", ...sub] : ["blood", ...sub];
      return spawnSync(cmd[0], cmd.slice(1), {
        cwd: buildDir, encoding: "utf8", timeout: BUILD_LIMIT_MS, maxBuffer: 32 * 1024 * 1024, windowsHide: true,
      });
    };
    let r = runBlood(["build", "voxel_client.main", "-o", tmpOut]);
    if (r.status !== 0 && /run blood pkg fetch|No such file or directory/i.test(r.stderr || r.stdout)) {
      runBlood(["pkg", "fetch"]);
      r = runBlood(["build", "voxel_client.main", "-o", tmpOut]);
    }
    if (r.status !== 0 || !fs.existsSync(tmpOut)) {
      try { fs.rmSync(tmpOut, { force: true }); } catch {}
      throw new Error(`voxel_client build failed (${r.status === null ? `stopped after ${BUILD_LIMIT_MS / 60_000} minutes: this machine is too busy` : `exit ${r.status}`}):\n${(r.stderr || r.stdout).slice(-1200)}`);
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
    done();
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
  "multiplayer_wire_actions",
  ...NUMBER_FAMILIES,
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

/**
 * What a recorded picture may judge: the pixels vanilla's own HUD and screens cover, which vanilla's code said (`numbers/ask/AskItems.java`, Screens).
 * A scene that is not in it is a screen from edge to edge.
 */
let ownPixels: Map<string, Uint8Array> | undefined;
function own(scene: string): Uint8Array | undefined {
  if (!ownPixels) {
    ownPixels = new Map();
    const raw = zlib.gunzipSync(fs.readFileSync(path.join(ROOT, "truth-pack/recordings/numbers/screens.own.gz")));
    for (let p = 0; p < raw.length; ) {
      const end = p + 2 + raw.readUInt16BE(p);
      ownPixels.set(raw.subarray(p + 2, end).toString("utf8"), new Uint8Array(raw.subarray(end, end + 28800)));
      p = end + 28800;
    }
  }
  return ownPixels.get(scene);
}
const isOwn = (mask: Uint8Array, x: number, y: number) => ((mask[(y * 640 + x) >> 3] >> (x & 7)) & 1) === 1;

/** The 8x8 cells of the picture that are vanilla's own through and through. */
function ownCells(scene: string): number[] {
  const mask = own(scene);
  const cells: number[] = [];
  for (let c = 0; c < 3600; c++) {
    let whole = true;
    if (mask) for (let k = 0; k < 64 && whole; k++) whole = isOwn(mask, (c % 80) * 8 + (k & 7), Math.floor(c / 80) * 8 + (k >> 3));
    if (whole) cells.push(c);
  }
  return cells;
}

/** Average colours are for flat faces, which a screen has and the HUD has not: its hearts, letters and icons are judged by their sharp points. */
const hasFaces = (scene: string) => ownCells(scene).length >= 100;

/** The sharp points of a scene's picture that lie on vanilla's own pixels; a cell left with fewer than four says nothing. */
function ownPoints(scene: string, cells: Buffer): Buffer {
  const mask = own(scene);
  if (!mask) return cells;
  const kept: Buffer[] = [];
  let count = 0;
  for (let p = 2; p + 3 <= cells.length; ) {
    const [cx, cy, n] = [cells[p], cells[p + 1], cells[p + 2]];
    const points: Buffer[] = [];
    for (let k = 0; k < n; k++) {
      const point = cells.subarray(p + 3 + k * 4, p + 7 + k * 4);
      if (isOwn(mask, cx * 8 + (point[0] & 7), cy * 8 + (point[0] >> 4))) points.push(point);
    }
    if (points.length >= 4) { kept.push(Buffer.from([cx, cy, points.length]), ...points); count++; }
    p += 3 + n * 4;
  }
  if (!count) throw new Error(`${scene}: nothing in its picture is vanilla's own, so it cannot be judged`);
  return Buffer.concat([Buffer.from([count & 255, count >> 8]), ...kept]);
}

function compareColor80x45(aRgb: Uint8Array, bRgb: Uint8Array, cells: number[]) {
  const N = cells.length;
  let sumRgb = 0;
  let sa = 0, sb = 0;
  const la = new Float32Array(N);
  const lb = new Float32Array(N);
  const cRgb = new Float32Array(N);
  let nonBlack = false;
  for (let at = 0; at < aRgb.length && !nonBlack; at += 3) nonBlack = aRgb[at] + aRgb[at + 1] + aRgb[at + 2] > 15;
  for (let i = 0; i < N; i++) {
    const at = cells[i] * 3;
    const r1 = aRgb[at], g1 = aRgb[at + 1], b1 = aRgb[at + 2];
    const r2 = bRgb[at], g2 = bRgb[at + 1], b2 = bRgb[at + 2];
    const dr = (Math.abs(r1 - r2) + Math.abs(g1 - g2) + Math.abs(b1 - b2)) / (3 * 255);
    cRgb[i] = dr;
    sumRgb += dr;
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
  return {
    nonBlack,
    rgbMae: sumRgb / N,
    rgbP99: cRgb[Math.floor(N * 0.99)],
    corr,
  };
}

/** The recorded scenes a picture may judge: a screen stands open in them, or the HUD is what they were recorded for. */
const isScreen = (name: string) =>
  /_screen$|_ui$|_menu$|^hud_|^chest_open$|^crafting_table$|^inventory_open$|^villager_trading$|^nausea_wither_hearts_hud$|^powder_snow_freeze$|^pumpkin_blur_overlay$|^spyglass_scope_overlay$/.test(name);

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
  health = new ClientHealth(),
  useFamilyCache = false,
) {
  const wantScenes = filter?.scenes ?? new Set<string>();
  const wantFamilies = filter?.families ?? new Set<string>();
  const hasSceneFilter = wantScenes.size > 0;
  const hasFamilyFilter = wantFamilies.size > 0;
  const isFiltered = hasSceneFilter || hasFamilyFilter;
  const wantFamily = (fam: string) => !hasFamilyFilter || wantFamilies.has(fam);

  const allWorldScenes = Object.entries<any>(truth.scenes).filter(([, s]) => s.is_world && s.wire);
  const allMenuScenes = Object.entries<any>(truth.scenes).filter(([, s]) => !s.is_world);

  const needPictures = wantFamily("framebuffer_color");
  const needWire = wantFamily("multiplayer_wire_actions") && (!hasSceneFilter || wantScenes.has("overworld_day"));

  const worldScenes = allWorldScenes.filter(([name]) => {
    if (hasSceneFilter) return wantScenes.has(name);
    return (needPictures && isScreen(name)) || (needWire && name === "overworld_day");
  });
  const menuScenes = needPictures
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
          const badRun = await runHeadlessScene(exe, badJar, [], [], ["--chunks", "4", "--bench", "0"], 3_000, null, undefined, new ClientHealth(false));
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
    | { kind: "menu"; name: string; sc: any }
    | { kind: "gameplay"; name: string; round: any };

  const gpRounds: any[] = wantFamily("multiplayer_wire_actions") && !hasSceneFilter ? (truth.gameplay_rounds ?? []) : [];

  const jobs: Job[] = [
    ...worldScenes.map(([name, sc]) => ({ kind: "world" as const, name, sc })),
    ...menuScenes.map(([name, sc]) => ({ kind: "menu" as const, name, sc })),
    ...gpRounds.map((round) => ({ kind: "gameplay" as const, name: round.name, round })),
  ];
  // Number-only requests have no scene jobs. Nothing consumes a grid or a packet then.
  const configFrames = jobs.length ? loadLengthPrefixedFrames(path.join(wireDir, truth.config_wire.file)) : [];
  const chunkPack = jobs.length && truth.chunk_pack?.file ? loadChunkPack(path.join(wireDir, truth.chunk_pack.file)) : null;
  if (!truth.grid_pack?.file || !truth.fine_pack?.file) {
    throw new Error("truth pack missing grid_pack or fine_pack. Re-run truth-pack/extract.ts.");
  }
  const gridPack = jobs.length ? loadGridPack(path.join(wireDir, truth.grid_pack.file)) : new Map<string, StockGrid80x45>();
  const finePack = jobs.length ? loadFinePackToTemp(path.join(wireDir, truth.fine_pack.file)) : null;
  // Schedule heaviest scenes first (overworld_day bench + high-chunk/packet scenes) so no straggler sits alone at the tail
  jobs.sort((a, b) => {
    const wa = a.name === "overworld_day" ? 1e9 : a.kind === "world" ? (a.sc.wire?.chunks ?? 0) * 1000 + (a.sc.wire?.packets ?? 0) : a.kind === "gameplay" ? 200000 : 0;
    const wb = b.name === "overworld_day" ? 1e9 : b.kind === "world" ? (b.sc.wire?.chunks ?? 0) * 1000 + (b.sc.wire?.packets ?? 0) : b.kind === "gameplay" ? 200000 : 0;
    return wb - wa;
  });

  const worldResults = new Map<string, ReplayResult>();
  const menuResults = new Map<string, WgpuSpySummary>();
  const gameplayResults = new Map<string, ReplayResult>();
  const concurrency = Number(process.env.SCORE_CONCURRENCY) || 10;

  try {
    if (jobs.length > 0) {
      let nextIdx = 0;
      const runJob = async (job: Job, wDir: string) => {
        const fSlice = finePack!.slices.get(job.name) ?? null;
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
          const res = await runHeadlessScene(exe, jarPath, configFrames, frames, extra, 25_000, fSlice, wDir, health);
          worldResults.set(job.name, res);
          health.note({ scene: job.name, drew: res.spy.frames.length > 0, how: res.how, said: res.said });
        } else if (job.kind === "gameplay") {
          const r = job.round;
          const frames = resolveSceneWireFrames(r.wire, wireDir, chunkPack);
          const inputPath = path.join(wDir, "inputs.jsonl");
          fs.writeFileSync(inputPath, (r.raw_inputs ?? []).map((x: any) => JSON.stringify(x)).join("\n") + "\n", "utf8");
          const pos = r.eye as [number, number, number];
          const look = r.look as [number, number, number];
          const tgt = [pos[0] + look[0] * 16, pos[1] + look[1] * 16, pos[2] + look[2] * 16];
          const extra = [
            "--eye", `${pos[0].toFixed(4)},${pos[1].toFixed(4)},${pos[2].toFixed(4)}`,
            "--look", `${tgt[0].toFixed(4)},${tgt[1].toFixed(4)},${tgt[2].toFixed(4)}`,
            "--chunks", String(Math.max(1, r.wire.chunks)),
            "--bench", "0",
            "--input-trace", inputPath,
          ];
          const res = await runHeadlessScene(exe, jarPath, configFrames, frames, extra, 20_000, null, wDir, health);
          gameplayResults.set(job.name, res);
          health.note({ scene: job.name, drew: res.spy.frames.length > 0, how: res.how, said: res.said });
        } else {
          const res = await runHeadlessMenu(exe, jarPath, job.name === "title_menu" ? "title" : "options", fSlice, wDir, health);
          menuResults.set(job.name, res.spy);
          health.note({ scene: job.name, drew: res.spy.frames.length > 0, how: res.how, said: res.said });
        }
      };
      const workerCount = Math.min(concurrency, jobs.length);
      const workerDirs = Array.from({ length: workerCount }, () => fs.mkdtempSync(path.join(os.tmpdir(), "mc-ext-w-")));
      try {
        // Two of the lightest world scenes go first, alone, so a client that cannot start graphics is named in seconds.
        const first = isFiltered ? [] : jobs.filter((j) => j.kind === "world").slice(-2);
        await Promise.all(first.map((job, i) => runJob(job, workerDirs[i])));
        if (first.length && first.every((j) => !worldResults.get(j.name)?.spy.frames.length)) {
          health.stop("neither of the first two scenes gave a frame");
        }
        const rest = jobs.filter((j) => !first.includes(j));
        await Promise.all([
          cannedCheckPromise,
          ...workerDirs.map(async (wDir) => {
            while (!health.dead && nextIdx < rest.length) await runJob(rest[nextIdx++], wDir);
          }),
        ]);
      } finally {
        for (const d of workerDirs) { try { fs.rmSync(d, { recursive: true, force: true }); } catch {} }
      }
    } else {
      await cannedCheckPromise;
    }
  } finally {
    finePack?.cleanup();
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
  // 1. SCREENS AND HUD OVER A WORLD: REAL RENDERED 1280x720 COLOR FRAMEBUFFER
  //    Every expected value comes strictly from the Stock 1.21.1 rendered PNG.
  //    ZERO self-reported uniform values, ZERO shader-name checks.
  // =========================================================================
  let totalGpuSubmits = 0;
  for (const [scName] of worldScenes) {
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
    const bRgb = bfb?.rgb_80x45 ?? null;

    if (sGrid && isScreen(scName)) {
      const cmp = bRgb ? compareColor80x45(bRgb, sGrid.rgb, ownCells(scName)) : null;
      const okColor = Boolean(gpuReady && cmp && cmp.nonBlack);
      const fineRec = typeof bfb?.fine_rec === "number" ? bfb.fine_rec : null;
      const fineMin = typeof bfb?.fine_min_cell === "number" ? bfb.fine_min_cell : null;
      const fineOk = Boolean(okColor && fineRec !== null && (1 - fineRec) <= LENIENCIES.fine_1x1_recall.tol);
      const whyFine = fineOk ? why : `${why} [fine_rec=${fineRec?.toFixed(4) ?? "none"}<0.72]`;
      if (hasFaces(scName)) {
        add("framebuffer_color", `${scName}.rgb_80x45_mae`,
          fineOk && cmp!.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol,
          `mae=${cmp?.rgbMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_mae.tol})${whyFine}`);
        add("framebuffer_color", `${scName}.rgb_80x45_p99`,
          okColor && cmp!.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol,
          `p99=${cmp?.rgbP99.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_p99.tol})${why}`);
        add("framebuffer_color", `${scName}.rgb_80x45_corr`,
          fineOk && (1 - cmp!.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol,
          `r=${cmp?.corr.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fb_rgb_80x45_corr.tol).toFixed(2)})${whyFine}`);
      }
      add("framebuffer_color", `${scName}.fine_1x1_recall`,
        fineOk,
        `fine_rec=${fineRec?.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fine_1x1_recall.tol).toFixed(2)})${why}`);
      add("framebuffer_color", `${scName}.fine_1x1_cell_min`,
        fineOk && fineMin !== null && (1 - fineMin) <= LENIENCIES.fine_1x1_cell_min.tol,
        `min_cell=${fineMin?.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fine_1x1_cell_min.tol).toFixed(2)})${why}`);
    }
  }

  // =========================================================================
  // 2. 2D MENU SCENES (title_menu, options_menu — 80x45 RGB & 1:1 Fine Detail)
  // =========================================================================
  for (const [scName] of menuScenes) {
    const spy = menuResults.get(scName);
    const sf = spy?.frames?.[0] ?? null;
    totalGpuSubmits += spy?.frames?.length ?? 0;
    const gpuReady = Boolean(spy && spy.deviceCreated && spy.hasColor1280x720 && spy.hasNonZeroTexUpload && sf && sf.draws > 0);
    const why = gpuReady ? "" : ` [ext_gpu_fail: dev=${spy?.deviceCreated} draws=${sf?.draws ?? 0}]`;
    const sGrid = gridPack.get(scName);
    const bfb = spy?.fb ?? null;
    const bRgb = bfb?.rgb_80x45 ?? null;
    if (sGrid && isScreen(scName)) {
      const cmp = bRgb ? compareColor80x45(bRgb, sGrid.rgb, ownCells(scName)) : null;
      const okColor = Boolean(gpuReady && cmp && cmp.nonBlack);
      const fineRec = typeof bfb?.fine_rec === "number" ? bfb.fine_rec : null;
      const fineMin = typeof bfb?.fine_min_cell === "number" ? bfb.fine_min_cell : null;
      const fineOk = Boolean(okColor && fineRec !== null && (1 - fineRec) <= LENIENCIES.fine_1x1_recall.tol);
      const whyFine = fineOk ? why : `${why} [fine_rec=${fineRec?.toFixed(4) ?? "none"}<0.72]`;
      if (hasFaces(scName)) {
        add("framebuffer_color", `${scName}.rgb_80x45_mae`,
          fineOk && cmp!.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol,
          `mae=${cmp?.rgbMae.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_mae.tol})${whyFine}`);
        add("framebuffer_color", `${scName}.rgb_80x45_p99`,
          okColor && cmp!.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol,
          `p99=${cmp?.rgbP99.toFixed(4) ?? "none"} (limit=${LENIENCIES.fb_rgb_80x45_p99.tol})${why}`);
        add("framebuffer_color", `${scName}.rgb_80x45_corr`,
          fineOk && (1 - cmp!.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol,
          `r=${cmp?.corr.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fb_rgb_80x45_corr.tol).toFixed(2)})${whyFine}`);
      }
      add("framebuffer_color", `${scName}.fine_1x1_recall`,
        fineOk,
        `fine_rec=${fineRec?.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fine_1x1_recall.tol).toFixed(2)})${why}`);
      add("framebuffer_color", `${scName}.fine_1x1_cell_min`,
        fineOk && fineMin !== null && (1 - fineMin) <= LENIENCIES.fine_1x1_cell_min.tol,
        `min_cell=${fineMin?.toFixed(4) ?? "none"} (min=${(1 - LENIENCIES.fine_1x1_cell_min.tol).toFixed(2)})${why}`);
    }
  }

  // =========================================================================
  // 3. RECORDING-DERIVED PROTOCOL 767 WIRE & GAMEPLAY CHECKS (ZERO TYPED VALUES)
  //    Compares outgoing C2S packets from blood-client against verbatim recorded
  //    Stock 1.21.1 C2S packets for the exact same recorded S2C server traffic.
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

  // Decode semantic C2S signature strictly from recorded Stock packet bytes vs Blood outgoing C2S bytes
  const decodeC2sSig = (id: number, pay: Buffer): string => {
    if (id === 0x24 && pay.length >= 10) {
      // PlayerAction: status(VarInt) + pos(i64) + face(u8)
      const st = readVarInt(pay, 0);
      if (st && st.next + 9 <= pay.length) {
        const posHex = pay.subarray(st.next, st.next + 8).toString("hex");
        const face = pay[st.next + 8];
        return `0x24:st=${st.val}:pos=${posHex}:face=${face}`;
      }
    } else if (id === 0x38 && pay.length >= 10) {
      // UseItemOn: hand(VarInt) + pos(i64) + face(VarInt)
      const h = readVarInt(pay, 0);
      if (h && h.next + 9 <= pay.length) {
        const posHex = pay.subarray(h.next, h.next + 8).toString("hex");
        const f = readVarInt(pay, h.next + 8);
        return `0x38:hand=${h.val}:pos=${posHex}:face=${f?.val ?? -1}`;
      }
    } else if (id === 0x16 && pay.length >= 2) {
      // Interact: entityId(VarInt) + type(VarInt)
      const eid = readVarInt(pay, 0);
      const typ = eid ? readVarInt(pay, eid.next) : null;
      return `0x16:eid=${eid?.val ?? -1}:type=${typ?.val ?? -1}`;
    } else if (id === 0x0e && pay.length >= 6) {
      // ContainerClick: winId(u8) + stateId(VarInt) + slot(i16) + button(i8) + mode(VarInt)
      const st = readVarInt(pay, 1);
      if (st && st.next + 3 <= pay.length) {
        const slot = pay.readInt16BE(st.next);
        const btn = pay.readInt8(st.next + 2);
        const mode = readVarInt(pay, st.next + 3);
        return `0x0e:slot=${slot}:btn=${btn}:mode=${mode?.val ?? -1}`;
      }
    } else if (id === 0x2f && pay.length >= 2) {
      return `0x2f:slot=${pay.readInt16BE(0)}`;
    } else if (id === 0x06 && pay.length >= 1) {
      const sl = readVarInt(pay, 0);
      if (sl && sl.next + sl.val <= pay.length) {
        return `0x06:msg=${pay.subarray(sl.next, sl.next + sl.val).toString("utf8")}`;
      }
    } else if (id === 0x39 && pay.length >= 1) {
      const h = readVarInt(pay, 0);
      return `0x39:hand=${h?.val ?? -1}`;
    }
    return `0x${id.toString(16)}:${pay.subarray(0, 12).toString("hex")}`;
  };

  for (const r of gpRounds) {
    const res = gameplayResults.get(r.name);
    const bloodSigs = new Set((res?.c2sPlay ?? []).map((p) => decodeC2sSig(p.id, p.payload)));
    const stockPkts: { id: number; raw_b64: string }[] = r.stock_c2s_packets ?? [];
    const seenStockSigs = new Set<string>();
    let idx = 0;
    for (const sp of stockPkts) {
      const raw = Buffer.from(sp.raw_b64, "base64");
      const lr = readVarInt(raw, 0);
      const pr = lr ? readVarInt(raw, lr.next) : null;
      if (!pr) continue;
      const sig = decodeC2sSig(pr.val, raw.subarray(pr.next));
      if (seenStockSigs.has(sig)) continue;
      seenStockSigs.add(sig);
      const matched = Boolean(res && res.handshakeCompleted && res.rc === 0 && bloodSigs.has(sig));
      add("multiplayer_wire_actions", `${r.name}.c2s_${idx}_${pr.val.toString(16)}`,
        matched,
        `stock=${sig} matched=${matched} blood_c2s_count=${res?.c2sPlay?.length ?? 0}`);
      idx++;
    }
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

  // Vanilla's own numbers: what the client's code returns for the same questions.
  const numbers: Report[] = [];
  const asking = hasSceneFilter ? [] : NUMBER_FAMILIES.filter(wantFamily);
  for (const report of await scoreAllNumbers(exe, jarPath, asking, useFamilyCache)) {
    const family = report.family;
    if (report.checks.has("no answer")) stoppedLate = true;
    numbers.push(report);
    for (const [check, wrong] of report.checks) add(family, check, wrong === 0, report.why.get(check) ?? "");
  }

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
    health,
    telemetry: {
      note: "wgpuQueueSubmit+Poll submit_ms_only telemetry (not scored per PLAN.md #9; stock FPS comparison omitted because stock capture runs under RenderDoc OpenGL hooks)",
      blood_wgpu_submit_only: bloodSubmitTelemetry,
      stock_comparison: "omitted (stock capture runs under RenderDoc hooks; fair FPS requires unhooked stock bench)",
    },
    families,
    features,
    numbers,
  };
}

/** What this run printed since its question was known, to be kept. */
const printed: string[] = [];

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
  const rawScenes = multiFlag("--scene");
  const filterFamilies = multiFlag("--family");
  // The plain command is a builder's: what the change touches, against what the queue keeps of trunk. It refuses nothing.
  const plain = args.length === 0;
  const trunk = plain ? published() : null;
  if (plain && trunk) {
    const { families, changed } = familiesTouched(ROOT, trunk.commit, NUMBER_FAMILIES, ["framebuffer_color", "multiplayer_wire_actions"]);
    const says = `trunk at ${trunk.commit.slice(0, 9)} matches ${trunk.matched} of ${trunk.total}`;
    if (!families.length) {
      console.log(`Hyper MC client: ${changed.length ? `no family can see what this change touches (${changed.slice(0, 6).join(", ")})` : "nothing it is built from has changed"}, so the score is trunk's (${says})`);
      return;
    }
    console.log(`scoring what this change touches: ${families.join(", ")} (${says}; the queue scores the rest)`);
    for (const f of families) filterFamilies.add(f);
  }
  const isFiltered = rawScenes.size > 0 || filterFamilies.size > 0;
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
  const validSceneNames = new Set<string>(Object.keys(truth.scenes));
  const filterScenes = new Set<string>();
  for (const pat of rawScenes) {
    if (pat.includes("*")) {
      const re = new RegExp(`^${pat.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*")}$`);
      let hits = 0;
      for (const s of validSceneNames) {
        if (re.test(s)) {
          filterScenes.add(s);
          hits++;
        }
      }
      if (hits === 0) {
        console.error(`error: --scene pattern '${pat}' matched 0 scenes`);
        process.exit(2);
      }
    } else if (validSceneNames.has(pat)) {
      filterScenes.add(pat);
    } else {
      console.error(`error: unknown --scene '${pat}'. Valid scenes: ${[...validSceneNames].sort().join(", ")}`);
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

  // The same question about the same client is answered once: asked again, or by a second run beside the first, it is read back.
  if (!baseRef && !explicitExe && !explicitHeldout && !args.some((a) => a.startsWith("--verify"))) {
    const jar = fs.readFileSync(jarPath);
    const scorer = ["score.ts", "touched.ts", "recordings/stock_1_21_1_truth.json"].map((f) => fs.readFileSync(path.join(ROOT, "truth-pack", f)));
    const asked = crypto.createHash("sha256");
    for (const part of [hashPackageSources(CLIENT_PKG_DIR), numbersHash(), ...scorer, jarPath, jar, JSON.stringify([args, [...filterFamilies], trunk?.commit])]) asked.update(part).update("\0");
    const dir = path.join(os.homedir(), ".cache", "truth-pack-build", "looks");
    fs.mkdirSync(dir, { recursive: true });
    const kept = path.join(dir, `${asked.digest("hex").slice(0, 24)}.txt`);
    const done = fs.existsSync(kept) ? () => {} : turn(`${kept}.pid`, "the same score");
    process.on("exit", (code) => {
      if (code === 0 && !stoppedLate && printed.length && !fs.existsSync(kept)) { fs.writeFileSync(`${kept}.new`, `${printed.join("\n")}\n`); fs.renameSync(`${kept}.new`, kept); pruneOldCachedBins(dir, 64); }
      done();
    });
    if (fs.existsSync(kept)) { process.stdout.write(fs.readFileSync(kept, "utf8")); return; }
    const log = console.log;
    console.log = (...line: unknown[]) => { printed.push(line.join(" ")); log(...line); };
  }

  if (verifyAcceptance) {
    const gp = loadGridPack(path.join(REC_DIR, truth.grid_pack.file));
    const fpRaw = zlib.gunzipSync(Buffer.from(fs.readFileSync(path.join(REC_DIR, truth.fine_pack.file), "utf8").trim(), "base64"));
    const rawPoints = new Map<string, Buffer>();
    const fineCellsByScene = new Map<string, Map<number, { dxy: number; r: number; g: number; b: number }[]>>();
    {
      let p = 0;
      const cnt = fpRaw.readUInt32LE(p); p += 4;
      for (let i = 0; i < cnt; i++) {
        const nlen = fpRaw.readUInt16LE(p);
        const plen = fpRaw.readUInt32LE(p + 2); p += 6;
        const nm = fpRaw.subarray(p, p + nlen).toString("utf8"); p += nlen;
        const end = p + plen;
        rawPoints.set(nm, fpRaw.subarray(p, end));
        const ncells = fpRaw.readUInt16LE(p); p += 2;
        const cmap = new Map<number, { dxy: number; r: number; g: number; b: number }[]>();
        for (let ci = 0; ci < ncells && p + 3 <= end; ci++) {
          const cx = fpRaw[p++], cy = fpRaw[p++], pn = fpRaw[p++];
          const pts: { dxy: number; r: number; g: number; b: number }[] = [];
          for (let k = 0; k < pn && p + 4 <= end; k++) {
            pts.push({ dxy: fpRaw[p++], r: fpRaw[p++], g: fpRaw[p++], b: fpRaw[p++] });
          }
          cmap.set((cy << 8) | cx, pts);
        }
        p = end;
        fineCellsByScene.set(nm, cmap);
      }
    }
    /** Those of a scene's points that are vanilla's own. */
    const judgedCells = (n: string) => {
      const points = ownPoints(n, rawPoints.get(n)!);
      const cells = new Map<number, { dxy: number; r: number; g: number; b: number }[]>();
      for (let p = 2; p < points.length; ) {
        const [cx, cy, pn] = [points[p++], points[p++], points[p++]];
        const pts = [];
        for (let k = 0; k < pn; k++, p += 4) pts.push({ dxy: points[p], r: points[p + 1], g: points[p + 2], b: points[p + 3] });
        cells.set((cy << 8) | cx, pts);
      }
      return cells;
    };
    const compareFinePacks = (aMap: Map<number, { dxy: number; r: number; g: number; b: number }[]>, bMap: Map<number, { dxy: number; r: number; g: number; b: number }[]>) => {
      let minRec = 1.0, totHit = 0, totN = 0;
      for (const [ckey, apts] of aMap) {
        const bpts = bMap.get(ckey);
        let hit = 0;
        if (bpts) {
          for (const ap of apts) {
            const bp = bpts.find((x) => x.dxy === ap.dxy);
            if (bp) {
              const dr = (Math.abs(ap.r - bp.r) + Math.abs(ap.g - bp.g) + Math.abs(ap.b - bp.b)) / (3 * 255);
              if (dr <= 0.14) hit++;
            }
          }
        }
        const cr = apts.length ? hit / apts.length : 1;
        if (cr < minRec) minRec = cr;
        totHit += hit; totN += apts.length;
      }
      return { rec: totN ? totHit / totN : 1, minCell: minRec };
    };
    const names = [...gp.keys()].filter(isScreen).sort();
    // 1. Stock vs itself must pass 100%
    let selfPass = 0, selfTotal = 0;
    for (const n of names) {
      const g = gp.get(n)!;
      const c = compareColor80x45(g.rgb, g.rgb, ownCells(n));
      const fm = judgedCells(n);
      const fself = compareFinePacks(fm, fm);
      selfTotal += hasFaces(n) ? 5 : 2;
      if (hasFaces(n) && c.nonBlack && c.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol) selfPass++;
      if (hasFaces(n) && c.nonBlack && c.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol) selfPass++;
      if (hasFaces(n) && c.nonBlack && (1 - c.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol) selfPass++;
      if (c.nonBlack && (1 - fself.rec) <= LENIENCIES.fine_1x1_recall.tol) selfPass++;
      if (c.nonBlack && (1 - fself.minCell) <= LENIENCIES.fine_1x1_cell_min.tol) selfPass++;
    }
    // 2. Every scene A scored against every other scene B (A != B) must fail at least one check
    const crossFails: string[] = [];
    let totalPairs = 0;
    for (let i = 0; i < names.length; i++) {
      const cells = ownCells(names[i]), fa = judgedCells(names[i]);
      for (let j = 0; j < names.length; j++) {
        if (i === j) continue;
        totalPairs++;
        const a = gp.get(names[i])!;
        const b = gp.get(names[j])!;
        const c = compareColor80x45(a.rgb, b.rgb, cells);
        let allPass =
          c.nonBlack &&
          (!hasFaces(names[i]) ||
            (c.rgbMae <= LENIENCIES.fb_rgb_80x45_mae.tol &&
              c.rgbP99 <= LENIENCIES.fb_rgb_80x45_p99.tol &&
              (1 - c.corr) <= LENIENCIES.fb_rgb_80x45_corr.tol));
        if (allPass) {
          const fb = fineCellsByScene.get(names[j])!;
          const fcmp = compareFinePacks(fa, fb);
          allPass = (1 - fcmp.rec) <= LENIENCIES.fine_1x1_recall.tol && (1 - fcmp.minCell) <= LENIENCIES.fine_1x1_cell_min.tol;
        }
        if (allPass) crossFails.push(`${names[j]} passes as ${names[i]}`);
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
          if (lostIds.length === 0 || delta >= 0) allOk = false;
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
  const health = new ClientHealth();
  let phase = "building the client under test";
  // DOOR_TRUTH_CANDIDATE is the landing tool's mark; a run of one's own, such as a runner's setup, has no time limit.
  const limit = !process.env.DOOR_TRUTH_CANDIDATE ? undefined : setTimeout(() => {
    health.stop(`the scorer reached its ${SCORER_LIMIT_MS / 1000} s limit`);
    console.log(`Hyper MC client: no score (still ${phase} after ${SCORER_LIMIT_MS / 1000} s; ${health.ran} of its scenes ran)`);
    for (const l of health.report()) console.log(l);
    process.exit(1);
  }, SCORER_LIMIT_MS);
  limit?.unref();

  const evalExe = async (exe: string, useFamilyCache = false) => {
    phase = "running the client under test";
    const pub = await scoreAgainstTruth(exe, truth, REC_DIR, jarPath, filter, health, useFamilyCache);
    let ho: { matched: number; total: number } | null = null;
    if (!pub.health.dead && heldoutPath && fs.existsSync(heldoutPath)) {
      const hoTruth = JSON.parse(fs.readFileSync(heldoutPath, "utf8"));
      const hr = await scoreAgainstTruth(exe, hoTruth, path.dirname(heldoutPath), jarPath, filter);
      ho = { matched: hr.matched, total: hr.total };
    }
    return { pub, ho };
  };

  if (explicitExe) {
    const r = await evalExe(explicitExe, false);
    curRes = r.pub;
    heldoutRes = r.ho;
  } else {
    const built = buildClientBinary(CLIENT_PKG_DIR, "cur");
    buildCached = built.cached;
    try {
      const r = await evalExe(built.exe, true);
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
    if (curRes.cannedRejected) process.exit(1);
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
        .update(JSON.stringify({ v: 1, baseTree, toolchainSig, packSha, scorerSha, numbers: numbersHash(), flagsSig }))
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

      // A client that draws nothing is this change's doing only if trunk's draws here: a broken machine stops both.
      const needsProof = health.dead !== null && baseRes !== null;
      if (!baseRes || needsProof) {
        phase = "building or running trunk's client";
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
              const trunk = new ClientHealth();
              // Trunk's kept score stands; only whether it draws on this machine is asked again, in two scenes.
              const proof = needsProof ? { scenes: new Set(Object.entries<any>(truth.scenes).filter(([, s]) => s.is_world && s.wire).slice(0, 2).map(([n]) => n)), families: new Set<string>() } : undefined;
              const scoredBase = await scoreAgainstTruth(baseBuilt.exe, truth, REC_DIR, jarPath, proof, trunk);
              if (trunk.dead || (needsProof && !scoredBase.gpuSubmittedFrames)) {
                baseRes = null;
                baseError = `trunk's client draws nothing on this machine either, so the machine or the scorer is at fault\n${trunk.report().join("\n")}`;
              } else if (needsProof) {
                // Trunk draws here.
              } else if (scoredBase.cannedRejected || scoredBase.total === 0) {
                baseError = `trunk run rejected (${scoredBase.cannedReason || "0 features"})`;
              } else {
                baseRes = { matched: scoredBase.matched, total: scoredBase.total, features: scoredBase.features };
                if (!stoppedLate) try {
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
        rawScenes.size ? `scene=${[...rawScenes].join(",")}` : "",
        filterFamilies.size ? `family=${[...filterFamilies].join(",")}` : "",
      ].filter(Boolean).join(" ")}${filterScenes.size ? ` (${filterScenes.size} scenes)` : ""}]`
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
  // Last, so that they are in the lines the landing tool keeps.
  const sayClient = () => {
    if (curRes.health.first) for (const l of curRes.health.report()) console.log(l);
  };
  if (baseFailed) {
    sayClient();
    process.exit(1);
  }
  if (lost.length) {
    for (const f of lost.slice(0, curRes.health.first ? 8 : 15)) console.log(`  [LOST] ${f.id} — ${f.detail}`);
    sayClient();
    process.exit(1);
  }
  if (trunk?.passed) {
    const was = new Set(trunk.passed);
    const missing = curRes.features.filter((f) => !f.pass && was.has(f.id));
    const undrawn = missing.filter((f) => f.detail.includes("ext_gpu_fail")), gone = missing.filter((f) => !undrawn.includes(f));
    const won = curRes.features.filter((f) => f.pass && !was.has(f.id));
    for (const f of gone.slice(0, 40)) console.log(`  LOST ${f.id}: ${f.detail}`);
    if (undrawn.length) console.log(`  ${undrawn.length} checks of pictures say nothing: no picture was drawn, because this machine has no graphics driver or the client failed to draw`);
    console.log(`against trunk: ${won.length} won, ${gone.length} lost`);
    return;
  }
  if (verbose) {
    for (const f of curRes.features) {
      if (!f.pass && !NUMBER_FAMILIES.includes(f.family)) console.log(`  [FAIL] ${f.id} — ${f.detail}`);
    }
    for (const n of curRes.numbers) n.print();
  }
}

if (import.meta.main) main().catch((e) => {
  console.error(e);
  process.exit(1);
});
