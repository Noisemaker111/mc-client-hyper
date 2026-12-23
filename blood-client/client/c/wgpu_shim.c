/* Thin C11 wgpu-native shim for MC Hyper's pure-Blood 3D Minecraft 1.21.1 client.
 * Dynamically loads libwgpu_native.so / wgpu_native.dll and renders 5 authentic passes:
 *   1. Vanilla Overworld daytime sky dome + horizon gradient + real Mojang sun.png
 *   2. Opaque chunk geometry (smooth SkyLight/BlockLight + AO + Vanilla horizon fog)
 *   3. Cutout geometry (alpha-tested Fancy leaves, short grass, ferns, flowers, torches, glass)
 *   4. Translucent geometry (alpha-blended water, ice, stained glass, 3D Vanilla Fancy clouds)
 *   5. Real Mojang 2D HUD sprites (hotbar.png, hotbar_selection.png, crosshair.png + block icons) */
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
#define VIEWMODEL_GPU_SLOT 4088u
#define UNIFORM_BYTES 160u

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

/* Fullscreen Vanilla 1.21.1 Overworld daytime sky dome + horizon gradient + real Mojang sun.png billboard. */
static const char *SKY_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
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
    "@fragment fn fs_sky(f: SOut) -> @location(0) vec4<f32> {\n"
    "  let tan_hf = u.cam_fwd.w;\n"
    "  let aspect = u.cam_right.w;\n"
    "  let ray = normalize(u.cam_fwd.xyz + f.ndc.x * aspect * tan_hf * u.cam_right.xyz + f.ndc.y * tan_hf * u.cam_up.xyz);\n"
    "  let zenith = vec3<f32>(0.471, 0.655, 1.000);\n"
    "  let horizon = vec3<f32>(0.753, 0.847, 1.000);\n"
    "  let void_col = vec3<f32>(0.640, 0.755, 0.935);\n"
    "  var col: vec3<f32>;\n"
    "  if (ray.y >= 0.0) {\n"
    "    let h = pow(1.0 - clamp(ray.y, 0.0, 1.0), 3.0);\n"
    "    col = mix(zenith, horizon, h);\n"
    "  } else {\n"
    "    let d = clamp(-ray.y * 3.5, 0.0, 1.0);\n"
    "    col = mix(horizon, void_col, d);\n"
    "  }\n"
    "  let sdir = normalize(u.sun_dir.xyz);\n"
    "  let up_ref = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(sdir.y) < 0.95);\n"
    "  let sun_u = normalize(cross(up_ref, sdir));\n"
    "  let sun_v = cross(sdir, sun_u);\n"
    "  let sd = dot(ray, sdir);\n"
    "  let sun_half = 0.14;\n"
    "  let su = (dot(ray, sun_u) / max(sd, 0.001)) / sun_half;\n"
    "  let sv = (dot(ray, sun_v) / max(sd, 0.001)) / sun_half;\n"
    "  let sun_uv = vec2<f32>((256.0 + clamp(su * 0.5 + 0.5, 0.0, 1.0) * 32.0) / 1024.0,\n"
    "                         (512.0 + clamp(0.5 - sv * 0.5, 0.0, 1.0) * 32.0) / 1024.0);\n"
    "  let sun_tex = textureSample(atlas_tex, atlas_samp, sun_uv);\n"
    "  if (sd > 0.2 && abs(su) <= 1.0 && abs(sv) <= 1.0) {\n"
    "    col = min(col + sun_tex.rgb * sun_tex.a, vec3<f32>(1.0, 1.0, 1.0));\n"
    "  }\n"
    "  return vec4<f32>(col, 1.0);\n"
    "}\n";

/* 3-pass voxel terrain + cutout + translucent + 3D clouds shader with real dual SkyLight/BlockLight. */
static const char *VOXEL_WGSL =
    "struct Uniforms {\n"
    "  vp: mat4x4<f32>,\n"
    "  cam_pos: vec4<f32>,\n"
    "  sun_dir: vec4<f32>,\n"
    "  cam_fwd: vec4<f32>,\n"
    "  cam_right: vec4<f32>,\n"
    "  cam_up: vec4<f32>,\n"
    "  atlas_info: vec4<f32>,\n"
    "};\n"
    "@group(0) @binding(0) var<uniform> u: Uniforms;\n"
    "@group(0) @binding(1) var atlas_tex: texture_2d<f32>;\n"
    "@group(0) @binding(2) var atlas_samp: sampler;\n"
    "struct VIn {\n"
    "  @location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>,\n"
    "  @location(2) tile_id: u32, @location(3) packed_color: u32, @location(4) packed_meta: u32,\n"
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
    "  o.uv = v.uv;\n"
    "  o.tile_id = v.tile_id;\n"
    "  o.tint_rgb = vec3<f32>(f32(v.packed_color & 255u), f32((v.packed_color >> 8u) & 255u), f32((v.packed_color >> 16u) & 255u)) / 255.0;\n"
    "  o.shade_ao = f32((v.packed_color >> 24u) & 255u) / 255.0;\n"
    "  o.world_pos = v.pos;\n"
    "  let sky_l = f32((v.packed_meta >> 8u) & 255u) / 255.0;\n"
    "  let blk_l = f32((v.packed_meta >> 16u) & 255u) / 255.0;\n"
    "  o.sky_blk = vec2<f32>(sky_l, blk_l);\n"
    "  o.flags = v.packed_meta;\n"
    "  return o;\n"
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
    "fn shade_and_fog(rgb: vec3<f32>, f: VOut) -> vec3<f32> {\n"
    "  let sky_rgb = vec3<f32>(0.055, 0.062, 0.082) + f.sky_blk.x * vec3<f32>(0.945, 0.945, 0.938);\n"
    "  let blk_rgb = f.sky_blk.y * vec3<f32>(1.08, 0.88, 0.60);\n"
    "  let light_rgb = max(sky_rgb, blk_rgb) * f.shade_ao;\n"
    "  let lit = rgb * f.tint_rgb * light_rgb;\n"
    "  let delta = f.world_pos - u.cam_pos.xyz;\n"
    "  let dist = max(length(delta.xz), abs(delta.y));\n"
    "  let fog_start = u.sun_dir.w;\n"
    "  let fog_end = max(fog_start + 4.0, u.cam_pos.w);\n"
    "  let t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 1.0);\n"
    "  let fog = t * t * (3.0 - 2.0 * t);\n"
    "  let horizon = vec3<f32>(0.753, 0.847, 1.000);\n"
    "  return mix(lit, horizon, fog);\n"
    "}\n"
    "@fragment fn fs_opaque(f: VOut) -> @location(0) vec4<f32> {\n"
    "  let tex = sample_voxel_tile(f);\n"
    "  if (f.tile_id == 1u) {\n"
    "    return vec4<f32>(0.04, 0.05, 0.07, 1.0);\n"
    "  }\n"
    "  return vec4<f32>(shade_and_fog(tex.rgb, f), 1.0);\n"
    "}\n"
    "@fragment fn fs_cutout(f: VOut) -> @location(0) vec4<f32> {\n"
    "  let tex = sample_voxel_tile(f);\n"
    "  if (tex.a < 0.5) {\n"
    "    discard;\n"
    "  }\n"
    "  return vec4<f32>(shade_and_fog(tex.rgb, f), 1.0);\n"
    "}\n"
    "@fragment fn fs_translucent(f: VOut) -> @location(0) vec4<f32> {\n"
    "  let tex = sample_voxel_tile(f);\n"
    "  if (f.tile_id == 0xfffffffeu) {\n"
    "    let delta = f.world_pos - u.cam_pos.xyz;\n"
    "    let hdist = length(delta.xz);\n"
    "    let cfog = clamp((hdist - 120.0) / 140.0, 0.0, 1.0);\n"
    "    let cloud_rgb = vec3<f32>(0.97, 0.985, 1.00) * f.shade_ao;\n"
    "    let sky_h = vec3<f32>(0.753, 0.847, 1.000);\n"
    "    return vec4<f32>(mix(cloud_rgb, sky_h, cfog * 0.7), 0.80 * (1.0 - cfog));\n"
    "  }\n"
    "  return vec4<f32>(shade_and_fog(tex.rgb, f), tex.a);\n"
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
    WGPUBuffer vbo;
    WGPUBuffer ibo;
    uint32_t index_count;
    uint8_t active;
} MeshSlot;

typedef struct {
    WGPUInstance instance;
    WGPUAdapter adapter;
    WGPUDevice device;
    WGPUQueue queue;
    WGPUShaderModule sky_shader;
    WGPUShaderModule shader;
    WGPUShaderModule hud_shader;
    WGPUBindGroupLayout bgl;
    WGPUPipelineLayout pipe_layout;
    WGPURenderPipeline sky_pipeline;
    WGPURenderPipeline pipeline;
    WGPURenderPipeline cutout_pipeline;
    WGPURenderPipeline translucent_pipeline;
    WGPURenderPipeline hud_pipeline;
    WGPUBuffer uniform_buf, readback_buf;
    WGPUBuffer hud_vbo, hud_ibo;
    uint32_t hud_index_count;
    WGPUTexture atlas_tex, color_tex, depth_tex;
    WGPUTextureView atlas_view, color_view, depth_view;
    WGPUSampler sampler;
    WGPUBindGroup bind_group;
    WGPUSurface surface;
    MeshSlot meshes[MAX_MESH_SLOTS];
    uint32_t max_slot_used;
    uint32_t draw_list[MAX_MESH_SLOTS];
    uint32_t draw_list_count;
    uint8_t draw_list_active;
    uint32_t cutout_list[MAX_MESH_SLOTS];
    uint32_t cutout_list_count;
    uint32_t translucent_list[MAX_MESH_SLOTS];
    uint32_t translucent_list_count;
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
    if (g_host.meshes[slot].ibo) { g_api.wgpuBufferRelease(g_host.meshes[slot].ibo); g_host.meshes[slot].ibo = NULL; }
    if (g_host.meshes[slot].vbo) { g_api.wgpuBufferRelease(g_host.meshes[slot].vbo); g_host.meshes[slot].vbo = NULL; }
    g_host.meshes[slot].index_count = 0;
    g_host.meshes[slot].active = 0;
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
    WGPUBufferDescriptor rbd = WGPU_BUFFER_DESCRIPTOR_INIT;
    rbd.size = g_host.readback_size; rbd.usage = WGPUBufferUsage_CopyDst | WGPUBufferUsage_MapRead;
    g_host.readback_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &rbd);
    return g_host.readback_buf ? 0 : -9;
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
    g_host.max_slot_used = 0;
    return 0;
}

int32_t wgpu_host_shutdown(void) {
    if (!g_api.lib) { memset(&g_host, 0, sizeof(g_host)); return 0; }
    wgpu_host_clear_all_meshes();
    if (g_host.hud_ibo) { g_api.wgpuBufferRelease(g_host.hud_ibo); g_host.hud_ibo = NULL; }
    if (g_host.hud_vbo) { g_api.wgpuBufferRelease(g_host.hud_vbo); g_host.hud_vbo = NULL; }
    g_host.hud_index_count = 0;
    if (g_host.surface) g_api.wgpuSurfaceRelease(g_host.surface);
    release_render_targets();
    if (g_host.bind_group) g_api.wgpuBindGroupRelease(g_host.bind_group);
    if (g_host.sampler) g_api.wgpuSamplerRelease(g_host.sampler);
    if (g_host.atlas_view) g_api.wgpuTextureViewRelease(g_host.atlas_view);
    if (g_host.atlas_tex) g_api.wgpuTextureRelease(g_host.atlas_tex);
    if (g_host.uniform_buf) g_api.wgpuBufferRelease(g_host.uniform_buf);
    if (g_host.hud_pipeline) g_api.wgpuRenderPipelineRelease(g_host.hud_pipeline);
    if (g_host.translucent_pipeline) g_api.wgpuRenderPipelineRelease(g_host.translucent_pipeline);
    if (g_host.cutout_pipeline) g_api.wgpuRenderPipelineRelease(g_host.cutout_pipeline);
    if (g_host.pipeline) g_api.wgpuRenderPipelineRelease(g_host.pipeline);
    if (g_host.sky_pipeline) g_api.wgpuRenderPipelineRelease(g_host.sky_pipeline);
    if (g_host.pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.pipe_layout);
    if (g_host.bgl) g_api.wgpuBindGroupLayoutRelease(g_host.bgl);
    if (g_host.hud_shader) g_api.wgpuShaderModuleRelease(g_host.hud_shader);
    if (g_host.shader) g_api.wgpuShaderModuleRelease(g_host.shader);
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

    /* Shared Bind Group Layout: binding 0 = uniforms, binding 1 = atlas_tex, binding 2 = sampler */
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

    WGPUVertexAttribute attrs[5] = {
        { NULL, WGPUVertexFormat_Float32x3, 0,  0 }, { NULL, WGPUVertexFormat_Float32x2, 12, 1 },
        { NULL, WGPUVertexFormat_Uint32,    20, 2 }, { NULL, WGPUVertexFormat_Uint32,    24, 3 },
        { NULL, WGPUVertexFormat_Uint32,    28, 4 }
    };
    WGPUVertexBufferLayout vbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    vbl.stepMode = WGPUVertexStepMode_Vertex; vbl.arrayStride = 32; vbl.attributeCount = 5; vbl.attributes = attrs;

    /* Pass 2: Opaque */
    WGPUColorTargetState ct = WGPU_COLOR_TARGET_STATE_INIT;
    ct.format = WGPUTextureFormat_BGRA8Unorm; ct.writeMask = WGPUColorWriteMask_All;
    WGPUFragmentState frag = WGPU_FRAGMENT_STATE_INIT;
    frag.module = g_host.shader; frag.entryPoint = sv("fs_opaque"); frag.targetCount = 1; frag.targets = &ct;
    WGPUDepthStencilState depth = WGPU_DEPTH_STENCIL_STATE_INIT;
    depth.format = WGPUTextureFormat_Depth24Plus; depth.depthWriteEnabled = WGPUOptionalBool_True;
    depth.depthCompare = WGPUCompareFunction_Less;

    WGPURenderPipelineDescriptor rpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    rpd.layout = g_host.pipe_layout;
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
    ubd.size = 256; ubd.usage = WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst;
    g_host.uniform_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &ubd);

    int32_t rt_rc = create_render_targets(width, height);
    if (rt_rc != 0) return rt_rc;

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
    e[0].binding = 0; e[0].buffer = g_host.uniform_buf; e[0].size = UNIFORM_BYTES;
    e[1].binding = 1; e[1].textureView = g_host.atlas_view;
    e[2].binding = 2; e[2].sampler = g_host.sampler;
    WGPUBindGroupDescriptor bgd = WGPU_BIND_GROUP_DESCRIPTOR_INIT;
    bgd.layout = g_host.bgl; bgd.entryCount = 3; bgd.entries = e;
    g_host.bind_group = g_api.wgpuDeviceCreateBindGroup(g_host.device, &bgd);
    return g_host.bind_group ? 0 : -2;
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
    release_mesh_slot(slot);
    if (icount == 0 || !verts || !inds || vlen == 0 || ilen == 0) {
        return 0;
    }
    WGPUBufferDescriptor vbd = WGPU_BUFFER_DESCRIPTOR_INIT;
    vbd.size = (vlen + 3u) & ~3u; vbd.usage = WGPUBufferUsage_Vertex | WGPUBufferUsage_CopyDst;
    WGPUBuffer vbo = g_api.wgpuDeviceCreateBuffer(g_host.device, &vbd);
    if (!vbo) return -2;
    g_api.wgpuQueueWriteBuffer(g_host.queue, vbo, 0, verts, vlen);

    WGPUBufferDescriptor ibd = WGPU_BUFFER_DESCRIPTOR_INIT;
    ibd.size = (ilen + 3u) & ~3u; ibd.usage = WGPUBufferUsage_Index | WGPUBufferUsage_CopyDst;
    WGPUBuffer ibo = g_api.wgpuDeviceCreateBuffer(g_host.device, &ibd);
    if (!ibo) {
        g_api.wgpuBufferRelease(vbo);
        return -3;
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, ibo, 0, inds, ilen);

    g_host.meshes[slot].vbo = vbo;
    g_host.meshes[slot].ibo = ibo;
    g_host.meshes[slot].index_count = icount;
    g_host.meshes[slot].active = 1;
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

static void draw_slot_list(WGPURenderPassEncoder pass, const uint32_t *list, uint32_t count) {
    for (uint32_t j = 0; j < count; j++) {
        uint32_t slot = list[j];
        if (slot >= MAX_MESH_SLOTS) continue;
        MeshSlot *ms = &g_host.meshes[slot];
        if (!ms->active || !ms->vbo || !ms->ibo || ms->index_count == 0) continue;
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, ms->vbo, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, ms->ibo, WGPUIndexFormat_Uint32, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, 0, 0, 0);
    }
}

static int32_t encode_and_submit(WGPUTextureView view, const uint8_t *uni, size_t ulen, int do_readback, uint32_t bpr) {
    if (!g_host.device || !g_host.bind_group || ulen < UNIFORM_BYTES) return -1;
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.uniform_buf, 0, uni, ulen);

    WGPUCommandEncoder enc = g_api.wgpuDeviceCreateCommandEncoder(g_host.device, NULL);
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
    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);

    /* Pass 1: Vanilla Overworld Sky Dome + Mojang Sun */
    if (g_host.sky_pipeline) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.sky_pipeline);
        g_api.wgpuRenderPassEncoderDraw(pass, 3, 1, 0, 0);
    }

    /* Pass 2: Opaque Terrain + Avatars + Selection Outline */
    g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.pipeline);
    if (g_host.draw_list_active) {
        draw_slot_list(pass, g_host.draw_list, g_host.draw_list_count);
    } else {
        for (uint32_t i = 0; i < g_host.max_slot_used && i < MAX_MESH_SLOTS; i++) {
            MeshSlot *ms = &g_host.meshes[i];
            if (!ms->active || !ms->vbo || !ms->ibo || ms->index_count == 0) continue;
            g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, ms->vbo, 0, WGPU_WHOLE_SIZE);
            g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, ms->ibo, WGPUIndexFormat_Uint32, 0, WGPU_WHOLE_SIZE);
            g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, 0, 0, 0);
        }
    }

    /* Pass 3: Cutout (Fancy leaves, grass, ferns, flowers, torches, glass) */
    if (g_host.cutout_pipeline && g_host.cutout_list_count > 0) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline);
        draw_slot_list(pass, g_host.cutout_list, g_host.cutout_list_count);
    }

    /* Pass 4: Translucent (water, ice, stained glass, 3D Vanilla Fancy clouds, block-breaking cracks) */
    if (g_host.translucent_pipeline && g_host.translucent_list_count > 0) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.translucent_pipeline);
        draw_slot_list(pass, g_host.translucent_list, g_host.translucent_list_count);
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
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, vm->vbo, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, vm->ibo, WGPUIndexFormat_Uint32, 0, WGPU_WHOLE_SIZE);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, vm->index_count, 1, 0, 0, 0);
    }

    /* Pass 5: Real Mojang 2D HUD (crosshair, hotbar, survival hearts/hunger/XP, live chat) */
    if (g_host.hud_pipeline && g_host.hud_vbo && g_host.hud_ibo && g_host.hud_index_count > 0) {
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
