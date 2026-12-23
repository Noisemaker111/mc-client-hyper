/* Thin C11 wgpu-native shim for MC Hyper's pure-Blood 3D Minecraft 1.21.1 client (Phase 8).
 * Dynamically loads libwgpu_native.so / wgpu_native.dll and renders 6 authentic passes:
 *   0. 2048x2048 directional PCF sun shadow map (opaque + alpha-cutout leaves/mobs/villagers)
 *   1. Vanilla Overworld daytime sky dome + horizon gradient + real Mojang sun.png
 *   2. Opaque chunk geometry (PCF sun shadows + warm torch/lava glow + AO + Vanilla horizon fog)
 *   3. Cutout geometry (alpha-tested Fancy leaves, short grass, ferns, flowers, torches, glass, mobs)
 *   4. Translucent geometry (alpha-blended water, ice, stained glass, 3D Vanilla Fancy clouds, cracks)
 *   4.5 Depth-cleared first-person held block/tool viewmodel
 *   5. Real Mojang 2D HUD sprites (hotbar, crosshair, hearts, armor, hunger, air, XP, live chat) */
#define WGPU_SKIP_DECLARATIONS
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <webgpu/webgpu.h>
#include <webgpu/wgpu.h>

#ifdef _WIN32
#include <windows.h>
typedef HMODULE DynLib;
static DynLib dyn_open(const char *p) { return LoadLibraryA(p); }
static void *dyn_sym(DynLib l, const char *s) { return (void *)GetProcAddress(l, s); }
#else
#include <dlfcn.h>
typedef void *DynLib;
static DynLib dyn_open(const char *p) { return dlopen(p, RTLD_NOW | RTLD_LOCAL); }
static void *dyn_sym(DynLib l, const char *s) { return dlsym(l, s); }
#endif

typedef WGPUBool (*ProcDevicePoll)(WGPUDevice, WGPUBool, WGPUSubmissionIndex const *);

#define MAX_MESH_SLOTS 4096u
#define CHUNK_ARENA_SLOT_LIMIT 4080u
#define VIEWMODEL_GPU_SLOT 4088u
#define SHADOW_MAP_SIZE 2048u
#define UNIFORM_BYTES 336u
#define MAX_ARENA_PAGES 32u
#define VBO_PAGE_BYTES (((8u * 1024u * 1024u) / 24u) * 24u)
#define IBO_PAGE_BYTES (2u * 1024u * 1024u)

#define WGPU_PROCS(X) \
    X(CreateInstance, wgpuCreateInstance) \
    X(InstanceRequestAdapter, wgpuInstanceRequestAdapter) \
    X(InstanceCreateSurface, wgpuInstanceCreateSurface) \
    X(InstanceRelease, wgpuInstanceRelease) \
    X(AdapterGetInfo, wgpuAdapterGetInfo) \
    X(AdapterInfoFreeMembers, wgpuAdapterInfoFreeMembers) \
    X(AdapterRequestDevice, wgpuAdapterRequestDevice) \
    X(AdapterRelease, wgpuAdapterRelease) \
    X(DeviceGetQueue, wgpuDeviceGetQueue) \
    X(DeviceCreateShaderModule, wgpuDeviceCreateShaderModule) \
    X(DeviceCreateBindGroupLayout, wgpuDeviceCreateBindGroupLayout) \
    X(DeviceCreatePipelineLayout, wgpuDeviceCreatePipelineLayout) \
    X(DeviceCreateRenderPipeline, wgpuDeviceCreateRenderPipeline) \
    X(DeviceCreateBuffer, wgpuDeviceCreateBuffer) \
    X(DeviceCreateTexture, wgpuDeviceCreateTexture) \
    X(DeviceCreateSampler, wgpuDeviceCreateSampler) \
    X(DeviceCreateBindGroup, wgpuDeviceCreateBindGroup) \
    X(DeviceCreateCommandEncoder, wgpuDeviceCreateCommandEncoder) \
    X(DeviceRelease, wgpuDeviceRelease) \
    X(QueueWriteBuffer, wgpuQueueWriteBuffer) \
    X(QueueWriteTexture, wgpuQueueWriteTexture) \
    X(QueueSubmit, wgpuQueueSubmit) \
    X(QueueRelease, wgpuQueueRelease) \
    X(TextureCreateView, wgpuTextureCreateView) \
    X(TextureRelease, wgpuTextureRelease) \
    X(TextureViewRelease, wgpuTextureViewRelease) \
    X(BufferMapAsync, wgpuBufferMapAsync) \
    X(BufferGetConstMappedRange, wgpuBufferGetConstMappedRange) \
    X(BufferUnmap, wgpuBufferUnmap) \
    X(BufferRelease, wgpuBufferRelease) \
    X(SamplerRelease, wgpuSamplerRelease) \
    X(ShaderModuleRelease, wgpuShaderModuleRelease) \
    X(BindGroupLayoutRelease, wgpuBindGroupLayoutRelease) \
    X(PipelineLayoutRelease, wgpuPipelineLayoutRelease) \
    X(BindGroupRelease, wgpuBindGroupRelease) \
    X(RenderPipelineRelease, wgpuRenderPipelineRelease) \
    X(CommandEncoderBeginRenderPass, wgpuCommandEncoderBeginRenderPass) \
    X(CommandEncoderCopyTextureToBuffer, wgpuCommandEncoderCopyTextureToBuffer) \
    X(CommandEncoderFinish, wgpuCommandEncoderFinish) \
    X(CommandEncoderRelease, wgpuCommandEncoderRelease) \
    X(CommandBufferRelease, wgpuCommandBufferRelease) \
    X(RenderPassEncoderSetPipeline, wgpuRenderPassEncoderSetPipeline) \
    X(RenderPassEncoderSetBindGroup, wgpuRenderPassEncoderSetBindGroup) \
    X(RenderPassEncoderSetVertexBuffer, wgpuRenderPassEncoderSetVertexBuffer) \
    X(RenderPassEncoderSetIndexBuffer, wgpuRenderPassEncoderSetIndexBuffer) \
    X(RenderPassEncoderDraw, wgpuRenderPassEncoderDraw) \
    X(RenderPassEncoderDrawIndexed, wgpuRenderPassEncoderDrawIndexed) \
    X(RenderPassEncoderEnd, wgpuRenderPassEncoderEnd) \
    X(RenderPassEncoderRelease, wgpuRenderPassEncoderRelease) \
    X(SurfaceConfigure, wgpuSurfaceConfigure) \
    X(SurfaceGetCurrentTexture, wgpuSurfaceGetCurrentTexture) \
    X(SurfacePresent, wgpuSurfacePresent) \
    X(SurfaceRelease, wgpuSurfaceRelease)

typedef struct {
    DynLib lib;
#define DECL_PROC(T, fn) WGPUProc##T fn;
    WGPU_PROCS(DECL_PROC)
#undef DECL_PROC
    ProcDevicePoll wgpuDevicePoll;
} WgpuApi;

static WgpuApi g_api;

static int load_wgpu_api(void) {
    if (g_api.lib) return 0;
    const char *env_path = getenv("WGPU_NATIVE_LIB");
    char home_buf[512];
    const char *home_path = NULL;
#ifdef _WIN32
    const char *home = getenv("USERPROFILE");
    const char *suffix = "\\.cache\\wgpu-native-win\\lib\\wgpu_native.dll";
#else
    const char *home = getenv("HOME");
    const char *suffix = "/.cache/wgpu-native/lib/libwgpu_native.so";
#endif
    if (home && home[0]) {
        size_t hl = strlen(home);
        size_t sl = strlen(suffix);
        if (hl + sl + 1 < sizeof(home_buf)) {
            memcpy(home_buf, home, hl);
            memcpy(home_buf + hl, suffix, sl + 1);
            home_path = home_buf;
        }
    }
    const char *candidates[] = {
        env_path,
#ifdef _WIN32
        "wgpu_native.dll",
        home_path,
#else
        home_path,
        "./libwgpu_native.so",
        "libwgpu_native.so",
#endif
        NULL
    };
    for (int i = 0; i < (int)(sizeof(candidates) / sizeof(candidates[0])); i++) {
        if (!candidates[i] || !candidates[i][0]) continue;
        g_api.lib = dyn_open(candidates[i]);
        if (g_api.lib) break;
    }
    if (!g_api.lib) return -10;
#define LOAD_PROC(T, fn) \
    g_api.fn = (WGPUProc##T)dyn_sym(g_api.lib, #fn); \
    if (!g_api.fn) return -11;
    WGPU_PROCS(LOAD_PROC)
#undef LOAD_PROC
    g_api.wgpuDevicePoll = (ProcDevicePoll)dyn_sym(g_api.lib, "wgpuDevicePoll");
    if (!g_api.wgpuDevicePoll) return -12;
    return 0;
}

/* Fullscreen multi-dimension sky dome (Overworld dynamic 24k-tick day/sunset/night + real Mojang sun.png + moon_phases.png + starfield, Nether crimson cavern haze, The End tiled end_sky.png). */
static const char *SKY_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
    "  light_vp: mat4x4<f32>,\n"
    "  shadow_params: vec4<f32>,\n"
    "  fog_color: vec4<f32>,\n"
    "  sky_zenith: vec4<f32>,\n"
    "  ambient_tint: vec4<f32>,\n"
    "  sky_cycle: vec4<f32>,\n"
    "  sun_tint: vec4<f32>,\n"
    "  held_light: vec4<f32>,\n"
    "  weather_params: vec4<f32>,\n"
    "};\n"
    "@group(0) @binding(0) var<uniform> u: Uniforms;\n"
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "struct SOut { @builtin(position) clip: vec4<f32>, @location(0) ndc: vec2<f32>, };\n"
    "@vertex fn vs_sky(@builtin(vertex_index) vid: u32) -> SOut {\n"
    "  var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));\n"
    "  var o: SOut;\n"
    "  o.clip = vec4<f32>(p[vid], 0.999999, 1.0);\n"
    "  o.ndc = p[vid];\n"
    "  return o;\n"
    "}\n"
    "fn star_hash(cell: vec3<f32>) -> f32 {\n"
    "  let h = fract(sin(dot(cell, vec3<f32>(127.1, 311.7, 74.7))) * 43758.5453);\n"
    "  return h;\n"
    "}\n"
    "@fragment fn fs_sky(f: SOut) -> @location(0) vec4<f32> {\n"
    "  let tan_hf = u.cam_fwd.w;\n"
    "  let aspect = u.cam_right.w;\n"
    "  let ray = normalize(u.cam_fwd.xyz + f.ndc.x * aspect * tan_hf * u.cam_right.xyz + f.ndc.y * tan_hf * u.cam_up.xyz);\n"
    "  let dim_mode = u.fog_color.w;\n"
    "  let rain = clamp(u.weather_params.x, 0.0, 1.0);\n"
    "  let ah = max(u.atlas_info.y * 16.0, 1024.0);\n"
    "  let sdir = normalize(u.sun_dir.xyz);\n"
    "  let up_ref = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(sdir.y) < 0.95);\n"
    "  let sun_u = normalize(cross(up_ref, sdir));\n"
    "  let sun_v = cross(sdir, sun_u);\n"
    "  let sd = dot(ray, sdir);\n"
    "  let sun_half = 0.145;\n"
    "  let su = (dot(ray, sun_u) / max(sd, 0.001)) / sun_half;\n"
    "  let sv = (dot(ray, sun_v) / max(sd, 0.001)) / sun_half;\n"
    "  let sun_uv = vec2<f32>((256.0 + clamp(su * 0.5 + 0.5, 0.0, 1.0) * 32.0) / 1024.0,\n"
    "                         (512.0 + clamp(0.5 - sv * 0.5, 0.0, 1.0) * 32.0) / ah);\n"
    "  let sun_tex = textureSample(atlas_tex, atlas_samp, sun_uv);\n"
    "  let mdir = -sdir;\n"
    "  let md = dot(ray, mdir);\n"
    "  let moon_half = 0.165;\n"
    "  let mu = (dot(ray, -sun_u) / max(md, 0.001)) / moon_half;\n"
    "  let mv = (dot(ray, sun_v) / max(md, 0.001)) / moon_half;\n"
    "  let mphase = u32(clamp(u.sky_cycle.w, 0.0, 7.0));\n"
    "  let mcol = f32(mphase & 3u);\n"
    "  let mrow = f32((mphase >> 2u) & 1u);\n"
    "  let moon_uv = vec2<f32>((mcol * 32.0 + 0.5 + clamp(mu * 0.5 + 0.5, 0.0, 1.0) * 31.0) / 1024.0,\n"
    "                          (1024.0 + mrow * 32.0 + 0.5 + clamp(0.5 - mv * 0.5, 0.0, 1.0) * 31.0) / ah);\n"
    "  let moon_tex = textureSample(atlas_tex, atlas_samp, moon_uv);\n"
    "  let es_u = fract(atan2(ray.z, ray.x) * 1.90986 + 0.5);\n"
    "  let es_v = fract(asin(clamp(ray.y, -1.0, 1.0)) * 2.54648 + 0.5);\n"
    "  let end_uv = vec2<f32>((768.0 + es_u * 127.0) / 1024.0, (512.0 + es_v * 127.0) / ah);\n"
    "  let end_tex = textureSample(atlas_tex, atlas_samp, end_uv);\n"
    "  if (dim_mode >= 1.5) {\n"
    "    let base_e = end_tex.rgb * vec3<f32>(0.42, 0.30, 0.56) + u.sky_zenith.rgb;\n"
    "    let hz = pow(1.0 - abs(ray.y), 4.0);\n"
    "    return vec4<f32>(mix(base_e, u.fog_color.rgb, hz * 0.45), 1.0);\n"
    "  }\n"
    "  if (dim_mode >= 0.5) {\n"
    "    let h = pow(1.0 - clamp(abs(ray.y), 0.0, 1.0), 2.0);\n"
    "    let glow_bot = clamp(-ray.y * 1.8, 0.0, 1.0) * 0.16;\n"
    "    let ncol = mix(u.sky_zenith.rgb, u.fog_color.rgb, h) + vec3<f32>(0.38, 0.11, 0.04) * glow_bot;\n"
    "    return vec4<f32>(ncol, 1.0);\n"
    "  }\n"
    "  let sky_scale = u.sky_cycle.x;\n"
    "  let twilight = u.sky_cycle.y;\n"
    "  let star_vis = u.sky_cycle.z;\n"
    "  let rain_z = vec3<f32>(0.34, 0.39, 0.46) * sky_scale;\n"
    "  let rain_h = vec3<f32>(0.48, 0.53, 0.60) * sky_scale;\n"
    "  let zenith = mix(u.sky_zenith.rgb, rain_z, rain * 0.72);\n"
    "  let horizon = mix(u.fog_color.rgb, rain_h, rain * 0.72);\n"
    "  let void_col = mix(vec3<f32>(0.015, 0.020, 0.045), vec3<f32>(0.640, 0.755, 0.935), sky_scale);\n"
    "  var col: vec3<f32>;\n"
    "  if (ray.y >= 0.0) {\n"
    "    let h = pow(1.0 - clamp(ray.y, 0.0, 1.0), 2.8);\n"
    "    col = mix(zenith, horizon, h);\n"
    "  } else {\n"
    "    let d = clamp(-ray.y * 3.5, 0.0, 1.0);\n"
    "    col = mix(horizon, void_col, d);\n"
    "  }\n"
    "  if (twilight > 0.01) {\n"
    "    let sh_len = max(length(sdir.xz), 0.001);\n"
    "    let rh_len = max(length(ray.xz), 0.001);\n"
    "    let az = max(dot(ray.xz / rh_len, sdir.xz / sh_len), 0.0);\n"
    "    let band = exp(-abs(ray.y - 0.035) * 4.8);\n"
    "    let core = pow(az, 3.2) * band * twilight;\n"
    "    let wide = pow(az, 1.4) * exp(-abs(ray.y - 0.06) * 3.0) * twilight;\n"
    "    col = col + vec3<f32>(1.05, 0.44, 0.10) * core * 0.78 + vec3<f32>(0.85, 0.28, 0.16) * wide * 0.34;\n"
    "  }\n"
    "  let in_moon_box = (md > 0.2) && (abs(mu) <= 1.0) && (abs(mv) <= 1.0);\n"
    "  if (star_vis > 0.01 && ray.y > 0.02 && !in_moon_box) {\n"
    "    let ca = cos(u.sun_tint.w);\n"
    "    let sa = sin(u.sun_tint.w);\n"
    "    let rrot = vec3<f32>(ray.x * ca + ray.y * sa, -ray.x * sa + ray.y * ca, ray.z);\n"
    "    let ar = abs(rrot);\n"
    "    var face_id: f32 = 0.0;\n"
    "    var cuv: vec2<f32> = vec2<f32>(0.0, 0.0);\n"
    "    if (ar.x >= ar.y && ar.x >= ar.z) {\n"
    "      face_id = select(1.0, 0.0, rrot.x >= 0.0);\n"
    "      cuv = vec2<f32>(rrot.z, rrot.y) / max(ar.x, 0.0001);\n"
    "    } else if (ar.y >= ar.x && ar.y >= ar.z) {\n"
    "      face_id = select(3.0, 2.0, rrot.y >= 0.0);\n"
    "      cuv = vec2<f32>(rrot.x, rrot.z) / max(ar.y, 0.0001);\n"
    "    } else {\n"
    "      face_id = select(5.0, 4.0, rrot.z >= 0.0);\n"
    "      cuv = vec2<f32>(rrot.x, rrot.y) / max(ar.z, 0.0001);\n"
    "    }\n"
    "    let sgrid = floor((cuv * 0.5 + vec2<f32>(0.5, 0.5)) * 44.0);\n"
    "    let sf = fract((cuv * 0.5 + vec2<f32>(0.5, 0.5)) * 44.0);\n"
    "    let sh = star_hash(vec3<f32>(sgrid.x, sgrid.y, face_id * 17.0 + 3.0));\n"
    "    if (sh > 0.962) {\n"
    "      let jx = 0.25 + 0.50 * fract(sh * 53.7);\n"
    "      let jy = 0.25 + 0.50 * fract(sh * 97.3);\n"
    "      let sz = 0.09 + 0.06 * fract(sh * 211.1);\n"
    "      let sq = step(max(abs(sf.x - jx), abs(sf.y - jy)), sz);\n"
    "      let alt_fade = smoothstep(0.02, 0.20, ray.y);\n"
    "      let bright = (0.58 + 0.42 * fract(sh * 137.0)) * star_vis * alt_fade * sq;\n"
    "      col = col + vec3<f32>(0.90, 0.94, 1.00) * bright;\n"
    "    }\n"
    "  }\n"
    "  if (sd > 0.2 && abs(su) <= 1.0 && abs(sv) <= 1.0 && ray.y > -0.10) {\n"
    "    let sun_fade = smoothstep(-0.09, 0.02, ray.y) * (1.0 - rain * 0.85);\n"
    "    let sun_warm = mix(vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(1.08, 0.78, 0.46), twilight * 0.80);\n"
    "    col = min(col + sun_tex.rgb * sun_tex.a * sun_warm * sun_fade, vec3<f32>(1.0, 1.0, 1.0));\n"
    "  }\n"
    "  if (in_moon_box && ray.y > -0.08) {\n"
    "    let moon_fade = smoothstep(-0.06, 0.04, ray.y) * (1.0 - rain * 0.85);\n"
    "    let moon_rgb = moon_tex.rgb * moon_tex.a * vec3<f32>(0.96, 0.98, 1.00) * 1.15 * moon_fade;\n"
    "    col = min(col + moon_rgb, vec3<f32>(1.0, 1.0, 1.0));\n"
    "  }\n"
    "  return vec4<f32>(col, 1.0);\n"
    "}\n";

/* 2048x2048 directional sun shadow map shader (opaque depth-only + alpha-tested cutout). */
static const char *SHADOW_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
    "  light_vp: mat4x4<f32>,\n"
    "  shadow_params: vec4<f32>,\n"
    "  fog_color: vec4<f32>,\n"
    "  sky_zenith: vec4<f32>,\n"
    "  ambient_tint: vec4<f32>,\n"
    "  sky_cycle: vec4<f32>,\n"
    "  sun_tint: vec4<f32>,\n"
    "  held_light: vec4<f32>,\n"
    "  weather_params: vec4<f32>,\n"
    "};\n"
    "@group(0) @binding(0) var<uniform> u: Uniforms;\n"
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "struct VIn {\n"
    "  @location(0) pos: vec3<f32>, @location(1) uv_packed: u32,\n"
    "  @location(2) packed_color: u32, @location(3) packed_tm: u32,\n"
    "};\n"
    "@vertex fn vs_shadow_opaque(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {\n"
    "  return u.light_vp * vec4<f32>(pos, 1.0);\n"
    "}\n"
    "struct ShCutOut {\n"
    "  @builtin(position) clip: vec4<f32>,\n"
    "  @location(0) uv: vec2<f32>,\n"
    "  @location(1) @interpolate(flat) tile_id: u32,\n"
    "  @location(2) @interpolate(flat) flags: u32,\n"
    "};\n"
    "@vertex fn vs_shadow_cutout(v: VIn) -> ShCutOut {\n"
    "  var o: ShCutOut;\n"
    "  o.clip = u.light_vp * vec4<f32>(v.pos, 1.0);\n"
    "  o.uv = vec2<f32>(f32(v.uv_packed & 65535u), f32((v.uv_packed >> 16u) & 65535u)) * (1.0 / 2048.0);\n"
    "  o.tile_id = v.packed_tm & 4095u;\n"
    "  let direct = (v.packed_tm >> 15u) & 1u;\n"
    "  let is_raw = (v.packed_tm >> 16u) & 1u;\n"
    "  o.flags = (direct << 5u) | (is_raw << 6u);\n"
    "  return o;\n"
    "}\n"
    "@fragment fn fs_shadow_cutout(f: ShCutOut) {\n"
    "  let is_raw = (f.flags & 64u) != 0u;\n"
    "  let tx = f32(f.tile_id & 63u);\n"
    "  let ty = f32((f.tile_id >> 6u) & 31u);\n"
    "  let is_direct = (f.flags & 32u) != 0u;\n"
    "  let raw_uv = select(fract(f.uv), f.uv, is_direct);\n"
    "  let local = clamp(raw_uv, vec2<f32>(0.002, 0.002), vec2<f32>(0.998, 0.998));\n"
    "  let tile_uv = vec2<f32>((tx + local.x) * u.atlas_info.z, (ty + local.y) * u.atlas_info.w);\n"
    "  let final_uv = select(tile_uv, clamp(f.uv, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0)), is_raw);\n"
    "  let tex = textureSample(atlas_tex, atlas_samp, final_uv);\n"
    "  if (tex.a < 0.5) {\n"
    "    discard;\n"
    "  }\n"
    "}\n";

/* 3-pass voxel terrain + cutout + translucent + 3D clouds shader with 2048x2048 PCF sun shadows & multi-dimension atmosphere. */
static const char *VOXEL_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
    "  light_vp: mat4x4<f32>,\n"
    "  shadow_params: vec4<f32>,\n"
    "  fog_color: vec4<f32>,\n"
    "  sky_zenith: vec4<f32>,\n"
    "  ambient_tint: vec4<f32>,\n"
    "  sky_cycle: vec4<f32>,\n"
    "  sun_tint: vec4<f32>,\n"
    "  held_light: vec4<f32>,\n"
    "  weather_params: vec4<f32>,\n"
    "};\n"
    "@group(0) @binding(0) var<uniform> u: Uniforms;\n"
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "@group(0) @binding(3) var shadow_tex: texture_depth_2d;\n"
    "@group(0) @binding(4) var shadow_samp: sampler_comparison;\n"
    "struct VIn {\n"
    "  @location(0) pos: vec3<f32>, @location(1) uv_packed: u32,\n"
    "  @location(2) packed_color: u32, @location(3) packed_tm: u32,\n"
    "};\n"
    "struct VOut {\n"
    "  @builtin(position) clip: vec4<f32>,\n"
    "  @location(0) uv: vec2<f32>,\n"
    "  @location(1) @interpolate(flat) tile_id: u32,\n"
    "  @location(2) shade_ao: f32,\n"
    "  @location(3) world_pos: vec3<f32>,\n"
    "  @location(4) sky_blk: vec2<f32>,\n"
    "  @location(5) @interpolate(flat) flags: u32,\n"
    "  @location(6) tint_rgb: vec3<f32>,\n"
    "};\n"
    "@vertex fn vs_main(v: VIn) -> VOut {\n"
    "  var o: VOut;\n"
    "  o.clip = u.vp * vec4<f32>(v.pos, 1.0);\n"
    "  o.uv = vec2<f32>(f32(v.uv_packed & 65535u), f32((v.uv_packed >> 16u) & 65535u)) * (1.0 / 2048.0);\n"
    "  let t12 = v.packed_tm & 4095u;\n"
    "  o.tile_id = select(t12, 0xfffffffeu, t12 == 4095u);\n"
    "  o.tint_rgb = vec3<f32>(f32(v.packed_color & 255u), f32((v.packed_color >> 8u) & 255u), f32((v.packed_color >> 16u) & 255u)) / 255.0;\n"
    "  o.shade_ao = f32((v.packed_color >> 24u) & 255u) / 255.0;\n"
    "  o.world_pos = v.pos;\n"
    "  let ndir = (v.packed_tm >> 12u) & 7u;\n"
    "  let direct = (v.packed_tm >> 15u) & 1u;\n"
    "  let is_raw = (v.packed_tm >> 16u) & 1u;\n"
    "  let no_sh = (v.packed_tm >> 17u) & 1u;\n"
    "  let sky_l = f32((v.packed_tm >> 18u) & 127u) / 127.0;\n"
    "  let blk_l = f32((v.packed_tm >> 25u) & 127u) / 127.0;\n"
    "  o.sky_blk = vec2<f32>(sky_l, blk_l);\n"
    "  o.flags = ndir | (direct << 5u) | (is_raw << 6u) | (no_sh << 7u);\n"
    "  return o;\n"
    "}\n"
    "fn decode_face_normal(ndir: u32) -> vec3<f32> {\n"
    "  if (ndir == 0u) { return vec3<f32>(0.0, 1.0, 0.0); }\n"
    "  if (ndir == 1u) { return vec3<f32>(0.0, -1.0, 0.0); }\n"
    "  if (ndir == 2u) { return vec3<f32>(1.0, 0.0, 0.0); }\n"
    "  if (ndir == 3u) { return vec3<f32>(-1.0, 0.0, 0.0); }\n"
    "  if (ndir == 4u) { return vec3<f32>(0.0, 0.0, 1.0); }\n"
    "  if (ndir == 5u) { return vec3<f32>(0.0, 0.0, -1.0); }\n"
    "  return vec3<f32>(0.0, 1.0, 0.0);\n"
    "}\n"
    "fn sample_voxel_tile(f: VOut) -> vec4<f32> {\n"
    "  let is_raw = (f.flags & 64u) != 0u;\n"
    "  let tx = f32(f.tile_id & 63u);\n"
    "  let ty = f32((f.tile_id >> 6u) & 31u);\n"
    "  let is_direct = (f.flags & 32u) != 0u;\n"
    "  let raw_uv = select(fract(f.uv), f.uv, is_direct);\n"
    "  let local = clamp(raw_uv, vec2<f32>(0.002, 0.002), vec2<f32>(0.998, 0.998));\n"
    "  let tile_uv = vec2<f32>((tx + local.x) * u.atlas_info.z, (ty + local.y) * u.atlas_info.w);\n"
    "  let final_uv = select(tile_uv, clamp(f.uv, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0)), is_raw);\n"
    "  return textureSample(atlas_tex, atlas_samp, final_uv);\n"
    "}\n"
    "fn sample_sun_shadow(f: VOut) -> f32 {\n"
    "  let ndir = f.flags & 7u;\n"
    "  let sdir = normalize(u.sun_dir.xyz);\n"
    "  let n = decode_face_normal(ndir);\n"
    "  let is_cross = (ndir == 6u) || ((f.flags & 64u) != 0u);\n"
    "  let ndotl = select(dot(n, sdir), 0.72, is_cross);\n"
    "  let n_off = select(0.052, 0.018, is_cross);\n"
    "  let biased_pos = f.world_pos + n * n_off + sdir * 0.032;\n"
    "  let lclip = u.light_vp * vec4<f32>(biased_pos, 1.0);\n"
    "  let lndc = lclip.xyz / max(lclip.w, 0.0001);\n"
    "  let suv = vec2<f32>(lndc.x * 0.5 + 0.5, 0.5 - lndc.y * 0.5);\n"
    "  let cuv = clamp(suv, vec2<f32>(0.001, 0.001), vec2<f32>(0.999, 0.999));\n"
    "  let bias = clamp(u.shadow_params.y + (1.0 - max(ndotl, 0.0)) * 0.0012, 0.0003, 0.003);\n"
    "  let ref_z = clamp(lndc.z - bias, 0.0, 1.0);\n"
    "  let texel = 1.0 / max(u.shadow_params.x, 512.0);\n"
    "  var acc: f32 = 0.0;\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>(-texel, -texel), ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>( 0.0,   -texel), ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>( texel, -texel), ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>(-texel,  0.0),   ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv,                             ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>( texel,  0.0),   ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>(-texel,  texel), ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>( 0.0,    texel), ref_z);\n"
    "  acc += textureSampleCompare(shadow_tex, shadow_samp, cuv + vec2<f32>( texel,  texel), ref_z);\n"
    "  let pcf = acc * (1.0 / 9.0);\n"
    "  let edge = max(abs(lndc.x), abs(lndc.y));\n"
    "  let in_z = step(0.0, lndc.z) * step(lndc.z, 1.0);\n"
    "  let fade = (1.0 - smoothstep(0.84, 0.98, edge)) * in_z;\n"
    "  let facing = select(smoothstep(-0.08, 0.14, ndotl), 1.0, is_cross);\n"
    "  let vis = mix(facing, pcf * facing, fade);\n"
    "  let no_sh = (f.flags & 128u) != 0u;\n"
    "  let strength = clamp(u.shadow_params.z, 0.0, 1.0);\n"
    "  return select(mix(1.0, vis, strength), 1.0, no_sh);\n"
    "}\n"
    "fn shade_and_fog(rgb: vec3<f32>, f: VOut, sun_vis: f32) -> vec3<f32> {\n"
    "  let ndir = f.flags & 7u;\n"
    "  let sdir = normalize(u.sun_dir.xyz);\n"
    "  let n = decode_face_normal(ndir);\n"
    "  let is_cross = (ndir == 6u) || ((f.flags & 64u) != 0u);\n"
    "  let ndotl = select(max(dot(n, sdir), 0.0), 0.65, is_cross);\n"
    "  let dim_mode = u.fog_color.w;\n"
    "  let blk = f.sky_blk.y;\n"
    "  let blk2 = blk * blk;\n"
    "  let blk_warm = vec3<f32>(1.30, 0.74, 0.28) * pow(blk, 1.12) + vec3<f32>(0.38, 0.26, 0.09) * (blk2 * blk);\n"
    "  let is_emissive = ((f.flags & 192u) == 192u) && (f.sky_blk.x > 0.98) && (f.sky_blk.y > 0.98);\n"
    "  var combined: vec3<f32>;\n"
    "  if (is_emissive) {\n"
    "    combined = vec3<f32>(1.22, 1.22, 1.22);\n"
    "  } else if (dim_mode >= 1.5) {\n"
    "    let dir_relief = 0.66 + 0.24 * (0.5 + 0.5 * n.y) + 0.14 * max(dot(n, vec3<f32>(0.45, 0.78, 0.45)), 0.0);\n"
    "    let end_amb = u.ambient_tint.rgb * 1.40 * dir_relief + vec3<f32>(0.15, 0.13, 0.21);\n"
    "    let end_blk = vec3<f32>(0.16, 0.14, 0.22) * blk;\n"
    "    combined = (end_amb + end_blk) * f.shade_ao;\n"
    "  } else if (dim_mode >= 0.5) {\n"
    "    let ceil_bounce = (0.55 + 0.45 * max(-n.y, 0.0)) * u.ambient_tint.w;\n"
    "    let top_bounce = (0.65 + 0.35 * max(n.y, 0.0));\n"
    "    let side_relief = 0.78 + 0.22 * abs(n.x * 0.7 + n.z * 0.5);\n"
    "    let nether_amb = u.ambient_tint.rgb * top_bounce * side_relief + vec3<f32>(0.62, 0.22, 0.09) * ceil_bounce + vec3<f32>(u.sky_zenith.w * 0.35, u.sky_zenith.w * 0.16, u.sky_zenith.w * 0.14);\n"
    "    let nether_blk = vec3<f32>(1.38, 0.78, 0.30) * pow(blk, 1.05) + vec3<f32>(0.52, 0.34, 0.12) * (blk2 * blk);\n"
    "    combined = (nether_amb + nether_blk * 0.92) * f.shade_ao;\n"
    "  } else {\n"
    "    let sky = f.sky_blk.x * u.sky_cycle.x;\n"
    "    let sky_amb = vec3<f32>(0.026, 0.032, 0.052) + sky * u.ambient_tint.rgb;\n"
    "    let direct = sky * sun_vis * (0.42 + 0.24 * ndotl) * u.sun_tint.rgb;\n"
    "    let sky_rgb = sky_amb + direct;\n"
    "    combined = (sky_rgb + blk_warm * (1.0 - 0.26 * min(sky_rgb, vec3<f32>(1.0)))) * f.shade_ao;\n"
    "  }\n"
    "  if (u.held_light.w > 0.01 && (f.flags & 128u) == 0u) {\n"
    "    let dvec = u.held_light.xyz - f.world_pos;\n"
    "    let hdist = length(dvec);\n"
    "    let att = clamp(1.0 - hdist / 14.0, 0.0, 1.0);\n"
    "    let fall = att * att * u.held_light.w;\n"
    "    let ldir = dvec / max(hdist, 0.001);\n"
    "    let lface = select(0.42 + 0.58 * max(dot(n, ldir), 0.0), 0.85, is_cross);\n"
    "    let flicker = 0.96 + 0.04 * sin(u.weather_params.y * 13.0);\n"
    "    combined = combined + vec3<f32>(1.42, 0.80, 0.30) * fall * lface * flicker * f.shade_ao;\n"
    "  }\n"
    "  let lit = min(rgb * f.tint_rgb * combined, vec3<f32>(1.40, 1.40, 1.40));\n"
    "  let delta = f.world_pos - u.cam_pos.xyz;\n"
    "  let dist = select(max(length(delta.xz), abs(delta.y)), length(delta), dim_mode >= 0.5);\n"
    "  let fog_start = u.sun_dir.w;\n"
    "  let fog_end = max(fog_start + 8.0, u.cam_pos.w);\n"
    "  let t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 1.0);\n"
    "  let fog = select(t * t * (3.0 - 2.0 * t), 1.0 - exp(-t * t * 2.4), dim_mode >= 0.5 && dim_mode < 1.5);\n"
    "  return mix(lit, u.fog_color.rgb, fog);\n"
    "}\n"
    "@fragment fn fs_opaque(f: VOut) -> @location(0) vec4<f32> {\n"
    "  let tex = sample_voxel_tile(f);\n"
    "  let sun_vis = sample_sun_shadow(f);\n"
    "  if (f.tile_id == 1u) {\n"
    "    return vec4<f32>(0.04, 0.05, 0.07, 1.0);\n"
    "  }\n"
    "  return vec4<f32>(shade_and_fog(tex.rgb, f, sun_vis), 1.0);\n"
    "}\n"
    "@fragment fn fs_cutout(f: VOut) -> @location(0) vec4<f32> {\n"
    "  let tex = sample_voxel_tile(f);\n"
    "  let sun_vis = sample_sun_shadow(f);\n"
    "  if (tex.a < 0.5) {\n"
    "    discard;\n"
    "  }\n"
    "  return vec4<f32>(shade_and_fog(tex.rgb, f, sun_vis), 1.0);\n"
    "}\n"
    "@fragment fn fs_translucent(f: VOut) -> @location(0) vec4<f32> {\n"
    "  let tex = sample_voxel_tile(f);\n"
    "  let sun_vis = sample_sun_shadow(f);\n"
    "  if (f.tile_id == 0xfffffffeu) {\n"
    "    let delta = f.world_pos - u.cam_pos.xyz;\n"
    "    let hdist = length(delta.xz);\n"
    "    let cfog = clamp((hdist - 150.0) / 180.0, 0.0, 1.0);\n"
    "    let cloud_base = mix(vec3<f32>(0.15, 0.19, 0.32), vec3<f32>(0.97, 0.985, 1.00), u.sky_cycle.x);\n"
    "    let cloud_twi = cloud_base + vec3<f32>(0.62, 0.26, 0.10) * u.sky_cycle.y * 0.72;\n"
    "    let cloud_rgb = min(cloud_twi * f.shade_ao, vec3<f32>(1.05, 1.02, 1.00));\n"
    "    return vec4<f32>(mix(cloud_rgb, u.fog_color.rgb, cfog * 0.75), 0.82 * (1.0 - cfog));\n"
    "  }\n"
    "  var col = shade_and_fog(tex.rgb, f, sun_vis);\n"
    "  if ((f.flags & 7u) == 0u && (f.flags & 128u) == 0u && tex.a > 0.3 && tex.a < 0.92) {\n"
    "    let vdir = normalize(u.cam_pos.xyz - f.world_pos);\n"
    "    let hvec = normalize(vdir + normalize(u.sun_dir.xyz));\n"
    "    let spec = pow(max(hvec.y, 0.0), 36.0) * sun_vis * f.sky_blk.x * u.sky_cycle.x * 0.48;\n"
    "    let spec_col = mix(vec3<f32>(1.0, 0.96, 0.86), vec3<f32>(1.15, 0.58, 0.20), u.sky_cycle.y);\n"
    "    col = min(col + spec_col * spec, vec3<f32>(1.0));\n"
    "    if (u.held_light.w > 0.01) {\n"
    "      let hd = u.held_light.xyz - f.world_pos;\n"
    "      let hlen = length(hd);\n"
    "      let hatt = clamp(1.0 - hlen / 12.0, 0.0, 1.0);\n"
    "      let hh = normalize(vdir + hd / max(hlen, 0.001));\n"
    "      let hspec = pow(max(hh.y, 0.0), 22.0) * hatt * hatt * u.held_light.w * 0.45;\n"
    "      col = min(col + vec3<f32>(1.0, 0.68, 0.24) * hspec, vec3<f32>(1.0));\n"
    "    }\n"
    "  }\n"
    "  return vec4<f32>(col, tex.a);\n"
    "}\n";

/* GPU-instanced Vanilla Minecraft 1.21.1 weather curtains (`environment/rain.png` & `environment/snow.png`). */
static const char *WEATHER_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
    "  light_vp: mat4x4<f32>,\n"
    "  shadow_params: vec4<f32>,\n"
    "  fog_color: vec4<f32>,\n"
    "  sky_zenith: vec4<f32>,\n"
    "  ambient_tint: vec4<f32>,\n"
    "  sky_cycle: vec4<f32>,\n"
    "  sun_tint: vec4<f32>,\n"
    "  held_light: vec4<f32>,\n"
    "  weather_params: vec4<f32>,\n"
    "};\n"
    "@group(0) @binding(0) var<uniform> u: Uniforms;\n"
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "struct WIn {\n"
    "  @location(0) local_pos: vec3<f32>,\n"
    "  @location(1) local_uv: vec2<f32>,\n"
    "  @location(2) col_bounds: vec4<f32>,\n"
    "  @location(3) col_meta: vec4<f32>,\n"
    "};\n"
    "struct WOut {\n"
    "  @builtin(position) clip: vec4<f32>,\n"
    "  @location(0) local_u: f32,\n"
    "  @location(1) world_y: f32,\n"
    "  @location(2) world_xz: vec2<f32>,\n"
    "  @location(3) @interpolate(flat) wmeta: vec4<f32>,\n"
    "};\n"
    "@vertex fn vs_weather(v: WIn) -> WOut {\n"
    "  var o: WOut;\n"
    "  let is_snow = v.col_meta.x;\n"
    "  let phase = v.col_meta.z;\n"
    "  let anim_t = u.weather_params.y;\n"
    "  let wy = mix(v.col_bounds.y, v.col_bounds.w, v.local_pos.y);\n"
    "  let drift = select(0.0, sin(anim_t * 1.35 + phase * 6.28318 + wy * 0.15) * 0.24, is_snow > 0.5);\n"
    "  let wp = vec3<f32>(v.col_bounds.x + v.local_pos.x + drift, wy, v.col_bounds.z + v.local_pos.z);\n"
    "  o.clip = u.vp * vec4<f32>(wp, 1.0);\n"
    "  o.local_u = v.local_uv.x;\n"
    "  o.world_y = wy;\n"
    "  o.world_xz = wp.xz;\n"
    "  o.wmeta = v.col_meta;\n"
    "  return o;\n"
    "}\n"
    "@fragment fn fs_weather(f: WOut) -> @location(0) vec4<f32> {\n"
    "  let is_snow = f.wmeta.x;\n"
    "  let stripe = f.wmeta.y;\n"
    "  let phase = f.wmeta.z;\n"
    "  let inst_alpha = f.wmeta.w;\n"
    "  let anim_t = u.weather_params.y;\n"
    "  let speed = select(3.1, 0.42, is_snow > 0.5);\n"
    "  let v_rep = fract(f.world_y * 0.25 + anim_t * speed + phase);\n"
    "  let sheet_x = select(896.0, 960.0, is_snow > 0.5);\n"
    "  let u_wrap = fract(f.local_u + stripe * 0.25);\n"
    "  let ah = max(u.atlas_info.y * 16.0, 1024.0);\n"
    "  let au = (sheet_x + clamp(u_wrap, 0.01, 0.99) * 64.0) / 1024.0;\n"
    "  let av = (512.0 + clamp(v_rep, 0.004, 0.996) * 256.0) / ah;\n"
    "  let tex = textureSample(atlas_tex, atlas_samp, vec2<f32>(au, av));\n"
    "  if (tex.a < 0.08) { discard; }\n"
    "  let hdist = length(f.world_xz - u.cam_pos.xz);\n"
    "  let dfade = smoothstep(1.2, 2.4, hdist) * (1.0 - smoothstep(6.0, 14.5, hdist));\n"
    "  let day_lit = mix(0.42, 1.0, u.sky_cycle.x);\n"
    "  let tint = select(vec3<f32>(0.84, 0.91, 1.00), vec3<f32>(0.97, 0.99, 1.00), is_snow > 0.5) * day_lit;\n"
    "  let a = tex.a * inst_alpha * dfade * select(0.84, 0.92, is_snow > 0.5);\n"
    "  return vec4<f32>(tex.rgb * tint, a);\n"
    "}\n";

/* GPU-instanced real Mojang particle sprites (`particle/flame.png`, `particle/generic_0..7.png`). */
static const char *PARTICLE_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
    "  light_vp: mat4x4<f32>,\n"
    "  shadow_params: vec4<f32>,\n"
    "  fog_color: vec4<f32>,\n"
    "  sky_zenith: vec4<f32>,\n"
    "  ambient_tint: vec4<f32>,\n"
    "  sky_cycle: vec4<f32>,\n"
    "  sun_tint: vec4<f32>,\n"
    "  held_light: vec4<f32>,\n"
    "  weather_params: vec4<f32>,\n"
    "};\n"
    "@group(0) @binding(0) var<uniform> u: Uniforms;\n"
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "struct PIn {\n"
    "  @location(0) corner: vec2<f32>,\n"
    "  @location(1) uv: vec2<f32>,\n"
    "  @location(2) pos_size: vec4<f32>,\n"
    "  @location(3) pmeta: vec4<f32>,\n"
    "};\n"
    "struct POut {\n"
    "  @builtin(position) clip: vec4<f32>,\n"
    "  @location(0) uv: vec2<f32>,\n"
    "  @location(1) @interpolate(flat) pmeta: vec4<f32>,\n"
    "};\n"
    "@vertex fn vs_particle(v: PIn) -> POut {\n"
    "  var o: POut;\n"
    "  let sz = v.pos_size.w;\n"
    "  let wp = v.pos_size.xyz + u.cam_right.xyz * (v.corner.x * sz) + u.cam_up.xyz * (v.corner.y * sz);\n"
    "  o.clip = u.vp * vec4<f32>(wp, 1.0);\n"
    "  o.uv = v.uv;\n"
    "  o.pmeta = v.pmeta;\n"
    "  return o;\n"
    "}\n"
    "@fragment fn fs_particle(f: POut) -> @location(0) vec4<f32> {\n"
    "  let kind = f.pmeta.x;\n"
    "  let frame = floor(clamp(f.pmeta.y, 0.0, 7.0));\n"
    "  let inst_alpha = f.pmeta.w;\n"
    "  let ah = max(u.atlas_info.y * 16.0, 1024.0);\n"
    "  let sx = select(8.0 + frame * 8.0, 0.0, kind < 0.5);\n"
    "  let au = (sx + clamp(f.uv.x, 0.02, 0.98) * 8.0) / 1024.0;\n"
    "  let av = (1096.0 + clamp(f.uv.y, 0.02, 0.98) * 8.0) / ah;\n"
    "  let tex = textureSample(atlas_tex, atlas_samp, vec2<f32>(au, av));\n"
    "  if (tex.a < 0.12) { discard; }\n"
    "  var col: vec3<f32>;\n"
    "  if (kind < 0.5) {\n"
    "    col = min(tex.rgb * vec3<f32>(1.32, 1.04, 0.72), vec3<f32>(1.0, 1.0, 1.0));\n"
    "  } else if (kind < 1.5) {\n"
    "    let s_lit = mix(0.24, 0.48, u.sky_cycle.x);\n"
    "    col = tex.rgb * vec3<f32>(s_lit, s_lit, s_lit * 1.04);\n"
    "  } else {\n"
    "    col = tex.rgb * vec3<f32>(0.84, 0.34, 1.00);\n"
    "  }\n"
    "  return vec4<f32>(col, tex.a * inst_alpha);\n"
    "}\n";

static const char *HUD_WGSL =
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "struct HIn {\n"
    "  @location(0) pos: vec2<f32>,\n"
    "  @location(1) uv: vec2<f32>,\n"
    "  @location(2) color: vec4<f32>,\n"
    "};\n"
    "struct HOut {\n"
    "  @builtin(position) clip: vec4<f32>,\n"
    "  @location(0) uv: vec2<f32>,\n"
    "  @location(1) color: vec4<f32>,\n"
    "};\n"
    "@vertex fn vs_hud(v: HIn) -> HOut {\n"
    "  var o: HOut;\n"
    "  o.clip = vec4<f32>(v.pos, 0.0, 1.0);\n"
    "  o.uv = v.uv;\n"
    "  o.color = v.color;\n"
    "  return o;\n"
    "}\n"
    "@fragment fn fs_hud(f: HOut) -> @location(0) vec4<f32> {\n"
    "  let sample_uv = clamp(f.uv, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0));\n"
    "  let tex = textureSample(atlas_tex, atlas_samp, sample_uv);\n"
    "  if (f.uv.x < 0.0) {\n"
    "    return f.color;\n"
    "  }\n"
    "  return vec4<f32>(tex.rgb * f.color.rgb, tex.a * f.color.a);\n"
    "}\n";

typedef struct {
    WGPUBuffer buf;
    uint64_t used;
    uint64_t cap;
} ArenaPage;

typedef struct {
    WGPUBuffer vbo;
    WGPUBuffer ibo;
    uint64_t vbo_offset;
    uint64_t vbo_size;
    uint64_t vbo_cap;
    uint64_t ibo_offset;
    uint64_t ibo_size;
    uint64_t ibo_cap;
    uint32_t index_count;
    WGPUIndexFormat index_fmt;
    uint8_t active;
    uint8_t vbo_pooled;
    uint8_t ibo_pooled;
} MeshSlot;

typedef struct {
    WGPUInstance instance;
    WGPUAdapter adapter;
    WGPUDevice device;
    WGPUQueue queue;
    WGPUShaderModule sky_shader;
    WGPUShaderModule shadow_shader;
    WGPUShaderModule shader;
    WGPUShaderModule weather_shader;
    WGPUShaderModule particle_shader;
    WGPUShaderModule hud_shader;
    WGPUBindGroupLayout bgl;
    WGPUBindGroupLayout main_bgl;
    WGPUPipelineLayout pipe_layout;
    WGPUPipelineLayout main_pipe_layout;
    WGPURenderPipeline shadow_opaque_pipeline;
    WGPURenderPipeline shadow_cutout_pipeline;
    WGPURenderPipeline sky_pipeline;
    WGPURenderPipeline pipeline;
    WGPURenderPipeline cutout_pipeline;
    WGPURenderPipeline translucent_pipeline;
    WGPURenderPipeline weather_pipeline;
    WGPURenderPipeline particle_pipeline;
    WGPURenderPipeline hud_pipeline;
    WGPUBuffer uniform_buf, readback_buf;
    WGPUBuffer weather_unit_vbo, weather_unit_ibo, weather_inst_buf;
    uint32_t weather_inst_count;
    uint64_t weather_inst_cap;
    float weather_params[4];
    WGPUBuffer particle_unit_vbo, particle_unit_ibo, particle_inst_buf;
    uint32_t particle_inst_count;
    uint64_t particle_inst_cap;
    WGPUBuffer hud_vbo, hud_ibo;
    uint32_t hud_index_count;
    WGPUTexture atlas_tex, color_tex, depth_tex, shadow_tex;
    WGPUTextureView atlas_view, color_view, depth_view, shadow_view;
    WGPUSampler sampler, shadow_sampler;
    WGPUBindGroup bind_group;
    WGPUBindGroup main_bind_group;
    WGPUSurface surface;
    ArenaPage vbo_pages[MAX_ARENA_PAGES];
    uint32_t vbo_page_count;
    ArenaPage ibo_pages[MAX_ARENA_PAGES];
    uint32_t ibo_page_count;
    MeshSlot meshes[MAX_MESH_SLOTS];
    uint32_t max_slot_used;
    uint32_t draw_list[MAX_MESH_SLOTS];
    uint32_t draw_list_count;
    uint8_t draw_list_active;
    uint32_t cutout_list[MAX_MESH_SLOTS];
    uint32_t cutout_list_count;
    uint32_t translucent_list[MAX_MESH_SLOTS];
    uint32_t translucent_list_count;
    uint32_t shadow_opaque_list[MAX_MESH_SLOTS];
    uint32_t shadow_opaque_count;
    uint8_t shadow_list_active;
    uint32_t shadow_cutout_list[MAX_MESH_SLOTS];
    uint32_t shadow_cutout_count;
    uint32_t width, height;
    uint64_t readback_size;
    char adapter_name[256];
} HostState;

static HostState g_host;

static WGPUStringView sv(const char *s) { return (WGPUStringView){ s, s ? strlen(s) : 0 }; }
static uint32_t align256(uint32_t v) { return (v + 255u) & ~255u; }

typedef struct { WGPUAdapter adapter; int done; } AdapterReq;
static void on_adapter(WGPURequestAdapterStatus st, WGPUAdapter ad, WGPUStringView m, void *u1, void *u2) {
    (void)m; (void)u2;
    AdapterReq *r = (AdapterReq *)u1;
    if (st == WGPURequestAdapterStatus_Success) r->adapter = ad;
    r->done = 1;
}
typedef struct { WGPUDevice device; int done; } DeviceReq;
static void on_device(WGPURequestDeviceStatus st, WGPUDevice dev, WGPUStringView m, void *u1, void *u2) {
    (void)m; (void)u2;
    DeviceReq *r = (DeviceReq *)u1;
    if (st == WGPURequestDeviceStatus_Success) r->device = dev;
    r->done = 1;
}
typedef struct { int status; int done; } MapReq;
static void on_map(WGPUMapAsyncStatus st, WGPUStringView m, void *u1, void *u2) {
    (void)m; (void)u2;
    MapReq *r = (MapReq *)u1;
    r->status = (st == WGPUMapAsyncStatus_Success) ? 0 : -1;
    r->done = 1;
}

static void release_mesh_slot(uint32_t slot) {
    if (slot >= MAX_MESH_SLOTS) return;
    MeshSlot *ms = &g_host.meshes[slot];
    if (ms->ibo && !ms->ibo_pooled) { g_api.wgpuBufferRelease(ms->ibo); }
    if (ms->vbo && !ms->vbo_pooled) { g_api.wgpuBufferRelease(ms->vbo); }
    ms->ibo = NULL;
    ms->vbo = NULL;
    ms->vbo_offset = 0; ms->vbo_size = 0; ms->vbo_cap = 0;
    ms->ibo_offset = 0; ms->ibo_size = 0; ms->ibo_cap = 0;
    ms->index_count = 0;
    ms->active = 0;
    ms->vbo_pooled = 0;
    ms->ibo_pooled = 0;
}

static int alloc_from_arena(
    ArenaPage *pages,
    uint32_t *page_count,
    uint64_t page_bytes,
    WGPUBufferUsage usage,
    uint64_t aligned_bytes,
    WGPUBuffer *out_buf,
    uint64_t *out_off
) {
    if (aligned_bytes > page_bytes) return 0;
    for (uint32_t i = 0; i < *page_count; i++) {
        if (pages[i].buf && pages[i].used + aligned_bytes <= pages[i].cap) {
            *out_buf = pages[i].buf;
            *out_off = pages[i].used;
            pages[i].used += aligned_bytes;
            return 1;
        }
    }
    if (*page_count >= MAX_ARENA_PAGES) return 0;
    WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT;
    bd.size = page_bytes;
    bd.usage = usage | WGPUBufferUsage_CopyDst;
    WGPUBuffer buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &bd);
    if (!buf) return 0;
    uint32_t idx = (*page_count)++;
    pages[idx].buf = buf;
    pages[idx].used = aligned_bytes;
    pages[idx].cap = page_bytes;
    *out_buf = buf;
    *out_off = 0;
    return 1;
}

static void release_render_targets(void) {
    if (g_host.readback_buf) { g_api.wgpuBufferRelease(g_host.readback_buf); g_host.readback_buf = NULL; }
    if (g_host.depth_view) { g_api.wgpuTextureViewRelease(g_host.depth_view); g_host.depth_view = NULL; }
    if (g_host.depth_tex) { g_api.wgpuTextureRelease(g_host.depth_tex); g_host.depth_tex = NULL; }
    if (g_host.color_view) { g_api.wgpuTextureViewRelease(g_host.color_view); g_host.color_view = NULL; }
    if (g_host.color_tex) { g_api.wgpuTextureRelease(g_host.color_tex); g_host.color_tex = NULL; }
}

static int32_t create_render_targets(uint32_t width, uint32_t height) {
    release_render_targets();
    g_host.width = width;
    g_host.height = height;

    WGPUTextureDescriptor ctd = WGPU_TEXTURE_DESCRIPTOR_INIT;
    ctd.size = (WGPUExtent3D){ width, height, 1 }; ctd.mipLevelCount = 1; ctd.sampleCount = 1;
    ctd.dimension = WGPUTextureDimension_2D; ctd.format = WGPUTextureFormat_BGRA8Unorm;
    ctd.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_CopySrc;
    g_host.color_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &ctd);
    if (!g_host.color_tex) return -7;
    g_host.color_view = g_api.wgpuTextureCreateView(g_host.color_tex, NULL);

    WGPUTextureDescriptor dtd = WGPU_TEXTURE_DESCRIPTOR_INIT;
    dtd.size = (WGPUExtent3D){ width, height, 1 }; dtd.mipLevelCount = 1; dtd.sampleCount = 1;
    dtd.dimension = WGPUTextureDimension_2D; dtd.format = WGPUTextureFormat_Depth24Plus;
    dtd.usage = WGPUTextureUsage_RenderAttachment;
    g_host.depth_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &dtd);
    if (!g_host.depth_tex) return -8;
    g_host.depth_view = g_api.wgpuTextureCreateView(g_host.depth_tex, NULL);

    g_host.readback_size = (uint64_t)align256(width * 4u) * (uint64_t)height;
    return 0;
}

static void configure_attached_surface(void) {
    if (!g_host.surface || !g_host.device || g_host.width == 0 || g_host.height == 0) return;
    WGPUSurfaceConfiguration cfg = WGPU_SURFACE_CONFIGURATION_INIT;
    cfg.device = g_host.device;
    cfg.format = WGPUTextureFormat_BGRA8Unorm;
    cfg.usage = WGPUTextureUsage_RenderAttachment;
    cfg.width = g_host.width;
    cfg.height = g_host.height;
    cfg.presentMode = WGPUPresentMode_Fifo;
    cfg.alphaMode = WGPUCompositeAlphaMode_Opaque;
    g_api.wgpuSurfaceConfigure(g_host.surface, &cfg);
}

int32_t wgpu_host_clear_all_meshes(void) {
    if (!g_api.lib) {
        g_host.max_slot_used = 0;
        return 0;
    }
    for (uint32_t i = 0; i < g_host.max_slot_used && i < MAX_MESH_SLOTS; i++) {
        release_mesh_slot(i);
    }
    for (uint32_t i = 0; i < g_host.vbo_page_count; i++) {
        if (g_host.vbo_pages[i].buf) g_api.wgpuBufferRelease(g_host.vbo_pages[i].buf);
        g_host.vbo_pages[i].buf = NULL; g_host.vbo_pages[i].used = 0; g_host.vbo_pages[i].cap = 0;
    }
    g_host.vbo_page_count = 0;
    for (uint32_t i = 0; i < g_host.ibo_page_count; i++) {
        if (g_host.ibo_pages[i].buf) g_api.wgpuBufferRelease(g_host.ibo_pages[i].buf);
        g_host.ibo_pages[i].buf = NULL; g_host.ibo_pages[i].used = 0; g_host.ibo_pages[i].cap = 0;
    }
    g_host.ibo_page_count = 0;
    g_host.max_slot_used = 0;
    return 0;
}

int32_t wgpu_host_shutdown(void) {
    if (!g_api.lib) { memset(&g_host, 0, sizeof(g_host)); return 0; }
    wgpu_host_clear_all_meshes();
    if (g_host.hud_ibo) { g_api.wgpuBufferRelease(g_host.hud_ibo); g_host.hud_ibo = NULL; }
    if (g_host.hud_vbo) { g_api.wgpuBufferRelease(g_host.hud_vbo); g_host.hud_vbo = NULL; }
    if (g_host.weather_inst_buf) { g_api.wgpuBufferRelease(g_host.weather_inst_buf); g_host.weather_inst_buf = NULL; }
    if (g_host.weather_unit_ibo) { g_api.wgpuBufferRelease(g_host.weather_unit_ibo); g_host.weather_unit_ibo = NULL; }
    if (g_host.weather_unit_vbo) { g_api.wgpuBufferRelease(g_host.weather_unit_vbo); g_host.weather_unit_vbo = NULL; }
    if (g_host.particle_inst_buf) { g_api.wgpuBufferRelease(g_host.particle_inst_buf); g_host.particle_inst_buf = NULL; }
    if (g_host.particle_unit_ibo) { g_api.wgpuBufferRelease(g_host.particle_unit_ibo); g_host.particle_unit_ibo = NULL; }
    if (g_host.particle_unit_vbo) { g_api.wgpuBufferRelease(g_host.particle_unit_vbo); g_host.particle_unit_vbo = NULL; }
    g_host.weather_inst_count = 0;
    g_host.weather_inst_cap = 0;
    g_host.particle_inst_count = 0;
    g_host.particle_inst_cap = 0;
    g_host.hud_index_count = 0;
    if (g_host.surface) g_api.wgpuSurfaceRelease(g_host.surface);
    release_render_targets();
    if (g_host.main_bind_group) g_api.wgpuBindGroupRelease(g_host.main_bind_group);
    if (g_host.bind_group) g_api.wgpuBindGroupRelease(g_host.bind_group);
    if (g_host.shadow_sampler) g_api.wgpuSamplerRelease(g_host.shadow_sampler);
    if (g_host.sampler) g_api.wgpuSamplerRelease(g_host.sampler);
    if (g_host.shadow_view) g_api.wgpuTextureViewRelease(g_host.shadow_view);
    if (g_host.shadow_tex) g_api.wgpuTextureRelease(g_host.shadow_tex);
    if (g_host.atlas_view) g_api.wgpuTextureViewRelease(g_host.atlas_view);
    if (g_host.atlas_tex) g_api.wgpuTextureRelease(g_host.atlas_tex);
    if (g_host.uniform_buf) g_api.wgpuBufferRelease(g_host.uniform_buf);
    if (g_host.hud_pipeline) g_api.wgpuRenderPipelineRelease(g_host.hud_pipeline);
    if (g_host.particle_pipeline) g_api.wgpuRenderPipelineRelease(g_host.particle_pipeline);
    if (g_host.weather_pipeline) g_api.wgpuRenderPipelineRelease(g_host.weather_pipeline);
    if (g_host.translucent_pipeline) g_api.wgpuRenderPipelineRelease(g_host.translucent_pipeline);
    if (g_host.cutout_pipeline) g_api.wgpuRenderPipelineRelease(g_host.cutout_pipeline);
    if (g_host.pipeline) g_api.wgpuRenderPipelineRelease(g_host.pipeline);
    if (g_host.sky_pipeline) g_api.wgpuRenderPipelineRelease(g_host.sky_pipeline);
    if (g_host.shadow_cutout_pipeline) g_api.wgpuRenderPipelineRelease(g_host.shadow_cutout_pipeline);
    if (g_host.shadow_opaque_pipeline) g_api.wgpuRenderPipelineRelease(g_host.shadow_opaque_pipeline);
    if (g_host.main_pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.main_pipe_layout);
    if (g_host.pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.pipe_layout);
    if (g_host.main_bgl) g_api.wgpuBindGroupLayoutRelease(g_host.main_bgl);
    if (g_host.bgl) g_api.wgpuBindGroupLayoutRelease(g_host.bgl);
    if (g_host.hud_shader) g_api.wgpuShaderModuleRelease(g_host.hud_shader);
    if (g_host.particle_shader) g_api.wgpuShaderModuleRelease(g_host.particle_shader);
    if (g_host.weather_shader) g_api.wgpuShaderModuleRelease(g_host.weather_shader);
    if (g_host.shader) g_api.wgpuShaderModuleRelease(g_host.shader);
    if (g_host.shadow_shader) g_api.wgpuShaderModuleRelease(g_host.shadow_shader);
    if (g_host.sky_shader) g_api.wgpuShaderModuleRelease(g_host.sky_shader);
    if (g_host.queue) g_api.wgpuQueueRelease(g_host.queue);
    if (g_host.device) g_api.wgpuDeviceRelease(g_host.device);
    if (g_host.adapter) g_api.wgpuAdapterRelease(g_host.adapter);
    if (g_host.instance) g_api.wgpuInstanceRelease(g_host.instance);
    memset(&g_host, 0, sizeof(g_host));
    return 0;
}

int32_t wgpu_host_init(uint32_t width, uint32_t height) {
    int lrc = load_wgpu_api();
    if (lrc != 0) return lrc;
    wgpu_host_shutdown();
    if (width == 0 || height == 0) return -1;

    WGPUInstanceDescriptor idesc = WGPU_INSTANCE_DESCRIPTOR_INIT;
    g_host.instance = g_api.wgpuCreateInstance(&idesc);
    if (!g_host.instance) return -2;

    WGPURequestAdapterOptions aopt = WGPU_REQUEST_ADAPTER_OPTIONS_INIT;
    aopt.powerPreference = WGPUPowerPreference_HighPerformance;
    AdapterReq areq = { NULL, 0 };
    WGPURequestAdapterCallbackInfo acb = WGPU_REQUEST_ADAPTER_CALLBACK_INFO_INIT;
    acb.mode = WGPUCallbackMode_AllowSpontaneous; acb.callback = on_adapter; acb.userdata1 = &areq;
    g_api.wgpuInstanceRequestAdapter(g_host.instance, &aopt, acb);
    if (!areq.adapter) {
        aopt.forceFallbackAdapter = WGPU_TRUE;
        g_api.wgpuInstanceRequestAdapter(g_host.instance, &aopt, acb);
    }
    if (!areq.adapter) return -3;
    g_host.adapter = areq.adapter;

    WGPUAdapterInfo info = WGPU_ADAPTER_INFO_INIT;
    if (g_api.wgpuAdapterGetInfo(g_host.adapter, &info) == WGPUStatus_Success) {
        size_t n = info.device.length;
        if (n >= sizeof(g_host.adapter_name)) n = sizeof(g_host.adapter_name) - 1;
        if (info.device.data && n > 0) memcpy(g_host.adapter_name, info.device.data, n);
        g_host.adapter_name[n] = '\0';
        g_api.wgpuAdapterInfoFreeMembers(info);
    }

    WGPUDeviceDescriptor ddesc = WGPU_DEVICE_DESCRIPTOR_INIT;
    ddesc.label = sv("mc_hyper_blood_device");
    DeviceReq dreq = { NULL, 0 };
    WGPURequestDeviceCallbackInfo dcb = WGPU_REQUEST_DEVICE_CALLBACK_INFO_INIT;
    dcb.mode = WGPUCallbackMode_AllowSpontaneous; dcb.callback = on_device; dcb.userdata1 = &dreq;
    g_api.wgpuAdapterRequestDevice(g_host.adapter, &ddesc, dcb);
    if (!dreq.device) return -4;
    g_host.device = dreq.device;
    g_host.queue = g_api.wgpuDeviceGetQueue(g_host.device);

    /* Base Bind Group Layout (sky, shadow pass, HUD): 0 = uniforms, 1 = atlas_tex, 2 = atlas_samp */
    WGPUBindGroupLayoutEntry bgle[3] = {
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT
    };
    bgle[0].binding = 0; bgle[0].visibility = WGPUShaderStage_Vertex | WGPUShaderStage_Fragment;
    bgle[0].buffer.type = WGPUBufferBindingType_Uniform;
    bgle[1].binding = 1; bgle[1].visibility = WGPUShaderStage_Fragment;
    bgle[1].texture.sampleType = WGPUTextureSampleType_Float;
    bgle[1].texture.viewDimension = WGPUTextureViewDimension_2D;
    bgle[2].binding = 2; bgle[2].visibility = WGPUShaderStage_Fragment;
    bgle[2].sampler.type = WGPUSamplerBindingType_Filtering;
    WGPUBindGroupLayoutDescriptor bgld = WGPU_BIND_GROUP_LAYOUT_DESCRIPTOR_INIT;
    bgld.entryCount = 3; bgld.entries = bgle;
    g_host.bgl = g_api.wgpuDeviceCreateBindGroupLayout(g_host.device, &bgld);

    WGPUPipelineLayoutDescriptor pld = WGPU_PIPELINE_LAYOUT_DESCRIPTOR_INIT;
    pld.bindGroupLayoutCount = 1; pld.bindGroupLayouts = &g_host.bgl;
    g_host.pipe_layout = g_api.wgpuDeviceCreatePipelineLayout(g_host.device, &pld);

    /* Main Voxel Bind Group Layout: adds binding 3 = shadow_tex (depth) & binding 4 = shadow_samp (comparison) */
    WGPUBindGroupLayoutEntry mbgle[5] = {
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT,
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT,
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT
    };
    mbgle[0] = bgle[0]; mbgle[1] = bgle[1]; mbgle[2] = bgle[2];
    mbgle[3].binding = 3; mbgle[3].visibility = WGPUShaderStage_Fragment;
    mbgle[3].texture.sampleType = WGPUTextureSampleType_Depth;
    mbgle[3].texture.viewDimension = WGPUTextureViewDimension_2D;
    mbgle[4].binding = 4; mbgle[4].visibility = WGPUShaderStage_Fragment;
    mbgle[4].sampler.type = WGPUSamplerBindingType_Comparison;
    WGPUBindGroupLayoutDescriptor mbgld = WGPU_BIND_GROUP_LAYOUT_DESCRIPTOR_INIT;
    mbgld.entryCount = 5; mbgld.entries = mbgle;
    g_host.main_bgl = g_api.wgpuDeviceCreateBindGroupLayout(g_host.device, &mbgld);

    WGPUPipelineLayoutDescriptor mpld = WGPU_PIPELINE_LAYOUT_DESCRIPTOR_INIT;
    mpld.bindGroupLayoutCount = 1; mpld.bindGroupLayouts = &g_host.main_bgl;
    g_host.main_pipe_layout = g_api.wgpuDeviceCreatePipelineLayout(g_host.device, &mpld);

    /* 0. 2048x2048 Directional Sun Shadow Map pipelines (Opaque + Alpha-Cutout) */
    WGPUShaderSourceWGSL shwgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    shwgsl.code = sv(SHADOW_WGSL);
    WGPUShaderModuleDescriptor shsmd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    shsmd.nextInChain = &shwgsl.chain;
    g_host.shadow_shader = g_api.wgpuDeviceCreateShaderModule(g_host.device, &shsmd);
    if (!g_host.shadow_shader) return -19;

    WGPUVertexAttribute sh_pos_attr = { NULL, WGPUVertexFormat_Float32x3, 0, 0 };
    WGPUVertexBufferLayout sh_pos_vbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    sh_pos_vbl.stepMode = WGPUVertexStepMode_Vertex; sh_pos_vbl.arrayStride = 24;
    sh_pos_vbl.attributeCount = 1; sh_pos_vbl.attributes = &sh_pos_attr;

    WGPUVertexAttribute sh_attrs[4] = {
        { NULL, WGPUVertexFormat_Float32x3, 0,  0 },
        { NULL, WGPUVertexFormat_Uint32,    12, 1 },
        { NULL, WGPUVertexFormat_Uint32,    16, 2 },
        { NULL, WGPUVertexFormat_Uint32,    20, 3 }
    };
    WGPUVertexBufferLayout sh_vbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    sh_vbl.stepMode = WGPUVertexStepMode_Vertex; sh_vbl.arrayStride = 24;
    sh_vbl.attributeCount = 4; sh_vbl.attributes = sh_attrs;

    WGPUDepthStencilState sh_depth = WGPU_DEPTH_STENCIL_STATE_INIT;
    sh_depth.format = WGPUTextureFormat_Depth32Float;
    sh_depth.depthWriteEnabled = WGPUOptionalBool_True;
    sh_depth.depthCompare = WGPUCompareFunction_Less;
    sh_depth.depthBias = 2;
    sh_depth.depthBiasSlopeScale = 2.0f;
    sh_depth.depthBiasClamp = 0.0f;

    WGPURenderPipelineDescriptor shop = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    shop.layout = g_host.pipe_layout;
    shop.vertex.module = g_host.shadow_shader; shop.vertex.entryPoint = sv("vs_shadow_opaque");
    shop.vertex.bufferCount = 1; shop.vertex.buffers = &sh_pos_vbl;
    shop.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    shop.primitive.frontFace = WGPUFrontFace_CCW; shop.primitive.cullMode = WGPUCullMode_None;
    shop.depthStencil = &sh_depth; shop.multisample.count = 1; shop.multisample.mask = 0xFFFFFFFFu;
    shop.fragment = NULL;
    g_host.shadow_opaque_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &shop);
    if (!g_host.shadow_opaque_pipeline) return -20;

    WGPUFragmentState shcfrag = WGPU_FRAGMENT_STATE_INIT;
    shcfrag.module = g_host.shadow_shader; shcfrag.entryPoint = sv("fs_shadow_cutout");
    shcfrag.targetCount = 0; shcfrag.targets = NULL;
    WGPURenderPipelineDescriptor shcp = shop;
    shcp.vertex.entryPoint = sv("vs_shadow_cutout");
    shcp.vertex.buffers = &sh_vbl;
    shcp.fragment = &shcfrag;
    g_host.shadow_cutout_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &shcp);
    if (!g_host.shadow_cutout_pipeline) return -21;

    /* 1. Sky Dome + Mojang Sun pipeline */
    WGPUShaderSourceWGSL swgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    swgsl.code = sv(SKY_WGSL);
    WGPUShaderModuleDescriptor ssmd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    ssmd.nextInChain = &swgsl.chain;
    g_host.sky_shader = g_api.wgpuDeviceCreateShaderModule(g_host.device, &ssmd);
    if (!g_host.sky_shader) return -15;

    WGPUColorTargetState sct = WGPU_COLOR_TARGET_STATE_INIT;
    sct.format = WGPUTextureFormat_BGRA8Unorm; sct.writeMask = WGPUColorWriteMask_All;
    WGPUFragmentState sfrag = WGPU_FRAGMENT_STATE_INIT;
    sfrag.module = g_host.sky_shader; sfrag.entryPoint = sv("fs_sky"); sfrag.targetCount = 1; sfrag.targets = &sct;
    WGPUDepthStencilState sdepth = WGPU_DEPTH_STENCIL_STATE_INIT;
    sdepth.format = WGPUTextureFormat_Depth24Plus;
    sdepth.depthWriteEnabled = WGPUOptionalBool_False;
    sdepth.depthCompare = WGPUCompareFunction_Always;

    WGPURenderPipelineDescriptor srpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    srpd.layout = g_host.pipe_layout;
    srpd.vertex.module = g_host.sky_shader; srpd.vertex.entryPoint = sv("vs_sky");
    srpd.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    srpd.primitive.frontFace = WGPUFrontFace_CCW; srpd.primitive.cullMode = WGPUCullMode_None;
    srpd.depthStencil = &sdepth; srpd.multisample.count = 1; srpd.multisample.mask = 0xFFFFFFFFu;
    srpd.fragment = &sfrag;
    g_host.sky_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &srpd);
    if (!g_host.sky_pipeline) return -16;

    /* 2, 3, 4. Voxel Opaque + Cutout + Translucent pipelines */
    WGPUShaderSourceWGSL wgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    wgsl.code = sv(VOXEL_WGSL);
    WGPUShaderModuleDescriptor smd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    smd.nextInChain = &wgsl.chain;
    g_host.shader = g_api.wgpuDeviceCreateShaderModule(g_host.device, &smd);
    if (!g_host.shader) return -5;

    WGPUVertexAttribute attrs[4] = {
        { NULL, WGPUVertexFormat_Float32x3, 0,  0 },
        { NULL, WGPUVertexFormat_Uint32,    12, 1 },
        { NULL, WGPUVertexFormat_Uint32,    16, 2 },
        { NULL, WGPUVertexFormat_Uint32,    20, 3 }
    };
    WGPUVertexBufferLayout vbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    vbl.stepMode = WGPUVertexStepMode_Vertex; vbl.arrayStride = 24; vbl.attributeCount = 4; vbl.attributes = attrs;

    /* Pass 2: Opaque */
    WGPUColorTargetState ct = WGPU_COLOR_TARGET_STATE_INIT;
    ct.format = WGPUTextureFormat_BGRA8Unorm; ct.writeMask = WGPUColorWriteMask_All;
    WGPUFragmentState frag = WGPU_FRAGMENT_STATE_INIT;
    frag.module = g_host.shader; frag.entryPoint = sv("fs_opaque"); frag.targetCount = 1; frag.targets = &ct;
    WGPUDepthStencilState depth = WGPU_DEPTH_STENCIL_STATE_INIT;
    depth.format = WGPUTextureFormat_Depth24Plus; depth.depthWriteEnabled = WGPUOptionalBool_True;
    depth.depthCompare = WGPUCompareFunction_Less;

    WGPURenderPipelineDescriptor rpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    rpd.layout = g_host.main_pipe_layout;
    rpd.vertex.module = g_host.shader; rpd.vertex.entryPoint = sv("vs_main");
    rpd.vertex.bufferCount = 1; rpd.vertex.buffers = &vbl;
    rpd.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    rpd.primitive.frontFace = WGPUFrontFace_CCW; rpd.primitive.cullMode = WGPUCullMode_Back;
    rpd.depthStencil = &depth; rpd.multisample.count = 1; rpd.multisample.mask = 0xFFFFFFFFu;
    rpd.fragment = &frag;
    g_host.pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &rpd);
    if (!g_host.pipeline) return -6;

    /* Pass 3: Cutout (double-sided alpha-test for Fancy leaves, short grass, ferns, flowers, torches) */
    WGPUFragmentState cfrag = WGPU_FRAGMENT_STATE_INIT;
    cfrag.module = g_host.shader; cfrag.entryPoint = sv("fs_cutout"); cfrag.targetCount = 1; cfrag.targets = &ct;
    WGPURenderPipelineDescriptor crpd = rpd;
    crpd.primitive.cullMode = WGPUCullMode_None;
    crpd.fragment = &cfrag;
    g_host.cutout_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &crpd);
    if (!g_host.cutout_pipeline) return -17;

    /* Pass 4: Translucent (alpha-blended water, ice, stained glass, 3D Vanilla Fancy clouds) */
    WGPUBlendState blend = WGPU_BLEND_STATE_INIT;
    blend.color.operation = WGPUBlendOperation_Add;
    blend.color.srcFactor = WGPUBlendFactor_SrcAlpha;
    blend.color.dstFactor = WGPUBlendFactor_OneMinusSrcAlpha;
    blend.alpha.operation = WGPUBlendOperation_Add;
    blend.alpha.srcFactor = WGPUBlendFactor_One;
    blend.alpha.dstFactor = WGPUBlendFactor_OneMinusSrcAlpha;

    WGPUColorTargetState tct = WGPU_COLOR_TARGET_STATE_INIT;
    tct.format = WGPUTextureFormat_BGRA8Unorm; tct.writeMask = WGPUColorWriteMask_All; tct.blend = &blend;
    WGPUFragmentState tfrag = WGPU_FRAGMENT_STATE_INIT;
    tfrag.module = g_host.shader; tfrag.entryPoint = sv("fs_translucent"); tfrag.targetCount = 1; tfrag.targets = &tct;
    WGPUDepthStencilState tdepth = WGPU_DEPTH_STENCIL_STATE_INIT;
    tdepth.format = WGPUTextureFormat_Depth24Plus; tdepth.depthWriteEnabled = WGPUOptionalBool_False;
    tdepth.depthCompare = WGPUCompareFunction_Less;

    WGPURenderPipelineDescriptor trpd = rpd;
    trpd.primitive.cullMode = WGPUCullMode_Back;
    trpd.depthStencil = &tdepth;
    trpd.fragment = &tfrag;
    g_host.translucent_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &trpd);
    if (!g_host.translucent_pipeline) return -18;

    /* Pass 4.2: GPU-instanced Rain & Snow weather curtains (`rain.png`, `snow.png`) */
    WGPUShaderSourceWGSL wwgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    wwgsl.code = sv(WEATHER_WGSL);
    WGPUShaderModuleDescriptor wsmd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    wsmd.nextInChain = &wwgsl.chain;
    g_host.weather_shader = g_api.wgpuDeviceCreateShaderModule(g_host.device, &wsmd);
    if (!g_host.weather_shader) return -23;

    WGPUVertexAttribute w_vattrs[2] = {
        { NULL, WGPUVertexFormat_Float32x3, 0,  0 },
        { NULL, WGPUVertexFormat_Float32x2, 12, 1 }
    };
    WGPUVertexAttribute w_iattrs[2] = {
        { NULL, WGPUVertexFormat_Float32x4, 0,  2 },
        { NULL, WGPUVertexFormat_Float32x4, 16, 3 }
    };
    WGPUVertexBufferLayout w_vbls[2] = { WGPU_VERTEX_BUFFER_LAYOUT_INIT, WGPU_VERTEX_BUFFER_LAYOUT_INIT };
    w_vbls[0].stepMode = WGPUVertexStepMode_Vertex; w_vbls[0].arrayStride = 20;
    w_vbls[0].attributeCount = 2; w_vbls[0].attributes = w_vattrs;
    w_vbls[1].stepMode = WGPUVertexStepMode_Instance; w_vbls[1].arrayStride = 32;
    w_vbls[1].attributeCount = 2; w_vbls[1].attributes = w_iattrs;

    WGPUFragmentState wfrag = WGPU_FRAGMENT_STATE_INIT;
    wfrag.module = g_host.weather_shader; wfrag.entryPoint = sv("fs_weather"); wfrag.targetCount = 1; wfrag.targets = &tct;
    WGPURenderPipelineDescriptor wrpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    wrpd.layout = g_host.pipe_layout;
    wrpd.vertex.module = g_host.weather_shader; wrpd.vertex.entryPoint = sv("vs_weather");
    wrpd.vertex.bufferCount = 2; wrpd.vertex.buffers = w_vbls;
    wrpd.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    wrpd.primitive.frontFace = WGPUFrontFace_CCW; wrpd.primitive.cullMode = WGPUCullMode_None;
    wrpd.depthStencil = &tdepth; wrpd.multisample.count = 1; wrpd.multisample.mask = 0xFFFFFFFFu;
    wrpd.fragment = &wfrag;
    g_host.weather_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &wrpd);
    if (!g_host.weather_pipeline) return -24;

    /* Static crossed-quad unit geometry for GPU-instanced weather curtains (8 verts x 20B, 12 u16 indices) */
    static const float weather_unit_verts[40] = {
        -0.48f, 0.0f, -0.48f, 0.0f, 0.0f,
         0.48f, 0.0f,  0.48f, 1.0f, 0.0f,
         0.48f, 1.0f,  0.48f, 1.0f, 1.0f,
        -0.48f, 1.0f, -0.48f, 0.0f, 1.0f,
        -0.48f, 0.0f,  0.48f, 0.0f, 0.0f,
         0.48f, 0.0f, -0.48f, 1.0f, 0.0f,
         0.48f, 1.0f, -0.48f, 1.0f, 1.0f,
        -0.48f, 1.0f,  0.48f, 0.0f, 1.0f
    };
    static const uint16_t weather_unit_inds[12] = { 0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7 };
    WGPUBufferDescriptor wvbd = WGPU_BUFFER_DESCRIPTOR_INIT;
    wvbd.size = sizeof(weather_unit_verts); wvbd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
    g_host.weather_unit_vbo = g_api.wgpuDeviceCreateBuffer(g_host.device, &wvbd);
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.weather_unit_vbo, 0, weather_unit_verts, sizeof(weather_unit_verts));
    WGPUBufferDescriptor wibd = WGPU_BUFFER_DESCRIPTOR_INIT;
    wibd.size = sizeof(weather_unit_inds); wibd.usage = WGPUBufferUsage_Index | WGPUBufferUsage_CopyDst;
    g_host.weather_unit_ibo = g_api.wgpuDeviceCreateBuffer(g_host.device, &wibd);
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.weather_unit_ibo, 0, weather_unit_inds, sizeof(weather_unit_inds));

    /* Pass 4.3: GPU-instanced Real Mojang Particle Sprites (`flame.png`, `generic_0..7.png`) */
    WGPUShaderSourceWGSL pwgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    pwgsl.code = sv(PARTICLE_WGSL);
    WGPUShaderModuleDescriptor psmd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    psmd.nextInChain = &pwgsl.chain;
    g_host.particle_shader = g_api.wgpuDeviceCreateShaderModule(g_host.device, &psmd);
    if (!g_host.particle_shader) return -25;

    WGPUVertexAttribute p_vattrs[2] = {
        { NULL, WGPUVertexFormat_Float32x2, 0, 0 },
        { NULL, WGPUVertexFormat_Float32x2, 8, 1 }
    };
    WGPUVertexAttribute p_iattrs[2] = {
        { NULL, WGPUVertexFormat_Float32x4, 0,  2 },
        { NULL, WGPUVertexFormat_Float32x4, 16, 3 }
    };
    WGPUVertexBufferLayout p_vbls[2] = { WGPU_VERTEX_BUFFER_LAYOUT_INIT, WGPU_VERTEX_BUFFER_LAYOUT_INIT };
    p_vbls[0].stepMode = WGPUVertexStepMode_Vertex; p_vbls[0].arrayStride = 16;
    p_vbls[0].attributeCount = 2; p_vbls[0].attributes = p_vattrs;
    p_vbls[1].stepMode = WGPUVertexStepMode_Instance; p_vbls[1].arrayStride = 32;
    p_vbls[1].attributeCount = 2; p_vbls[1].attributes = p_iattrs;

    WGPUFragmentState pfrag = WGPU_FRAGMENT_STATE_INIT;
    pfrag.module = g_host.particle_shader; pfrag.entryPoint = sv("fs_particle"); pfrag.targetCount = 1; pfrag.targets = &tct;
    WGPURenderPipelineDescriptor prpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    prpd.layout = g_host.pipe_layout;
    prpd.vertex.module = g_host.particle_shader; prpd.vertex.entryPoint = sv("vs_particle");
    prpd.vertex.bufferCount = 2; prpd.vertex.buffers = p_vbls;
    prpd.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    prpd.primitive.frontFace = WGPUFrontFace_CCW; prpd.primitive.cullMode = WGPUCullMode_None;
    prpd.depthStencil = &tdepth; prpd.multisample.count = 1; prpd.multisample.mask = 0xFFFFFFFFu;
    prpd.fragment = &pfrag;
    g_host.particle_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &prpd);
    if (!g_host.particle_pipeline) return -26;

    static const float particle_unit_verts[16] = {
        -0.5f,  0.5f, 0.0f, 0.0f,
        -0.5f, -0.5f, 0.0f, 1.0f,
         0.5f, -0.5f, 1.0f, 1.0f,
         0.5f,  0.5f, 1.0f, 0.0f
    };
    static const uint16_t particle_unit_inds[6] = { 0, 1, 2, 0, 2, 3 };
    WGPUBufferDescriptor pvbd = WGPU_BUFFER_DESCRIPTOR_INIT;
    pvbd.size = sizeof(particle_unit_verts); pvbd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
    g_host.particle_unit_vbo = g_api.wgpuDeviceCreateBuffer(g_host.device, &pvbd);
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.particle_unit_vbo, 0, particle_unit_verts, sizeof(particle_unit_verts));
    WGPUBufferDescriptor pibd = WGPU_BUFFER_DESCRIPTOR_INIT;
    pibd.size = sizeof(particle_unit_inds); pibd.usage = WGPUBufferUsage_Index | WGPUBufferUsage_CopyDst;
    g_host.particle_unit_ibo = g_api.wgpuDeviceCreateBuffer(g_host.device, &pibd);
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.particle_unit_ibo, 0, particle_unit_inds, sizeof(particle_unit_inds));

    /* 5. Real Mojang 2D HUD overlay pipeline */
    WGPUShaderSourceWGSL hwgsl = WGPU_SHADER_SOURCE_WGSL_INIT;
    hwgsl.code = sv(HUD_WGSL);
    WGPUShaderModuleDescriptor hsmd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    hsmd.nextInChain = &hwgsl.chain;
    g_host.hud_shader = g_api.wgpuDeviceCreateShaderModule(g_host.device, &hsmd);
    if (!g_host.hud_shader) return -13;

    WGPUVertexAttribute hattrs[3] = {
        { NULL, WGPUVertexFormat_Float32x2, 0,  0 },
        { NULL, WGPUVertexFormat_Float32x2, 8,  1 },
        { NULL, WGPUVertexFormat_Float32x4, 16, 2 }
    };
    WGPUVertexBufferLayout hvbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    hvbl.stepMode = WGPUVertexStepMode_Vertex; hvbl.arrayStride = 32; hvbl.attributeCount = 3; hvbl.attributes = hattrs;

    WGPUColorTargetState hct = WGPU_COLOR_TARGET_STATE_INIT;
    hct.format = WGPUTextureFormat_BGRA8Unorm; hct.writeMask = WGPUColorWriteMask_All; hct.blend = &blend;
    WGPUFragmentState hfrag = WGPU_FRAGMENT_STATE_INIT;
    hfrag.module = g_host.hud_shader; hfrag.entryPoint = sv("fs_hud"); hfrag.targetCount = 1; hfrag.targets = &hct;

    WGPUDepthStencilState hdepth = WGPU_DEPTH_STENCIL_STATE_INIT;
    hdepth.format = WGPUTextureFormat_Depth24Plus;
    hdepth.depthWriteEnabled = WGPUOptionalBool_False;
    hdepth.depthCompare = WGPUCompareFunction_Always;

    WGPURenderPipelineDescriptor hrpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    hrpd.layout = g_host.pipe_layout;
    hrpd.vertex.module = g_host.hud_shader; hrpd.vertex.entryPoint = sv("vs_hud");
    hrpd.vertex.bufferCount = 1; hrpd.vertex.buffers = &hvbl;
    hrpd.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    hrpd.primitive.frontFace = WGPUFrontFace_CCW; hrpd.primitive.cullMode = WGPUCullMode_None;
    hrpd.depthStencil = &hdepth; hrpd.multisample.count = 1; hrpd.multisample.mask = 0xFFFFFFFFu;
    hrpd.fragment = &hfrag;
    g_host.hud_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &hrpd);
    if (!g_host.hud_pipeline) return -14;

    WGPUBufferDescriptor ubd = WGPU_BUFFER_DESCRIPTOR_INIT;
    ubd.size = 384; ubd.usage = WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst;
    g_host.uniform_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &ubd);

    int32_t rt_rc = create_render_targets(width, height);
    if (rt_rc != 0) return rt_rc;

    /* 2048x2048 Depth32Float directional sun shadow map + hardware PCF comparison sampler */
    WGPUTextureDescriptor shtd = WGPU_TEXTURE_DESCRIPTOR_INIT;
    shtd.size = (WGPUExtent3D){ SHADOW_MAP_SIZE, SHADOW_MAP_SIZE, 1 };
    shtd.mipLevelCount = 1; shtd.sampleCount = 1;
    shtd.dimension = WGPUTextureDimension_2D; shtd.format = WGPUTextureFormat_Depth32Float;
    shtd.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_TextureBinding;
    g_host.shadow_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &shtd);
    if (!g_host.shadow_tex) return -22;
    g_host.shadow_view = g_api.wgpuTextureCreateView(g_host.shadow_tex, NULL);

    WGPUSamplerDescriptor ssd = WGPU_SAMPLER_DESCRIPTOR_INIT;
    ssd.addressModeU = WGPUAddressMode_ClampToEdge; ssd.addressModeV = WGPUAddressMode_ClampToEdge;
    ssd.addressModeW = WGPUAddressMode_ClampToEdge;
    ssd.magFilter = WGPUFilterMode_Linear; ssd.minFilter = WGPUFilterMode_Linear;
    ssd.mipmapFilter = WGPUMipmapFilterMode_Nearest;
    ssd.compare = WGPUCompareFunction_LessEqual; ssd.maxAnisotropy = 1;
    g_host.shadow_sampler = g_api.wgpuDeviceCreateSampler(g_host.device, &ssd);

    WGPUSamplerDescriptor sd = WGPU_SAMPLER_DESCRIPTOR_INIT;
    sd.addressModeU = WGPUAddressMode_ClampToEdge; sd.addressModeV = WGPUAddressMode_ClampToEdge;
    sd.addressModeW = WGPUAddressMode_ClampToEdge; sd.magFilter = WGPUFilterMode_Nearest;
    sd.minFilter = WGPUFilterMode_Nearest; sd.mipmapFilter = WGPUMipmapFilterMode_Nearest; sd.maxAnisotropy = 1;
    g_host.sampler = g_api.wgpuDeviceCreateSampler(g_host.device, &sd);
    return 0;
}

int32_t wgpu_host_resize(uint32_t width, uint32_t height) {
    if (!g_host.device || width == 0 || height == 0) return -1;
    if (width == g_host.width && height == g_host.height) return 0;
    int32_t rc = create_render_targets(width, height);
    if (rc != 0) return rc;
    configure_attached_surface();
    return 0;
}

int32_t wgpu_host_upload_atlas(const uint8_t *rgba, size_t len, uint32_t w, uint32_t h) {
    if (!g_host.device || !rgba || len < (size_t)w * (size_t)h * 4u) return -1;
    if (g_host.main_bind_group) { g_api.wgpuBindGroupRelease(g_host.main_bind_group); g_host.main_bind_group = NULL; }
    if (g_host.bind_group) { g_api.wgpuBindGroupRelease(g_host.bind_group); g_host.bind_group = NULL; }
    if (g_host.atlas_view) { g_api.wgpuTextureViewRelease(g_host.atlas_view); g_host.atlas_view = NULL; }
    if (g_host.atlas_tex)  { g_api.wgpuTextureRelease(g_host.atlas_tex); g_host.atlas_tex = NULL; }
    WGPUTextureDescriptor td = WGPU_TEXTURE_DESCRIPTOR_INIT;
    td.size = (WGPUExtent3D){ w, h, 1 }; td.mipLevelCount = 1; td.sampleCount = 1;
    td.dimension = WGPUTextureDimension_2D; td.format = WGPUTextureFormat_RGBA8Unorm;
    td.usage = WGPUTextureUsage_TextureBinding | WGPUTextureUsage_CopyDst;
    g_host.atlas_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &td);
    g_host.atlas_view = g_api.wgpuTextureCreateView(g_host.atlas_tex, NULL);

    WGPUTexelCopyTextureInfo dst = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
    dst.texture = g_host.atlas_tex; dst.aspect = WGPUTextureAspect_All;
    WGPUTexelCopyBufferLayout layout = WGPU_TEXEL_COPY_BUFFER_LAYOUT_INIT;
    layout.bytesPerRow = w * 4u; layout.rowsPerImage = h;
    WGPUExtent3D ext = { w, h, 1 };
    g_api.wgpuQueueWriteTexture(g_host.queue, &dst, rgba, len, &layout, &ext);

    WGPUBindGroupEntry e[3] = { WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT };
    e[0].binding = 0; e[0].buffer = g_host.uniform_buf; e[0].size = UNIFORM_BYTES + 16u;
    e[1].binding = 1; e[1].textureView = g_host.atlas_view;
    e[2].binding = 2; e[2].sampler = g_host.sampler;
    WGPUBindGroupDescriptor bgd = WGPU_BIND_GROUP_DESCRIPTOR_INIT;
    bgd.layout = g_host.bgl; bgd.entryCount = 3; bgd.entries = e;
    g_host.bind_group = g_api.wgpuDeviceCreateBindGroup(g_host.device, &bgd);

    WGPUBindGroupEntry me[5] = {
        WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT,
        WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT
    };
    me[0] = e[0]; me[1] = e[1]; me[2] = e[2];
    me[3].binding = 3; me[3].textureView = g_host.shadow_view;
    me[4].binding = 4; me[4].sampler = g_host.shadow_sampler;
    WGPUBindGroupDescriptor mbgd = WGPU_BIND_GROUP_DESCRIPTOR_INIT;
    mbgd.layout = g_host.main_bgl; mbgd.entryCount = 5; mbgd.entries = me;
    g_host.main_bind_group = g_api.wgpuDeviceCreateBindGroup(g_host.device, &mbgd);
    return (g_host.bind_group && g_host.main_bind_group) ? 0 : -2;
}

int32_t wgpu_host_update_atlas_tile(uint32_t tile_id, const uint8_t *rgba, size_t len) {
    if (!g_host.device || !g_host.atlas_tex || !rgba || len < 16u * 16u * 4u || tile_id >= 2048u) return -1;
    uint32_t ox = (tile_id & 63u) * 16u;
    uint32_t oy = ((tile_id >> 6u) & 31u) * 16u;
    WGPUTexelCopyTextureInfo dst = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
    dst.texture = g_host.atlas_tex;
    dst.aspect = WGPUTextureAspect_All;
    dst.origin = (WGPUOrigin3D){ ox, oy, 0u };
    WGPUTexelCopyBufferLayout layout = WGPU_TEXEL_COPY_BUFFER_LAYOUT_INIT;
    layout.bytesPerRow = 16u * 4u;
    layout.rowsPerImage = 16u;
    WGPUExtent3D ext = { 16u, 16u, 1u };
    g_api.wgpuQueueWriteTexture(g_host.queue, &dst, rgba, 16u * 16u * 4u, &layout, &ext);
    return 0;
}

int32_t wgpu_host_upload_mesh_slot(uint32_t slot, const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen, uint32_t icount) {
    if (!g_host.device || slot >= MAX_MESH_SLOTS) return -1;
    MeshSlot *ms = &g_host.meshes[slot];
    if (icount == 0 || !verts || !inds || vlen == 0 || ilen == 0) {
        release_mesh_slot(slot);
        return 0;
    }

    int use_pool = (slot < CHUNK_ARENA_SLOT_LIMIT);
    uint64_t v_aligned = (((uint64_t)vlen + 23u) / 24u) * 24u;
    WGPUBuffer vbo = NULL;
    uint64_t vbo_off = 0;
    uint64_t vbo_cap = v_aligned;
    uint8_t vbo_pooled = 0;

    if (use_pool && ms->vbo_pooled && ms->vbo && v_aligned <= ms->vbo_cap) {
        vbo = ms->vbo;
        vbo_off = ms->vbo_offset;
        vbo_cap = ms->vbo_cap;
        vbo_pooled = 1;
    } else {
        if (ms->vbo && !ms->vbo_pooled) { g_api.wgpuBufferRelease(ms->vbo); }
        ms->vbo = NULL; ms->vbo_pooled = 0;
        if (use_pool && alloc_from_arena(g_host.vbo_pages, &g_host.vbo_page_count, VBO_PAGE_BYTES, WGPUBufferUsage_Vertex, v_aligned, &vbo, &vbo_off)) {
            vbo_pooled = 1;
            vbo_cap = v_aligned;
        } else {
            WGPUBufferDescriptor vbd = WGPU_BUFFER_DESCRIPTOR_INIT;
            vbd.size = v_aligned; vbd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
            vbo = g_api.wgpuDeviceCreateBuffer(g_host.device, &vbd);
            if (!vbo) {
                release_mesh_slot(slot);
                return -2;
            }
            vbo_off = 0;
            vbo_cap = v_aligned;
            vbo_pooled = 0;
        }
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, vbo, vbo_off, verts, (vlen + 3u) & ~3u);

    size_t vcount = vlen / 24u;
    int can_u16 = (vcount <= 65535u && ilen >= (size_t)icount * 4u);
    uint64_t i_aligned = can_u16 ? (((uint64_t)icount * 2u + 3u) & ~3u) : (((uint64_t)ilen + 3u) & ~3u);
    WGPUIndexFormat ifmt = can_u16 ? WGPUIndexFormat_Uint16 : WGPUIndexFormat_Uint32;

    WGPUBuffer ibo = NULL;
    uint64_t ibo_off = 0;
    uint64_t ibo_cap = i_aligned;
    uint8_t ibo_pooled = 0;

    if (use_pool && ms->ibo_pooled && ms->ibo && i_aligned <= ms->ibo_cap) {
        ibo = ms->ibo;
        ibo_off = ms->ibo_offset;
        ibo_cap = ms->ibo_cap;
        ibo_pooled = 1;
    } else {
        if (ms->ibo && !ms->ibo_pooled) { g_api.wgpuBufferRelease(ms->ibo); }
        ms->ibo = NULL; ms->ibo_pooled = 0;
        if (use_pool && alloc_from_arena(g_host.ibo_pages, &g_host.ibo_page_count, IBO_PAGE_BYTES, WGPUBufferUsage_Index, i_aligned, &ibo, &ibo_off)) {
            ibo_pooled = 1;
            ibo_cap = i_aligned;
        } else {
            WGPUBufferDescriptor ibd = WGPU_BUFFER_DESCRIPTOR_INIT;
            ibd.size = i_aligned; ibd.usage = WGPUBufferUsage_Index | WGPUBufferUsage_CopyDst;
            ibo = g_api.wgpuDeviceCreateBuffer(g_host.device, &ibd);
            if (!ibo) {
                if (!vbo_pooled) g_api.wgpuBufferRelease(vbo);
                ms->vbo = NULL; ms->vbo_pooled = 0; ms->active = 0; ms->index_count = 0;
                return -3;
            }
            ibo_off = 0;
            ibo_cap = i_aligned;
            ibo_pooled = 0;
        }
    }

    if (can_u16) {
        uint16_t *tmp = (uint16_t *)malloc((size_t)i_aligned);
        if (tmp) {
            const uint32_t *src32 = (const uint32_t *)inds;
            for (uint32_t ii = 0; ii < icount; ii++) {
                tmp[ii] = (uint16_t)src32[ii];
            }
            if ((icount & 1u) != 0u) tmp[icount] = 0u;
            g_api.wgpuQueueWriteBuffer(g_host.queue, ibo, ibo_off, tmp, (size_t)i_aligned);
            free(tmp);
        } else {
            /* OOM fallback: re-upload as u32 in a dedicated buffer */
            if (!ibo_pooled) g_api.wgpuBufferRelease(ibo);
            WGPUBufferDescriptor ibd = WGPU_BUFFER_DESCRIPTOR_INIT;
            i_aligned = ((uint64_t)ilen + 3u) & ~3u;
            ibd.size = i_aligned; ibd.usage = WGPUBufferUsage_Index | WGPUBufferUsage_CopyDst;
            ibo = g_api.wgpuDeviceCreateBuffer(g_host.device, &ibd);
            if (!ibo) {
                if (!vbo_pooled) g_api.wgpuBufferRelease(vbo);
                ms->vbo = NULL; ms->vbo_pooled = 0; ms->active = 0; ms->index_count = 0;
                return -3;
            }
            ibo_off = 0; ibo_cap = i_aligned; ibo_pooled = 0; ifmt = WGPUIndexFormat_Uint32;
            g_api.wgpuQueueWriteBuffer(g_host.queue, ibo, 0, inds, (size_t)i_aligned);
        }
    } else {
        g_api.wgpuQueueWriteBuffer(g_host.queue, ibo, ibo_off, inds, (size_t)i_aligned);
    }

    ms->vbo = vbo;
    ms->vbo_offset = vbo_off;
    ms->vbo_size = v_aligned;
    ms->vbo_cap = vbo_cap;
    ms->vbo_pooled = vbo_pooled;
    ms->ibo = ibo;
    ms->ibo_offset = ibo_off;
    ms->ibo_size = i_aligned;
    ms->ibo_cap = ibo_cap;
    ms->ibo_pooled = ibo_pooled;
    ms->index_count = icount;
    ms->index_fmt = ifmt;
    ms->active = 1;
    if (slot + 1u > g_host.max_slot_used) {
        g_host.max_slot_used = slot + 1u;
    }
    return 0;
}

int32_t wgpu_host_clear_mesh_slot(uint32_t slot) {
    if (!g_host.device || slot >= MAX_MESH_SLOTS) return -1;
    release_mesh_slot(slot);
    return 0;
}

int32_t wgpu_host_flush_uploads(void) {
    if (!g_host.device || !g_host.queue) return -1;
    g_api.wgpuQueueSubmit(g_host.queue, 0, NULL);
    g_api.wgpuDevicePoll(g_host.device, WGPU_TRUE, NULL);
    return 0;
}

int32_t wgpu_host_upload_mesh(const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen, uint32_t icount) {
    return wgpu_host_upload_mesh_slot(0u, verts, vlen, inds, ilen, icount);
}

int32_t wgpu_host_set_draw_list(const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device) return -1;
    if (count == 0 || !slots_le || len < (size_t)count * 4u) {
        g_host.draw_list_count = 0;
        g_host.draw_list_active = (count == 0 && slots_le != NULL) ? 1u : 0u;
        return 0;
    }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS;
    memcpy(g_host.draw_list, slots_le, (size_t)count * 4u);
    g_host.draw_list_count = count;
    g_host.draw_list_active = 1u;
    return 0;
}

int32_t wgpu_host_set_cutout_draw_list(const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device) return -1;
    if (count == 0 || !slots_le || len < (size_t)count * 4u) {
        g_host.cutout_list_count = 0;
        return 0;
    }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS;
    memcpy(g_host.cutout_list, slots_le, (size_t)count * 4u);
    g_host.cutout_list_count = count;
    return 0;
}

int32_t wgpu_host_set_translucent_draw_list(const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device) return -1;
    if (count == 0 || !slots_le || len < (size_t)count * 4u) {
        g_host.translucent_list_count = 0;
        return 0;
    }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS;
    memcpy(g_host.translucent_list, slots_le, (size_t)count * 4u);
    g_host.translucent_list_count = count;
    return 0;
}

int32_t wgpu_host_set_shadow_opaque_draw_list(const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device) return -1;
    if (count == 0 || !slots_le || len < (size_t)count * 4u) {
        g_host.shadow_opaque_count = 0;
        g_host.shadow_list_active = (count == 0 && slots_le != NULL) ? 1u : 0u;
        return 0;
    }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS;
    memcpy(g_host.shadow_opaque_list, slots_le, (size_t)count * 4u);
    g_host.shadow_opaque_count = count;
    g_host.shadow_list_active = 1u;
    return 0;
}

int32_t wgpu_host_set_shadow_cutout_draw_list(const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device) return -1;
    if (count == 0 || !slots_le || len < (size_t)count * 4u) {
        g_host.shadow_cutout_count = 0;
        return 0;
    }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS;
    memcpy(g_host.shadow_cutout_list, slots_le, (size_t)count * 4u);
    g_host.shadow_cutout_count = count;
    return 0;
}

int32_t wgpu_host_upload_hud(const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen, uint32_t icount) {
    if (!g_host.device) return -1;
    if (g_host.hud_ibo) { g_api.wgpuBufferRelease(g_host.hud_ibo); g_host.hud_ibo = NULL; }
    if (g_host.hud_vbo) { g_api.wgpuBufferRelease(g_host.hud_vbo); g_host.hud_vbo = NULL; }
    g_host.hud_index_count = 0;
    if (icount == 0 || !verts || !inds || vlen == 0 || ilen == 0) {
        return 0;
    }
    WGPUBufferDescriptor vbd = WGPU_BUFFER_DESCRIPTOR_INIT;
    vbd.size = (vlen + 3u) & ~3u; vbd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
    g_host.hud_vbo = g_api.wgpuDeviceCreateBuffer(g_host.device, &vbd);
    if (!g_host.hud_vbo) return -2;
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.hud_vbo, 0, verts, vlen);

    WGPUBufferDescriptor ibd = WGPU_BUFFER_DESCRIPTOR_INIT;
    ibd.size = (ilen + 3u) & ~3u; ibd.usage = WGPUBufferUsage_Index | WGPUBufferUsage_CopyDst;
    g_host.hud_ibo = g_api.wgpuDeviceCreateBuffer(g_host.device, &ibd);
    if (!g_host.hud_ibo) {
        g_api.wgpuBufferRelease(g_host.hud_vbo);
        g_host.hud_vbo = NULL;
        return -3;
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.hud_ibo, 0, inds, ilen);
    g_host.hud_index_count = icount;
    return 0;
}

int32_t wgpu_host_upload_weather(
    const uint8_t *instances,
    size_t ilen,
    uint32_t instance_count,
    float rain_level,
    float anim_time,
    float thunder_level
) {
    if (!g_host.device) return -1;
    g_host.weather_params[0] = rain_level;
    g_host.weather_params[1] = anim_time;
    g_host.weather_params[2] = thunder_level;
    g_host.weather_params[3] = 0.0f;
    if (instance_count == 0 || !instances || ilen < (size_t)instance_count * 32u) {
        g_host.weather_inst_count = 0;
        return 0;
    }
    uint64_t need = ((uint64_t)instance_count * 32u + 3u) & ~3u;
    if (!g_host.weather_inst_buf || need > g_host.weather_inst_cap) {
        if (g_host.weather_inst_buf) g_api.wgpuBufferRelease(g_host.weather_inst_buf);
        uint64_t cap = need < 32768u ? 32768u : need;
        WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT;
        bd.size = cap; bd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
        g_host.weather_inst_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &bd);
        if (!g_host.weather_inst_buf) { g_host.weather_inst_cap = 0; g_host.weather_inst_count = 0; return -2; }
        g_host.weather_inst_cap = cap;
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.weather_inst_buf, 0, instances, (size_t)need);
    g_host.weather_inst_count = instance_count;
    return 0;
}

int32_t wgpu_host_upload_particles(
    const uint8_t *instances,
    size_t ilen,
    uint32_t instance_count,
    float anim_time
) {
    if (!g_host.device) return -1;
    g_host.weather_params[1] = anim_time;
    if (instance_count == 0 || !instances || ilen < (size_t)instance_count * 32u) {
        g_host.particle_inst_count = 0;
        return 0;
    }
    uint64_t need = ((uint64_t)instance_count * 32u + 3u) & ~3u;
    if (!g_host.particle_inst_buf || need > g_host.particle_inst_cap) {
        if (g_host.particle_inst_buf) g_api.wgpuBufferRelease(g_host.particle_inst_buf);
        uint64_t cap = need < 32768u ? 32768u : need;
        WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT;
        bd.size = cap; bd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
        g_host.particle_inst_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &bd);
        if (!g_host.particle_inst_buf) { g_host.particle_inst_cap = 0; g_host.particle_inst_count = 0; return -2; }
        g_host.particle_inst_cap = cap;
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.particle_inst_buf, 0, instances, (size_t)need);
    g_host.particle_inst_count = instance_count;
    return 0;
}

static void draw_slot_list(WGPURenderPassEncoder pass, const uint32_t *list, uint32_t count) {
    WGPUBuffer cur_vbo = NULL;
    WGPUBuffer cur_ibo = NULL;
    WGPUIndexFormat cur_ifmt = WGPUIndexFormat_Undefined;
    for (uint32_t j = 0; j < count; j++) {
        uint32_t slot = list[j];
        if (slot >= MAX_MESH_SLOTS) continue;
        MeshSlot *ms = &g_host.meshes[slot];
        if (!ms->active || !ms->vbo || !ms->ibo || ms->index_count == 0) continue;
        if (ms->vbo != cur_vbo) {
            g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, ms->vbo, 0, WGPU_WHOLE_SIZE);
            cur_vbo = ms->vbo;
        }
        if (ms->ibo != cur_ibo || ms->index_fmt != cur_ifmt) {
            g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, ms->ibo, ms->index_fmt, 0, WGPU_WHOLE_SIZE);
            cur_ibo = ms->ibo;
            cur_ifmt = ms->index_fmt;
        }
        uint32_t first_idx = (uint32_t)(ms->ibo_offset / (ms->index_fmt == WGPUIndexFormat_Uint16 ? 2u : 4u));
        int32_t base_vtx = (int32_t)(ms->vbo_offset / 24u);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, first_idx, base_vtx, 0);
    }
}

static int32_t encode_and_submit(WGPUTextureView view, const uint8_t *uni, size_t ulen, int do_readback, uint32_t bpr) {
    if (!g_host.device || !g_host.bind_group || !g_host.main_bind_group || ulen < UNIFORM_BYTES) return -1;
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.uniform_buf, 0, uni, ulen);
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.uniform_buf, UNIFORM_BYTES, g_host.weather_params, sizeof(g_host.weather_params));

    WGPUCommandEncoder enc = g_api.wgpuDeviceCreateCommandEncoder(g_host.device, NULL);

    /* Pass 0: 2048x2048 Directional PCF Sun Shadow Map (skipped in Nether/End when shadow_strength == 0) */
    float shadow_strength = 1.0f;
    memcpy(&shadow_strength, uni + 232, sizeof(float));
    if (shadow_strength > 0.001f && g_host.shadow_view && g_host.shadow_opaque_pipeline && g_host.shadow_cutout_pipeline) {
        WGPURenderPassDepthStencilAttachment sda = WGPU_RENDER_PASS_DEPTH_STENCIL_ATTACHMENT_INIT;
        sda.view = g_host.shadow_view;
        sda.depthLoadOp = WGPULoadOp_Clear;
        sda.depthStoreOp = WGPUStoreOp_Store;
        sda.depthClearValue = 1.0f;

        WGPURenderPassDescriptor srp = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
        srp.colorAttachmentCount = 0;
        srp.colorAttachments = NULL;
        srp.depthStencilAttachment = &sda;

        WGPURenderPassEncoder spass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &srp);
        g_api.wgpuRenderPassEncoderSetBindGroup(spass, 0, g_host.bind_group, 0, NULL);

        g_api.wgpuRenderPassEncoderSetPipeline(spass, g_host.shadow_opaque_pipeline);
        if (g_host.shadow_list_active) {
            draw_slot_list(spass, g_host.shadow_opaque_list, g_host.shadow_opaque_count);
        } else if (g_host.draw_list_active) {
            draw_slot_list(spass, g_host.draw_list, g_host.draw_list_count);
        }

        const uint32_t *scut_list = g_host.shadow_list_active ? g_host.shadow_cutout_list : g_host.cutout_list;
        uint32_t scut_cnt = g_host.shadow_list_active ? g_host.shadow_cutout_count : g_host.cutout_list_count;
        if (scut_cnt > 0) {
            g_api.wgpuRenderPassEncoderSetPipeline(spass, g_host.shadow_cutout_pipeline);
            draw_slot_list(spass, scut_list, scut_cnt);
        }

        g_api.wgpuRenderPassEncoderEnd(spass);
        g_api.wgpuRenderPassEncoderRelease(spass);
    }

    WGPURenderPassColorAttachment ca = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT;
    ca.view = view; ca.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED;
    ca.loadOp = WGPULoadOp_Clear; ca.storeOp = WGPUStoreOp_Store;
    ca.clearValue = (WGPUColor){ 0.471, 0.655, 1.0, 1.0 };

    WGPURenderPassDepthStencilAttachment da = WGPU_RENDER_PASS_DEPTH_STENCIL_ATTACHMENT_INIT;
    da.view = g_host.depth_view; da.depthLoadOp = WGPULoadOp_Clear;
    da.depthStoreOp = WGPUStoreOp_Store; da.depthClearValue = 1.0f;

    WGPURenderPassDescriptor rp = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
    rp.colorAttachmentCount = 1; rp.colorAttachments = &ca; rp.depthStencilAttachment = &da;

    WGPURenderPassEncoder pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);

    /* Pass 1: Vanilla Overworld Sky Dome + Mojang Sun */
    if (g_host.sky_pipeline) {
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.sky_pipeline);
        g_api.wgpuRenderPassEncoderDraw(pass, 3, 1, 0, 0);
    }

    /* Pass 2: Opaque Terrain + Selection Outline (with PCF sun shadows & warm torch glow) */
    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.main_bind_group, 0, NULL);
    g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.pipeline);
    if (g_host.draw_list_active) {
        draw_slot_list(pass, g_host.draw_list, g_host.draw_list_count);
    } else {
        for (uint32_t i = 0; i < g_host.max_slot_used && i < MAX_MESH_SLOTS; i++) {
            MeshSlot *ms = &g_host.meshes[i];
            if (!ms->active || !ms->vbo || !ms->ibo || ms->index_count == 0) continue;
            g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, ms->vbo, ms->vbo_offset, ms->vbo_size);
            g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, ms->ibo, ms->index_fmt, ms->ibo_offset, ms->ibo_size);
            g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, 0, 0, 0);
        }
    }

    /* Pass 3: Cutout (Fancy leaves, grass, ferns, flowers, torches, glass, villagers, iron golems, mobs) */
    if (g_host.cutout_pipeline && g_host.cutout_list_count > 0) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline);
        draw_slot_list(pass, g_host.cutout_list, g_host.cutout_list_count);
    }

    /* Pass 4: Translucent (water, ice, stained glass, 3D Vanilla Fancy clouds, crystal beams, cracks) */
    if (g_host.translucent_pipeline && g_host.translucent_list_count > 0) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.translucent_pipeline);
        draw_slot_list(pass, g_host.translucent_list, g_host.translucent_list_count);
    }

    /* Pass 4.2: GPU-instanced Weather Curtains (`environment/rain.png`, `environment/snow.png`) */
    if (g_host.weather_pipeline && g_host.weather_inst_count > 0 && g_host.weather_inst_buf && g_host.weather_unit_vbo && g_host.weather_unit_ibo) {
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.weather_pipeline);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, g_host.weather_unit_vbo, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 1, g_host.weather_inst_buf, 0, (uint64_t)g_host.weather_inst_count * 32u);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, g_host.weather_unit_ibo, WGPUIndexFormat_Uint16, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, 12, g_host.weather_inst_count, 0, 0, 0);
    }

    /* Pass 4.3: GPU-instanced Real Mojang Particle Sprites (`flame.png`, `generic_0..7.png`) */
    if (g_host.particle_pipeline && g_host.particle_inst_count > 0 && g_host.particle_inst_buf && g_host.particle_unit_vbo && g_host.particle_unit_ibo) {
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.particle_pipeline);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, g_host.particle_unit_vbo, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 1, g_host.particle_inst_buf, 0, (uint64_t)g_host.particle_inst_count * 32u);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, g_host.particle_unit_ibo, WGPUIndexFormat_Uint16, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, 6, g_host.particle_inst_count, 0, 0, 0);
    }

    MeshSlot *vm = &g_host.meshes[VIEWMODEL_GPU_SLOT];
    if (g_host.cutout_pipeline && vm->active && vm->vbo && vm->ibo && vm->index_count > 0) {
        /* End world pass and start a lightweight overlay pass with cleared depth so the
         * first-person held block/tool viewmodel depth-tests against itself cleanly without
         * clipping into nearby terrain walls! */
        g_api.wgpuRenderPassEncoderEnd(pass);
        g_api.wgpuRenderPassEncoderRelease(pass);

        WGPURenderPassColorAttachment ca2 = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT;
        ca2.view = view; ca2.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED;
        ca2.loadOp = WGPULoadOp_Load; ca2.storeOp = WGPUStoreOp_Store;

        WGPURenderPassDepthStencilAttachment da2 = WGPU_RENDER_PASS_DEPTH_STENCIL_ATTACHMENT_INIT;
        da2.view = g_host.depth_view; da2.depthLoadOp = WGPULoadOp_Clear;
        da2.depthStoreOp = WGPUStoreOp_Store; da2.depthClearValue = 1.0f;

        WGPURenderPassDescriptor rp2 = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
        rp2.colorAttachmentCount = 1; rp2.colorAttachments = &ca2; rp2.depthStencilAttachment = &da2;

        pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp2);
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.main_bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, vm->vbo, vm->vbo_offset, vm->vbo_size);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, vm->ibo, vm->index_fmt, vm->ibo_offset, vm->ibo_size);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, vm->index_count, 1, 0, 0, 0);
    }

    /* Pass 5: Real Mojang 2D HUD (crosshair, hotbar, survival hearts/armor/hunger/air/XP, live chat) */
    if (g_host.hud_pipeline && g_host.hud_vbo && g_host.hud_ibo && g_host.hud_index_count > 0) {
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.hud_pipeline);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, g_host.hud_vbo, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, g_host.hud_ibo, WGPUIndexFormat_Uint32, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, g_host.hud_index_count, 1, 0, 0, 0);
    }

    g_api.wgpuRenderPassEncoderEnd(pass);
    g_api.wgpuRenderPassEncoderRelease(pass);

    if (do_readback) {
        WGPUTexelCopyTextureInfo src = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
        src.texture = g_host.color_tex; src.aspect = WGPUTextureAspect_All;
        WGPUTexelCopyBufferInfo dst = WGPU_TEXEL_COPY_BUFFER_INFO_INIT;
        dst.buffer = g_host.readback_buf; dst.layout.bytesPerRow = bpr; dst.layout.rowsPerImage = g_host.height;
        WGPUExtent3D ext = { g_host.width, g_host.height, 1 };
        g_api.wgpuCommandEncoderCopyTextureToBuffer(enc, &src, &dst, &ext);
    }

    WGPUCommandBuffer cmd = g_api.wgpuCommandEncoderFinish(enc, NULL);
    g_api.wgpuCommandEncoderRelease(enc);
    g_api.wgpuQueueSubmit(g_host.queue, 1, &cmd);
    g_api.wgpuCommandBufferRelease(cmd);
    return 0;
}

int32_t wgpu_host_render_only(const uint8_t *uni, size_t ulen) {
    int32_t rc = encode_and_submit(g_host.color_view, uni, ulen, 0, 0);
    if (rc != 0) return rc;
    g_api.wgpuDevicePoll(g_host.device, WGPU_TRUE, NULL);
    return 0;
}

int32_t wgpu_host_render_frame(const uint8_t *uni, size_t ulen, uint8_t *out_bgra, size_t out_len, uint32_t bpr) {
    if (!out_bgra || (uint64_t)out_len < g_host.readback_size) return -2;
    if (!g_host.readback_buf) {
        WGPUBufferDescriptor rbd = WGPU_BUFFER_DESCRIPTOR_INIT;
        rbd.size = g_host.readback_size; rbd.usage = WGPUBufferUsage_CopyDst | WGPUBufferUsage_MapRead;
        g_host.readback_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &rbd);
        if (!g_host.readback_buf) return -9;
    }
    int32_t rc = encode_and_submit(g_host.color_view, uni, ulen, 1, bpr);
    if (rc != 0) return rc;
    MapReq mreq = { -1, 0 };
    WGPUBufferMapCallbackInfo mcb = WGPU_BUFFER_MAP_CALLBACK_INFO_INIT;
    mcb.mode = WGPUCallbackMode_AllowSpontaneous; mcb.callback = on_map; mcb.userdata1 = &mreq;
    g_api.wgpuBufferMapAsync(g_host.readback_buf, WGPUMapMode_Read, 0, (size_t)g_host.readback_size, mcb);
    g_api.wgpuDevicePoll(g_host.device, WGPU_TRUE, NULL);
    if (!mreq.done || mreq.status != 0) return -3;
    const void *mapped = g_api.wgpuBufferGetConstMappedRange(g_host.readback_buf, 0, (size_t)g_host.readback_size);
    if (!mapped) { g_api.wgpuBufferUnmap(g_host.readback_buf); return -4; }
    memcpy(out_bgra, mapped, (size_t)g_host.readback_size);
    g_api.wgpuBufferUnmap(g_host.readback_buf);
    return 0;
}

int32_t wgpu_host_attach_window_xlib(uint64_t display_ptr, uint64_t window_id) {
    if (!g_host.instance || !g_host.device || !display_ptr || !window_id) return -1;
    if (g_host.surface) g_api.wgpuSurfaceRelease(g_host.surface);
    WGPUSurfaceSourceXlibWindow xsrc = WGPU_SURFACE_SOURCE_XLIB_WINDOW_INIT;
    xsrc.display = (void *)(uintptr_t)display_ptr; xsrc.window = window_id;
    WGPUSurfaceDescriptor sdesc = WGPU_SURFACE_DESCRIPTOR_INIT;
    sdesc.nextInChain = &xsrc.chain;
    g_host.surface = g_api.wgpuInstanceCreateSurface(g_host.instance, &sdesc);
    if (!g_host.surface) return -2;
    configure_attached_surface();
    return 0;
}

int32_t wgpu_host_attach_window_win32(uint64_t hinstance, uint64_t hwnd) {
    if (!g_host.instance || !g_host.device || !hwnd) return -1;
    if (g_host.surface) g_api.wgpuSurfaceRelease(g_host.surface);
    WGPUSurfaceSourceWindowsHWND wsrc = WGPU_SURFACE_SOURCE_WINDOWS_HWND_INIT;
    wsrc.hinstance = (void *)(uintptr_t)hinstance; wsrc.hwnd = (void *)(uintptr_t)hwnd;
    WGPUSurfaceDescriptor sdesc = WGPU_SURFACE_DESCRIPTOR_INIT;
    sdesc.nextInChain = &wsrc.chain;
    g_host.surface = g_api.wgpuInstanceCreateSurface(g_host.instance, &sdesc);
    if (!g_host.surface) return -2;
    configure_attached_surface();
    return 0;
}

int32_t wgpu_host_present_window(const uint8_t *uni, size_t ulen) {
    if (!g_host.surface) return -1;
    WGPUSurfaceTexture st = WGPU_SURFACE_TEXTURE_INIT;
    g_api.wgpuSurfaceGetCurrentTexture(g_host.surface, &st);
    if (!st.texture ||
        (st.status != WGPUSurfaceGetCurrentTextureStatus_SuccessOptimal &&
         st.status != WGPUSurfaceGetCurrentTextureStatus_SuccessSuboptimal)) {
        if (st.texture) g_api.wgpuTextureRelease(st.texture);
        configure_attached_surface();
        return 0;
    }
    WGPUTextureView view = g_api.wgpuTextureCreateView(st.texture, NULL);
    int32_t rc = encode_and_submit(view, uni, ulen, 0, 0);
    g_api.wgpuTextureViewRelease(view);
    if (rc == 0) g_api.wgpuSurfacePresent(g_host.surface);
    g_api.wgpuTextureRelease(st.texture);
    return rc;
}

uint64_t wgpu_host_adapter_name(uint8_t *out, size_t out_len) {
    size_t n = strlen(g_host.adapter_name);
    if (!out || out_len == 0) return (uint64_t)n;
    if (n > out_len) n = out_len;
    memcpy(out, g_host.adapter_name, n);
    return (uint64_t)n;
}
