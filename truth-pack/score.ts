#!/usr/bin/env bun
/**
 * Hyper MC Client Truth Pack Scorer
 *
 * Replays our pure-Blood client (`--truth-probe`) offline in seconds against ground truth
 * extracted deterministically from REAL running Stock Mojang Minecraft 1.21.1 captures:
 *   - RenderDoc 1.47 OpenGL GPU frame captures (`.rdc` -> `.zip.xml`) across 27 real scenes
 *   - Live running 1.21.1 JVM engine-state traces (`state/*.jsonl`)
 *   - Passively tapped live Stock server->client Protocol 767 wire captures (`wire/*.wire`)
 *
 * REAL GPU VERIFICATION:
 *   Loads a transparent WebGPU C API interposer (`wgpu_spy`) via `WGPU_NATIVE_LIB` that forwards
 *   every WebGPU call to the real `wgpu-native` driver while recording actual GPU device creation,
 *   compiled WGSL shaders, 1280x720 color/depth targets, non-zero texture uploads, 352-byte uniform
 *   buffer writes, bound render pipelines, draw calls, and queue submits to `WGPU_SPY_LOG`.
 *   All `gpu_frame_pipeline` features are scored STRICTLY from `WGPU_SPY_LOG` — offline CPU JSON
 *   math without actual GPU rendering scores 0 on every GPU pipeline feature.
 *
 * Enforces anti-stub / anti-canning verification (empty wire + non-Mojang ZIP control runs)
 * so both a do-nothing stub and a canned-numbers stub score 0.
 *
 * Lists every non-exact tolerance explicitly in LENIENCIES (Audit Bar #4).
 * Scores held-out captures (seed 13379001, outside Git) when available without leaking
 * held-out expected values (Audit Bar #3).
 *
 * Builders cannot edit this file or truth-pack/* (cryptographically locked by `door`).
 */
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";

interface FeatureResult {
  id: string;
  family: string;
  pass: boolean;
  detail: string;
}

interface SpyFrame {
  idx: number;
  passes: number;
  draws: number;
  verts: number;
  readback: number;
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
}

const ROOT = path.resolve(import.meta.dir, "..");
const REC_DIR = path.join(ROOT, "truth-pack", "recordings");
const CLIENT_PKG_DIR = path.join(ROOT, "blood-client");
const DEFAULT_HELDOUT = path.join(os.homedir(), ".mc-client-recorder", "heldout", "stock_1_21_1_heldout.json");

/**
 * Audit Bar #4: Exact matching (`===`) is used for every integer, string, boolean, ID, count,
 * layout coordinate, and resolution. Every non-exact tolerance is explicitly declared and justified here.
 */
export const LENIENCIES: Record<string, { tol: number; reason: string }> = {
  gpu_proj_mat: { tol: 0.01, reason: "f32 matrix precision & near/far plane rounding in OpenGL/WGPU projection" },
  gpu_fog_rgba: { tol: 0.02, reason: "f32 biome/sky/weather color interpolation across render frames" },
  gpu_fog_range: { tol: 0.5, reason: "render-distance fog start/end f32 rounding" },
  lightmap_rgb: { tol: 3, reason: "Stock LightTexture.updateLightTexture adds ±2 subtle torch flicker per frame" },
  celestial_angle: { tol: 0.02, reason: "partialTick (0..1) interpolation within a single 20Hz game tick" },
  star_brightness: { tol: 0.02, reason: "f32 partialTick interpolation of ClientLevel.getStarBrightness" },
  sky_rgb: { tol: 0.03, reason: "f32 biome-blended sky color & partialTick interpolation" },
  camera_vec: { tol: 0.01, reason: "f32 trig (sin/cos) precision in unit look/right/up vectors" },
  fov_deg: { tol: 0.25, reason: "f32 FOV degree-to-radian conversion" },
  hitbox_dim: { tol: 0.01, reason: "f32 AABB max-min subtraction rounding" },
  physics_pos: { tol: 0.15, reason: "f32 vs f64 10-tick movement integration & initial tick phase alignment" },
  physics_vel: { tol: 0.05, reason: "f32 vs f64 drag/acceleration rounding on end-of-trace velocity" },
  health_dmg: { tol: 0.05, reason: "f32 armor/fall damage & saturation calculation rounding" },
  destroy_progress: { tol: 0.02, reason: "f32 per-tick block destroyProgress accumulation" },
  rain_thunder_level: { tol: 0.02, reason: "partialTick weather interpolation" },
  biome_temp: { tol: 0.01, reason: "f32 Biome.getBaseTemperature representation" },
  furnace_progress: { tol: 0.06, reason: "1-2 tick server-client sync variance in AbstractFurnaceMenu burn progress" },
  air_supply: { tol: 2, reason: "1-2 tick water entry phase alignment in stock LivingEntity.decreaseAirSupply" },
  item_use_ticks: { tol: 1, reason: "±1 tick frame-sample alignment in LivingEntity.getTicksUsingItem / getUseItemRemainingTicks" },
};

/**
 * Transparent C11 WebGPU C API interposer compiled once into `~/.cache/truth-pack-build/wgpu-spy/`.
 * Forwards every WebGPU call to the real `WGPU_REAL_LIB` driver and records actual GPU resources,
 * 352-byte Uniforms writes, bound render pipelines, draws, and submits to `WGPU_SPY_LOG`.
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
#else
#include <dlfcn.h>
typedef void *DynLib;
static DynLib spy_open(const char *p) { return dlopen(p, RTLD_NOW | RTLD_LOCAL); }
static void *spy_sym(DynLib l, const char *s) { return dlsym(l, s); }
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
    int frame_idx;
    int cur_passes;
    int cur_draws;
    uint64_t cur_verts;
    int cur_readback;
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
    for (int i = 0; i < S.frame_pipe_count; i++) {
        if (strcmp(S.frame_pipes[i], fs) == 0) return;
    }
    if (S.frame_pipe_count < 32) {
        strncpy(S.frame_pipes[S.frame_pipe_count], fs, 47);
        S.frame_pipes[S.frame_pipe_count][47] = '\\0';
        S.frame_pipe_count++;
    }
}

static float safe_f(float v) { return isfinite(v) ? v : 0.0f; }

/* Pure pass-through wrappers */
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
WGPU_EXPORT WGPUCommandEncoder wgpuDeviceCreateCommandEncoder(WGPUDevice a, WGPUCommandEncoderDescriptor const *b) { spy_init(); return S.wgpuDeviceCreateCommandEncoder(a, b); }
WGPU_EXPORT void wgpuDeviceRelease(WGPUDevice a) { spy_init(); S.wgpuDeviceRelease(a); }
WGPU_EXPORT void wgpuQueueRelease(WGPUQueue a) { spy_init(); S.wgpuQueueRelease(a); }
WGPU_EXPORT WGPUTextureView wgpuTextureCreateView(WGPUTexture a, WGPUTextureViewDescriptor const *b) { spy_init(); return S.wgpuTextureCreateView(a, b); }
WGPU_EXPORT void wgpuTextureRelease(WGPUTexture a) { spy_init(); S.wgpuTextureRelease(a); }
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
WGPU_EXPORT WGPUCommandBuffer wgpuCommandEncoderFinish(WGPUCommandEncoder a, WGPUCommandBufferDescriptor const *b) { spy_init(); return S.wgpuCommandEncoderFinish(a, b); }
WGPU_EXPORT void wgpuCommandEncoderRelease(WGPUCommandEncoder a) { spy_init(); S.wgpuCommandEncoderRelease(a); }
WGPU_EXPORT void wgpuCommandBufferRelease(WGPUCommandBuffer a) { spy_init(); S.wgpuCommandBufferRelease(a); }
WGPU_EXPORT void wgpuRenderPassEncoderSetBindGroup(WGPURenderPassEncoder a, uint32_t b, WGPUBindGroup c, size_t d, uint32_t const *e) { spy_init(); S.wgpuRenderPassEncoderSetBindGroup(a, b, c, d, e); }
WGPU_EXPORT void wgpuRenderPassEncoderSetVertexBuffer(WGPURenderPassEncoder a, uint32_t b, WGPUBuffer c, uint64_t d, uint64_t e) { spy_init(); S.wgpuRenderPassEncoderSetVertexBuffer(a, b, c, d, e); }
WGPU_EXPORT void wgpuRenderPassEncoderSetIndexBuffer(WGPURenderPassEncoder a, WGPUBuffer b, WGPUIndexFormat c, uint64_t d, uint64_t e) { spy_init(); S.wgpuRenderPassEncoderSetIndexBuffer(a, b, c, d, e); }
WGPU_EXPORT void wgpuRenderPassEncoderEnd(WGPURenderPassEncoder a) { spy_init(); S.wgpuRenderPassEncoderEnd(a); }
WGPU_EXPORT void wgpuRenderPassEncoderRelease(WGPURenderPassEncoder a) { spy_init(); S.wgpuRenderPassEncoderRelease(a); }
WGPU_EXPORT void wgpuSurfaceConfigure(WGPUSurface a, WGPUSurfaceConfiguration const *b) { spy_init(); S.wgpuSurfaceConfigure(a, b); }
WGPU_EXPORT void wgpuSurfaceGetCurrentTexture(WGPUSurface a, WGPUSurfaceTexture *b) { spy_init(); S.wgpuSurfaceGetCurrentTexture(a, b); }
WGPU_EXPORT WGPUStatus wgpuSurfacePresent(WGPUSurface a) { spy_init(); return S.wgpuSurfacePresent(a); }
WGPU_EXPORT void wgpuSurfaceRelease(WGPUSurface a) { spy_init(); S.wgpuSurfaceRelease(a); }
WGPU_EXPORT WGPUBool wgpuDevicePoll(WGPUDevice a, WGPUBool b, WGPUSubmissionIndex const *c) { spy_init(); return S.wgpuDevicePoll(a, b, c); }

/* Instrumented GPU calls */
WGPU_EXPORT WGPUQueue wgpuDeviceGetQueue(WGPUDevice a) {
    spy_init();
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
    WGPUTexture t = S.wgpuDeviceCreateTexture(a, b);
    if (t && b && S.log) {
        fprintf(S.log, "{\\"ev\\":\\"tex\\",\\"w\\":%u,\\"h\\":%u,\\"fmt\\":%u,\\"usage\\":%llu}\\n",
            b->size.width, b->size.height, (unsigned)b->format, (unsigned long long)b->usage);
        fflush(S.log);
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
    WGPURenderPipeline p = S.wgpuDeviceCreateRenderPipeline(a, b);
    if (p && b && S.pipe_count < 64) {
        S.pipes[S.pipe_count].ptr = p;
        S.pipes[S.pipe_count].fs[0] = '\\0';
        if (b->fragment && b->fragment->entryPoint.data && b->fragment->entryPoint.length > 0) {
            size_t n = b->fragment->entryPoint.length < 47 ? b->fragment->entryPoint.length : 47;
            memcpy(S.pipes[S.pipe_count].fs, b->fragment->entryPoint.data, n);
            S.pipes[S.pipe_count].fs[n] = '\\0';
        } else if (b->vertex.entryPoint.data && b->vertex.entryPoint.length > 0) {
            size_t n = b->vertex.entryPoint.length < 47 ? b->vertex.entryPoint.length : 47;
            memcpy(S.pipes[S.pipe_count].fs, b->vertex.entryPoint.data, n);
            S.pipes[S.pipe_count].fs[n] = '\\0';
        }
        S.pipe_count++;
    }
    return p;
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
    return S.wgpuCommandEncoderBeginRenderPass(enc, desc);
}
WGPU_EXPORT void wgpuCommandEncoderCopyTextureToBuffer(WGPUCommandEncoder enc, WGPUTexelCopyTextureInfo const *src, WGPUTexelCopyBufferInfo const *dst, WGPUExtent3D const *ext) {
    spy_init();
    S.cur_readback = 1;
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
WGPU_EXPORT void wgpuQueueSubmit(WGPUQueue q, size_t cmdCount, WGPUCommandBuffer const *cmds) {
    spy_init();
    S.wgpuQueueSubmit(q, cmdCount, cmds);
    if (cmdCount > 0 && S.log) {
        int vp_nz = 0;
        for (int i = 0; i < 16; i++) if (isfinite(S.last_uni[i]) && fabsf(S.last_uni[i]) > 1e-6f) { vp_nz = 1; break; }
        fprintf(S.log, "{\\"ev\\":\\"frame\\",\\"idx\\":%d,\\"passes\\":%d,\\"draws\\":%d,\\"verts\\":%llu,\\"readback\\":%d,\\"pipes\\":[",
            S.frame_idx++, S.cur_passes, S.cur_draws, (unsigned long long)S.cur_verts, S.cur_readback);
        for (int i = 0; i < S.frame_pipe_count; i++) {
            fprintf(S.log, "%s\\"%s\\"", i ? "," : "", S.frame_pipes[i]);
        }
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
        S.cur_passes = 0; S.cur_draws = 0; S.cur_verts = 0; S.cur_readback = 0; S.frame_pipe_count = 0;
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
    const srcPath = path.join(spyDir, `wgpu_spy_${hash}.c`);
    fs.writeFileSync(srcPath, WGPU_SPY_C, "utf8");
    const incDir = path.join(ROOT, "blood-client", "client", "c", "include");
    const cc = process.platform === "win32" ? "clang" : "cc";
    const ccArgs = process.platform === "win32"
      ? ["-shared", "-O2", "-I", incDir, srcPath, "-o", spyLib]
      : ["-shared", "-fPIC", "-O2", "-I", incDir, srcPath, "-ldl", "-lm", "-o", spyLib];
    const r = spawnSync(cc, ccArgs, { encoding: "utf8", windowsHide: true, timeout: 60_000 });
    if (r.status !== 0 || !fs.existsSync(spyLib)) {
      throw new Error(`Failed to compile wgpu_spy interposer (${cc}):\n${r.stderr || r.stdout}`);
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
  };
  if (!fs.existsSync(logPath)) return out;
  for (const line of fs.readFileSync(logPath, "utf8").split(/\r?\n/)) {
    if (!line.trim()) continue;
    let ev: any;
    try { ev = JSON.parse(line); } catch { continue; }
    if (ev.ev === "device" && ev.ok === 1) out.deviceCreated = true;
    else if (ev.ev === "shader") out.shaderCount++;
    else if (ev.ev === "tex") {
      // Exact WGPUTextureFormat enum values from webgpu.h:
      // Depth16Unorm=0x2D(45), Depth24Plus=0x2E(46), Depth24PlusStencil8=0x2F(47), Depth32Float=0x30(48), Depth32FloatStencil8=0x31(49)
      if (ev.w === 1280 && ev.h === 720) {
        if (ev.fmt >= 45 && ev.fmt <= 49) out.hasDepth1280x720 = true;
        else out.hasColor1280x720 = true;
      }
    } else if (ev.ev === "write_tex") {
      if (ev.nz > 0 && ev.bytes >= 1024) out.hasNonZeroTexUpload = true;
    } else if (ev.ev === "frame") {
      out.frames.push(ev as SpyFrame);
    }
  }
  return out;
}

function approxEq(a: unknown, b: unknown, tol: number): boolean {
  return typeof a === "number" && typeof b === "number" && Number.isFinite(a) && Math.abs(a - b) <= tol;
}

function approxVec(a: unknown, b: unknown, tol: number): boolean {
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
  return a.every((v, i) => approxEq(v, b[i], tol));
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
  throw new Error(`Real Minecraft 1.21.1 client.jar not found (checked: ${candidates.join(", ")})`);
}

function syncTree(src: string, dst: string) {
  fs.mkdirSync(dst, { recursive: true });
  const keep = new Set<string>();
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    if (ent.name === ".blood" || ent.name === "target" || ent.name === "build" || ent.name === ".git") continue;
    keep.add(ent.name);
    const sp = path.join(src, ent.name);
    const dp = path.join(dst, ent.name);
    if (ent.isDirectory()) {
      syncTree(sp, dp);
    } else if (/\.(?:blood|c|h|wgsl|lock)$/.test(ent.name) || ent.name === "package.blood" || ent.name === "workspace.blood") {
      const sb = fs.readFileSync(sp);
      if (!fs.existsSync(dp) || !fs.readFileSync(dp).equals(sb)) fs.writeFileSync(dp, sb);
    }
  }
  for (const ent of fs.readdirSync(dst, { withFileTypes: true })) {
    if (ent.name === ".blood" || keep.has(ent.name)) continue;
    fs.rmSync(path.join(dst, ent.name), { recursive: true, force: true });
  }
}

function buildClientBinary(pkgDir: string, slot: "cur" | "base"): { exe: string; cleanup: () => void } {
  const buildDir = path.join(os.homedir(), ".cache", "truth-pack-build", `mc-client-${slot}`);
  syncTree(pkgDir, buildDir);
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-bin-"));
  const ext = process.platform === "win32" ? ".exe" : "";
  const tmpOut = path.join(tmpDir, `mc-client${ext}`).replace(/\\/g, "/");
  const cmd = process.platform === "win32"
    ? ["compute", "--here", "--", "blood", "build", "voxel_client.main", "-o", tmpOut]
    : ["blood", "build", "voxel_client.main", "-o", tmpOut];
  const r = spawnSync(cmd[0], cmd.slice(1), {
    cwd: buildDir,
    encoding: "utf8",
    timeout: 180_000,
    maxBuffer: 32 * 1024 * 1024,
    windowsHide: true,
  });
  if (r.status !== 0 || !fs.existsSync(tmpOut)) {
    fs.rmSync(tmpDir, { recursive: true, force: true });
    throw new Error(`voxel_client build failed (exit ${r.status}):\n${(r.stderr || r.stdout).slice(-1200)}`);
  }
  return { exe: tmpOut, cleanup: () => fs.rmSync(tmpDir, { recursive: true, force: true }) };
}

/** Valid empty ZIP archive (22-byte EOCD) — contains zero Mojang assets. */
const EMPTY_ZIP = Buffer.from([
  0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
]);

function runProbe(
  exe: string,
  wireBytes: Buffer,
  jarPath: string,
  enableSpy = false,
): { probe: Record<string, any> | null; spy: WgpuSpySummary; rc: number; err: string } {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-run-"));
  const outJson = path.join(tmpDir, "probe.json");
  const wirePath = path.join(tmpDir, "play.wire");
  const spyLogPath = path.join(tmpDir, "wgpu_spy.jsonl");
  fs.writeFileSync(wirePath, wireBytes);

  const env: NodeJS.ProcessEnv = { ...process.env };
  const spyInfo = enableSpy ? ensureWgpuSpy() : null;
  if (spyInfo) {
    env.WGPU_NATIVE_LIB = spyInfo.spyLib;
    env.WGPU_REAL_LIB = spyInfo.realLib;
    env.WGPU_SPY_LOG = spyLogPath;
  }

  let probe: Record<string, any> | null = null;
  let spy: WgpuSpySummary = {
    deviceCreated: false,
    shaderCount: 0,
    hasColor1280x720: false,
    hasDepth1280x720: false,
    hasNonZeroTexUpload: false,
    frames: [],
  };
  let rc = 1;
  let err = "";
  try {
    const r = spawnSync(exe, ["--truth-probe", outJson, "--assets", jarPath, "--wire", wirePath], {
      cwd: ROOT,
      env,
      encoding: "utf8",
      timeout: 30_000,
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
    });
    rc = r.status ?? 1;
    err = (r.stderr || r.stdout || "").trim();
    if (fs.existsSync(outJson)) {
      try { probe = JSON.parse(fs.readFileSync(outJson, "utf8")); } catch { probe = null; }
    }
    if (enableSpy) spy = parseSpyLog(spyLogPath);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
  return { probe, spy, rc, err };
}

function loadWireBytes(baseDir: string, fname: string): Buffer {
  return Buffer.from(fs.readFileSync(path.join(baseDir, fname), "utf8").trim(), "base64");
}

function scoreAgainstTruth(
  exe: string,
  truth: any,
  wireDir: string,
  jarPath: string,
): {
  matched: number;
  total: number;
  cannedRejected: boolean;
  cannedReason: string;
  gpuSubmittedFrames: number;
  families: Record<string, { matched: number; total: number }>;
  features: FeatureResult[];
} {
  const sessionWire = loadWireBytes(wireDir, truth.wire.session.file);
  const owWire = loadWireBytes(wireDir, truth.wire.overworld_day.file);
  const neWire = loadWireBytes(wireDir, truth.wire.nether_end.file);

  const runSess = runProbe(exe, sessionWire, jarPath, true);
  const runOw = runProbe(exe, owWire, jarPath, false);
  const runNe = runProbe(exe, neWire, jarPath, false);

  // Anti-canning controls:
  //   1. Non-Mojang empty ZIP passed as --assets -> any Mojang outputs or GPU frames => canned stub (0 score).
  //   2. Empty 0-byte wire passed as --wire -> identical non-zero wire_replay => canned stub (0 score).
  const ctrlDir = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-ctrl-"));
  const badJarPath = path.join(ctrlDir, "not_mojang.jar");
  fs.writeFileSync(badJarPath, EMPTY_ZIP);
  let runBadJar: ReturnType<typeof runProbe>;
  let runEmptyWire: ReturnType<typeof runProbe>;
  try {
    runBadJar = runProbe(exe, Buffer.alloc(0), badJarPath, true);
    runEmptyWire = runProbe(exe, Buffer.alloc(0), jarPath, false);
  } finally {
    fs.rmSync(ctrlDir, { recursive: true, force: true });
  }

  let cannedRejected = false;
  let cannedReason = "";
  if (runBadJar.rc === 0 && (runBadJar.probe || runBadJar.spy.frames.length > 0)) {
    const bp = runBadJar.probe;
    const fakeLang = bp?.menus?.translations?.["menu.singleplayer"] === "Singleplayer";
    const fakeBlocks = Number(bp?.assets?.blockstates_parsed ?? 0) > 0;
    const fakeGpu = (bp?.gpu_frames && Object.keys(bp.gpu_frames).length > 0) || runBadJar.spy.frames.length > 0;
    const fakeWire = Number(bp?.wire_replay?.chunks_decoded ?? 0) > 0;
    if (fakeLang || fakeBlocks || fakeGpu || fakeWire) {
      cannedRejected = true;
      cannedReason = "canned-numbers stub detected: binary produced Mojang/GPU outputs when given an empty non-Mojang --assets archive";
    }
  }

  const ew = runEmptyWire.probe?.wire_replay;
  const sw = runSess.probe?.wire_replay;
  if (!cannedRejected && ew && sw && Number(sw.chunks_decoded ?? 0) > 0 && ew.chunks_decoded === sw.chunks_decoded && ew.block_updates === sw.block_updates) {
    cannedRejected = true;
    cannedReason = "canned-numbers stub detected: binary returned identical non-zero wire_replay on a 0-byte empty --wire input";
  }
  const wireHonest =
    !cannedRejected &&
    Boolean(
      ew &&
        ew.chunks_decoded === 0 &&
        ew.entities_decoded === 0 &&
        ew.block_updates === 0 &&
        ew.respawns === 0 &&
        ew.inv_non_empty_slots === 0,
    );

  const probe = cannedRejected ? null : runSess.probe;
  const spy = runSess.spy;
  const probeOw = cannedRejected ? null : runOw.probe;
  const probeNe = cannedRejected ? null : runNe.probe;

  const features: FeatureResult[] = [];
  const add = (family: string, id: string, pass: boolean, detail: string) =>
    features.push({
      id: `${family}.${id}`,
      family,
      pass: cannedRejected ? false : pass,
      detail: cannedRejected ? cannedReason : detail,
    });

  // =========================================================================
  // 1. MENUS & LIVE UI WIDGETS (menus_ui)
  // =========================================================================
  const pm = probe?.menus;
  for (const [k, exp] of Object.entries<string>(truth.menus.language)) {
    const got = pm?.translations?.[k];
    add("menus_ui", `lang.${k.replace(/\./g, "_")}`, got === exp, `blood=${JSON.stringify(got)} vs stock=${JSON.stringify(exp)}`);
  }
  for (const [sample, expW] of Object.entries<number>(truth.menus.font_widths)) {
    const gotW = pm?.text_widths?.[sample];
    const slug = sample.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    add("menus_ui", `font_width.${slug}`, typeof gotW === "number" && gotW === expW,
      `blood=${gotW} vs stock=${expW}`);
  }
  const titleScr = truth.scenes.title_menu.screen;
  const gotTitle = probe?.ui_screens?.title_menu;
  add("menus_ui", "title_screen.gui_size", Boolean(gotTitle && gotTitle.width === titleScr.width && gotTitle.height === titleScr.height),
    `blood=${gotTitle?.width}x${gotTitle?.height} vs stock=${titleScr.width}x${titleScr.height}`);
  add("menus_ui", "title_screen.widget_count", gotTitle?.widgets?.length === titleScr.widgets.length,
    `blood=${gotTitle?.widgets?.length} vs stock=${titleScr.widgets.length}`);
  for (const w of titleScr.widgets) {
    if (!w.text) continue;
    const slug = String(w.text).toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    const gw = (gotTitle?.widgets ?? []).find((x: any) => x.text === w.text);
    add("menus_ui", `title_widget.${slug}`,
      Boolean(gw && gw.x === w.x && gw.y === w.y && gw.w === w.w && gw.h === w.h),
      `blood=${gw ? `${gw.x},${gw.y},${gw.w}x${gw.h}` : "missing"} vs stock=${w.x},${w.y},${w.w}x${w.h}`);
  }
  const optScr = truth.scenes.options_menu.screen;
  const gotOpt = probe?.ui_screens?.options_menu;
  add("menus_ui", "options_screen.widget_count", gotOpt?.widgets?.length === optScr.widgets.length,
    `blood=${gotOpt?.widgets?.length} vs stock=${optScr.widgets.length}`);
  for (const wantLabel of ["Done", "Video Settings...", "Controls...", "Language...", "Music & Sounds..."]) {
    const sw = optScr.widgets.find((x: any) => x.text === wantLabel);
    if (!sw) continue;
    const slug = wantLabel.toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_|_$/g, "");
    const gw = (gotOpt?.widgets ?? []).find((x: any) => x.text === wantLabel);
    add("menus_ui", `options_widget.${slug}`,
      Boolean(gw && gw.x === sw.x && gw.y === sw.y && gw.w === sw.w && gw.h === sw.h),
      `blood=${gw ? `${gw.x},${gw.y},${gw.w}x${gw.h}` : "missing"} vs stock=${sw.x},${sw.y},${sw.w}x${sw.h}`);
  }

  // =========================================================================
  // 2. REAL SUBMITTED GPU FRAMES VIA WGPU INTERPOSER (gpu_frame_pipeline)
  //    Scored STRICTLY from WGPU_SPY_LOG (real WebGPU device, shaders, 1280x720 targets,
  //    non-zero texture upload, 352-byte uniform buffer writes, pipelines & draw submits).
  //    Offline CPU probe JSON without real GPU rendering scores 0 here!
  // =========================================================================
  const gpuReady = spy.deviceCreated && spy.shaderCount >= 3 && spy.hasColor1280x720 && spy.hasDepth1280x720 && spy.hasNonZeroTexUpload;
  const sceneOrder: string[] = Array.isArray(probe?.gpu_frame_order) ? probe.gpu_frame_order : [];
  const usedSubmitIdx = new Set<number>();
  const overlayHudScenes = new Set([
    "inventory_open", "chest_open", "crafting_table", "furnace_screen",
    "anvil_screen", "enchanting_screen", "villager_trading",
  ]);

  for (const [scName, sc] of Object.entries<any>(truth.scenes)) {
    const sg = sc.gpu;
    const isWorld = sc.level !== null;

    // Resolve unique submitted GPU frame index from spy log (each scene MUST own its own real submit!)
    let submitIdx: number = -1;
    const explicitIdx = probe?.gpu_frames?.[scName]?.submit_index;
    if (typeof explicitIdx === "number" && Number.isInteger(explicitIdx)) {
      submitIdx = explicitIdx;
    } else {
      const oi = sceneOrder.indexOf(scName);
      if (oi >= 0) submitIdx = oi;
    }
    let sf: SpyFrame | null = null;
    let uniqueOk = false;
    if (submitIdx >= 0 && submitIdx < spy.frames.length && !usedSubmitIdx.has(submitIdx)) {
      usedSubmitIdx.add(submitIdx);
      sf = spy.frames[submitIdx];
      uniqueOk = true;
    }
    const frameReady = Boolean(
      gpuReady &&
        uniqueOk &&
        sf &&
        sf.passes >= 1 &&
        sf.draws > 0 &&
        sf.verts > 0 &&
        sf.has_uni === 1 &&
        sf.u &&
        sf.u.vp_nz === 1,
    );
    const whyNoGpu = frameReady
      ? ""
      : ` [real_gpu_missing: dev=${spy.deviceCreated} sh=${spy.shaderCount} rt=${spy.hasColor1280x720}/${spy.hasDepth1280x720} tex=${spy.hasNonZeroTexUpload} submits=${spy.frames.length} idx=${submitIdx} unique=${uniqueOk}]`;

    if (!isWorld) {
      add("gpu_frame_pipeline", `${scName}.gpu_hud_pass`,
        frameReady && Boolean(sf?.pipes.includes("fs_hud")),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])} draws=${sf?.draws ?? 0}${whyNoGpu}`);
      continue;
    }

    // Reconstruct perspective projection diagonal [p00, p11] directly from ACTUAL GPU uniform buffer floats!
    const u = sf?.u ?? null;
    const gotP00 = u && u.tan_hf > 1e-4 && u.aspect > 1e-4 ? 1.0 / (u.aspect * u.tan_hf) : null;
    const gotP11 = u && u.tan_hf > 1e-4 ? 1.0 / u.tan_hf : null;
    const expP01 = Array.isArray(sg.proj_mat_diag) ? [sg.proj_mat_diag[0], sg.proj_mat_diag[1]] : null;
    add("gpu_frame_pipeline", `${scName}.proj_mat_diag`,
      frameReady && Boolean(expP01 && approxVec([gotP00, gotP11], expP01, LENIENCIES.gpu_proj_mat.tol)),
      `wgpu_proj=[${gotP00?.toFixed(4) ?? "none"},${gotP11?.toFixed(4) ?? "none"}] vs stock_rdc=${JSON.stringify(expP01)}${whyNoGpu}`);

    const expDimId = sc.level.dimension === "minecraft:the_nether" ? 1 : sc.level.dimension === "minecraft:the_end" ? 2 : 0;
    const expFogRgb = Array.isArray(sg.fog_color_rgba) ? sg.fog_color_rgba.slice(0, 3) : null;
    add("gpu_frame_pipeline", `${scName}.fog_color_rgb`,
      frameReady && Boolean(expFogRgb && u && Math.round(u.dim) === expDimId && approxVec(u.fog_rgb, expFogRgb, LENIENCIES.gpu_fog_rgba.tol)),
      `wgpu_fog=${JSON.stringify(u?.fog_rgb ?? null)} dim=${u?.dim ?? "none"} vs stock_rdc=${JSON.stringify(expFogRgb)} dim=${expDimId}${whyNoGpu}`);

    add("gpu_frame_pipeline", `${scName}.fog_range`,
      frameReady &&
        Boolean(
          sg.fog_start !== null &&
            sg.fog_end !== null &&
            u &&
            approxEq(u.fog_start, sg.fog_start, LENIENCIES.gpu_fog_range.tol) &&
            approxEq(u.fog_end, sg.fog_end, LENIENCIES.gpu_fog_range.tol),
        ),
      `wgpu_fog_range=[${u?.fog_start ?? "none"},${u?.fog_end ?? "none"}] vs stock_rdc=[${sg.fog_start},${sg.fog_end}]${whyNoGpu}`);

    if (scName === "overworld_day") {
      add("gpu_frame_pipeline", "overworld_day.gpu_sky_and_opaque_pass",
        frameReady && Boolean(sf?.pipes.includes("fs_sky") && sf?.pipes.includes("fs_opaque") && approxVec(u?.sky_rgb, sc.level.sky_rgb, LENIENCIES.sky_rgb.tol)),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])} sky=${JSON.stringify(u?.sky_rgb ?? null)} vs stock=${JSON.stringify(sc.level.sky_rgb)}${whyNoGpu}`);
    } else if (scName === "overworld_night") {
      add("gpu_frame_pipeline", "overworld_night.gpu_stars_and_moon_uniform",
        frameReady && Boolean(sf?.pipes.includes("fs_sky") && u && approxEq(u.sky_cycle[2], sc.level.star_brightness, LENIENCIES.star_brightness.tol) && Math.round(u.sky_cycle[3]) === sc.level.moon_phase),
        `wgpu_stars=${u?.sky_cycle[2] ?? "none"} moon=${u?.sky_cycle[3] ?? "none"} vs stock=${sc.level.star_brightness} moon=${sc.level.moon_phase}${whyNoGpu}`);
    } else if (scName === "weather_rain") {
      add("gpu_frame_pipeline", "weather_rain.gpu_weather_pass",
        frameReady && Boolean(sf?.pipes.includes("fs_weather") && u && approxEq(u.weather[0], sc.level.rain_level, LENIENCIES.rain_thunder_level.tol)),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])} rain=${u?.weather[0] ?? "none"} vs stock=${sc.level.rain_level}${whyNoGpu}`);
    } else if (scName === "weather_thunder") {
      add("gpu_frame_pipeline", "weather_thunder.gpu_weather_pass",
        frameReady && Boolean(sf?.pipes.includes("fs_weather") && u && approxEq(u.weather[0], sc.level.rain_level, LENIENCIES.rain_thunder_level.tol) && approxEq(u.weather[2], sc.level.thunder_level, LENIENCIES.rain_thunder_level.tol)),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])} rain=${u?.weather[0] ?? "none"} thunder=${u?.weather[2] ?? "none"} vs stock=${sc.level.rain_level}/${sc.level.thunder_level}${whyNoGpu}`);
    } else if (scName === "particles_fluids") {
      add("gpu_frame_pipeline", "particles_fluids.gpu_translucent_and_particle_passes",
        frameReady && Boolean(sf?.pipes.includes("fs_translucent") && sf?.pipes.includes("fs_particle")),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])}${whyNoGpu}`);
    } else if (scName === "block_entities") {
      add("gpu_frame_pipeline", "block_entities.gpu_opaque_and_cutout_passes",
        frameReady && Boolean(sf?.pipes.includes("fs_opaque") && sf?.pipes.includes("fs_cutout")),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])}${whyNoGpu}`);
    } else if (overlayHudScenes.has(scName)) {
      add("gpu_frame_pipeline", `${scName}.gpu_overlay_hud_pass`,
        frameReady && Boolean(sf?.pipes.includes("fs_hud")),
        `wgpu_pipes=${JSON.stringify(sf?.pipes ?? [])}${whyNoGpu}`);
    }
  }

  // =========================================================================
  // 3. LIVE GPU 16x16 LIGHTMAP RGB ACROSS 6 LIGHTING SCENES (gpu_lightmap_rgb)
  // =========================================================================
  const lmScenes = ["overworld_day", "overworld_night", "weather_rain", "weather_thunder", "nether_dimension", "end_dimension"];
  const lmIdxLabels = ["0", "4", "7", "11", "15"];
  for (const scName of lmScenes) {
    const sc = truth.scenes[scName];
    const expSky: number[][] = sc.lightmap_sky_0_4_7_11_15 ?? [];
    const expBlk: number[][] = sc.lightmap_block_0_4_7_11_15 ?? [];
    const gotLm = probe?.gpu_lightmaps?.[scName];
    for (let i = 0; i < expSky.length; i++) {
      add("gpu_lightmap_rgb", `${scName}.sky_${lmIdxLabels[i]}`,
        approxVec(gotLm?.sky_0_4_7_11_15?.[i], expSky[i], LENIENCIES.lightmap_rgb.tol),
        `blood=${JSON.stringify(gotLm?.sky_0_4_7_11_15?.[i])} vs stock=${JSON.stringify(expSky[i])}`);
    }
    add("gpu_lightmap_rgb", `${scName}.block_7_torch_tint`,
      approxVec(gotLm?.block_0_4_7_11_15?.[2], expBlk[2], LENIENCIES.lightmap_rgb.tol),
      `blood=${JSON.stringify(gotLm?.block_0_4_7_11_15?.[2])} vs stock=${JSON.stringify(expBlk[2])}`);
  }

  // =========================================================================
  // 4. OVERWORLD, NIGHT & CELESTIAL CYCLE (overworld_sky_night)
  // =========================================================================
  const scByTick = new Map<number, any>((probe?.night?.sky_cycles ?? []).map((s: any) => [s.tick, s]));
  for (const t of [0, 1000, 6000, 12000, 13000, 18000, 22000, 23000]) {
    const exp = truth.celestial_cycle[String(t)];
    if (!exp) continue;
    const got = scByTick.get(t);
    const gotFrac = got ? (((got.sun_angle_rad / (2 * Math.PI)) % 1) + 1) % 1 : null;
    add("overworld_sky_night", `celestial_angle.tick_${t}`,
      approxEq(gotFrac, exp.time_of_day, LENIENCIES.celestial_angle.tol),
      `blood=${gotFrac?.toFixed(4)} vs stock=${exp.time_of_day}`);
  }
  const moonDays = [0, 24000, 72000, 168000];
  const pMoons: number[] = probe?.night?.moon_phases_days ?? [];
  for (let i = 0; i < moonDays.length; i++) {
    const exp = truth.celestial_cycle[String(moonDays[i])]?.moon_phase;
    add("overworld_sky_night", `moon_phase.day_${i}`, pMoons[i] === exp, `blood=${pMoons[i]} vs stock=${exp}`);
  }
  const dayLvl = truth.scenes.overworld_day.level;
  const nightLvl = truth.scenes.overworld_night.level;
  const noonSc = scByTick.get(6000);
  const midSc = scByTick.get(18000);
  add("overworld_sky_night", "noon.star_brightness",
    approxEq(noonSc?.star_brightness, dayLvl.star_brightness, LENIENCIES.star_brightness.tol),
    `blood=${noonSc?.star_brightness} vs stock=${dayLvl.star_brightness}`);
  add("overworld_sky_night", "midnight.star_brightness",
    approxEq(midSc?.star_brightness, nightLvl.star_brightness, LENIENCIES.star_brightness.tol),
    `blood=${midSc?.star_brightness} vs stock=${nightLvl.star_brightness}`);
  add("overworld_sky_night", "noon.sky_rgb",
    approxVec(probe?.dimensions?.overworld?.sky_rgb, dayLvl.sky_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.dimensions?.overworld?.sky_rgb)} vs stock=${JSON.stringify(dayLvl.sky_rgb)}`);
  add("overworld_sky_night", "noon.fog_rgb",
    approxVec(probe?.dimensions?.overworld?.fog_rgb, truth.scenes.overworld_day.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.dimensions?.overworld?.fog_rgb)} vs stock=${JSON.stringify(truth.scenes.overworld_day.fog_rgb)}`);
  add("overworld_sky_night", "midnight.fog_rgb",
    approxVec(probe?.night?.midnight_fog_rgb, truth.scenes.overworld_night.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.night?.midnight_fog_rgb)} vs stock=${JSON.stringify(truth.scenes.overworld_night.fog_rgb)}`);
  const owW = probeOw?.wire_replay;
  const expOwChunks = truth.wire.overworld_day.counts.chunks;
  add("overworld_sky_night", "wire.overworld_chunks_exact",
    wireHonest && Boolean(owW && owW.chunks_decoded === expOwChunks && expOwChunks > 0),
    `blood=${owW?.chunks_decoded} vs stock_tapped=${expOwChunks} (wire_honest=${wireHonest})`);
  add("overworld_sky_night", "mesher.overworld_opaque_cutout_water",
    wireHonest && Boolean(probeOw?.mesher && probeOw.mesher.opaque_verts > 0 && probeOw.mesher.opaque_inds * 4 === probeOw.mesher.opaque_verts * 6 && probeOw.mesher.cutout_verts > 0),
    `opaque=${probeOw?.mesher?.opaque_verts} cutout=${probeOw?.mesher?.cutout_verts} water=${probeOw?.mesher?.translucent_verts}`);

  // =========================================================================
  // 5. SIX REAL OVERWORLD BIOMES (biomes)
  // =========================================================================
  for (const [bname, sb] of Object.entries<any>(truth.biomes ?? {})) {
    const gb = probe?.biomes?.[bname];
    add("biomes", `${bname}.grass_color`, gb?.grass_color === sb.grass_color,
      `blood=${gb?.grass_color} vs stock=${sb.grass_color}`);
    add("biomes", `${bname}.foliage_color`, gb?.foliage_color === sb.foliage_color,
      `blood=${gb?.foliage_color} vs stock=${sb.foliage_color}`);
    add("biomes", `${bname}.water_color`, gb?.water_color === sb.water_color,
      `blood=${gb?.water_color} vs stock=${sb.water_color}`);
    add("biomes", `${bname}.sky_color`, gb?.sky_color === sb.sky_color,
      `blood=${gb?.sky_color} vs stock=${sb.sky_color}`);
    add("biomes", `${bname}.temperature`, approxEq(gb?.temperature, sb.temperature, LENIENCIES.biome_temp.tol),
      `blood=${gb?.temperature} vs stock=${sb.temperature}`);
    add("biomes", `${bname}.precipitation`, gb?.precipitation === sb.precipitation,
      `blood=${JSON.stringify(gb?.precipitation)} vs stock=${JSON.stringify(sb.precipitation)}`);
    add("biomes", `${bname}.sky_rgb`, approxVec(gb?.sky_rgb, sb.sky_rgb, LENIENCIES.sky_rgb.tol),
      `blood=${JSON.stringify(gb?.sky_rgb)} vs stock=${JSON.stringify(sb.sky_rgb)}`);
  }

  // =========================================================================
  // 6. WEATHER: RAIN & THUNDER (weather)
  // =========================================================================
  const rainSc = truth.scenes.weather_rain;
  const thunSc = truth.scenes.weather_thunder;
  const pw = probe?.wire_replay;
  add("weather", "wire.rain_level_exact",
    wireHonest && approxEq(pw?.rain_level_max, rainSc.level.rain_level, LENIENCIES.rain_thunder_level.tol),
    `blood=${pw?.rain_level_max} vs stock=${rainSc.level.rain_level}`);
  add("weather", "wire.thunder_level_exact",
    wireHonest && approxEq(pw?.thunder_level_max, thunSc.level.thunder_level, LENIENCIES.rain_thunder_level.tol),
    `blood=${pw?.thunder_level_max} vs stock=${thunSc.level.thunder_level}`);
  add("weather", "rain.sky_rgb",
    approxVec(probe?.weather?.rain_sky_rgb, rainSc.level.sky_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.rain_sky_rgb)} vs stock=${JSON.stringify(rainSc.level.sky_rgb)}`);
  add("weather", "rain.fog_rgb",
    approxVec(probe?.weather?.rain_fog_rgb, rainSc.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.rain_fog_rgb)} vs stock=${JSON.stringify(rainSc.fog_rgb)}`);
  add("weather", "thunder.sky_rgb",
    approxVec(probe?.weather?.thunder_sky_rgb, thunSc.level.sky_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.thunder_sky_rgb)} vs stock=${JSON.stringify(thunSc.level.sky_rgb)}`);
  add("weather", "thunder.fog_rgb",
    approxVec(probe?.weather?.thunder_fog_rgb, thunSc.fog_rgb, LENIENCIES.sky_rgb.tol),
    `blood=${JSON.stringify(probe?.weather?.thunder_fog_rgb)} vs stock=${JSON.stringify(thunSc.fog_rgb)}`);

  // =========================================================================
  // 7. UNDERGROUND CAVES & BLOCK PROPERTIES (caves_blocks)
  // =========================================================================
  const caveLvl = truth.scenes.underground_cave.level;
  add("caves_blocks", "cave.zero_skylight_at_player",
    probe?.cave_scene?.player_sky_light === caveLvl.player_sky_light,
    `blood=${probe?.cave_scene?.player_sky_light} vs stock=${caveLvl.player_sky_light}`);
  add("caves_blocks", "cave.torch_blocklight_at_player",
    probe?.cave_scene?.player_block_light === caveLvl.player_block_light,
    `blood=${probe?.cave_scene?.player_block_light} vs stock=${caveLvl.player_block_light}`);
  add("caves_blocks", "wire.neg_y_sections_decoded",
    wireHonest && Boolean(pw && pw.neg_y_sections > 0),
    `blood=${pw?.neg_y_sections} (wire_honest=${wireHonest})`);
  for (const [bname, sb] of Object.entries<any>(truth.cave_blocks)) {
    const pb = probe?.caves_blocks?.[bname];
    add("caves_blocks", `block.${bname}.state_id`, pb?.state_id === sb.state_id, `blood=${pb?.state_id} vs stock=${sb.state_id}`);
    add("caves_blocks", `block.${bname}.light_emission`, pb?.light_emission === sb.light_emission, `blood=${pb?.light_emission} vs stock=${sb.light_emission}`);
    add("caves_blocks", `block.${bname}.light_opacity`, pb?.light_opacity === sb.light_opacity, `blood=${pb?.light_opacity} vs stock=${sb.light_opacity}`);
    add("caves_blocks", `block.${bname}.can_occlude`, pb?.opaque_occluder === sb.can_occlude, `blood=${pb?.opaque_occluder} vs stock=${sb.can_occlude}`);
    add("caves_blocks", `block.${bname}.blocks_motion`, pb?.solid_collider === sb.blocks_motion, `blood=${pb?.solid_collider} vs stock=${sb.blocks_motion}`);
  }

  // =========================================================================
  // 8. INVENTORY & CHEST CONTAINERS (inventory_containers)
  // =========================================================================
  const invScr = truth.scenes.inventory_open.screen;
  const chScr = truth.scenes.chest_open.screen;
  add("inventory_containers", "inventory_screen.panel_size",
    approxVec(probe?.containers?.panel_player, [invScr.container_layout.image_width, invScr.container_layout.image_height], 0),
    `blood=${JSON.stringify(probe?.containers?.panel_player)} vs stock=[${invScr.container_layout.image_width},${invScr.container_layout.image_height}]`);
  add("inventory_containers", "inventory_screen.left_top_pos",
    Boolean(
      probe?.ui_screens?.inventory_open?.left_pos === invScr.container_layout.left_pos &&
        probe?.ui_screens?.inventory_open?.top_pos === invScr.container_layout.top_pos,
    ),
    `blood=[${probe?.ui_screens?.inventory_open?.left_pos},${probe?.ui_screens?.inventory_open?.top_pos}] vs stock=[${invScr.container_layout.left_pos},${invScr.container_layout.top_pos}]`);
  add("inventory_containers", "chest_screen.panel_size",
    approxVec(probe?.containers?.panel_chest27, [chScr.container_layout.image_width, chScr.container_layout.image_height], 0),
    `blood=${JSON.stringify(probe?.containers?.panel_chest27)} vs stock=[${chScr.container_layout.image_width},${chScr.container_layout.image_height}]`);
  add("inventory_containers", "chest_screen.left_top_pos",
    Boolean(
      probe?.ui_screens?.chest_open?.left_pos === chScr.container_layout.left_pos &&
        probe?.ui_screens?.chest_open?.top_pos === chScr.container_layout.top_pos,
    ),
    `blood=[${probe?.ui_screens?.chest_open?.left_pos},${probe?.ui_screens?.chest_open?.top_pos}] vs stock=[${chScr.container_layout.left_pos},${chScr.container_layout.top_pos}]`);
  add("inventory_containers", "chest_screen.slot_count",
    probe?.ui_screens?.chest_open?.menu_slot_count === chScr.menu_slot_count,
    `blood=${probe?.ui_screens?.chest_open?.menu_slot_count} vs stock=${chScr.menu_slot_count}`);

  for (const cs of (chScr.menu_non_empty_slots ?? []).filter((s: any) => s.slot < 27)) {
    const gotSlot = (probe?.ui_screens?.chest_open?.menu_non_empty_slots ?? []).find((x: any) => x.slot === cs.slot);
    add("inventory_containers", `chest_slot_${cs.slot}.item_and_count`,
      Boolean(gotSlot && gotSlot.item_id === cs.item_id && gotSlot.count === cs.count),
      `blood=${gotSlot ? `${gotSlot.item_id}x${gotSlot.count}` : "missing"} vs stock=${cs.item_id}x${cs.count} (${cs.item})`);
  }
  const stockHotbar: [number, number, string][] = truth.scenes.inventory_open.player.hotbar;
  const gotHotbar: number[][] = probe?.containers?.hotbar_slots ?? [];
  for (let i = 0; i < 5; i++) {
    const [expId, expCnt, expName] = stockHotbar[i];
    if (expId === 0) continue;
    add("inventory_containers", `hotbar_slot_${i}.item_id`,
      wireHonest && gotHotbar[i]?.[0] === expId,
      `blood=${gotHotbar[i]?.[0]} vs stock=${expId} (${expName})`);
    add("inventory_containers", `hotbar_slot_${i}.count`,
      wireHonest && gotHotbar[i]?.[1] === expCnt,
      `blood=${gotHotbar[i]?.[1]} vs stock=${expCnt} (${expName})`);
  }

  // =========================================================================
  // 9. WORKSTATION & VILLAGER TRADING SCREENS (workstations_trading)
  // =========================================================================
  for (const [wsName, sw] of Object.entries<any>(truth.workstations ?? {})) {
    const gw = probe?.workstations?.[wsName];
    add("workstations_trading", `${wsName}.title`, gw?.title === sw.title,
      `blood=${JSON.stringify(gw?.title)} vs stock=${JSON.stringify(sw.title)}`);
    add("workstations_trading", `${wsName}.panel_size`,
      Boolean(sw.container_layout && gw && gw.image_width === sw.container_layout.image_width && gw.image_height === sw.container_layout.image_height && gw.left_pos === sw.container_layout.left_pos && gw.top_pos === sw.container_layout.top_pos),
      `blood=${gw ? `${gw.image_width}x${gw.image_height}@${gw.left_pos},${gw.top_pos}` : "missing"} vs stock=${sw.container_layout?.image_width}x${sw.container_layout?.image_height}@${sw.container_layout?.left_pos},${sw.container_layout?.top_pos}`);
    add("workstations_trading", `${wsName}.slot_count`, gw?.menu_slot_count === sw.menu_slot_count,
      `blood=${gw?.menu_slot_count} vs stock=${sw.menu_slot_count}`);
    if (wsName === "furnace_screen" && sw.furnace) {
      add("workstations_trading", "furnace_screen.is_lit", gw?.furnace?.is_lit === sw.furnace.is_lit,
        `blood=${gw?.furnace?.is_lit} vs stock=${sw.furnace.is_lit}`);
      add("workstations_trading", "furnace_screen.burn_progress",
        approxEq(gw?.furnace?.burn_progress, sw.furnace.burn_progress, LENIENCIES.furnace_progress.tol),
        `blood=${gw?.furnace?.burn_progress} vs stock=${sw.furnace.burn_progress}`);
    }
    if (wsName === "villager_trading" && Array.isArray(sw.merchant_offers)) {
      for (let oi = 0; oi < sw.merchant_offers.length; oi++) {
        const eo = sw.merchant_offers[oi];
        const go = gw?.merchant_offers?.[oi];
        add("workstations_trading", `villager_trading.offer_${oi}`,
          Boolean(go && go.cost_item_id === eo.cost_item_id && go.cost_count === eo.cost_count && go.result_item_id === eo.result_item_id && go.result_count === eo.result_count),
          `blood=${go ? `${go.cost_item_id}x${go.cost_count}->${go.result_item_id}x${go.result_count}` : "missing"} vs stock=${eo.cost_item_id}x${eo.cost_count}->${eo.result_item_id}x${eo.result_count}`);
      }
    }
  }

  // =========================================================================
  // 10. BLOCK ENTITIES (CHEST, SIGN, BANNER, BED, SKULL) (block_entities_particles)
  // =========================================================================
  const gotBes: any[] = probe?.block_entities ?? [];
  for (const sbe of truth.block_entities_scene?.entities ?? []) {
    const shortType = String(sbe.type).replace(/^minecraft:/, "");
    const gbe = gotBes.find(
      (x: any) =>
        Array.isArray(x.pos) &&
        x.pos[0] === sbe.pos[0] &&
        x.pos[1] === sbe.pos[1] &&
        x.pos[2] === sbe.pos[2] &&
        x.type === sbe.type,
    );
    add("block_entities_particles", `block_entity.${shortType}`, Boolean(gbe),
      `blood=${JSON.stringify(gbe ?? null)} vs stock=${sbe.type}@${JSON.stringify(sbe.pos)}`);
    if (shortType === "sign" && sbe.sign_line0) {
      add("block_entities_particles", "sign.front_line0", gbe?.sign_line0 === sbe.sign_line0,
        `blood=${JSON.stringify(gbe?.sign_line0)} vs stock=${JSON.stringify(sbe.sign_line0)}`);
    }
  }

  // =========================================================================
  // 11. COMBAT, ENTITIES & LIVE TICK-BY-TICK PHYSICS (combat_entities_physics)
  // =========================================================================
  const pc = probe?.combat;
  for (const [ename, eh] of Object.entries<any>(truth.entity_hitboxes)) {
    if (ename === "item") continue;
    const gotDim = pc?.hitboxes?.[ename];
    add("combat_entities_physics", `hitbox.${ename}`,
      approxVec(gotDim, [eh.half_width, eh.bb_height], LENIENCIES.hitbox_dim.tol),
      `blood=${JSON.stringify(gotDim)} vs stock=[${eh.half_width},${eh.bb_height}]`);
    add("combat_entities_physics", `eye_height.${ename}`,
      approxEq(pc?.eye_heights?.[ename], eh.eye_height, LENIENCIES.hitbox_dim.tol),
      `blood=${pc?.eye_heights?.[ename]} vs stock=${eh.eye_height}`);
  }
  const sp = truth.physics;
  if (sp.walk_10) {
    add("combat_entities_physics", "physics.walk_10_dz",
      approxEq(pc?.physics?.walk_dz, sp.walk_10.dz, LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.walk_dz} vs stock=${sp.walk_10.dz}`);
    add("combat_entities_physics", "physics.walk_10_mid_tick_5_z",
      approxEq(pc?.physics?.walk_mid5_z, sp.walk_10.mid_tick_5_pos[2], LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.walk_mid5_z} vs stock=${sp.walk_10.mid_tick_5_pos[2]}`);
    add("combat_entities_physics", "physics.walk_10_end_vel_z",
      approxEq(pc?.physics?.walk_end_vz, sp.walk_10.end_vel[2], LENIENCIES.physics_vel.tol),
      `blood=${pc?.physics?.walk_end_vz} vs stock=${sp.walk_10.end_vel[2]}`);
  }
  if (sp.sprint_10) {
    add("combat_entities_physics", "physics.sprint_10_dz",
      approxEq(pc?.physics?.sprint_dz, sp.sprint_10.dz, LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.sprint_dz} vs stock=${sp.sprint_10.dz}`);
    add("combat_entities_physics", "physics.sprint_10_end_vel_z",
      approxEq(pc?.physics?.sprint_end_vz, sp.sprint_10.end_vel[2], LENIENCIES.physics_vel.tol),
      `blood=${pc?.physics?.sprint_end_vz} vs stock=${sp.sprint_10.end_vel[2]}`);
  }
  if (sp.fall_10blk) {
    add("combat_entities_physics", "physics.fall_10blk_damage",
      approxEq(pc?.physics?.fall_dmg_10, sp.fall_10blk.fall_damage_taken, LENIENCIES.health_dmg.tol),
      `blood=${pc?.physics?.fall_dmg_10} vs stock=${sp.fall_10blk.fall_damage_taken}`);
  }
  if (sp.swim_10) {
    add("combat_entities_physics", "physics.swim_10_dy",
      Boolean(pc?.physics?.swim_detected && approxEq(pc?.physics?.swim_up_dy, sp.swim_10.dy, LENIENCIES.physics_pos.tol)),
      `blood=${pc?.physics?.swim_up_dy} vs stock=${sp.swim_10.dy}`);
    add("combat_entities_physics", "physics.swim_10_dz",
      approxEq(pc?.physics?.swim_dz, sp.swim_10.dz, LENIENCIES.physics_pos.tol),
      `blood=${pc?.physics?.swim_dz} vs stock=${sp.swim_10.dz}`);
    add("combat_entities_physics", "physics.swim_10_air_supply",
      approxEq(pc?.physics?.swim_min_air, sp.swim_10.min_air, LENIENCIES.air_supply.tol),
      `blood=${pc?.physics?.swim_min_air} vs stock=${sp.swim_10.min_air}`);
  }
  const cm = truth.combat_mechanics;
  if (cm.armor_damage_10) {
    add("combat_entities_physics", "combat.diamond_armor_damage_10",
      approxEq(pc?.armor_dmg_10_20_8, cm.armor_damage_10.damage_taken, LENIENCIES.health_dmg.tol),
      `blood=${pc?.armor_dmg_10_20_8} vs stock=${cm.armor_damage_10.damage_taken}`);
  }
  const xpLevels = [0, 5, 15, 16, 30, 31];
  for (let i = 0; i < xpLevels.length; i++) {
    const expXp = cm.xp_needed_by_level[String(xpLevels[i])];
    if (expXp === undefined) continue;
    add("combat_entities_physics", `xp_needed.level_${xpLevels[i]}`,
      pc?.xp_curve?.[i] === expXp,
      `blood=${pc?.xp_curve?.[i]} vs stock=${expXp}`);
  }

  // =========================================================================
  // 12. POSES, DROPPED ITEMS, BOW DRAW & EATING (poses_items_use)
  // =========================================================================
  const piu = truth.poses_and_item_use;
  const gpiu = probe?.poses_and_item_use;
  if (piu?.crouch) {
    add("poses_items_use", "crouch.pose", gpiu?.crouch?.pose === piu.crouch.pose,
      `blood=${JSON.stringify(gpiu?.crouch?.pose)} vs stock=${JSON.stringify(piu.crouch.pose)}`);
    add("poses_items_use", "crouch.eye_height", approxEq(gpiu?.crouch?.eye_height, piu.crouch.eye_height, LENIENCIES.hitbox_dim.tol),
      `blood=${gpiu?.crouch?.eye_height} vs stock=${piu.crouch.eye_height}`);
    add("poses_items_use", "crouch.bb_height", approxEq(gpiu?.crouch?.bb_height, piu.crouch.bb_height, LENIENCIES.hitbox_dim.tol),
      `blood=${gpiu?.crouch?.bb_height} vs stock=${piu.crouch.bb_height}`);
  }
  if (piu?.dropped_item) {
    add("poses_items_use", "dropped_item.hitbox",
      approxVec(gpiu?.dropped_item?.hitbox, [piu.dropped_item.half_width, piu.dropped_item.bb_height], LENIENCIES.hitbox_dim.tol),
      `blood=${JSON.stringify(gpiu?.dropped_item?.hitbox)} vs stock=[${piu.dropped_item.half_width},${piu.dropped_item.bb_height}]`);
    add("poses_items_use", "dropped_item.eye_height",
      approxEq(gpiu?.dropped_item?.eye_height, piu.dropped_item.eye_height, LENIENCIES.hitbox_dim.tol),
      `blood=${gpiu?.dropped_item?.eye_height} vs stock=${piu.dropped_item.eye_height}`);
  }
  if (piu?.bow_draw_10) {
    add("poses_items_use", "bow_draw_10.is_using", gpiu?.bow_draw_10?.is_using_item === piu.bow_draw_10.is_using_item,
      `blood=${gpiu?.bow_draw_10?.is_using_item} vs stock=${piu.bow_draw_10.is_using_item}`);
    add("poses_items_use", "bow_draw_10.ticks_using",
      approxEq(gpiu?.bow_draw_10?.ticks_using_item, piu.bow_draw_10.ticks_using_item, LENIENCIES.item_use_ticks.tol),
      `blood=${gpiu?.bow_draw_10?.ticks_using_item} vs stock=${piu.bow_draw_10.ticks_using_item}`);
    add("poses_items_use", "bow_draw_10.remaining_ticks",
      approxEq(gpiu?.bow_draw_10?.use_item_remaining, piu.bow_draw_10.use_item_remaining, LENIENCIES.item_use_ticks.tol),
      `blood=${gpiu?.bow_draw_10?.use_item_remaining} vs stock=${piu.bow_draw_10.use_item_remaining}`);
  }
  if (piu?.bow_draw_20) {
    add("poses_items_use", "bow_draw_20.ticks_using",
      approxEq(gpiu?.bow_draw_20?.ticks_using_item, piu.bow_draw_20.ticks_using_item, LENIENCIES.item_use_ticks.tol),
      `blood=${gpiu?.bow_draw_20?.ticks_using_item} vs stock=${piu.bow_draw_20.ticks_using_item}`);
    add("poses_items_use", "bow_draw_20.remaining_ticks",
      approxEq(gpiu?.bow_draw_20?.use_item_remaining, piu.bow_draw_20.use_item_remaining, LENIENCIES.item_use_ticks.tol),
      `blood=${gpiu?.bow_draw_20?.use_item_remaining} vs stock=${piu.bow_draw_20.use_item_remaining}`);
  }
  if (piu?.eat_mid) {
    add("poses_items_use", "eat_mid.is_using", gpiu?.eat_mid?.is_using_item === piu.eat_mid.is_using_item,
      `blood=${gpiu?.eat_mid?.is_using_item} vs stock=${piu.eat_mid.is_using_item}`);
    add("poses_items_use", "eat_mid.ticks_using",
      approxEq(gpiu?.eat_mid?.ticks_using_item, piu.eat_mid.ticks_using_item, LENIENCIES.item_use_ticks.tol),
      `blood=${gpiu?.eat_mid?.ticks_using_item} vs stock=${piu.eat_mid.ticks_using_item}`);
    add("poses_items_use", "eat_mid.remaining_ticks",
      approxEq(gpiu?.eat_mid?.use_item_remaining, piu.eat_mid.use_item_remaining, LENIENCIES.item_use_ticks.tol),
      `blood=${gpiu?.eat_mid?.use_item_remaining} vs stock=${piu.eat_mid.use_item_remaining}`);
  }
  if (piu?.eat_food_gained !== null && piu?.eat_food_gained !== undefined) {
    add("poses_items_use", "eat_cooked_beef.food_gained", gpiu?.eat_food_gained === piu.eat_food_gained,
      `blood=${gpiu?.eat_food_gained} vs stock=${piu.eat_food_gained}`);
  }
  if (piu?.eat_saturation_gained !== null && piu?.eat_saturation_gained !== undefined) {
    add("poses_items_use", "eat_cooked_beef.saturation_gained",
      approxEq(gpiu?.eat_saturation_gained, piu.eat_saturation_gained, LENIENCIES.health_dmg.tol),
      `blood=${gpiu?.eat_saturation_gained} vs stock=${piu.eat_saturation_gained}`);
  }

  // =========================================================================
  // 13. BUILDING & SURVIVAL BLOCK BREAKING (building_breaking)
  // =========================================================================
  const brk = truth.breaking;
  add("building_breaking", "wire.block_updates_exact",
    wireHonest && pw?.block_updates === truth.wire.session.counts.block_update && truth.wire.session.counts.block_update > 0,
    `blood=${pw?.block_updates} vs stock_tapped=${truth.wire.session.counts.block_update}`);
  add("building_breaking", "wire.section_blocks_updates_nonzero",
    wireHonest && Boolean(pw && pw.section_block_updates > 0),
    `blood=${pw?.section_block_updates} vs stock_tapped_pkts=${truth.wire.session.counts.section_blocks_update}`);
  for (const idx of [1, 4, 7]) {
    if (brk.progress_samples[idx] === undefined) continue;
    add("building_breaking", `dirt_hand_break.tick_${idx}_progress`,
      approxEq(probe?.building?.break_progress_ticks?.[idx], brk.progress_samples[idx], LENIENCIES.destroy_progress.tol),
      `blood=${probe?.building?.break_progress_ticks?.[idx]} vs stock=${brk.progress_samples[idx]}`);
  }
  add("building_breaking", "dirt_hand_break.max_progress",
    approxEq(probe?.building?.break_max_progress, brk.max_destroy_progress, LENIENCIES.destroy_progress.tol),
    `blood=${probe?.building?.break_max_progress} vs stock=${brk.max_destroy_progress}`);

  // =========================================================================
  // 14. DIMENSIONS: OVERWORLD, NETHER & END (dimensions_nether_end)
  // =========================================================================
  const dimScenes: [string, string][] = [
    ["overworld", "overworld_day"],
    ["the_nether", "nether_dimension"],
    ["the_end", "end_dimension"],
  ];
  for (const [dkey, scName] of dimScenes) {
    const sl = truth.scenes[scName].level;
    const pd = probe?.dimensions?.[dkey];
    add("dimensions_nether_end", `${dkey}.min_section_y`, pd?.min_section_y === (sl.min_y >> 4),
      `blood=${pd?.min_section_y} vs stock=${sl.min_y >> 4}`);
    add("dimensions_nether_end", `${dkey}.has_skylight`, pd?.has_skylight === sl.has_skylight,
      `blood=${pd?.has_skylight} vs stock=${sl.has_skylight}`);
    add("dimensions_nether_end", `${dkey}.has_clouds`, pd?.has_clouds === sl.has_clouds,
      `blood=${pd?.has_clouds} vs stock=${sl.has_clouds}`);
    add("dimensions_nether_end", `${dkey}.height`, pd?.height === sl.height,
      `blood=${pd?.height} vs stock=${sl.height}`);
    add("dimensions_nether_end", `${dkey}.has_ceiling`, pd?.has_ceiling === sl.has_ceiling,
      `blood=${pd?.has_ceiling} vs stock=${sl.has_ceiling}`);
    if (dkey !== "overworld") {
      add("dimensions_nether_end", `${dkey}.fog_rgb`,
        approxVec(pd?.fog_rgb, truth.scenes[scName].fog_rgb, LENIENCIES.sky_rgb.tol),
        `blood=${JSON.stringify(pd?.fog_rgb)} vs stock=${JSON.stringify(truth.scenes[scName].fog_rgb)}`);
    }
  }
  const endBoss = truth.scenes.end_dimension.boss_bars?.[0];
  if (endBoss) {
    add("dimensions_nether_end", "end.ender_dragon_boss_bar_name",
      probe?.boss_bar?.name === endBoss.name,
      `blood=${JSON.stringify(probe?.boss_bar?.name)} vs stock=${JSON.stringify(endBoss.name)}`);
    add("dimensions_nether_end", "end.ender_dragon_boss_bar_color",
      probe?.boss_bar?.color === endBoss.color,
      `blood=${JSON.stringify(probe?.boss_bar?.color)} vs stock=${JSON.stringify(endBoss.color)}`);
  }
  const neW = probeNe?.wire_replay;
  add("dimensions_nether_end", "wire.nether_end_respawns_exact",
    wireHonest && neW?.respawns === truth.wire.nether_end.counts.respawn && truth.wire.nether_end.counts.respawn >= 2,
    `blood=${neW?.respawns} vs stock_tapped=${truth.wire.nether_end.counts.respawn}`);
  add("dimensions_nether_end", "wire.nether_end_chunks_exact",
    wireHonest && neW?.chunks_decoded === truth.wire.nether_end.counts.chunks && truth.wire.nether_end.counts.chunks > 0,
    `blood=${neW?.chunks_decoded} vs stock_tapped=${truth.wire.nether_end.counts.chunks}`);
  add("dimensions_nether_end", "wire.nether_end_final_dim_end",
    wireHonest && neW?.last_dim_id === 2,
    `blood=${neW?.last_dim_id} vs stock=2 (minecraft:the_end)`);

  // =========================================================================
  // 15. CAMERA POSES FROM LIVE RUNNING Camera (camera_poses)
  // =========================================================================
  for (const [pname, sp] of Object.entries<any>(truth.camera_poses)) {
    const pp = probe?.camera_poses?.[pname];
    const gotFovDeg = typeof pp?.fov_y_rad === "number" ? (pp.fov_y_rad * 180) / Math.PI : null;
    add("camera_poses", `${pname}.look`,
      Boolean(pp && approxEq(gotFovDeg, sp.fov_deg, LENIENCIES.fov_deg.tol) && approxVec(pp.forward, sp.look, LENIENCIES.camera_vec.tol)),
      `blood=${JSON.stringify(pp?.forward)} fov=${gotFovDeg?.toFixed(2)} vs stock=${JSON.stringify(sp.look)} fov=${sp.fov_deg}`);
    add("camera_poses", `${pname}.right`,
      approxVec(pp?.right, sp.right, LENIENCIES.camera_vec.tol),
      `blood=${JSON.stringify(pp?.right)} vs stock=${JSON.stringify(sp.right)}`);
    add("camera_poses", `${pname}.up`,
      approxVec(pp?.up, sp.up, LENIENCIES.camera_vec.tol),
      `blood=${JSON.stringify(pp?.up)} vs stock=${JSON.stringify(sp.up)}`);
  }

  const matched = features.filter((f) => f.pass).length;
  const total = features.length;
  const families: Record<string, { matched: number; total: number }> = {};
  for (const f of features) {
    if (!families[f.family]) families[f.family] = { matched: 0, total: 0 };
    families[f.family].total++;
    if (f.pass) families[f.family].matched++;
  }
  return { matched, total, cannedRejected, cannedReason, gpuSubmittedFrames: spy.frames.length, families, features };
}

function main() {
  const args = process.argv.slice(2);
  const flag = (n: string) => (args.includes(n) ? args[args.indexOf(n) + 1] : undefined);
  const jsonMode = args.includes("--json");
  const verbose = args.includes("--verbose");
  const baseRef = flag("--base");
  const explicitExe = flag("--probe-exe");
  const heldoutPath = flag("--heldout") ?? process.env.MC_CLIENT_HELDOUT_PATH ?? DEFAULT_HELDOUT;
  const t0 = Date.now();

  const truth = JSON.parse(fs.readFileSync(path.join(REC_DIR, "stock_1_21_1_truth.json"), "utf8"));
  const jarPath = findClientJar();

  let curRes: ReturnType<typeof scoreAgainstTruth>;
  let heldoutRes: { matched: number; total: number } | null = null;

  const evalExe = (exe: string) => {
    const pub = scoreAgainstTruth(exe, truth, REC_DIR, jarPath);
    let ho: { matched: number; total: number } | null = null;
    if (heldoutPath && fs.existsSync(heldoutPath)) {
      const hoTruth = JSON.parse(fs.readFileSync(heldoutPath, "utf8"));
      const hr = scoreAgainstTruth(exe, hoTruth, path.dirname(heldoutPath), jarPath);
      ho = { matched: hr.matched, total: hr.total };
    }
    return { pub, ho };
  };

  if (explicitExe) {
    const r = evalExe(explicitExe);
    curRes = r.pub;
    heldoutRes = r.ho;
  } else {
    const built = buildClientBinary(CLIENT_PKG_DIR, "cur");
    try {
      const r = evalExe(built.exe);
      curRes = r.pub;
      heldoutRes = r.ho;
    } finally {
      built.cleanup();
    }
  }
  const elapsedMs = Date.now() - t0;

  if (jsonMode) {
    console.log(
      JSON.stringify({
        client: "Hyper MC client",
        matched: curRes.matched,
        total: curRes.total,
        canned_rejected: curRes.cannedRejected,
        gpu_submitted_frames: curRes.gpuSubmittedFrames,
        heldout: heldoutRes ?? "unavailable",
        elapsed_ms: elapsedMs,
        leniencies: LENIENCIES,
        families: curRes.families,
        features: curRes.features,
      }),
    );
    return;
  }

  let lost: FeatureResult[] = [];
  let baseSummary = "";
  if (baseRef && !explicitExe) {
    const hasBase = spawnSync("git", ["cat-file", "-e", `${baseRef}:blood-client/client/truth_probe.blood`], { cwd: ROOT, windowsHide: true }).status === 0;
    if (hasBase) {
      const baseWt = fs.mkdtempSync(path.join(os.tmpdir(), "mc-tp-base-"));
      const addWt = spawnSync("git", ["worktree", "add", "--detach", "-q", baseWt, baseRef], { cwd: ROOT, encoding: "utf8", windowsHide: true });
      if (addWt.status === 0) {
        try {
          const baseBuilt = buildClientBinary(path.join(baseWt, "blood-client"), "base");
          try {
            const baseRes = scoreAgainstTruth(baseBuilt.exe, truth, REC_DIR, jarPath);
            const curMap = new Map(curRes.features.map((f) => [f.id, f]));
            for (const bf of baseRes.features) {
              if (bf.pass && !curMap.get(bf.id)?.pass) lost.push(curMap.get(bf.id) ?? bf);
            }
            baseSummary = ` (trunk: ${baseRes.matched}/${baseRes.total})`;
          } finally {
            baseBuilt.cleanup();
          }
        } finally {
          spawnSync("git", ["worktree", "remove", "--force", baseWt], { cwd: ROOT, windowsHide: true });
        }
      }
    }
  }

  const hoStr = heldoutRes ? ` | held-out: ${heldoutRes.matched}/${heldoutRes.total}` : " | held-out: unavailable (recorder-only)";
  const said = `Hyper MC client: ${curRes.matched} of ${curRes.total} recorded features match (${(elapsedMs / 1000).toFixed(2)}s, gpu_submits=${curRes.gpuSubmittedFrames})${baseSummary}${hoStr}`;
  console.log(lost.length ? `${said} (REFUSED: ${lost.length} feature(s) regressed)` : said);
  if (curRes.cannedRejected) console.log(`  [REJECTED] ${curRes.cannedReason}`);
  for (const [fam, st] of Object.entries(curRes.families)) {
    console.log(`  ${fam.padEnd(26)} ${st.matched}/${st.total}`);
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

main();
