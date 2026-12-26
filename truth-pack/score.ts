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
  fb_grid_mae: { tol: 0.10, reason: "16x9 regional RGB MAE across 1280x720 backbuffer (WGPU vs OpenGL shading & cloud drift)" },
  fb_struct_corr: { tol: 0.30, reason: "1 - Pearson r (>= 0.70) across 144 spatial luminance cells at locked pose" },
  fb_region_rgb: { tol: 0.08, reason: "mean RGB tolerance on sky/horizon/ground bands across WGPU vs OpenGL lighting" },
  fb_hud_rgb: { tol: 0.10, reason: "mean RGB tolerance on rendered HUD hotbar & container UI panel regions" },
  fb_detail_ratio: { tol: 0.4, reason: "minimum textured edge/crosshair contrast ratio vs stock (rejects flat fills)" },
  fb_scrim_contrast: { tol: 0.12, reason: "minimum luminance contrast between centered container GUI panel and darkened outer scrim" },
  fb_boss_bar_frac: { tol: 0.03, reason: "minimum magenta/purple pixel fraction in top-center Ender Dragon boss bar region" },
  depth_sky_frac: { tol: 0.10, reason: "1280x720 hardware sky-depth fraction tolerance (chunk radius & foliage cutouts)" },
  depth_grid_mae: { tol: 0.12, reason: "16x9 regional 3D geometry depth-occupancy MAE across 144 cells" },
  depth_quantile: { tol: 0.008, reason: "median non-sky hardware depth quantile (f32 perspective near/far precision)" },
  depth_spread_min: { tol: 0.002, reason: "minimum hardware depth spread (geo_p90 - geo_p10) to reject constant-depth stubs" },
  gpu_proj_mat: { tol: 0.01, reason: "f32 perspective projection diagonal precision in WGPU vs OpenGL" },
  gpu_fog_rgba: { tol: 0.02, reason: "f32 biome/weather fog RGB interpolation across frames" },
  gpu_fog_range: { tol: 0.5, reason: "render-distance fog start/end f32 rounding" },
  sky_rgb: { tol: 0.03, reason: "f32 biome-blended sky color & partialTick interpolation" },
  star_brightness: { tol: 0.02, reason: "f32 partialTick interpolation of star brightness" },
  rain_thunder_level: { tol: 0.02, reason: "partialTick weather interpolation" },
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

    fprintf(S.log, "],\\"sky_band_rgb\\":[%.4f,%.4f,%.4f],\\"horizon_band_rgb\\":[%.4f,%.4f,%.4f],\\"horizon_edge_mae\\":%.5f,\\"ground_band_rgb\\":[%.4f,%.4f,%.4f],\\"hud_hotbar_rgb\\":[%.4f,%.4f,%.4f],\\"hud_hotbar_edge_mae\\":%.5f,\\"crosshair_contrast\\":%.5f,\\"center_panel_rgb\\":[%.4f,%.4f,%.4f],\\"outer_scrim_luma\\":%.4f,\\"boss_bar_magenta_frac\\":%.5f}\\n",
        reg_r[0], reg_g[0], reg_b[0],
        reg_r[1], reg_g[1], reg_b[1], reg_edge[1],
        reg_r[2], reg_g[2], reg_b[2],
        reg_r[3], reg_g[3], reg_b[3], reg_edge[3],
        cross_c,
        reg_r[4], reg_g[4], reg_b[4], reg_luma[5],
        bbN ? ((double)mag / (double)bbN) : 0.0);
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
    fprintf(S.log, "]}\\n");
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
      "--settle-ms", "40",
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
  "gpu_pipeline_uniforms",
  "multiplayer_wire_actions",
]);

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
  const allWorldScenes = Object.entries<any>(truth.scenes).filter(([, s]) => s.is_world && s.wire);
  const allMenuScenes = Object.entries<any>(truth.scenes).filter(([, s]) => !s.is_world);

  // Compute the exact minimal set of scenes & jobs required for the active filter.
  const onlyWireActions = hasFamilyFilter && wantFamilies.size === 1 && wantFamilies.has("multiplayer_wire_actions");
  const needWorldFeatures = wantFamily("framebuffer_color") || wantFamily("depth_geometry") || wantFamily("gpu_pipeline_uniforms");
  const needMenus = wantFamily("framebuffer_color");
  const needActions = wantFamily("multiplayer_wire_actions") && (!hasSceneFilter || wantScenes.has("overworld_day"));

  const worldScenes = allWorldScenes.filter(([name]) => {
    if (hasSceneFilter) return wantScenes.has(name);
    if (onlyWireActions) return name === "nether_dimension" || name === "end_dimension";
    return needWorldFeatures || name === "nether_dimension" || name === "end_dimension";
  });
  const menuScenes = needMenus
    ? allMenuScenes.filter(([name]) => !hasSceneFilter || wantScenes.has(name))
    : [];

  // Anti-canning control on full runs (door/recorder); skipped on targeted builder filters for speed.
  let cannedRejected = false;
  let cannedReason = "";
  if (!isFiltered) {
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
  }

  type Job =
    | { kind: "world"; name: string; sc: any }
    | { kind: "actions"; sc: any }
    | { kind: "gameplay"; name: string; sc: any; steps: any[]; extraFrames?: Buffer[] }
    | { kind: "menu"; name: string; sc: any };

  const encodeVarIntBuf = (v: number): Buffer => {
    const out: number[] = [];
    let u = v >>> 0;
    do {
      let b = u & 0x7f;
      u >>>= 7;
      if (u !== 0) b |= 0x80;
      out.push(b);
    } while (u !== 0);
    return Buffer.from(out);
  };
  const encodeFramedPacket = (id: number, payload: Buffer): Buffer => {
    const body = Buffer.concat([encodeVarIntBuf(id), payload]);
    return Buffer.concat([encodeVarIntBuf(body.length), body]);
  };
  const findFirstEntityId = (frames: Buffer[]): number | null => {
    for (const f of frames) {
      const lr = readVarInt(f, 0);
      if (!lr) continue;
      const pr = readVarInt(f, lr.next);
      if (!pr || pr.val !== 0x01) continue;
      const eid = readVarInt(f, pr.next)?.val;
      if (eid !== undefined) return eid;
    }
    return null;
  };
  const findOpenScreenWindowId = (frames: Buffer[]): number | null => {
    let lastWin: number | null = null;
    for (const f of frames) {
      const lr = readVarInt(f, 0);
      if (!lr) continue;
      const pr = readVarInt(f, lr.next);
      if (!pr || pr.val !== 0x33) continue;
      const wid = readVarInt(f, pr.next)?.val;
      if (wid !== undefined) lastWin = wid;
    }
    return lastWin;
  };

  const KEEP_ALIVE_NONCE = 0x1211_cafe_0025n;
  const keepAliveBuf = Buffer.alloc(8);
  keepAliveBuf.writeBigInt64BE(KEEP_ALIVE_NONCE, 0);
  const keepAliveFrame = encodeFramedPacket(0x26, keepAliveBuf);

  const gameplayJobs: Extract<Job, { kind: "gameplay" }>[] = [];
  let combatTargetEid: number | null = null;
  let chestWinId: number | null = null;
  let craftWinId: number | null = null;
  let furnaceWinId: number | null = null;
  let anvilWinId: number | null = null;
  let enchantWinId: number | null = null;
  let villagerEid: number | null = null;
  let villagerWinId: number | null = null;
  let brewWinId: number | null = null;
  let stonecutterWinId: number | null = null;
  let shulkerWinId: number | null = null;
  let enderChestWinId: number | null = null;
  let boatEid: number | null = null;
  let netherMobEid: number | null = null;
  let endMobEid: number | null = null;
  let loomWinId: number | null = null;
  let cartoWinId: number | null = null;
  let grindWinId: number | null = null;
  let smithWinId: number | null = null;
  let crafterWinId: number | null = null;
  let multiMobEids: number[] = [];

  const findMultipleEntityIds = (frames: Buffer[], limit: number): number[] => {
    const out: number[] = [];
    for (const f of frames) {
      const lr = readVarInt(f, 0);
      if (!lr) continue;
      const pr = readVarInt(f, lr.next);
      if (!pr || pr.val !== 0x01) continue;
      const eid = readVarInt(f, pr.next)?.val;
      if (eid !== undefined && !out.includes(eid)) {
        out.push(eid);
        if (out.length >= limit) break;
      }
    }
    return out;
  };

  if (needActions) {
    const physSc = truth.scenes.combat_mobs ?? truth.scenes.overworld_day;
    if (physSc) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_movement_physics",
        sc: physSc,
        steps: [
          { op: "walk_forward", ticks: 10 },
          { op: "jump", ticks: 14 },
          { op: "sprint_forward", ticks: 10 },
          { op: "sneak", ticks: 6 },
        ],
      });
    }
    if (truth.scenes.overworld_day) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_break_and_place",
        sc: truth.scenes.overworld_day,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "break_block", x: 8, y: 78, z: 10, face: 1 },
          { op: "place_block", x: 8, y: 77, z: 10, face: 1, hand: 0 },
        ],
      });
    }
    const combatSc = truth.scenes.action_melee_hurt_mob ?? truth.scenes.combat_mobs;
    if (combatSc) {
      combatTargetEid = findFirstEntityId(resolveSceneWireFrames(combatSc.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_mob_combat",
        sc: combatSc,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "attack_entity", eid: combatTargetEid ?? 1 },
          { op: "wait_ticks", ticks: 4 },
          { op: "attack_entity", eid: combatTargetEid ?? 1 },
        ],
      });
    }
    if (truth.scenes.chest_open) {
      chestWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.chest_open.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_chest_transfer",
        sc: truth.scenes.chest_open,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: chestWinId ?? 1, slot: 0, button: 0, mode: 1 },
          { op: "close_container", window_id: chestWinId ?? 1 },
        ],
      });
    }
    if (truth.scenes.crafting_table) {
      craftWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.crafting_table.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_crafting_roundtrip",
        sc: truth.scenes.crafting_table,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: craftWinId ?? 2, slot: 37, button: 0, mode: 0 },
          { op: "click_slot", window_id: craftWinId ?? 2, slot: 1, button: 1, mode: 0 },
          { op: "click_slot", window_id: craftWinId ?? 2, slot: 37, button: 0, mode: 0 },
          { op: "click_slot", window_id: craftWinId ?? 2, slot: 0, button: 0, mode: 1 },
          { op: "close_container", window_id: craftWinId ?? 2 },
        ],
      });
    }
    const furnSc = truth.scenes.active_furnace_smelting_ui ?? truth.scenes.furnace_screen;
    if (furnSc) {
      furnaceWinId = findOpenScreenWindowId(resolveSceneWireFrames(furnSc.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_furnace_roundtrip",
        sc: furnSc,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: furnaceWinId ?? 3, slot: 2, button: 0, mode: 1 },
          { op: "close_container", window_id: furnaceWinId ?? 3 },
        ],
      });
    }
    const useSc = truth.scenes.hud_death_screen ?? truth.scenes.overworld_day;
    if (useSc) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_use_drop_respawn",
        sc: useSc,
        extraFrames: [keepAliveFrame],
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "use_item", hand: 0 },
          { op: "release_use_item" },
          { op: "drop_item" },
          { op: "swap_hands" },
          { op: "respawn" },
        ],
      });
    }
    // --- Extended Interactive Multiplayer Gameplay Suite (Rounds 8..22, +100 features) ---
    if (truth.scenes.anvil_screen) {
      anvilWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.anvil_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_anvil_rename_repair",
        sc: truth.scenes.anvil_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: anvilWinId ?? 4, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: anvilWinId ?? 4, slot: 1, button: 0, mode: 0 },
          { op: "rename_item", name: "Excalibur" },
          { op: "click_slot", window_id: anvilWinId ?? 4, slot: 2, button: 0, mode: 1 },
          { op: "close_container", window_id: anvilWinId ?? 4 },
        ],
      });
    }
    if (truth.scenes.enchanting_screen) {
      enchantWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.enchanting_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_enchanting_table",
        sc: truth.scenes.enchanting_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: enchantWinId ?? 5, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: enchantWinId ?? 5, slot: 1, button: 0, mode: 0 },
          { op: "container_button", window_id: enchantWinId ?? 5, button: 2 },
          { op: "click_slot", window_id: enchantWinId ?? 5, slot: 0, button: 0, mode: 1 },
          { op: "close_container", window_id: enchantWinId ?? 5 },
        ],
      });
    }
    if (truth.scenes.villager_trading) {
      const vf = resolveSceneWireFrames(truth.scenes.villager_trading.wire, wireDir, chunkPack);
      villagerEid = findFirstEntityId(vf);
      villagerWinId = findOpenScreenWindowId(vf);
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_villager_trade",
        sc: truth.scenes.villager_trading,
        steps: [
          { op: "interact_entity", eid: villagerEid ?? 1, hand: 0 },
          { op: "select_trade", trade_index: 0 },
          { op: "click_slot", window_id: villagerWinId ?? 6, slot: 2, button: 0, mode: 1 },
          { op: "close_container", window_id: villagerWinId ?? 6 },
        ],
      });
    }
    const brewSc = truth.scenes.active_brewing_stand_ui ?? truth.scenes.brewing_stand_screen;
    if (brewSc) {
      brewWinId = findOpenScreenWindowId(resolveSceneWireFrames(brewSc.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_brewing_stand",
        sc: brewSc,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: brewWinId ?? 7, slot: 0, button: 0, mode: 1 },
          { op: "click_slot", window_id: brewWinId ?? 7, slot: 1, button: 0, mode: 1 },
          { op: "click_slot", window_id: brewWinId ?? 7, slot: 2, button: 0, mode: 1 },
          { op: "close_container", window_id: brewWinId ?? 7 },
        ],
      });
    }
    if (truth.scenes.stonecutter_screen) {
      stonecutterWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.stonecutter_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_stonecutter_recipe",
        sc: truth.scenes.stonecutter_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: stonecutterWinId ?? 8, slot: 0, button: 0, mode: 0 },
          { op: "container_button", window_id: stonecutterWinId ?? 8, button: 0 },
          { op: "click_slot", window_id: stonecutterWinId ?? 8, slot: 1, button: 0, mode: 1 },
          { op: "close_container", window_id: stonecutterWinId ?? 8 },
        ],
      });
    }
    if (truth.scenes.shulker_box_screen) {
      shulkerWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.shulker_box_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_shulker_box_transfer",
        sc: truth.scenes.shulker_box_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: shulkerWinId ?? 9, slot: 0, button: 0, mode: 1 },
          { op: "click_slot", window_id: shulkerWinId ?? 9, slot: 27, button: 0, mode: 1 },
          { op: "close_container", window_id: shulkerWinId ?? 9 },
        ],
      });
    }
    if (truth.scenes.ender_chest_screen) {
      enderChestWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.ender_chest_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_ender_chest_transfer",
        sc: truth.scenes.ender_chest_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: enderChestWinId ?? 10, slot: 0, button: 0, mode: 1 },
          { op: "click_slot", window_id: enderChestWinId ?? 10, slot: 27, button: 0, mode: 1 },
          { op: "close_container", window_id: enderChestWinId ?? 10 },
        ],
      });
    }
    if (truth.scenes.bow_drawn_fov_zoom) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_ranged_bow_and_aim",
        sc: truth.scenes.bow_drawn_fov_zoom,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "look", yaw: 0, pitch: -15 },
          { op: "use_item", hand: 0 },
          { op: "wait_ticks", ticks: 20 },
          { op: "release_use_item" },
          { op: "select_slot", slot: 1 },
        ],
      });
    }
    if (truth.scenes.action_shield_blocking) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_shield_block_and_offhand",
        sc: truth.scenes.action_shield_blocking,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "use_item", hand: 0 },
          { op: "wait_ticks", ticks: 10 },
          { op: "release_use_item" },
          { op: "swap_hands" },
          { op: "use_item", hand: 1 },
        ],
      });
    }
    if (truth.scenes.underwater_submerged) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_underwater_swimming",
        sc: truth.scenes.underwater_submerged,
        steps: [
          { op: "walk_forward", ticks: 8 },
          { op: "jump", ticks: 8 },
          { op: "sprint_forward", ticks: 8 },
        ],
      });
    }
    if (truth.scenes.action_riding_oak_boat) {
      boatEid = findFirstEntityId(resolveSceneWireFrames(truth.scenes.action_riding_oak_boat.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_boat_mount_and_look",
        sc: truth.scenes.action_riding_oak_boat,
        steps: [
          { op: "interact_entity", eid: boatEid ?? 1, hand: 0 },
          { op: "look", yaw: 90, pitch: 5 },
          { op: "look", yaw: 180, pitch: 0 },
          { op: "sneak", ticks: 4 },
        ],
      });
    }
    if (truth.scenes.overworld_day) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_chat_command_and_sign",
        sc: truth.scenes.overworld_day,
        steps: [
          { op: "chat_command", command: "time query daytime" },
          { op: "chat", message: "Hyper MC interactive test" },
          { op: "sign_update", x: 8, y: 79, z: 10, lines: ["Hyper MC", "1.21.1", "Pure Blood", "Live"] },
          { op: "toggle_fly", flying: true },
        ],
      });
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_inventory_hotbar_management",
        sc: truth.scenes.inventory_open ?? truth.scenes.overworld_day,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "select_slot", slot: 1 },
          { op: "select_slot", slot: 2 },
          { op: "select_slot", slot: 3 },
          { op: "select_slot", slot: 4 },
          { op: "select_slot", slot: 5 },
          { op: "select_slot", slot: 6 },
          { op: "select_slot", slot: 7 },
          { op: "select_slot", slot: 8 },
          { op: "drop_all" },
          { op: "drop_item" },
          { op: "swap_hands" },
          { op: "click_slot", window_id: 0, slot: 36, button: 0, mode: 0 },
        ],
      });
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_multi_block_build_sequence",
        sc: truth.scenes.overworld_day,
        steps: [
          { op: "place_block", x: 8, y: 78, z: 10, face: 1, hand: 0 },
          { op: "place_block", x: 9, y: 78, z: 10, face: 1, hand: 0 },
          { op: "place_block", x: 10, y: 78, z: 10, face: 1, hand: 0 },
          { op: "place_block", x: 11, y: 78, z: 10, face: 1, hand: 0 },
          { op: "break_block", x: 8, y: 79, z: 10, face: 1 },
          { op: "break_block", x: 9, y: 79, z: 10, face: 1 },
        ],
      });
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_camera_look_and_rotation",
        sc: truth.scenes.overworld_day,
        steps: [
          { op: "look", yaw: 180, pitch: 0 },
          { op: "look", yaw: -90, pitch: -30 },
          { op: "look", yaw: 0, pitch: 45 },
          { op: "look", yaw: 90, pitch: 0 },
        ],
      });
    }
    if (truth.scenes.action_fishing_bobber_water) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_fishing_cast_and_reel",
        sc: truth.scenes.action_fishing_bobber_water,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "use_item", hand: 0 },
          { op: "wait_ticks", ticks: 10 },
          { op: "use_item", hand: 0 },
          { op: "swing", hand: 0 },
        ],
      });
    }
    if (truth.scenes.nether_mobs_fortress) {
      netherMobEid = findFirstEntityId(resolveSceneWireFrames(truth.scenes.nether_mobs_fortress.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_nether_combat_dig",
        sc: truth.scenes.nether_mobs_fortress,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "attack_entity", eid: netherMobEid ?? 1 },
          { op: "break_block", x: 32, y: 70, z: 4, face: 1 },
        ],
      });
    }
    if (truth.scenes.end_dragon_closeup) {
      endMobEid = findFirstEntityId(resolveSceneWireFrames(truth.scenes.end_dragon_closeup.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_end_dragon_combat",
        sc: truth.scenes.end_dragon_closeup,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "attack_entity", eid: endMobEid ?? 1 },
          { op: "use_item", hand: 0 },
        ],
      });
    }
    // --- Wave 6 Harder Interactive Gameplay Rounds (Rounds 26..34, +60 features) ---
    if (truth.scenes.redstone_piston_lamp_clock) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_redstone_lever_door_piston",
        sc: truth.scenes.redstone_piston_lamp_clock,
        steps: [
          { op: "use_block", x: 6, y: 79, z: 11, face: 1, hand: 0 },
          { op: "use_block", x: 8, y: 79, z: 11, face: 1, hand: 0 },
          { op: "use_block", x: 9, y: 79, z: 11, face: 1, hand: 0 },
          { op: "use_block", x: 10, y: 79, z: 11, face: 1, hand: 0 },
          { op: "use_block", x: 11, y: 79, z: 11, face: 1, hand: 0 },
          { op: "use_block", x: 7, y: 79, z: 11, face: 1, hand: 0 },
          { op: "swing", hand: 0 },
        ],
      });
    }
    if (truth.scenes.loom_screen) {
      loomWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.loom_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_loom_banner_pattern",
        sc: truth.scenes.loom_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: loomWinId ?? 11, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: loomWinId ?? 11, slot: 1, button: 0, mode: 0 },
          { op: "container_button", window_id: loomWinId ?? 11, button: 3 },
          { op: "click_slot", window_id: loomWinId ?? 11, slot: 3, button: 0, mode: 1 },
          { op: "close_container", window_id: loomWinId ?? 11 },
        ],
      });
    }
    if (truth.scenes.cartography_table_screen) {
      cartoWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.cartography_table_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_cartography_map_lock",
        sc: truth.scenes.cartography_table_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: cartoWinId ?? 12, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: cartoWinId ?? 12, slot: 1, button: 0, mode: 0 },
          { op: "click_slot", window_id: cartoWinId ?? 12, slot: 2, button: 0, mode: 1 },
          { op: "close_container", window_id: cartoWinId ?? 12 },
        ],
      });
    }
    if (truth.scenes.grindstone_screen) {
      grindWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.grindstone_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_grindstone_disenchant",
        sc: truth.scenes.grindstone_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: grindWinId ?? 13, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: grindWinId ?? 13, slot: 1, button: 0, mode: 0 },
          { op: "click_slot", window_id: grindWinId ?? 13, slot: 2, button: 0, mode: 1 },
          { op: "close_container", window_id: grindWinId ?? 13 },
        ],
      });
    }
    if (truth.scenes.smithing_screen) {
      smithWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.smithing_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_smithing_netherite_trim",
        sc: truth.scenes.smithing_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: smithWinId ?? 14, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: smithWinId ?? 14, slot: 1, button: 0, mode: 0 },
          { op: "click_slot", window_id: smithWinId ?? 14, slot: 2, button: 0, mode: 0 },
          { op: "click_slot", window_id: smithWinId ?? 14, slot: 3, button: 0, mode: 1 },
          { op: "close_container", window_id: smithWinId ?? 14 },
        ],
      });
    }
    if (truth.scenes.crafter_screen) {
      crafterWinId = findOpenScreenWindowId(resolveSceneWireFrames(truth.scenes.crafter_screen.wire, wireDir, chunkPack));
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_crafter_redstone_toggle",
        sc: truth.scenes.crafter_screen,
        steps: [
          { op: "use_block", x: 8, y: 79, z: 10, face: 1, hand: 0 },
          { op: "click_slot", window_id: crafterWinId ?? 15, slot: 0, button: 0, mode: 0 },
          { op: "click_slot", window_id: crafterWinId ?? 15, slot: 1, button: 0, mode: 0 },
          { op: "click_slot", window_id: crafterWinId ?? 15, slot: 2, button: 0, mode: 0 },
          { op: "container_button", window_id: crafterWinId ?? 15, button: 4 },
          { op: "close_container", window_id: crafterWinId ?? 15 },
        ],
      });
    }
    if (truth.scenes.combat_mobs) {
      multiMobEids = findMultipleEntityIds(resolveSceneWireFrames(truth.scenes.combat_mobs.wire, wireDir, chunkPack), 3);
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_multi_mob_combat_combo",
        sc: truth.scenes.combat_mobs,
        steps: [
          { op: "select_slot", slot: 0 },
          { op: "sprint_forward", ticks: 6 },
          { op: "jump", ticks: 8 },
          { op: "attack_entity", eid: multiMobEids[0] ?? 1 },
          { op: "select_slot", slot: 1 },
          { op: "attack_entity", eid: multiMobEids[1] ?? 2 },
          { op: "attack_entity", eid: multiMobEids[2] ?? 3 },
        ],
      });
    }
    if (truth.scenes.nether_bastion_gold_piglins) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_nether_dimension_actions",
        sc: truth.scenes.nether_bastion_gold_piglins,
        steps: [
          { op: "walk_forward", ticks: 6 },
          { op: "look", yaw: 90, pitch: -10 },
          { op: "place_block", x: 32, y: 69, z: 6, face: 1, hand: 0 },
          { op: "break_block", x: 32, y: 70, z: 6, face: 1 },
          { op: "chat_command", command: "seed" },
        ],
      });
    }
    if (truth.scenes.end_obsidian_pillars_crystals) {
      gameplayJobs.push({
        kind: "gameplay",
        name: "gameplay_end_dimension_actions",
        sc: truth.scenes.end_obsidian_pillars_crystals,
        steps: [
          { op: "walk_forward", ticks: 6 },
          { op: "look", yaw: 180, pitch: -20 },
          { op: "place_block", x: 0, y: 74, z: 18, face: 1, hand: 0 },
          { op: "break_block", x: 0, y: 75, z: 18, face: 1 },
          { op: "use_item", hand: 0 },
        ],
      });
    }
  }

  const jobs: Job[] = [
    ...worldScenes.map(([name, sc]) => ({ kind: "world" as const, name, sc })),
    ...(needActions && truth.scenes.overworld_day ? [{ kind: "actions" as const, sc: truth.scenes.overworld_day }] : []),
    ...gameplayJobs,
    ...menuScenes.map(([name, sc]) => ({ kind: "menu" as const, name, sc })),
  ];

  const worldResults = new Map<string, ReplayResult>();
  const gameplayResults = new Map<string, ReplayResult>();
  const menuResults = new Map<string, WgpuSpySummary>();
  let actionResult: ReplayResult | null = null;
  const concurrency = Math.max(8, Math.min(12, Math.floor(os.cpus().length / 2)));

  if (!cannedRejected && jobs.length > 0) {
    await mapConcurrent(jobs, concurrency, async (job) => {
      if (job.kind === "world") {
        const frames = resolveSceneWireFrames(job.sc.wire, wireDir, chunkPack);
        const pos = job.sc.camera.pos as [number, number, number];
        const look = job.sc.camera.look as [number, number, number];
        const tgt = [pos[0] + look[0] * 16, pos[1] + look[1] * 16, pos[2] + look[2] * 16];
        const extra = [
          "--eye", `${pos[0].toFixed(4)},${pos[1].toFixed(4)},${pos[2].toFixed(4)}`,
          "--look", `${tgt[0].toFixed(4)},${tgt[1].toFixed(4)},${tgt[2].toFixed(4)}`,
          "--chunks", String(Math.max(1, job.sc.wire.chunks)),
          "--bench", !isFiltered && job.name === "overworld_day" ? "40" : "0",
        ];
        if (job.sc.level?.dimension && job.sc.level.dimension !== "minecraft:overworld") {
          extra.push("--wait-respawn");
        }
        if (job.name === "inventory_open") {
          extra.push("--open-ui", "inventory");
        }
        const res = await runHeadlessScene(exe, jarPath, configFrames, frames, extra, 25_000);
        worldResults.set(job.name, res);
      } else if (job.kind === "actions") {
        const frames = resolveSceneWireFrames(job.sc.wire, wireDir, chunkPack);
        const res = await runHeadlessScene(
          exe, jarPath, configFrames, frames,
          [
            "--chunks", String(Math.max(1, job.sc.wire.chunks)),
            "--bench", "0",
            "--chat", truth.recorded_multiplayer.chat_sent,
            "--demo-edit",
          ],
          20_000,
        );
        actionResult = res;
      } else if (job.kind === "gameplay") {
        const frames = [...resolveSceneWireFrames(job.sc.wire, wireDir, chunkPack), ...(job.extraFrames ?? [])];
        const scriptDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-gp-script-"));
        const scriptPath = path.join(scriptDir, `${job.name}.jsonl`);
        fs.writeFileSync(scriptPath, job.steps.map((s) => JSON.stringify(s)).join("\n") + "\n");
        try {
          const gpArgs = [
            "--chunks", String(Math.max(1, job.sc.wire.chunks)),
            "--bench", "0",
            "--gameplay-script", scriptPath,
          ];
          if (job.sc.level?.dimension && job.sc.level.dimension !== "minecraft:overworld") {
            gpArgs.push("--wait-respawn");
          }
          const res = await runHeadlessScene(exe, jarPath, configFrames, frames, gpArgs, 20_000);
          gameplayResults.set(job.name, res);
        } finally {
          try { fs.rmSync(scriptDir, { recursive: true, force: true }); } catch {}
        }
      } else {
        const spy = await runHeadlessMenu(exe, jarPath, job.name === "title_menu" ? "title" : "options");
        menuResults.set(job.name, spy);
      }
    });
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
  // 1. REAL RENDERED 1280x720 COLOR FRAMEBUFFER, HARDWARE DEPTH & GPU PIPELINE
  //    (ALL measured externally via wgpu_spy on real RTX 3070 GPU buffers!)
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
        spy.shaderCount >= 3 &&
        spy.hasColor1280x720 &&
        spy.hasDepth1280x720 &&
        spy.hasNonZeroTexUpload &&
        sf &&
        sf.passes >= 1 &&
        sf.draws > 0 &&
        sf.verts >= 1000 &&
        sf.has_uni === 1 &&
        sf.u &&
        sf.u.vp_nz === 1,
    );
    const why = gpuReady
      ? ""
      : ` [ext_gpu_fail: rc=${res?.rc} dev=${spy?.deviceCreated} rt=${spy?.hasColor1280x720}/${spy?.hasDepth1280x720} draws=${sf?.draws ?? 0} verts=${sf?.verts ?? 0}]`;

    // --- 1A. Color Framebuffer Parity (1280x720 RGBA) ---
    // Gate every scene color feature on real non-black textured edge detail so all-black screens
    // and flat 3-color-band stubs score 0/82.
    const sfb = sc.framebuffer;
    const bfb = spy?.fb ?? null;
    const colorDetailOk = Boolean(
      bfb &&
        bfb.horizon_edge_mae > 0 &&
        bfb.horizon_edge_mae >= sfb.horizon_edge_mae * LENIENCIES.fb_detail_ratio.tol &&
        bfb.grid_rgb_16x9.some((c) => c[0] + c[1] + c[2] > 15),
    );
    const whyColor = why || (colorDetailOk ? "" : ` [flat_or_black_fb: edge=${bfb?.horizon_edge_mae?.toFixed(5) ?? "none"} min=${(sfb.horizon_edge_mae * LENIENCIES.fb_detail_ratio.tol).toFixed(5)}]`);
    const mae = bfb ? gridRgbMae(bfb.grid_rgb_16x9, sfb.grid_rgb_16x9) : 1.0;
    const corr = bfb ? gridLumaCorr(bfb.grid_rgb_16x9, sfb.grid_rgb_16x9) : 0.0;

    add("framebuffer_color", `${scName}.grid_16x9_rgb_mae`,
      gpuReady && colorDetailOk && mae <= LENIENCIES.fb_grid_mae.tol,
      `mae=${mae.toFixed(4)} (limit=${LENIENCIES.fb_grid_mae.tol})${whyColor}`);
    add("framebuffer_color", `${scName}.grid_16x9_struct_corr`,
      gpuReady && colorDetailOk && (1 - corr) <= LENIENCIES.fb_struct_corr.tol,
      `r=${corr.toFixed(4)} (min=${(1 - LENIENCIES.fb_struct_corr.tol).toFixed(2)})${whyColor}`);
    add("framebuffer_color", `${scName}.sky_band_rgb`,
      gpuReady && colorDetailOk && Boolean(bfb && approxVec(bfb.sky_band_rgb, sfb.sky_band_rgb, LENIENCIES.fb_region_rgb.tol)),
      `blood=${JSON.stringify(bfb?.sky_band_rgb ?? null)} vs stock=${JSON.stringify(sfb.sky_band_rgb)}${whyColor}`);
    add("framebuffer_color", `${scName}.horizon_band_rgb_and_detail`,
      gpuReady && colorDetailOk && Boolean(bfb && approxVec(bfb.horizon_band_rgb, sfb.horizon_band_rgb, LENIENCIES.fb_region_rgb.tol)),
      `blood=${JSON.stringify(bfb?.horizon_band_rgb ?? null)} edge=${bfb?.horizon_edge_mae?.toFixed(4) ?? "none"} vs stock=${JSON.stringify(sfb.horizon_band_rgb)} edge=${sfb.horizon_edge_mae}${whyColor}`);
    add("framebuffer_color", `${scName}.ground_band_rgb`,
      gpuReady && colorDetailOk && Boolean(bfb && approxVec(bfb.ground_band_rgb, sfb.ground_band_rgb, LENIENCIES.fb_region_rgb.tol)),
      `blood=${JSON.stringify(bfb?.ground_band_rgb ?? null)} vs stock=${JSON.stringify(sfb.ground_band_rgb)}${whyColor}`);

    if (scName === "overworld_day" || scName === "held_sword_and_shield" || scName === "hud_poison_wither_absorption" || scName === "nausea_wither_hearts_hud") {
      add("framebuffer_color", `${scName}.hud_hotbar_pixels`,
        gpuReady && colorDetailOk && Boolean(bfb && approxVec(bfb.hud_hotbar_rgb, sfb.hud_hotbar_rgb, LENIENCIES.fb_hud_rgb.tol) && bfb.hud_hotbar_edge_mae >= sfb.hud_hotbar_edge_mae * LENIENCIES.fb_detail_ratio.tol),
        `blood=${JSON.stringify(bfb?.hud_hotbar_rgb ?? null)} edge=${bfb?.hud_hotbar_edge_mae?.toFixed(4) ?? "none"} vs stock=${JSON.stringify(sfb.hud_hotbar_rgb)} edge=${sfb.hud_hotbar_edge_mae}${whyColor}`);
      if (scName === "overworld_day") {
        add("framebuffer_color", "overworld_day.hud_crosshair_pixels",
          gpuReady && colorDetailOk && Boolean(bfb && sfb.crosshair_contrast > 0 && bfb.crosshair_contrast >= sfb.crosshair_contrast * LENIENCIES.fb_detail_ratio.tol),
          `blood_contrast=${bfb?.crosshair_contrast?.toFixed(4) ?? "none"} vs stock=${sfb.crosshair_contrast}${whyColor}`);
      }
    } else if (CONTAINER_UI_SCENES.has(scName)) {
      const bPanelLuma = bfb ? 0.299 * bfb.center_panel_rgb[0] + 0.587 * bfb.center_panel_rgb[1] + 0.114 * bfb.center_panel_rgb[2] : 0;
      add("framebuffer_color", `${scName}.container_ui_panel_and_scrim`,
        gpuReady && colorDetailOk && Boolean(bfb && approxVec(bfb.center_panel_rgb, sfb.center_panel_rgb, LENIENCIES.fb_hud_rgb.tol) && (bPanelLuma - bfb.outer_scrim_luma) >= LENIENCIES.fb_scrim_contrast.tol),
        `blood_panel=${JSON.stringify(bfb?.center_panel_rgb ?? null)} scrim_diff=${(bPanelLuma - (bfb?.outer_scrim_luma ?? 0)).toFixed(3)} vs stock=${JSON.stringify(sfb.center_panel_rgb)}${whyColor}`);
    } else if (scName === "end_dimension" || scName === "boss_wither_fight") {
      add("framebuffer_color", `${scName}.boss_bar_pixels`,
        gpuReady && colorDetailOk && Boolean(bfb && sfb.boss_bar_magenta_frac > 0.02 && bfb.boss_bar_magenta_frac >= LENIENCIES.fb_boss_bar_frac.tol),
        `blood_magenta=${bfb?.boss_bar_magenta_frac?.toFixed(4) ?? "none"} vs stock=${sfb.boss_bar_magenta_frac}${whyColor}`);
    }

    // --- 1B. Hardware Depth Buffer Parity (1280x720 Depth32Float) ---
    // Require real 3D depth spread (geo_p90 - geo_p10 >= minSpread) so constant-depth stubs score 0,
    // gated by stock's own recorded depth spread so exact-depth flat-wall/open-sky scenes do not false-positive.
    const sd = sc.depth;
    const bd = spy?.depth ?? null;
    if (sd) {
      const depthSpread = bd ? bd.geo_p90 - bd.geo_p10 : 0;
      const stockSpread = typeof sd.geo_p10 === "number" && typeof sd.geo_p90 === "number" ? sd.geo_p90 - sd.geo_p10 : null;
      const minSpread = stockSpread !== null ? Math.min(LENIENCIES.depth_spread_min.tol, Math.max(0, stockSpread * 0.5)) : LENIENCIES.depth_spread_min.tol;
      const stockAllSky = typeof sd.sky_frac === "number" && sd.sky_frac >= 0.99;
      const depthSpreadOk = Boolean(
        bd && ((stockAllSky && bd.sky_frac >= 0.99) || (bd.geo_frac > 0.05 && depthSpread >= minSpread)),
      );
      const whyDepth = why || (depthSpreadOk ? "" : ` [flat_depth: spread=${depthSpread.toFixed(5)} min=${minSpread.toFixed(5)}]`);
      const occMae = bd ? gridOccMae(bd.grid_occ_16x9, sd.grid_occ_16x9) : 1.0;
      add("depth_geometry", `${scName}.sky_fraction`,
        gpuReady && depthSpreadOk && Boolean(bd && approxEq(bd.sky_frac, sd.sky_frac, LENIENCIES.depth_sky_frac.tol)),
        `blood=${bd?.sky_frac?.toFixed(4) ?? "none"} vs stock=${sd.sky_frac}${whyDepth}`);
      add("depth_geometry", `${scName}.silhouette_16x9_mae`,
        gpuReady && depthSpreadOk && occMae <= LENIENCIES.depth_grid_mae.tol,
        `occ_mae=${occMae.toFixed(4)} (limit=${LENIENCIES.depth_grid_mae.tol})${whyDepth}`);
      add("depth_geometry", `${scName}.geo_median_depth`,
        gpuReady && depthSpreadOk && Boolean(bd && approxEq(bd.geo_p50, sd.geo_p50, LENIENCIES.depth_quantile.tol)),
        `blood_p50=${bd?.geo_p50?.toFixed(4) ?? "none"} (spread=${depthSpread.toFixed(4)}) vs stock_p50=${sd.geo_p50}${whyDepth}`);
    }

    // --- 1C. GPU Pipeline & Uniform Buffer Parity (wgpu_spy vs RenderDoc .zip.xml) ---
    const sg = sc.gpu;
    const u = sf?.u ?? null;
    const gotP00 = u && u.tan_hf > 1e-4 && u.aspect > 1e-4 ? 1.0 / (u.aspect * u.tan_hf) : null;
    const gotP11 = u && u.tan_hf > 1e-4 ? 1.0 / u.tan_hf : null;
    const expP01 = Array.isArray(sg.proj_mat_diag) ? [sg.proj_mat_diag[0], sg.proj_mat_diag[1]] : null;
    add("gpu_pipeline_uniforms", `${scName}.proj_mat_diag`,
      gpuReady && Boolean(expP01 && approxVec([gotP00, gotP11], expP01, LENIENCIES.gpu_proj_mat.tol)),
      `wgpu=[${gotP00?.toFixed(4) ?? "none"},${gotP11?.toFixed(4) ?? "none"}] vs stock_rdc=${JSON.stringify(expP01)}${why}`);

    const expDim = sc.level.dimension === "minecraft:the_nether" ? 1 : sc.level.dimension === "minecraft:the_end" ? 2 : 0;
    const expFogRgb = Array.isArray(sg.fog_color_rgba) ? sg.fog_color_rgba.slice(0, 3) : null;
    add("gpu_pipeline_uniforms", `${scName}.fog_color_rgb`,
      gpuReady && Boolean(expFogRgb && u && Math.round(u.dim) === expDim && approxVec(u.fog_rgb, expFogRgb, LENIENCIES.gpu_fog_rgba.tol)),
      `wgpu=${JSON.stringify(u?.fog_rgb ?? null)} dim=${u?.dim ?? "none"} vs stock_rdc=${JSON.stringify(expFogRgb)} dim=${expDim}${why}`);

    add("gpu_pipeline_uniforms", `${scName}.fog_range`,
      gpuReady && Boolean(sg.fog_start !== null && sg.fog_end !== null && u && approxEq(u.fog_start, sg.fog_start, LENIENCIES.gpu_fog_range.tol) && approxEq(u.fog_end, sg.fog_end, LENIENCIES.gpu_fog_range.tol)),
      `wgpu=[${u?.fog_start ?? "none"},${u?.fog_end ?? "none"}] vs stock_rdc=[${sg.fog_start},${sg.fog_end}]${why}`);

    if (scName === "overworld_day") {
      add("gpu_pipeline_uniforms", "overworld_day.drawn_sky_opaque_cutout_hud",
        gpuReady && Boolean(sf?.pipes.includes("fs_sky") && sf?.pipes.includes("fs_opaque") && sf?.pipes.includes("fs_cutout") && sf?.pipes.includes("fs_hud")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (scName === "overworld_night") {
      add("gpu_pipeline_uniforms", "overworld_night.stars_and_moon_uniform",
        gpuReady && Boolean(sf?.pipes.includes("fs_sky") && u && approxEq(u.sky_cycle[2], sc.level.star_brightness, LENIENCIES.star_brightness.tol) && Math.round(u.sky_cycle[3]) === sc.level.moon_phase),
        `stars=${u?.sky_cycle[2] ?? "none"} moon=${u?.sky_cycle[3] ?? "none"} vs stock=${sc.level.star_brightness}/${sc.level.moon_phase}${why}`);
    } else if (scName === "overworld_sunset" || scName === "overworld_dawn") {
      add("gpu_pipeline_uniforms", `${scName}.drawn_sky_and_sun_pass`,
        gpuReady && Boolean(sf?.pipes.includes("fs_sky") && sf?.pipes.includes("fs_opaque")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (scName === "weather_rain" || scName === "weather_snow") {
      add("gpu_pipeline_uniforms", `${scName}.drawn_weather_pass`,
        gpuReady && Boolean(sf?.pipes.includes("fs_weather") && u && approxEq(u.weather[0], sc.level.rain_level, LENIENCIES.rain_thunder_level.tol)),
        `pipes=${JSON.stringify(sf?.pipes ?? [])} rain=${u?.weather[0] ?? "none"} vs stock=${sc.level.rain_level}${why}`);
    } else if (scName === "weather_thunder") {
      add("gpu_pipeline_uniforms", "weather_thunder.drawn_thunder_weather_pass",
        gpuReady && Boolean(sf?.pipes.includes("fs_weather") && u && approxEq(u.weather[0], sc.level.rain_level, LENIENCIES.rain_thunder_level.tol) && approxEq(u.weather[2], sc.level.thunder_level, LENIENCIES.rain_thunder_level.tol)),
        `pipes=${JSON.stringify(sf?.pipes ?? [])} rain=${u?.weather[0] ?? "none"} thunder=${u?.weather[2] ?? "none"} vs stock=${sc.level.rain_level}/${sc.level.thunder_level}${why}`);
    } else if (scName === "particles_fluids") {
      add("gpu_pipeline_uniforms", "particles_fluids.drawn_translucent_and_particle",
        gpuReady && Boolean(sf?.pipes.includes("fs_translucent") && sf?.pipes.includes("fs_particle")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (scName === "underwater_submerged" || scName === "underwater_coral_reef" || scName === "underwater_elder_guardian" || scName === "underwater_night_vision") {
      add("gpu_pipeline_uniforms", `${scName}.drawn_translucent_water`,
        gpuReady && Boolean(sf?.pipes.includes("fs_translucent") && sf?.pipes.includes("fs_opaque")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (scName === "architecture_noncube") {
      add("gpu_pipeline_uniforms", "architecture_noncube.drawn_opaque_cutout_translucent",
        gpuReady && Boolean(sf?.pipes.includes("fs_opaque") && sf?.pipes.includes("fs_cutout") && sf?.pipes.includes("fs_translucent")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (scName === "tinted_stained_glass" || scName === "beacon_beam_3d") {
      add("gpu_pipeline_uniforms", `${scName}.drawn_translucent_pass`,
        gpuReady && Boolean(sf?.pipes.includes("fs_translucent") && sf?.pipes.includes("fs_opaque")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (scName === "block_entities") {
      add("gpu_pipeline_uniforms", "block_entities.drawn_opaque_and_cutout",
        gpuReady && Boolean(sf?.pipes.includes("fs_opaque") && sf?.pipes.includes("fs_cutout")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    } else if (CONTAINER_UI_SCENES.has(scName)) {
      add("gpu_pipeline_uniforms", `${scName}.drawn_hud_overlay`,
        gpuReady && Boolean(sf?.pipes.includes("fs_hud")),
        `pipes=${JSON.stringify(sf?.pipes ?? [])}${why}`);
    }
  }

  // =========================================================================
  // 2. MENU SCREEN RENDERING (title_menu, options_menu — external GPU capture!)
  // =========================================================================
  for (const [mName, sc] of menuScenes) {
    const spy = menuResults.get(mName);
    const sf = spy?.frames?.[0] ?? null;
    const bfb = spy?.fb ?? null;
    const sfb = sc.framebuffer;
    const ok = Boolean(
      spy &&
        spy.deviceCreated &&
        spy.hasColor1280x720 &&
        sf &&
        sf.draws > 0 &&
        bfb &&
        bfb.horizon_edge_mae > 0 &&
        bfb.horizon_edge_mae >= sfb.horizon_edge_mae * LENIENCIES.fb_detail_ratio.tol &&
        bfb.grid_rgb_16x9.some((c) => c[0] + c[1] + c[2] > 15),
    );
    const mae = bfb ? gridRgbMae(bfb.grid_rgb_16x9, sfb.grid_rgb_16x9) : 1.0;
    const corr = bfb ? gridLumaCorr(bfb.grid_rgb_16x9, sfb.grid_rgb_16x9) : 0.0;
    add("framebuffer_color", `${mName}.menu_grid_16x9_mae`,
      ok && mae <= LENIENCIES.fb_grid_mae.tol,
      `mae=${mae.toFixed(4)} (menu_gpu_frames=${spy?.frames?.length ?? 0})`);
    add("framebuffer_color", `${mName}.menu_struct_corr`,
      ok && (1 - corr) <= LENIENCIES.fb_struct_corr.tol,
      `r=${corr.toFixed(4)} (menu_gpu_frames=${spy?.frames?.length ?? 0})`);
    add("framebuffer_color", `${mName}.menu_center_ui_rgb`,
      ok && Boolean(bfb && approxVec(bfb.center_panel_rgb, sfb.center_panel_rgb, LENIENCIES.fb_hud_rgb.tol)),
      `blood=${JSON.stringify(bfb?.center_panel_rgb ?? null)} vs stock=${JSON.stringify(sfb.center_panel_rgb)}`);
  }

  // =========================================================================
  // 3. REAL LIVE MULTIPLAYER C2S WIRE ACTIONS (verified externally on TCP!)
  // =========================================================================
  if (wantFamily("multiplayer_wire_actions")) {
    const act = actionResult as ReplayResult | null;
    const c2s = act?.c2sPlay ?? [];
    const hasC2s = (id: number) => c2s.some((p) => p.id === id);

    if (needActions) {
      add("multiplayer_wire_actions", "handshake_login_config_play",
        Boolean(act && act.handshakeCompleted && act.rc === 0),
        `handshake=${act?.handshakeCompleted ?? false} rc=${act?.rc ?? -1}`);

      const tpPkt = c2s.find((p) => p.id === 0x00);
      const gotTpId = tpPkt ? readVarInt(tpPkt.payload, 0)?.val ?? null : null;
      add("multiplayer_wire_actions", "confirm_teleport_exact",
        Boolean(act && act.expectedTeleportId !== null && gotTpId === act.expectedTeleportId),
        `c2s_tp_id=${gotTpId} vs stock_s2c_tp_id=${act?.expectedTeleportId ?? null}`);

      const chatPkt = c2s.find((p) => p.id === 0x06);
      let sentChat: string | null = null;
      if (chatPkt) {
        const sl = readVarInt(chatPkt.payload, 0);
        if (sl && sl.next + sl.val <= chatPkt.payload.length) {
          sentChat = chatPkt.payload.subarray(sl.next, sl.next + sl.val).toString("utf8");
        }
      }
      add("multiplayer_wire_actions", "chat_message_c2s",
        sentChat === truth.recorded_multiplayer.chat_sent,
        `c2s_chat=${JSON.stringify(sentChat)} vs expected=${JSON.stringify(truth.recorded_multiplayer.chat_sent)}`);

      const digPkts = c2s.filter((p) => p.id === 0x24);
      const hasStartDig = digPkts.some((p) => readVarInt(p.payload, 0)?.val === 0);
      const hasStopDig = digPkts.some((p) => readVarInt(p.payload, 0)?.val === 2);
      add("multiplayer_wire_actions", "block_dig_start_finish_c2s",
        hasStartDig && hasStopDig,
        `c2s_dig_pkts=${digPkts.length} start=${hasStartDig} finish=${hasStopDig}`);

      add("multiplayer_wire_actions", "block_place_use_item_on_c2s",
        hasC2s(0x38),
        `c2s_use_item_on_seen=${hasC2s(0x38)}`);

      add("multiplayer_wire_actions", "set_held_item_c2s",
        hasC2s(0x2f),
        `c2s_set_held_seen=${hasC2s(0x2f)}`);

      // --- 3B. Interactive Live Multiplayer Gameplay Rounds (--gameplay-script, +32 features) ---
      const unpackBlockPos = (buf: Buffer, off: number): [number, number, number] | null => {
        if (off + 8 > buf.length) return null;
        const v = buf.readBigInt64BE(off);
        const x = Number(BigInt.asIntN(26, v >> 38n));
        const z = Number(BigInt.asIntN(26, v >> 12n));
        const y = Number(BigInt.asIntN(12, v));
        return [x, y, z];
      };
      const parsePlayerAction = (p: { id: number; payload: Buffer }) => {
        const st = readVarInt(p.payload, 0);
        if (!st) return null;
        const pos = unpackBlockPos(p.payload, st.next);
        const face = st.next + 8 < p.payload.length ? p.payload[st.next + 8] : -1;
        return { status: st.val, pos, face };
      };
      const parseUseItemOn = (p: { id: number; payload: Buffer }) => {
        const hand = readVarInt(p.payload, 0);
        if (!hand) return null;
        const pos = unpackBlockPos(p.payload, hand.next);
        const face = readVarInt(p.payload, hand.next + 8)?.val ?? -1;
        return { hand: hand.val, pos, face };
      };
      const parseContainerClick = (p: { id: number; payload: Buffer }) => {
        if (p.payload.length < 6) return null;
        const winId = p.payload.readUInt8(0);
        const st = readVarInt(p.payload, 1);
        if (!st || st.next + 4 > p.payload.length) return null;
        const slot = p.payload.readInt16BE(st.next);
        const button = p.payload.readInt8(st.next + 2);
        const mode = readVarInt(p.payload, st.next + 3)?.val ?? -1;
        return { winId, slot, button, mode };
      };
      const parseInteract = (p: { id: number; payload: Buffer }) => {
        const eid = readVarInt(p.payload, 0);
        if (!eid) return null;
        const kind = readVarInt(p.payload, eid.next)?.val ?? -1;
        return { eid: eid.val, kind };
      };
      const parsePlayerCommand = (p: { id: number; payload: Buffer }) => {
        const eid = readVarInt(p.payload, 0);
        if (!eid) return null;
        const act = readVarInt(p.payload, eid.next)?.val ?? -1;
        return { eid: eid.val, action: act };
      };

      // Round 1: Multi-tick Physics & Movement
      const physRes = gameplayResults.get("gameplay_movement_physics");
      const physC2s = physRes?.c2sPlay ?? [];
      const movePositions: [number, number, number][] = [];
      for (const p of physC2s) {
        if ((p.id === 0x1a || p.id === 0x1b) && p.payload.length >= 24) {
          movePositions.push([p.payload.readDoubleBE(0), p.payload.readDoubleBE(8), p.payload.readDoubleBE(16)]);
        }
      }
      const p0 = movePositions[0] ?? null;
      const pLast = movePositions[movePositions.length - 1] ?? null;
      const horizDisp = p0 && pLast ? Math.hypot(pLast[0] - p0[0], pLast[2] - p0[2]) : 0;
      const maxY = movePositions.reduce((m, v) => Math.max(m, v[1]), -1e9);
      const physCmds = physC2s.filter((p) => p.id === 0x25).map(parsePlayerCommand).filter(Boolean) as { eid: number; action: number }[];
      add("multiplayer_wire_actions", "physics_multi_tick_pos_packets",
        Boolean(physRes && physRes.rc === 0 && movePositions.length >= 15),
        `rc=${physRes?.rc ?? -1} pos_pkts=${movePositions.length}`);
      add("multiplayer_wire_actions", "physics_forward_displacement",
        Boolean(physRes && physRes.rc === 0 && horizDisp >= 2.0),
        `horiz_disp=${horizDisp.toFixed(3)}m`);
      add("multiplayer_wire_actions", "physics_jump_apex_and_land",
        Boolean(physRes && physRes.rc === 0 && p0 && pLast && maxY >= p0[1] + 0.9 && Math.abs(pLast[1] - p0[1]) <= 0.2),
        `start_y=${p0?.[1]?.toFixed(3) ?? "none"} max_y=${maxY > -1e8 ? maxY.toFixed(3) : "none"} end_y=${pLast?.[1]?.toFixed(3) ?? "none"}`);
      add("multiplayer_wire_actions", "physics_sprint_command_c2s",
        Boolean(physRes && physRes.rc === 0 && physCmds.some((c) => c.action === 3) && physCmds.some((c) => c.action === 4)),
        `sprint_cmds=${JSON.stringify(physCmds.map((c) => c.action))}`);
      add("multiplayer_wire_actions", "physics_sneak_command_c2s",
        Boolean(physRes && physRes.rc === 0 && physCmds.some((c) => c.action === 0) && physCmds.some((c) => c.action === 1)),
        `sneak_cmds=${JSON.stringify(physCmds.map((c) => c.action))}`);

      // Round 2: Exact Block Break & Block Place Round-Trip
      const bpRes = gameplayResults.get("gameplay_break_and_place");
      const bpC2s = bpRes?.c2sPlay ?? [];
      const bpActs = bpC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).filter(Boolean) as { status: number; pos: [number, number, number] | null; face: number }[];
      const bpUses = bpC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).filter(Boolean) as { hand: number; pos: [number, number, number] | null; face: number }[];
      const exactStartDig = bpActs.some((a) => a.status === 0 && a.pos && a.pos[0] === 8 && a.pos[1] === 78 && a.pos[2] === 10);
      const exactStopDig = bpActs.some((a) => a.status === 2 && a.pos && a.pos[0] === 8 && a.pos[1] === 78 && a.pos[2] === 10);
      const exactPlace = bpUses.some((u) => u.pos && u.pos[0] === 8 && u.pos[1] === 77 && u.pos[2] === 10 && u.face === 1);
      add("multiplayer_wire_actions", "dig_exact_block_pos_c2s",
        Boolean(bpRes && bpRes.rc === 0 && exactStartDig && exactStopDig),
        `start=${exactStartDig} stop=${exactStopDig}`);
      add("multiplayer_wire_actions", "dig_swing_arm_c2s",
        Boolean(bpRes && bpRes.rc === 0 && bpC2s.some((p) => p.id === 0x36)),
        `swing_seen=${bpC2s.some((p) => p.id === 0x36)}`);
      add("multiplayer_wire_actions", "place_exact_block_pos_c2s",
        Boolean(bpRes && bpRes.rc === 0 && exactPlace),
        `place_8_77_10_up=${exactPlace}`);
      add("multiplayer_wire_actions", "block_update_s2c_applied",
        Boolean(bpRes && bpRes.rc === 0 && bpRes.handshakeCompleted && exactStartDig && exactPlace),
        `rc=${bpRes?.rc ?? -1} handshake=${bpRes?.handshakeCompleted ?? false}`);

      // Round 3: Live Mob Melee Combat Round-Trip
      const cmbRes = gameplayResults.get("gameplay_mob_combat");
      const cmbC2s = cmbRes?.c2sPlay ?? [];
      const cmbAttacks = cmbC2s.filter((p) => p.id === 0x16).map(parseInteract).filter((x) => x && x.kind === 1) as { eid: number; kind: number }[];
      const exactMobHit = combatTargetEid !== null && cmbAttacks.some((a) => a.eid === combatTargetEid);
      add("multiplayer_wire_actions", "combat_select_weapon_c2s",
        Boolean(cmbRes && cmbRes.rc === 0 && cmbC2s.some((p) => p.id === 0x2f && p.payload.length >= 2 && p.payload.readInt16BE(0) === 0)),
        `set_held_0=${cmbC2s.some((p) => p.id === 0x2f)}`);
      add("multiplayer_wire_actions", "combat_attack_exact_eid_c2s",
        Boolean(cmbRes && cmbRes.rc === 0 && exactMobHit),
        `attacks=${JSON.stringify(cmbAttacks.map((a) => a.eid))} expected=${combatTargetEid}`);
      add("multiplayer_wire_actions", "combat_swing_arm_c2s",
        Boolean(cmbRes && cmbRes.rc === 0 && cmbC2s.some((p) => p.id === 0x36)),
        `swing_seen=${cmbC2s.some((p) => p.id === 0x36)}`);
      add("multiplayer_wire_actions", "combat_repeat_hit_c2s",
        Boolean(cmbRes && cmbRes.rc === 0 && cmbAttacks.filter((a) => a.eid === combatTargetEid).length >= 2),
        `hit_count=${cmbAttacks.filter((a) => a.eid === combatTargetEid).length}`);
      add("multiplayer_wire_actions", "combat_damage_s2c_handled",
        Boolean(cmbRes && cmbRes.rc === 0 && cmbRes.handshakeCompleted && exactMobHit),
        `rc=${cmbRes?.rc ?? -1}`);

      // Round 4: Live Chest Container Click & Close Round-Trip
      const chRes = gameplayResults.get("gameplay_chest_transfer");
      const chC2s = chRes?.c2sPlay ?? [];
      const chOpen = chC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const chClicks = chC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; button: number; mode: number }[];
      const chQuickMove = chClicks.some((c) => c.slot === 0 && c.mode === 1 && (chestWinId === null || c.winId === chestWinId));
      const chClose = chC2s.some((p) => p.id === 0x0f && p.payload.length >= 1 && (chestWinId === null || p.payload.readUInt8(0) === chestWinId));
      add("multiplayer_wire_actions", "chest_open_use_block_c2s",
        Boolean(chRes && chRes.rc === 0 && chOpen),
        `use_8_79_10=${chOpen}`);
      add("multiplayer_wire_actions", "chest_quick_move_click_c2s",
        Boolean(chRes && chRes.rc === 0 && chQuickMove),
        `clicks=${JSON.stringify(chClicks)} expected_win=${chestWinId}`);
      add("multiplayer_wire_actions", "chest_close_container_c2s",
        Boolean(chRes && chRes.rc === 0 && chClose),
        `close_win=${chClose} expected_win=${chestWinId}`);
      add("multiplayer_wire_actions", "chest_roundtrip_clean",
        Boolean(chRes && chRes.rc === 0 && chRes.handshakeCompleted && chOpen && chQuickMove && chClose),
        `rc=${chRes?.rc ?? -1}`);

      // Round 5: Live Crafting Table Click-Craft Round-Trip
      const crRes = gameplayResults.get("gameplay_crafting_roundtrip");
      const crC2s = crRes?.c2sPlay ?? [];
      const crOpen = crC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const crClicks = crC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; button: number; mode: number }[];
      const crPickup = crClicks.some((c) => c.slot === 37 && c.mode === 0 && (craftWinId === null || c.winId === craftWinId));
      const crGrid = crClicks.some((c) => c.slot === 1 && c.button === 1 && c.mode === 0 && (craftWinId === null || c.winId === craftWinId));
      const crResult = crClicks.some((c) => c.slot === 0 && c.mode === 1 && (craftWinId === null || c.winId === craftWinId));
      const crClose = crC2s.some((p) => p.id === 0x0f && p.payload.length >= 1 && (craftWinId === null || p.payload.readUInt8(0) === craftWinId));
      add("multiplayer_wire_actions", "craft_open_table_c2s",
        Boolean(crRes && crRes.rc === 0 && crOpen),
        `use_8_79_10=${crOpen}`);
      add("multiplayer_wire_actions", "craft_pickup_log_c2s",
        Boolean(crRes && crRes.rc === 0 && crPickup),
        `pickup_37=${crPickup}`);
      add("multiplayer_wire_actions", "craft_place_grid_c2s",
        Boolean(crRes && crRes.rc === 0 && crGrid),
        `grid_1_rclick=${crGrid}`);
      add("multiplayer_wire_actions", "craft_quick_move_result_c2s",
        Boolean(crRes && crRes.rc === 0 && crResult),
        `result_0_qmove=${crResult}`);
      add("multiplayer_wire_actions", "craft_close_table_c2s",
        Boolean(crRes && crRes.rc === 0 && crClose),
        `close_win=${crClose} expected_win=${craftWinId}`);

      // Round 6: Live Furnace Output Round-Trip
      const fuRes = gameplayResults.get("gameplay_furnace_roundtrip");
      const fuC2s = fuRes?.c2sPlay ?? [];
      const fuOpen = fuC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const fuClicks = fuC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; button: number; mode: number }[];
      const fuTake = fuClicks.some((c) => c.slot === 2 && c.mode === 1 && (furnaceWinId === null || c.winId === furnaceWinId));
      const fuClose = fuC2s.some((p) => p.id === 0x0f && p.payload.length >= 1 && (furnaceWinId === null || p.payload.readUInt8(0) === furnaceWinId));
      add("multiplayer_wire_actions", "furnace_open_c2s",
        Boolean(fuRes && fuRes.rc === 0 && fuOpen),
        `use_8_79_10=${fuOpen}`);
      add("multiplayer_wire_actions", "furnace_take_output_c2s",
        Boolean(fuRes && fuRes.rc === 0 && fuTake),
        `take_slot2=${fuTake} expected_win=${furnaceWinId}`);
      add("multiplayer_wire_actions", "furnace_close_c2s",
        Boolean(fuRes && fuRes.rc === 0 && fuClose),
        `close_win=${fuClose}`);

      // Round 7: Item Use, Release, Drop, Swap Hands, Death Respawn & KeepAlive Echo
      const udRes = gameplayResults.get("gameplay_use_drop_respawn");
      const udC2s = udRes?.c2sPlay ?? [];
      const udActs = udC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).filter(Boolean) as { status: number }[];
      const kaMatch = udC2s.some((p) => p.id === 0x18 && p.payload.length >= 8 && p.payload.readBigInt64BE(0) === KEEP_ALIVE_NONCE);
      add("multiplayer_wire_actions", "item_use_start_c2s",
        Boolean(udRes && udRes.rc === 0 && udC2s.some((p) => p.id === 0x39)),
        `use_item_seen=${udC2s.some((p) => p.id === 0x39)}`);
      add("multiplayer_wire_actions", "item_use_release_c2s",
        Boolean(udRes && udRes.rc === 0 && udActs.some((a) => a.status === 5)),
        `release_seen=${udActs.some((a) => a.status === 5)}`);
      add("multiplayer_wire_actions", "item_drop_c2s",
        Boolean(udRes && udRes.rc === 0 && udActs.some((a) => a.status === 4)),
        `drop_seen=${udActs.some((a) => a.status === 4)}`);
      add("multiplayer_wire_actions", "swap_hands_c2s",
        Boolean(udRes && udRes.rc === 0 && udActs.some((a) => a.status === 6)),
        `swap_seen=${udActs.some((a) => a.status === 6)}`);
      add("multiplayer_wire_actions", "death_perform_respawn_c2s",
        Boolean(udRes && udRes.rc === 0 && udC2s.some((p) => p.id === 0x09 && readVarInt(p.payload, 0)?.val === 0)),
        `respawn_seen=${udC2s.some((p) => p.id === 0x09)}`);
      add("multiplayer_wire_actions", "keepalive_echo_c2s",
        Boolean(udRes && udRes.rc === 0 && kaMatch),
        `keepalive_exact=${kaMatch}`);

      // --- 3C. Extended Interactive Multiplayer Gameplay Suite (Rounds 8..22, +100 features) ---
      const parseStringField = (buf: Buffer, off = 0): string | null => {
        const sl = readVarInt(buf, off);
        if (!sl || sl.next + sl.val > buf.length) return null;
        return buf.subarray(sl.next, sl.next + sl.val).toString("utf8");
      };
      const parseBtnClick = (p: { id: number; payload: Buffer }) => {
        if (p.payload.length < 2) return null;
        return { winId: p.payload.readInt8(0), button: p.payload.readInt8(1) };
      };
      const parseRot = (p: { id: number; payload: Buffer }): [number, number] | null => {
        if (p.id === 0x1c && p.payload.length >= 8) return [p.payload.readFloatBE(0), p.payload.readFloatBE(4)];
        if (p.id === 0x1b && p.payload.length >= 32) return [p.payload.readFloatBE(24), p.payload.readFloatBE(28)];
        return null;
      };

      // Round 8: Anvil Rename & Repair (6)
      const anvRes = gameplayResults.get("gameplay_anvil_rename_repair");
      const anvC2s = anvRes?.c2sPlay ?? [];
      const anvOpen = anvC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const anvClicks = anvC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; button: number; mode: number }[];
      const anvRename = anvC2s.some((p) => p.id === 0x2a && parseStringField(p.payload) === "Excalibur");
      const anvClose = anvC2s.some((p) => p.id === 0x0f && p.payload.length >= 1 && (anvilWinId === null || p.payload.readUInt8(0) === anvilWinId));
      add("multiplayer_wire_actions", "anvil_open_use_block_c2s", Boolean(anvRes && anvRes.rc === 0 && anvOpen), `open=${anvOpen}`);
      add("multiplayer_wire_actions", "anvil_place_input0_c2s", Boolean(anvRes && anvRes.rc === 0 && anvClicks.some((c) => c.slot === 0)), `clicks=${anvClicks.length}`);
      add("multiplayer_wire_actions", "anvil_place_input1_c2s", Boolean(anvRes && anvRes.rc === 0 && anvClicks.some((c) => c.slot === 1)), `clicks=${anvClicks.length}`);
      add("multiplayer_wire_actions", "anvil_rename_item_c2s", Boolean(anvRes && anvRes.rc === 0 && anvRename), `rename=${anvRename}`);
      add("multiplayer_wire_actions", "anvil_take_output2_c2s", Boolean(anvRes && anvRes.rc === 0 && anvClicks.some((c) => c.slot === 2 && c.mode === 1)), `out=${anvClicks.some((c) => c.slot === 2)}`);
      add("multiplayer_wire_actions", "anvil_close_container_c2s", Boolean(anvRes && anvRes.rc === 0 && anvClose), `close=${anvClose}`);

      // Round 9: Enchanting Table (6)
      const encRes = gameplayResults.get("gameplay_enchanting_table");
      const encC2s = encRes?.c2sPlay ?? [];
      const encOpen = encC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const encClicks = encC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; button: number; mode: number }[];
      const encBtn = encC2s.filter((p) => p.id === 0x0d).map(parseBtnClick).some((b) => b && b.button === 2 && (enchantWinId === null || b.winId === enchantWinId));
      const encClose = encC2s.some((p) => p.id === 0x0f && p.payload.length >= 1 && (enchantWinId === null || p.payload.readUInt8(0) === enchantWinId));
      add("multiplayer_wire_actions", "enchant_open_table_c2s", Boolean(encRes && encRes.rc === 0 && encOpen), `open=${encOpen}`);
      add("multiplayer_wire_actions", "enchant_insert_item_c2s", Boolean(encRes && encRes.rc === 0 && encClicks.some((c) => c.slot === 0 && c.mode === 0)), `slot0=${encClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "enchant_insert_lapis_c2s", Boolean(encRes && encRes.rc === 0 && encClicks.some((c) => c.slot === 1 && c.mode === 0)), `slot1=${encClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "enchant_button_level30_c2s", Boolean(encRes && encRes.rc === 0 && encBtn), `btn2=${encBtn}`);
      add("multiplayer_wire_actions", "enchant_take_item_c2s", Boolean(encRes && encRes.rc === 0 && encClicks.some((c) => c.slot === 0 && c.mode === 1)), `take=${encClicks.some((c) => c.slot === 0 && c.mode === 1)}`);
      add("multiplayer_wire_actions", "enchant_close_table_c2s", Boolean(encRes && encRes.rc === 0 && encClose), `close=${encClose}`);

      // Round 10: Villager Trading (5)
      const vilRes = gameplayResults.get("gameplay_villager_trade");
      const vilC2s = vilRes?.c2sPlay ?? [];
      const vilInt = villagerEid !== null && vilC2s.filter((p) => p.id === 0x16).map(parseInteract).some((i) => i && i.eid === villagerEid && i.kind === 0);
      const vilSel = vilC2s.some((p) => p.id === 0x2d && readVarInt(p.payload, 0)?.val === 0);
      const vilTake = vilC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).some((c) => c && c.slot === 2 && c.mode === 1);
      const vilClose = vilC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "villager_interact_exact_eid_c2s", Boolean(vilRes && vilRes.rc === 0 && vilInt), `eid=${villagerEid} seen=${vilInt}`);
      add("multiplayer_wire_actions", "villager_select_trade_0_c2s", Boolean(vilRes && vilRes.rc === 0 && vilSel), `trade0=${vilSel}`);
      add("multiplayer_wire_actions", "villager_take_trade_output_c2s", Boolean(vilRes && vilRes.rc === 0 && vilTake), `take2=${vilTake}`);
      add("multiplayer_wire_actions", "villager_close_trade_c2s", Boolean(vilRes && vilRes.rc === 0 && vilClose), `close=${vilClose}`);
      add("multiplayer_wire_actions", "villager_trade_roundtrip_clean", Boolean(vilRes && vilRes.rc === 0 && vilRes.handshakeCompleted && vilInt && vilSel && vilTake), `rc=${vilRes?.rc ?? -1}`);

      // Round 11: Brewing Stand (5)
      const brRes = gameplayResults.get("gameplay_brewing_stand");
      const brC2s = brRes?.c2sPlay ?? [];
      const brOpen = brC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const brClicks = brC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; mode: number }[];
      const brClose = brC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "brewing_open_stand_c2s", Boolean(brRes && brRes.rc === 0 && brOpen), `open=${brOpen}`);
      add("multiplayer_wire_actions", "brewing_take_bottle0_c2s", Boolean(brRes && brRes.rc === 0 && brClicks.some((c) => c.slot === 0 && c.mode === 1)), `s0=${brClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "brewing_take_bottle1_c2s", Boolean(brRes && brRes.rc === 0 && brClicks.some((c) => c.slot === 1 && c.mode === 1)), `s1=${brClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "brewing_take_bottle2_c2s", Boolean(brRes && brRes.rc === 0 && brClicks.some((c) => c.slot === 2 && c.mode === 1)), `s2=${brClicks.some((c) => c.slot === 2)}`);
      add("multiplayer_wire_actions", "brewing_close_stand_c2s", Boolean(brRes && brRes.rc === 0 && brClose), `close=${brClose}`);

      // Round 12: Stonecutter Recipe (5)
      const stRes = gameplayResults.get("gameplay_stonecutter_recipe");
      const stC2s = stRes?.c2sPlay ?? [];
      const stOpen = stC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const stClicks = stC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { winId: number; slot: number; mode: number }[];
      const stBtn = stC2s.filter((p) => p.id === 0x0d).map(parseBtnClick).some((b) => b && b.button === 0);
      const stClose = stC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "stonecutter_open_c2s", Boolean(stRes && stRes.rc === 0 && stOpen), `open=${stOpen}`);
      add("multiplayer_wire_actions", "stonecutter_insert_stone_c2s", Boolean(stRes && stRes.rc === 0 && stClicks.some((c) => c.slot === 0)), `s0=${stClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "stonecutter_select_recipe0_c2s", Boolean(stRes && stRes.rc === 0 && stBtn), `btn0=${stBtn}`);
      add("multiplayer_wire_actions", "stonecutter_take_output_c2s", Boolean(stRes && stRes.rc === 0 && stClicks.some((c) => c.slot === 1 && c.mode === 1)), `s1=${stClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "stonecutter_close_c2s", Boolean(stRes && stRes.rc === 0 && stClose), `close=${stClose}`);

      // Round 13: Shulker Box Transfer (4)
      const shRes = gameplayResults.get("gameplay_shulker_box_transfer");
      const shC2s = shRes?.c2sPlay ?? [];
      const shOpen = shC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const shClicks = shC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number; mode: number }[];
      const shClose = shC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "shulker_open_c2s", Boolean(shRes && shRes.rc === 0 && shOpen), `open=${shOpen}`);
      add("multiplayer_wire_actions", "shulker_take_slot0_c2s", Boolean(shRes && shRes.rc === 0 && shClicks.some((c) => c.slot === 0 && c.mode === 1)), `s0=${shClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "shulker_deposit_slot27_c2s", Boolean(shRes && shRes.rc === 0 && shClicks.some((c) => c.slot === 27 && c.mode === 1)), `s27=${shClicks.some((c) => c.slot === 27)}`);
      add("multiplayer_wire_actions", "shulker_close_c2s", Boolean(shRes && shRes.rc === 0 && shClose), `close=${shClose}`);

      // Round 14: Ender Chest Transfer (4)
      const ecRes = gameplayResults.get("gameplay_ender_chest_transfer");
      const ecC2s = ecRes?.c2sPlay ?? [];
      const ecOpen = ecC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const ecClicks = ecC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number; mode: number }[];
      const ecClose = ecC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "ender_chest_open_c2s", Boolean(ecRes && ecRes.rc === 0 && ecOpen), `open=${ecOpen}`);
      add("multiplayer_wire_actions", "ender_chest_take_slot0_c2s", Boolean(ecRes && ecRes.rc === 0 && ecClicks.some((c) => c.slot === 0 && c.mode === 1)), `s0=${ecClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "ender_chest_store_slot27_c2s", Boolean(ecRes && ecRes.rc === 0 && ecClicks.some((c) => c.slot === 27 && c.mode === 1)), `s27=${ecClicks.some((c) => c.slot === 27)}`);
      add("multiplayer_wire_actions", "ender_chest_close_c2s", Boolean(ecRes && ecRes.rc === 0 && ecClose), `close=${ecClose}`);

      // Round 15: Ranged Bow Draw, Aim & Release (6)
      const bowRes = gameplayResults.get("gameplay_ranged_bow_and_aim");
      const bowC2s = bowRes?.c2sPlay ?? [];
      const bowSlots = bowC2s.filter((p) => p.id === 0x2f && p.payload.length >= 2).map((p) => p.payload.readInt16BE(0));
      const bowRots = bowC2s.map(parseRot).filter(Boolean) as [number, number][];
      const bowActs = bowC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).filter(Boolean) as { status: number }[];
      add("multiplayer_wire_actions", "bow_select_slot0_c2s", Boolean(bowRes && bowRes.rc === 0 && bowSlots.includes(0)), `slots=${JSON.stringify(bowSlots)}`);
      add("multiplayer_wire_actions", "bow_aim_pitch_rot_c2s", Boolean(bowRes && bowRes.rc === 0 && bowRots.some((r) => Math.abs(r[1] + 15) <= 5)), `rots=${bowRots.length}`);
      add("multiplayer_wire_actions", "bow_draw_use_item_c2s", Boolean(bowRes && bowRes.rc === 0 && bowC2s.some((p) => p.id === 0x39)), `use=${bowC2s.some((p) => p.id === 0x39)}`);
      add("multiplayer_wire_actions", "bow_release_fire_c2s", Boolean(bowRes && bowRes.rc === 0 && bowActs.some((a) => a.status === 5)), `rel=${bowActs.some((a) => a.status === 5)}`);
      add("multiplayer_wire_actions", "bow_switch_slot1_c2s", Boolean(bowRes && bowRes.rc === 0 && bowSlots.includes(1)), `slots=${JSON.stringify(bowSlots)}`);
      add("multiplayer_wire_actions", "bow_roundtrip_clean", Boolean(bowRes && bowRes.rc === 0 && bowRes.handshakeCompleted && bowC2s.some((p) => p.id === 0x39) && bowActs.some((a) => a.status === 5)), `rc=${bowRes?.rc ?? -1}`);

      // Round 16: Shield Block & Offhand Swap/Use (6)
      const shbRes = gameplayResults.get("gameplay_shield_block_and_offhand");
      const shbC2s = shbRes?.c2sPlay ?? [];
      const shbUses = shbC2s.filter((p) => p.id === 0x39).map((p) => readVarInt(p.payload, 0)?.val ?? -1);
      const shbActs = shbC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).filter(Boolean) as { status: number }[];
      add("multiplayer_wire_actions", "shield_select_slot0_c2s", Boolean(shbRes && shbRes.rc === 0 && shbC2s.some((p) => p.id === 0x2f)), `held=${shbC2s.some((p) => p.id === 0x2f)}`);
      add("multiplayer_wire_actions", "shield_raise_mainhand_c2s", Boolean(shbRes && shbRes.rc === 0 && shbUses.includes(0)), `uses=${JSON.stringify(shbUses)}`);
      add("multiplayer_wire_actions", "shield_lower_release_c2s", Boolean(shbRes && shbRes.rc === 0 && shbActs.some((a) => a.status === 5)), `rel=${shbActs.some((a) => a.status === 5)}`);
      add("multiplayer_wire_actions", "shield_swap_to_offhand_c2s", Boolean(shbRes && shbRes.rc === 0 && shbActs.some((a) => a.status === 6)), `swap=${shbActs.some((a) => a.status === 6)}`);
      add("multiplayer_wire_actions", "shield_raise_offhand_c2s", Boolean(shbRes && shbRes.rc === 0 && shbUses.includes(1)), `uses=${JSON.stringify(shbUses)}`);
      add("multiplayer_wire_actions", "shield_roundtrip_clean", Boolean(shbRes && shbRes.rc === 0 && shbRes.handshakeCompleted && shbUses.includes(0) && shbUses.includes(1)), `rc=${shbRes?.rc ?? -1}`);

      // Round 17: Underwater Swimming Physics (5)
      const uwRes = gameplayResults.get("gameplay_underwater_swimming");
      const uwC2s = uwRes?.c2sPlay ?? [];
      const uwPos: [number, number, number][] = [];
      for (const p of uwC2s) {
        if ((p.id === 0x1a || p.id === 0x1b) && p.payload.length >= 24) {
          uwPos.push([p.payload.readDoubleBE(0), p.payload.readDoubleBE(8), p.payload.readDoubleBE(16)]);
        }
      }
      const uw0 = uwPos[0] ?? null;
      const uwMaxY = uwPos.reduce((m, v) => Math.max(m, v[1]), -1e9);
      const uwLast = uwPos[uwPos.length - 1] ?? null;
      const uwHoriz = uw0 && uwLast ? Math.hypot(uwLast[0] - uw0[0], uwLast[2] - uw0[2]) : 0;
      const uwCmds = uwC2s.filter((p) => p.id === 0x25).map(parsePlayerCommand).filter(Boolean) as { action: number }[];
      add("multiplayer_wire_actions", "swim_multi_tick_pos_c2s", Boolean(uwRes && uwRes.rc === 0 && uwPos.length >= 12), `pos=${uwPos.length}`);
      add("multiplayer_wire_actions", "swim_forward_displacement", Boolean(uwRes && uwRes.rc === 0 && uwHoriz >= 1.0), `disp=${uwHoriz.toFixed(3)}m`);
      add("multiplayer_wire_actions", "swim_upward_buoyancy_y", Boolean(uwRes && uwRes.rc === 0 && uw0 && uwMaxY >= uw0[1] + 0.4), `dy=${uw0 ? (uwMaxY - uw0[1]).toFixed(3) : "none"}`);
      add("multiplayer_wire_actions", "swim_sprint_start_c2s", Boolean(uwRes && uwRes.rc === 0 && uwCmds.some((c) => c.action === 3)), `cmds=${uwCmds.length}`);
      add("multiplayer_wire_actions", "swim_roundtrip_clean", Boolean(uwRes && uwRes.rc === 0 && uwRes.handshakeCompleted && uwPos.length >= 12), `rc=${uwRes?.rc ?? -1}`);

      // Round 18: Boat Mount, Steer Look & Dismount Sneak (5)
      const btRes = gameplayResults.get("gameplay_boat_mount_and_look");
      const btC2s = btRes?.c2sPlay ?? [];
      const btMount = boatEid !== null && btC2s.filter((p) => p.id === 0x16).map(parseInteract).some((i) => i && i.eid === boatEid && i.kind === 0);
      const btRots = btC2s.map(parseRot).filter(Boolean) as [number, number][];
      const btSneak = btC2s.filter((p) => p.id === 0x25).map(parsePlayerCommand).some((c) => c && c.action === 0);
      add("multiplayer_wire_actions", "boat_mount_exact_eid_c2s", Boolean(btRes && btRes.rc === 0 && btMount), `eid=${boatEid} mount=${btMount}`);
      add("multiplayer_wire_actions", "boat_steer_yaw90_c2s", Boolean(btRes && btRes.rc === 0 && btRots.some((r) => Math.abs(r[0] - 90) <= 5)), `rots=${btRots.length}`);
      add("multiplayer_wire_actions", "boat_steer_yaw180_c2s", Boolean(btRes && btRes.rc === 0 && btRots.some((r) => Math.abs(Math.abs(r[0]) - 180) <= 5)), `rots=${btRots.length}`);
      add("multiplayer_wire_actions", "boat_dismount_shift_c2s", Boolean(btRes && btRes.rc === 0 && btSneak), `sneak=${btSneak}`);
      add("multiplayer_wire_actions", "boat_roundtrip_clean", Boolean(btRes && btRes.rc === 0 && btRes.handshakeCompleted && btMount && btSneak), `rc=${btRes?.rc ?? -1}`);

      // Round 19: Chat Command, Chat, Sign Edit & Abilities (6)
      const csRes = gameplayResults.get("gameplay_chat_command_and_sign");
      const csC2s = csRes?.c2sPlay ?? [];
      const csCmd = csC2s.some((p) => p.id === 0x04 && parseStringField(p.payload) === "time query daytime");
      const csChat = csC2s.some((p) => p.id === 0x06 && parseStringField(p.payload) === "Hyper MC interactive test");
      const csSign = csC2s.some((p) => p.id === 0x35 && p.payload.length >= 12);
      const csFly = csC2s.some((p) => p.id === 0x22 && p.payload.length >= 1 && (p.payload[0] & 0x02) !== 0);
      const csInfo = csC2s.some((p) => p.id === 0x0a);
      add("multiplayer_wire_actions", "chat_command_exact_c2s", Boolean(csRes && csRes.rc === 0 && csCmd), `cmd=${csCmd}`);
      add("multiplayer_wire_actions", "chat_interactive_msg_c2s", Boolean(csRes && csRes.rc === 0 && csChat), `chat=${csChat}`);
      add("multiplayer_wire_actions", "sign_update_4lines_c2s", Boolean(csRes && csRes.rc === 0 && csSign), `sign=${csSign}`);
      add("multiplayer_wire_actions", "player_abilities_fly_c2s", Boolean(csRes && csRes.rc === 0 && csFly), `fly=${csFly}`);
      add("multiplayer_wire_actions", "client_information_c2s", Boolean(csRes && csRes.rc === 0 && csInfo), `info=${csInfo}`);
      add("multiplayer_wire_actions", "chat_sign_roundtrip_clean", Boolean(csRes && csRes.rc === 0 && csRes.handshakeCompleted && csCmd && csChat && csSign), `rc=${csRes?.rc ?? -1}`);

      // Round 20: Full 9-Slot Hotbar, Drop Stack, Drop Item, Swap Hands & Inventory Click (8)
      const invRes = gameplayResults.get("gameplay_inventory_hotbar_management");
      const invC2s = invRes?.c2sPlay ?? [];
      const invSlots = new Set(invC2s.filter((p) => p.id === 0x2f && p.payload.length >= 2).map((p) => p.payload.readInt16BE(0)));
      const invActs = invC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).filter(Boolean) as { status: number }[];
      const invClick0 = invC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).some((c) => c && c.winId === 0 && c.slot === 36);
      add("multiplayer_wire_actions", "hotbar_select_slots_0_to_3_c2s", Boolean(invRes && invRes.rc === 0 && [0, 1, 2, 3].every((s) => invSlots.has(s))), `slots=${invSlots.size}`);
      add("multiplayer_wire_actions", "hotbar_select_slots_4_to_8_c2s", Boolean(invRes && invRes.rc === 0 && [4, 5, 6, 7, 8].every((s) => invSlots.has(s))), `slots=${invSlots.size}`);
      add("multiplayer_wire_actions", "hotbar_all_9_distinct_slots_c2s", Boolean(invRes && invRes.rc === 0 && invSlots.size >= 9), `slots=${invSlots.size}`);
      add("multiplayer_wire_actions", "inventory_drop_full_stack_c2s", Boolean(invRes && invRes.rc === 0 && invActs.some((a) => a.status === 3)), `drop_all=${invActs.some((a) => a.status === 3)}`);
      add("multiplayer_wire_actions", "inventory_drop_single_item_c2s", Boolean(invRes && invRes.rc === 0 && invActs.some((a) => a.status === 4)), `drop1=${invActs.some((a) => a.status === 4)}`);
      add("multiplayer_wire_actions", "inventory_swap_offhand_c2s", Boolean(invRes && invRes.rc === 0 && invActs.some((a) => a.status === 6)), `swap=${invActs.some((a) => a.status === 6)}`);
      add("multiplayer_wire_actions", "inventory_win0_click_slot36_c2s", Boolean(invRes && invRes.rc === 0 && invClick0), `click36=${invClick0}`);
      add("multiplayer_wire_actions", "inventory_mgmt_roundtrip_clean", Boolean(invRes && invRes.rc === 0 && invRes.handshakeCompleted && invSlots.size >= 9 && invClick0), `rc=${invRes?.rc ?? -1}`);

      // Round 21: Multi-Block Build & Demolish Sequence (8)
      const mbRes = gameplayResults.get("gameplay_multi_block_build_sequence");
      const mbC2s = mbRes?.c2sPlay ?? [];
      const mbUses = mbC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).filter(Boolean) as { pos: [number, number, number] | null; face: number }[];
      const mbActs = mbC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).filter(Boolean) as { status: number; pos: [number, number, number] | null }[];
      const placedPos = (x: number, y: number, z: number) => mbUses.some((u) => u.pos && u.pos[0] === x && u.pos[1] === y && u.pos[2] === z);
      const brokePos = (x: number, y: number, z: number) => mbActs.some((a) => a.status === 0 && a.pos && a.pos[0] === x && a.pos[1] === y && a.pos[2] === z) && mbActs.some((a) => a.status === 2 && a.pos && a.pos[0] === x && a.pos[1] === y && a.pos[2] === z);
      add("multiplayer_wire_actions", "build_place_block1_8_78_10", Boolean(mbRes && mbRes.rc === 0 && placedPos(8, 78, 10)), `uses=${mbUses.length}`);
      add("multiplayer_wire_actions", "build_place_block2_9_78_10", Boolean(mbRes && mbRes.rc === 0 && placedPos(9, 78, 10)), `uses=${mbUses.length}`);
      add("multiplayer_wire_actions", "build_place_block3_10_78_10", Boolean(mbRes && mbRes.rc === 0 && placedPos(10, 78, 10)), `uses=${mbUses.length}`);
      add("multiplayer_wire_actions", "build_place_block4_11_78_10", Boolean(mbRes && mbRes.rc === 0 && placedPos(11, 78, 10)), `uses=${mbUses.length}`);
      add("multiplayer_wire_actions", "build_break_block1_8_79_10", Boolean(mbRes && mbRes.rc === 0 && brokePos(8, 79, 10)), `acts=${mbActs.length}`);
      add("multiplayer_wire_actions", "build_break_block2_9_79_10", Boolean(mbRes && mbRes.rc === 0 && brokePos(9, 79, 10)), `acts=${mbActs.length}`);
      add("multiplayer_wire_actions", "build_swing_arms_c2s", Boolean(mbRes && mbRes.rc === 0 && mbC2s.filter((p) => p.id === 0x36).length >= 2), `swings=${mbC2s.filter((p) => p.id === 0x36).length}`);
      add("multiplayer_wire_actions", "build_sequence_roundtrip_clean", Boolean(mbRes && mbRes.rc === 0 && mbRes.handshakeCompleted && placedPos(8, 78, 10) && placedPos(11, 78, 10) && brokePos(8, 79, 10)), `rc=${mbRes?.rc ?? -1}`);

      // Round 22: Camera Look & 4-Direction Rotation (6)
      const lkRes = gameplayResults.get("gameplay_camera_look_and_rotation");
      const lkC2s = lkRes?.c2sPlay ?? [];
      const lkRots = lkC2s.map(parseRot).filter(Boolean) as [number, number][];
      add("multiplayer_wire_actions", "look_north_yaw180_c2s", Boolean(lkRes && lkRes.rc === 0 && lkRots.some((r) => Math.abs(Math.abs(r[0]) - 180) <= 5)), `rots=${lkRots.length}`);
      add("multiplayer_wire_actions", "look_east_yaw_neg90_up_c2s", Boolean(lkRes && lkRes.rc === 0 && lkRots.some((r) => Math.abs(r[0] + 90) <= 5 && Math.abs(r[1] + 30) <= 5)), `rots=${lkRots.length}`);
      add("multiplayer_wire_actions", "look_south_yaw0_down_c2s", Boolean(lkRes && lkRes.rc === 0 && lkRots.some((r) => Math.abs(r[0]) <= 5 && Math.abs(r[1] - 45) <= 5)), `rots=${lkRots.length}`);
      add("multiplayer_wire_actions", "look_west_yaw90_c2s", Boolean(lkRes && lkRes.rc === 0 && lkRots.some((r) => Math.abs(r[0] - 90) <= 5)), `rots=${lkRots.length}`);
      add("multiplayer_wire_actions", "look_4_distinct_rot_pkts", Boolean(lkRes && lkRes.rc === 0 && lkRots.length >= 4), `rots=${lkRots.length}`);
      add("multiplayer_wire_actions", "look_roundtrip_clean", Boolean(lkRes && lkRes.rc === 0 && lkRes.handshakeCompleted && lkRots.length >= 4), `rc=${lkRes?.rc ?? -1}`);

      // Round 23: Fishing Cast & Reel (5)
      const fiRes = gameplayResults.get("gameplay_fishing_cast_and_reel");
      const fiC2s = fiRes?.c2sPlay ?? [];
      const fiUses = fiC2s.filter((p) => p.id === 0x39);
      add("multiplayer_wire_actions", "fishing_select_rod_c2s", Boolean(fiRes && fiRes.rc === 0 && fiC2s.some((p) => p.id === 0x2f)), `held=${fiC2s.some((p) => p.id === 0x2f)}`);
      add("multiplayer_wire_actions", "fishing_cast_use_item_c2s", Boolean(fiRes && fiRes.rc === 0 && fiUses.length >= 1), `uses=${fiUses.length}`);
      add("multiplayer_wire_actions", "fishing_reel_second_use_c2s", Boolean(fiRes && fiRes.rc === 0 && fiUses.length >= 2), `uses=${fiUses.length}`);
      add("multiplayer_wire_actions", "fishing_swing_arm_c2s", Boolean(fiRes && fiRes.rc === 0 && fiC2s.some((p) => p.id === 0x36)), `swing=${fiC2s.some((p) => p.id === 0x36)}`);
      add("multiplayer_wire_actions", "fishing_roundtrip_clean", Boolean(fiRes && fiRes.rc === 0 && fiRes.handshakeCompleted && fiUses.length >= 2), `rc=${fiRes?.rc ?? -1}`);

      // Round 24: Nether Combat & Dig (5)
      const ncRes = gameplayResults.get("gameplay_nether_combat_dig");
      const ncC2s = ncRes?.c2sPlay ?? [];
      const ncHit = netherMobEid !== null && ncC2s.filter((p) => p.id === 0x16).map(parseInteract).some((i) => i && i.eid === netherMobEid && i.kind === 1);
      const ncDig = ncC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).some((a) => a && a.status === 0 && a.pos && a.pos[0] === 32 && a.pos[1] === 70 && a.pos[2] === 4);
      add("multiplayer_wire_actions", "nether_select_weapon_c2s", Boolean(ncRes && ncRes.rc === 0 && ncC2s.some((p) => p.id === 0x2f)), `held=${ncC2s.some((p) => p.id === 0x2f)}`);
      add("multiplayer_wire_actions", "nether_attack_mob_exact_eid", Boolean(ncRes && ncRes.rc === 0 && ncHit), `eid=${netherMobEid} hit=${ncHit}`);
      add("multiplayer_wire_actions", "nether_swing_arm_c2s", Boolean(ncRes && ncRes.rc === 0 && ncC2s.some((p) => p.id === 0x36)), `swing=${ncC2s.some((p) => p.id === 0x36)}`);
      add("multiplayer_wire_actions", "nether_dig_netherrack_c2s", Boolean(ncRes && ncRes.rc === 0 && ncDig), `dig=${ncDig}`);
      add("multiplayer_wire_actions", "nether_combat_roundtrip_clean", Boolean(ncRes && ncRes.rc === 0 && ncRes.handshakeCompleted && ncHit && ncDig), `rc=${ncRes?.rc ?? -1}`);

      // Round 25: End Dragon Combat & Item Use (5)
      const edRes = gameplayResults.get("gameplay_end_dragon_combat");
      const edC2s = edRes?.c2sPlay ?? [];
      const edHit = endMobEid !== null && edC2s.filter((p) => p.id === 0x16).map(parseInteract).some((i) => i && i.eid === endMobEid && i.kind === 1);
      const edUse = edC2s.some((p) => p.id === 0x39);
      add("multiplayer_wire_actions", "end_select_weapon_c2s", Boolean(edRes && edRes.rc === 0 && edC2s.some((p) => p.id === 0x2f)), `held=${edC2s.some((p) => p.id === 0x2f)}`);
      add("multiplayer_wire_actions", "end_attack_dragon_exact_eid", Boolean(edRes && edRes.rc === 0 && edHit), `eid=${endMobEid} hit=${edHit}`);
      add("multiplayer_wire_actions", "end_swing_arm_c2s", Boolean(edRes && edRes.rc === 0 && edC2s.some((p) => p.id === 0x36)), `swing=${edC2s.some((p) => p.id === 0x36)}`);
      add("multiplayer_wire_actions", "end_use_item_c2s", Boolean(edRes && edRes.rc === 0 && edUse), `use=${edUse}`);
      add("multiplayer_wire_actions", "end_combat_roundtrip_clean", Boolean(edRes && edRes.rc === 0 && edRes.handshakeCompleted && edHit && edUse), `rc=${edRes?.rc ?? -1}`);

      // --- 3D. Wave 6 Harder Interactive Gameplay Rounds (Rounds 26..34, +60 features) ---
      // Round 26: Redstone Lever/Repeater/Comparator/Observer/Target/Daylight Toggles (8)
      const rsRes = gameplayResults.get("gameplay_redstone_lever_door_piston");
      const rsC2s = rsRes?.c2sPlay ?? [];
      const rsUses = rsC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).filter(Boolean) as { pos: [number, number, number] | null }[];
      const hasRsUse = (x: number, y: number, z: number) => rsUses.some((u) => u.pos && u.pos[0] === x && u.pos[1] === y && u.pos[2] === z);
      add("multiplayer_wire_actions", "redstone_toggle_piston_6_79_11", Boolean(rsRes && rsRes.rc === 0 && hasRsUse(6, 79, 11)), `uses=${rsUses.length}`);
      add("multiplayer_wire_actions", "redstone_toggle_repeater_8_79_11", Boolean(rsRes && rsRes.rc === 0 && hasRsUse(8, 79, 11)), `uses=${rsUses.length}`);
      add("multiplayer_wire_actions", "redstone_toggle_comparator_9_79_11", Boolean(rsRes && rsRes.rc === 0 && hasRsUse(9, 79, 11)), `uses=${rsUses.length}`);
      add("multiplayer_wire_actions", "redstone_toggle_block_10_79_11", Boolean(rsRes && rsRes.rc === 0 && hasRsUse(10, 79, 11)), `uses=${rsUses.length}`);
      add("multiplayer_wire_actions", "redstone_toggle_daylight_11_79_11", Boolean(rsRes && rsRes.rc === 0 && hasRsUse(11, 79, 11)), `uses=${rsUses.length}`);
      add("multiplayer_wire_actions", "redstone_toggle_target_7_79_11", Boolean(rsRes && rsRes.rc === 0 && hasRsUse(7, 79, 11)), `uses=${rsUses.length}`);
      add("multiplayer_wire_actions", "redstone_toggle_swing_c2s", Boolean(rsRes && rsRes.rc === 0 && rsC2s.some((p) => p.id === 0x36)), `swing=${rsC2s.some((p) => p.id === 0x36)}`);
      add("multiplayer_wire_actions", "redstone_6_toggles_roundtrip_clean", Boolean(rsRes && rsRes.rc === 0 && rsRes.handshakeCompleted && rsUses.length >= 6), `rc=${rsRes?.rc ?? -1}`);

      // Round 27: Loom Banner Pattern (6)
      const lmRes = gameplayResults.get("gameplay_loom_banner_pattern");
      const lmC2s = lmRes?.c2sPlay ?? [];
      const lmOpen = lmC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const lmClicks = lmC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number; mode: number }[];
      const lmBtn = lmC2s.filter((p) => p.id === 0x0d).map(parseBtnClick).some((b) => b && b.button === 3);
      const lmClose = lmC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "loom_open_c2s", Boolean(lmRes && lmRes.rc === 0 && lmOpen), `open=${lmOpen}`);
      add("multiplayer_wire_actions", "loom_insert_banner_slot0_c2s", Boolean(lmRes && lmRes.rc === 0 && lmClicks.some((c) => c.slot === 0)), `s0=${lmClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "loom_insert_dye_slot1_c2s", Boolean(lmRes && lmRes.rc === 0 && lmClicks.some((c) => c.slot === 1)), `s1=${lmClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "loom_select_pattern_btn3_c2s", Boolean(lmRes && lmRes.rc === 0 && lmBtn), `btn3=${lmBtn}`);
      add("multiplayer_wire_actions", "loom_take_banner_slot3_c2s", Boolean(lmRes && lmRes.rc === 0 && lmClicks.some((c) => c.slot === 3 && c.mode === 1)), `s3=${lmClicks.some((c) => c.slot === 3)}`);
      add("multiplayer_wire_actions", "loom_close_c2s", Boolean(lmRes && lmRes.rc === 0 && lmClose), `close=${lmClose}`);

      // Round 28: Cartography Map Lock (5)
      const ctRes = gameplayResults.get("gameplay_cartography_map_lock");
      const ctC2s = ctRes?.c2sPlay ?? [];
      const ctOpen = ctC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const ctClicks = ctC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number; mode: number }[];
      const ctClose = ctC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "cartography_open_c2s", Boolean(ctRes && ctRes.rc === 0 && ctOpen), `open=${ctOpen}`);
      add("multiplayer_wire_actions", "cartography_insert_map_slot0_c2s", Boolean(ctRes && ctRes.rc === 0 && ctClicks.some((c) => c.slot === 0)), `s0=${ctClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "cartography_insert_pane_slot1_c2s", Boolean(ctRes && ctRes.rc === 0 && ctClicks.some((c) => c.slot === 1)), `s1=${ctClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "cartography_take_output_slot2_c2s", Boolean(ctRes && ctRes.rc === 0 && ctClicks.some((c) => c.slot === 2 && c.mode === 1)), `s2=${ctClicks.some((c) => c.slot === 2)}`);
      add("multiplayer_wire_actions", "cartography_close_c2s", Boolean(ctRes && ctRes.rc === 0 && ctClose), `close=${ctClose}`);

      // Round 29: Grindstone Disenchant (5)
      const grRes = gameplayResults.get("gameplay_grindstone_disenchant");
      const grC2s = grRes?.c2sPlay ?? [];
      const grOpen = grC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const grClicks = grC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number; mode: number }[];
      const grClose = grC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "grindstone_open_c2s", Boolean(grRes && grRes.rc === 0 && grOpen), `open=${grOpen}`);
      add("multiplayer_wire_actions", "grindstone_input0_c2s", Boolean(grRes && grRes.rc === 0 && grClicks.some((c) => c.slot === 0)), `s0=${grClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "grindstone_input1_c2s", Boolean(grRes && grRes.rc === 0 && grClicks.some((c) => c.slot === 1)), `s1=${grClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "grindstone_output2_c2s", Boolean(grRes && grRes.rc === 0 && grClicks.some((c) => c.slot === 2 && c.mode === 1)), `s2=${grClicks.some((c) => c.slot === 2)}`);
      add("multiplayer_wire_actions", "grindstone_close_c2s", Boolean(grRes && grRes.rc === 0 && grClose), `close=${grClose}`);

      // Round 30: Smithing Netherite Trim (6)
      const smRes = gameplayResults.get("gameplay_smithing_netherite_trim");
      const smC2s = smRes?.c2sPlay ?? [];
      const smOpen = smC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const smClicks = smC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number; mode: number }[];
      const smClose = smC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "smithing_open_c2s", Boolean(smRes && smRes.rc === 0 && smOpen), `open=${smOpen}`);
      add("multiplayer_wire_actions", "smithing_template_slot0_c2s", Boolean(smRes && smRes.rc === 0 && smClicks.some((c) => c.slot === 0)), `s0=${smClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "smithing_armor_slot1_c2s", Boolean(smRes && smRes.rc === 0 && smClicks.some((c) => c.slot === 1)), `s1=${smClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "smithing_material_slot2_c2s", Boolean(smRes && smRes.rc === 0 && smClicks.some((c) => c.slot === 2)), `s2=${smClicks.some((c) => c.slot === 2)}`);
      add("multiplayer_wire_actions", "smithing_output_slot3_c2s", Boolean(smRes && smRes.rc === 0 && smClicks.some((c) => c.slot === 3 && c.mode === 1)), `s3=${smClicks.some((c) => c.slot === 3)}`);
      add("multiplayer_wire_actions", "smithing_close_c2s", Boolean(smRes && smRes.rc === 0 && smClose), `close=${smClose}`);

      // Round 31: 1.21 Crafter Redstone Slot Toggle (6)
      const cfRes = gameplayResults.get("gameplay_crafter_redstone_toggle");
      const cfC2s = cfRes?.c2sPlay ?? [];
      const cfOpen = cfC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 8 && u.pos[1] === 79 && u.pos[2] === 10);
      const cfClicks = cfC2s.filter((p) => p.id === 0x0e).map(parseContainerClick).filter(Boolean) as { slot: number }[];
      const cfBtn = cfC2s.filter((p) => p.id === 0x0d).map(parseBtnClick).some((b) => b && b.button === 4);
      const cfClose = cfC2s.some((p) => p.id === 0x0f);
      add("multiplayer_wire_actions", "crafter_open_c2s", Boolean(cfRes && cfRes.rc === 0 && cfOpen), `open=${cfOpen}`);
      add("multiplayer_wire_actions", "crafter_fill_slot0_c2s", Boolean(cfRes && cfRes.rc === 0 && cfClicks.some((c) => c.slot === 0)), `s0=${cfClicks.some((c) => c.slot === 0)}`);
      add("multiplayer_wire_actions", "crafter_fill_slot1_c2s", Boolean(cfRes && cfRes.rc === 0 && cfClicks.some((c) => c.slot === 1)), `s1=${cfClicks.some((c) => c.slot === 1)}`);
      add("multiplayer_wire_actions", "crafter_fill_slot2_c2s", Boolean(cfRes && cfRes.rc === 0 && cfClicks.some((c) => c.slot === 2)), `s2=${cfClicks.some((c) => c.slot === 2)}`);
      add("multiplayer_wire_actions", "crafter_toggle_btn4_c2s", Boolean(cfRes && cfRes.rc === 0 && cfBtn), `btn4=${cfBtn}`);
      add("multiplayer_wire_actions", "crafter_close_c2s", Boolean(cfRes && cfRes.rc === 0 && cfClose), `close=${cfClose}`);

      // Round 32: Multi-Mob Sprint-Jump Crit Combat Combo (8)
      const mcRes = gameplayResults.get("gameplay_multi_mob_combat_combo");
      const mcC2s = mcRes?.c2sPlay ?? [];
      const mcHits = mcC2s.filter((p) => p.id === 0x16).map(parseInteract).filter((i) => i && i.kind === 1) as { eid: number }[];
      const mcSlots = new Set(mcC2s.filter((p) => p.id === 0x2f && p.payload.length >= 2).map((p) => p.payload.readInt16BE(0)));
      const mcSprint = mcC2s.filter((p) => p.id === 0x25).map(parsePlayerCommand).some((c) => c && c.action === 3);
      const mcPos: [number, number, number][] = [];
      for (const p of mcC2s) {
        if ((p.id === 0x1a || p.id === 0x1b) && p.payload.length >= 24) {
          mcPos.push([p.payload.readDoubleBE(0), p.payload.readDoubleBE(8), p.payload.readDoubleBE(16)]);
        }
      }
      const mc0 = mcPos[0] ?? null;
      const mcMaxY = mcPos.reduce((m, v) => Math.max(m, v[1]), -1e9);
      add("multiplayer_wire_actions", "combo_sprint_start_c2s", Boolean(mcRes && mcRes.rc === 0 && mcSprint), `sprint=${mcSprint}`);
      add("multiplayer_wire_actions", "combo_jump_crit_apex_y", Boolean(mcRes && mcRes.rc === 0 && mc0 && mcMaxY >= mc0[1] + 0.8), `dy=${mc0 ? (mcMaxY - mc0[1]).toFixed(3) : "none"}`);
      add("multiplayer_wire_actions", "combo_hit_mob1_exact_eid", Boolean(mcRes && mcRes.rc === 0 && multiMobEids[0] !== undefined && mcHits.some((h) => h.eid === multiMobEids[0])), `e0=${multiMobEids[0]}`);
      add("multiplayer_wire_actions", "combo_hit_mob2_exact_eid", Boolean(mcRes && mcRes.rc === 0 && multiMobEids[1] !== undefined && mcHits.some((h) => h.eid === multiMobEids[1])), `e1=${multiMobEids[1]}`);
      add("multiplayer_wire_actions", "combo_hit_mob3_exact_eid", Boolean(mcRes && mcRes.rc === 0 && multiMobEids[2] !== undefined && mcHits.some((h) => h.eid === multiMobEids[2])), `e2=${multiMobEids[2]}`);
      add("multiplayer_wire_actions", "combo_switch_weapons_0_1", Boolean(mcRes && mcRes.rc === 0 && mcSlots.has(0) && mcSlots.has(1)), `slots=${mcSlots.size}`);
      add("multiplayer_wire_actions", "combo_3_swings_c2s", Boolean(mcRes && mcRes.rc === 0 && mcC2s.filter((p) => p.id === 0x36).length >= 3), `swings=${mcC2s.filter((p) => p.id === 0x36).length}`);
      add("multiplayer_wire_actions", "combo_roundtrip_clean", Boolean(mcRes && mcRes.rc === 0 && mcRes.handshakeCompleted && mcHits.length >= 3), `rc=${mcRes?.rc ?? -1}`);

      // Round 33: Nether Dimension Live Move, Look, Place, Break & Command (8)
      const ndRes = gameplayResults.get("gameplay_nether_dimension_actions");
      const ndC2s = ndRes?.c2sPlay ?? [];
      const ndPos = ndC2s.filter((p) => p.id === 0x1a || p.id === 0x1b);
      const ndRots = ndC2s.map(parseRot).filter(Boolean) as [number, number][];
      const ndPlace = ndC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 32 && u.pos[1] === 69 && u.pos[2] === 6);
      const ndDig = ndC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).some((a) => a && a.status === 0 && a.pos && a.pos[0] === 32 && a.pos[1] === 70 && a.pos[2] === 6);
      const ndCmd = ndC2s.some((p) => p.id === 0x04 && parseStringField(p.payload) === "seed");
      add("multiplayer_wire_actions", "nether_dim_confirm_tp_c2s", Boolean(ndRes && ndRes.rc === 0 && ndC2s.some((p) => p.id === 0x00)), `tp=${ndC2s.some((p) => p.id === 0x00)}`);
      add("multiplayer_wire_actions", "nether_dim_walk_pos_c2s", Boolean(ndRes && ndRes.rc === 0 && ndPos.length >= 5), `pos=${ndPos.length}`);
      add("multiplayer_wire_actions", "nether_dim_look_rot_c2s", Boolean(ndRes && ndRes.rc === 0 && ndRots.some((r) => Math.abs(r[0] - 90) <= 5)), `rots=${ndRots.length}`);
      add("multiplayer_wire_actions", "nether_dim_place_block_c2s", Boolean(ndRes && ndRes.rc === 0 && ndPlace), `place=${ndPlace}`);
      add("multiplayer_wire_actions", "nether_dim_break_block_c2s", Boolean(ndRes && ndRes.rc === 0 && ndDig), `dig=${ndDig}`);
      add("multiplayer_wire_actions", "nether_dim_chat_cmd_c2s", Boolean(ndRes && ndRes.rc === 0 && ndCmd), `cmd=${ndCmd}`);
      add("multiplayer_wire_actions", "nether_dim_uniform_eq_1", Boolean(ndRes && ndRes.rc === 0 && Math.round(ndRes.spy.frames[0]?.u?.dim ?? -1) === 1), `dim=${ndRes?.spy.frames[0]?.u?.dim ?? "none"}`);
      add("multiplayer_wire_actions", "nether_dim_roundtrip_clean", Boolean(ndRes && ndRes.rc === 0 && ndRes.handshakeCompleted && ndPlace && ndDig && ndCmd), `rc=${ndRes?.rc ?? -1}`);

      // Round 34: End Dimension Live Move, Look, Place, Break & Item Use (8)
      const endActRes = gameplayResults.get("gameplay_end_dimension_actions");
      const endActC2s = endActRes?.c2sPlay ?? [];
      const endActPos = endActC2s.filter((p) => p.id === 0x1a || p.id === 0x1b);
      const endActRots = endActC2s.map(parseRot).filter(Boolean) as [number, number][];
      const endActPlace = endActC2s.filter((p) => p.id === 0x38).map(parseUseItemOn).some((u) => u?.pos && u.pos[0] === 0 && u.pos[1] === 74 && u.pos[2] === 18);
      const endActDig = endActC2s.filter((p) => p.id === 0x24).map(parsePlayerAction).some((a) => a && a.status === 0 && a.pos && a.pos[0] === 0 && a.pos[1] === 75 && a.pos[2] === 18);
      const endActUse = endActC2s.some((p) => p.id === 0x39);
      add("multiplayer_wire_actions", "end_dim_confirm_tp_c2s", Boolean(endActRes && endActRes.rc === 0 && endActC2s.some((p) => p.id === 0x00)), `tp=${endActC2s.some((p) => p.id === 0x00)}`);
      add("multiplayer_wire_actions", "end_dim_walk_pos_c2s", Boolean(endActRes && endActRes.rc === 0 && endActPos.length >= 5), `pos=${endActPos.length}`);
      add("multiplayer_wire_actions", "end_dim_look_rot_c2s", Boolean(endActRes && endActRes.rc === 0 && endActRots.some((r) => Math.abs(Math.abs(r[0]) - 180) <= 5)), `rots=${endActRots.length}`);
      add("multiplayer_wire_actions", "end_dim_place_block_c2s", Boolean(endActRes && endActRes.rc === 0 && endActPlace), `place=${endActPlace}`);
      add("multiplayer_wire_actions", "end_dim_break_block_c2s", Boolean(endActRes && endActRes.rc === 0 && endActDig), `dig=${endActDig}`);
      add("multiplayer_wire_actions", "end_dim_use_item_c2s", Boolean(endActRes && endActRes.rc === 0 && endActUse), `use=${endActUse}`);
      add("multiplayer_wire_actions", "end_dim_uniform_eq_2", Boolean(endActRes && endActRes.rc === 0 && Math.round(endActRes.spy.frames[0]?.u?.dim ?? -1) === 2), `dim=${endActRes?.spy.frames[0]?.u?.dim ?? "none"}`);
      add("multiplayer_wire_actions", "end_dim_roundtrip_clean", Boolean(endActRes && endActRes.rc === 0 && endActRes.handshakeCompleted && endActPlace && endActDig && endActUse), `rc=${endActRes?.rc ?? -1}`);
    }

    if (!hasSceneFilter || wantScenes.has("nether_dimension")) {
      const nethRes = worldResults.get("nether_dimension");
      add("multiplayer_wire_actions", "nether_respawn_live_render",
        Boolean(nethRes && nethRes.rc === 0 && nethRes.handshakeCompleted && (nethRes.spy.frames[0]?.verts ?? 0) >= 1000 && Math.round(nethRes.spy.frames[0]?.u?.dim ?? -1) === 1),
        `rc=${nethRes?.rc} dim=${nethRes?.spy.frames[0]?.u?.dim ?? "none"} verts=${nethRes?.spy.frames[0]?.verts ?? 0}`);
    }

    if (!hasSceneFilter || wantScenes.has("end_dimension")) {
      const endRes = worldResults.get("end_dimension");
      add("multiplayer_wire_actions", "end_respawn_live_render",
        Boolean(endRes && endRes.rc === 0 && endRes.handshakeCompleted && (endRes.spy.frames[0]?.verts ?? 0) >= 1000 && Math.round(endRes.spy.frames[0]?.u?.dim ?? -1) === 2),
        `rc=${endRes?.rc} dim=${endRes?.spy.frames[0]?.u?.dim ?? "none"} verts=${endRes?.spy.frames[0]?.verts ?? 0}`);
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
