/* Thin C11 wgpu-native FFI bridge for MC Hyper's pure-Blood Minecraft 1.21.1 client.
 * Blood owns all WGSL shaders (shaders.blood), unit meshes, index packing, and game/render logic. */
#define WGPU_SKIP_DECLARATIONS
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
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
enum { MAX_MESH_SLOTS = 4096u, CHUNK_ARENA_SLOT_LIMIT = 4080u, VIEWMODEL_GPU_SLOT = 4088u, GLOWING_GPU_SLOT = 4082u, UNIFORM_BYTES = 320u, MAX_ARENA_PAGES = 32u };
#define VBO_PAGE_BYTES (((8u * 1024u * 1024u) / 24u) * 24u)
#define IBO_PAGE_BYTES (2u * 1024u * 1024u)
enum { NUM_SHADERS = 13u, OWN_SHADERS = 5u, NUM_DRAW_PASSES = 3u, CHAIN_TARGETS = 32u, CHAIN_PASSES = 64u, CHAIN_INPUTS = 8u };
#define WGPU_PROCS(X) \
    X(CreateInstance) X(InstanceRequestAdapter) X(InstanceCreateSurface) X(InstanceRelease) X(AdapterGetInfo) X(AdapterInfoFreeMembers) X(AdapterRequestDevice) X(AdapterRelease) X(DeviceGetQueue) X(DeviceCreateShaderModule) X(DeviceCreateBindGroupLayout) \
    X(DeviceCreatePipelineLayout) X(DeviceCreateRenderPipeline) X(DeviceCreateBuffer) X(DeviceCreateTexture) X(DeviceCreateSampler) X(DeviceCreateBindGroup) X(DeviceCreateCommandEncoder) X(DeviceRelease) X(QueueWriteBuffer) X(QueueWriteTexture) \
    X(QueueSubmit) X(QueueRelease) X(TextureCreateView) X(TextureRelease) X(TextureViewRelease) X(BufferMapAsync) X(BufferGetConstMappedRange) X(BufferUnmap) X(BufferRelease) X(SamplerRelease) X(ShaderModuleRelease) X(BindGroupLayoutRelease) \
    X(PipelineLayoutRelease) X(BindGroupRelease) X(RenderPipelineRelease) X(CommandEncoderBeginRenderPass) X(CommandEncoderCopyTextureToBuffer) X(CommandEncoderFinish) X(CommandEncoderRelease) X(CommandBufferRelease) X(RenderPassEncoderSetPipeline) \
    X(RenderPassEncoderSetBindGroup) X(RenderPassEncoderSetVertexBuffer) X(RenderPassEncoderSetIndexBuffer) X(RenderPassEncoderDraw) X(RenderPassEncoderDrawIndexed) X(RenderPassEncoderEnd) X(RenderPassEncoderRelease) X(SurfaceConfigure) \
    X(SurfaceGetCurrentTexture) X(SurfacePresent) X(SurfaceRelease)
typedef struct { DynLib lib;
#define DECL_PROC(T) WGPUProc##T wgpu##T;
    WGPU_PROCS(DECL_PROC)
#undef DECL_PROC
    ProcDevicePoll wgpuDevicePoll; } WgpuApi;
typedef struct { WGPUBuffer buf; uint64_t used, cap; } ArenaPage;
typedef struct { WGPUBuffer vbo, ibo; uint64_t vbo_offset, vbo_size, vbo_cap, ibo_offset, ibo_size, ibo_cap; uint32_t index_count; WGPUIndexFormat index_fmt; uint8_t active, vbo_pooled, ibo_pooled; } MeshSlot;
typedef struct {
    WGPUInstance instance; WGPUAdapter adapter; WGPUDevice device; WGPUQueue queue; WGPUShaderModule shaders[NUM_SHADERS];
    WGPUBindGroupLayout bgl, chain_bgl; WGPUPipelineLayout pipe_layout, chain_pipe_layout;
    WGPURenderPipeline sky_pipeline, pipeline, cutout_pipeline, translucent_pipeline, additive_pipeline, outline_pipeline, weather_pipeline, particle_pipeline, hud_pipeline, hud_invert_pipeline, terrain[4];
    WGPUBuffer uniform_buf, readback_buf, unit_vbo[2], unit_ibo[2], inst_buf[2], hud_vbo, hud_ibo;
    uint32_t inst_count[2], hud_index_count, vbo_page_count, ibo_page_count, max_slot_used, width, height; uint64_t inst_cap[2], hud_vbo_cap, hud_ibo_cap, readback_size;
    WGPUTexture atlas_tex, color_tex, chain_tex[CHAIN_TARGETS], depth_tex; WGPUTextureView atlas_view, color_view, chain_view[CHAIN_TARGETS], depth_view;
    WGPUSampler sampler, smooth_sampler; WGPUBindGroup bind_group; WGPUSurface surface;
    ArenaPage vbo_pages[MAX_ARENA_PAGES], ibo_pages[MAX_ARENA_PAGES]; MeshSlot meshes[MAX_MESH_SLOTS];
    uint32_t pass_lists[NUM_DRAW_PASSES][MAX_MESH_SLOTS], pass_counts[NUM_DRAW_PASSES]; uint8_t pass_active[NUM_DRAW_PASSES]; char adapter_name[256];
    WGPURenderPipeline chain_pipes[CHAIN_PASSES]; uint32_t chain_plan[4u + 2u * CHAIN_TARGETS + CHAIN_PASSES * (4u + CHAIN_INPUTS)], chain_len;
} HostState;
static WgpuApi g_api; static HostState g_host;
static WGPUStringView sv(const char *s) { return (WGPUStringView){ s, s ? strlen(s) : 0 }; }
static uint32_t align256(uint32_t v) { return (v + 255u) & ~255u; }
static int load_wgpu_api(void) {
    if (g_api.lib) return 0;
    const char *env_path = getenv("WGPU_NATIVE_LIB"), *home_path = NULL; char home_buf[512];
#ifdef _WIN32
    const char *home = getenv("USERPROFILE"), *suffix = "\\.cache\\wgpu-native-win\\lib\\wgpu_native.dll";
#else
    const char *home = getenv("HOME"), *suffix = "/.cache/wgpu-native/lib/libwgpu_native.so";
#endif
    if (home && home[0] && strlen(home) + strlen(suffix) + 1 < sizeof(home_buf)) { memcpy(home_buf, home, strlen(home)); memcpy(home_buf + strlen(home), suffix, strlen(suffix) + 1); home_path = home_buf; }
    const char *cands[] = { env_path,
#ifdef _WIN32
        "wgpu_native.dll", home_path };
#else
        home_path, "./libwgpu_native.so", "libwgpu_native.so" };
#endif
    for (size_t i = 0; i < sizeof(cands) / sizeof(cands[0]); i++) if (cands[i] && cands[i][0] && (g_api.lib = dyn_open(cands[i]))) break; if (!g_api.lib) return -10;
#define LOAD_PROC(T) g_api.wgpu##T = (WGPUProc##T)dyn_sym(g_api.lib, "wgpu" #T); if (!g_api.wgpu##T) return -11;
    WGPU_PROCS(LOAD_PROC)
#undef LOAD_PROC
    return (g_api.wgpuDevicePoll = (ProcDevicePoll)dyn_sym(g_api.lib, "wgpuDevicePoll")) ? 0 : -12;
}
typedef struct { WGPUAdapter adapter; int done; } AdapterReq;
static void on_adapter(WGPURequestAdapterStatus st, WGPUAdapter ad, WGPUStringView m, void *u1, void *u2) { (void)m; (void)u2; AdapterReq *r = (AdapterReq *)u1; if (st == WGPURequestAdapterStatus_Success) r->adapter = ad; r->done = 1; }
typedef struct { WGPUDevice device; int done; } DeviceReq;
static void on_device(WGPURequestDeviceStatus st, WGPUDevice dev, WGPUStringView m, void *u1, void *u2) { (void)m; (void)u2; DeviceReq *r = (DeviceReq *)u1; if (st == WGPURequestDeviceStatus_Success) r->device = dev; r->done = 1; }
static int g_wrong = -1; /* a pack's shader may be wrong and says so here; anything else that is ends the client */
static void on_error(WGPUDevice const *dev, WGPUErrorType t, WGPUStringView m, void *u1, void *u2) { (void)dev; (void)t; (void)u1; (void)u2; fprintf(stderr, "%.*s\n", (int)m.length, m.data); if (g_wrong < 0) abort(); g_wrong = 1; }
typedef struct { int status, done; } MapReq;
static void on_map(WGPUMapAsyncStatus st, WGPUStringView m, void *u1, void *u2) { (void)m; (void)u2; MapReq *r = (MapReq *)u1; r->status = (st == WGPUMapAsyncStatus_Success) ? 0 : -1; r->done = 1; }
static WGPUBuffer create_buf(uint64_t size, WGPUBufferUsage usage, const void *data, size_t dlen) {
    WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT; bd.size = size; bd.usage = usage | WGPUBufferUsage_CopyDst;
    WGPUBuffer buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &bd); if (buf && data && dlen > 0) g_api.wgpuQueueWriteBuffer(g_host.queue, buf, 0, data, dlen); return buf;
}
/* @derived com/mojang/blaze3d/vertex/VertexBuffer */
static int upload_dynamic_buf(WGPUBuffer *buf, uint64_t *cap, uint64_t min_cap, WGPUBufferUsage usage, const uint8_t *data, size_t dlen) {
    uint64_t need = ((uint64_t)dlen + 3u) & ~3u;
    if (!*buf || need > *cap) { if (*buf) g_api.wgpuBufferRelease(*buf); uint64_t ncap = need < min_cap ? min_cap : need; if (!(*buf = create_buf(ncap, usage, NULL, 0))) { *cap = 0; return 0; } *cap = ncap; }
    g_api.wgpuQueueWriteBuffer(g_host.queue, *buf, 0, data, (size_t)need); return 1;
}
static void release_mesh_slot(uint32_t slot) {
    if (slot >= MAX_MESH_SLOTS) return; MeshSlot *ms = &g_host.meshes[slot];
    if (ms->ibo && !ms->ibo_pooled) g_api.wgpuBufferRelease(ms->ibo); if (ms->vbo && !ms->vbo_pooled) g_api.wgpuBufferRelease(ms->vbo);
    memset(ms, 0, sizeof(*ms));
}
static int alloc_from_arena(ArenaPage *pages, uint32_t *page_count, uint64_t page_bytes, WGPUBufferUsage usage, uint64_t aligned, WGPUBuffer *out_buf, uint64_t *out_off) {
    if (aligned > page_bytes) return 0;
    for (uint32_t i = 0; i < *page_count; i++) if (pages[i].buf && pages[i].used + aligned <= pages[i].cap) { *out_buf = pages[i].buf; *out_off = pages[i].used; pages[i].used += aligned; return 1; }
    if (*page_count >= MAX_ARENA_PAGES) return 0;
    WGPUBuffer buf = create_buf(page_bytes, usage, NULL, 0); if (!buf) return 0;
    pages[(*page_count)++] = (ArenaPage){ buf, aligned, page_bytes }; *out_buf = buf; *out_off = 0; return 1;
}
static void release_chain(void) {
    for (uint32_t i = 0; i < CHAIN_TARGETS; i++) { if (g_host.chain_view[i]) g_api.wgpuTextureViewRelease(g_host.chain_view[i]); if (g_host.chain_tex[i]) g_api.wgpuTextureRelease(g_host.chain_tex[i]); g_host.chain_view[i] = NULL; g_host.chain_tex[i] = NULL; }
    for (uint32_t i = 0; i < CHAIN_PASSES; i++) { if (g_host.chain_pipes[i]) g_api.wgpuRenderPipelineRelease(g_host.chain_pipes[i]); g_host.chain_pipes[i] = NULL; } g_host.chain_len = 0;
}
static void release_render_targets(void) { release_chain();
    if (g_host.readback_buf) { g_api.wgpuBufferRelease(g_host.readback_buf); g_host.readback_buf = NULL; }
    if (g_host.depth_view) { g_api.wgpuTextureViewRelease(g_host.depth_view); g_host.depth_view = NULL; } if (g_host.depth_tex) { g_api.wgpuTextureRelease(g_host.depth_tex); g_host.depth_tex = NULL; }
    if (g_host.color_view) { g_api.wgpuTextureViewRelease(g_host.color_view); g_host.color_view = NULL; } if (g_host.color_tex) { g_api.wgpuTextureRelease(g_host.color_tex); g_host.color_tex = NULL; }
}
/* @derived com/mojang/blaze3d/platform/GlStateManager */
static WGPUTexture make_tex2d(uint32_t w, uint32_t h, WGPUTextureFormat fmt, WGPUTextureUsage usage, WGPUTextureView *out_view) {
    WGPUTextureDescriptor td = WGPU_TEXTURE_DESCRIPTOR_INIT; td.size = (WGPUExtent3D){ w, h, 1 }; td.mipLevelCount = 1; td.sampleCount = 1; td.dimension = WGPUTextureDimension_2D; td.format = fmt; td.usage = usage;
    WGPUTexture tex = g_api.wgpuDeviceCreateTexture(g_host.device, &td);
    if (out_view) *out_view = tex ? g_api.wgpuTextureCreateView(tex, NULL) : NULL;
    return tex;
}
/* @derived com/mojang/blaze3d/platform/GlStateManager */
static WGPUSampler make_sampler(WGPUFilterMode filt) {
    WGPUSamplerDescriptor sd = WGPU_SAMPLER_DESCRIPTOR_INIT; sd.addressModeU = sd.addressModeV = sd.addressModeW = WGPUAddressMode_ClampToEdge; sd.magFilter = sd.minFilter = filt; sd.mipmapFilter = WGPUMipmapFilterMode_Nearest; sd.maxAnisotropy = 1; return g_api.wgpuDeviceCreateSampler(g_host.device, &sd);
}
static int32_t create_render_targets(uint32_t width, uint32_t height) {
    release_render_targets(); g_host.width = width; g_host.height = height;
    if (!(g_host.color_tex = make_tex2d(width, height, WGPUTextureFormat_BGRA8Unorm, WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_CopySrc, &g_host.color_view))) return -7;
    if (!(g_host.depth_tex = make_tex2d(width, height, WGPUTextureFormat_Depth24Plus, WGPUTextureUsage_RenderAttachment, &g_host.depth_view))) return -8;
    g_host.readback_size = (uint64_t)align256(width * 4u) * (uint64_t)height; return 0;
}
static void configure_attached_surface(void) {
    if (!g_host.surface || !g_host.device || !g_host.width || !g_host.height) return;
    WGPUSurfaceConfiguration cfg = WGPU_SURFACE_CONFIGURATION_INIT; cfg.device = g_host.device; cfg.format = WGPUTextureFormat_BGRA8Unorm; cfg.usage = WGPUTextureUsage_RenderAttachment; cfg.width = g_host.width; cfg.height = g_host.height; cfg.presentMode = WGPUPresentMode_Fifo; cfg.alphaMode = WGPUCompositeAlphaMode_Opaque; g_api.wgpuSurfaceConfigure(g_host.surface, &cfg);
}
int32_t wgpu_host_clear_all_meshes(void) {
    if (!g_api.lib) { g_host.max_slot_used = 0; return 0; }
    for (uint32_t i = 0; i < g_host.max_slot_used && i < MAX_MESH_SLOTS; i++) release_mesh_slot(i);
    for (uint32_t i = 0; i < g_host.vbo_page_count; i++) if (g_host.vbo_pages[i].buf) g_api.wgpuBufferRelease(g_host.vbo_pages[i].buf);
    for (uint32_t i = 0; i < g_host.ibo_page_count; i++) if (g_host.ibo_pages[i].buf) g_api.wgpuBufferRelease(g_host.ibo_pages[i].buf);
    memset(g_host.vbo_pages, 0, sizeof(g_host.vbo_pages)); memset(g_host.ibo_pages, 0, sizeof(g_host.ibo_pages));
    g_host.vbo_page_count = g_host.ibo_page_count = g_host.max_slot_used = 0; return 0;
}
int32_t wgpu_host_shutdown(void) {
    if (!g_api.lib) { memset(&g_host, 0, sizeof(g_host)); return 0; }
    wgpu_host_clear_all_meshes();
    WGPUBuffer bufs[] = { g_host.hud_ibo, g_host.hud_vbo, g_host.inst_buf[0], g_host.inst_buf[1], g_host.unit_vbo[0], g_host.unit_ibo[0], g_host.unit_vbo[1], g_host.unit_ibo[1], g_host.uniform_buf };
    for (size_t i = 0; i < sizeof(bufs) / sizeof(bufs[0]); i++) if (bufs[i]) g_api.wgpuBufferRelease(bufs[i]);
    if (g_host.surface) g_api.wgpuSurfaceRelease(g_host.surface);
    release_render_targets();
    if (g_host.bind_group) g_api.wgpuBindGroupRelease(g_host.bind_group);
    if (g_host.sampler) g_api.wgpuSamplerRelease(g_host.sampler); if (g_host.smooth_sampler) g_api.wgpuSamplerRelease(g_host.smooth_sampler);
    if (g_host.atlas_view) g_api.wgpuTextureViewRelease(g_host.atlas_view); if (g_host.atlas_tex) g_api.wgpuTextureRelease(g_host.atlas_tex);
    WGPURenderPipeline pipes[] = { g_host.terrain[0], g_host.terrain[1], g_host.terrain[2], g_host.terrain[3], g_host.hud_invert_pipeline, g_host.hud_pipeline, g_host.particle_pipeline, g_host.weather_pipeline, g_host.outline_pipeline, g_host.additive_pipeline, g_host.translucent_pipeline, g_host.cutout_pipeline, g_host.pipeline, g_host.sky_pipeline };
    for (size_t i = 0; i < sizeof(pipes) / sizeof(pipes[0]); i++) if (pipes[i]) g_api.wgpuRenderPipelineRelease(pipes[i]);
    if (g_host.chain_pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.chain_pipe_layout); if (g_host.chain_bgl) g_api.wgpuBindGroupLayoutRelease(g_host.chain_bgl); if (g_host.pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.pipe_layout); if (g_host.bgl) g_api.wgpuBindGroupLayoutRelease(g_host.bgl);
    for (uint32_t i = 0; i < NUM_SHADERS; i++) if (g_host.shaders[i]) g_api.wgpuShaderModuleRelease(g_host.shaders[i]);
    if (g_host.queue) g_api.wgpuQueueRelease(g_host.queue); if (g_host.device) g_api.wgpuDeviceRelease(g_host.device); if (g_host.adapter) g_api.wgpuAdapterRelease(g_host.adapter); if (g_host.instance) g_api.wgpuInstanceRelease(g_host.instance);
    memset(&g_host, 0, sizeof(g_host)); return 0;
}
static void init_layouts_and_resources(void) {
    WGPUBindGroupLayoutEntry e[3] = { WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT };
    e[0].binding = 0; e[0].visibility = WGPUShaderStage_Vertex | WGPUShaderStage_Fragment; e[0].buffer.type = WGPUBufferBindingType_Uniform;
    e[1].binding = 1; e[1].visibility = WGPUShaderStage_Vertex | WGPUShaderStage_Fragment; e[1].texture.sampleType = WGPUTextureSampleType_Float; e[1].texture.viewDimension = WGPUTextureViewDimension_2D;
    e[2].binding = 2; e[2].visibility = WGPUShaderStage_Vertex | WGPUShaderStage_Fragment; e[2].sampler.type = WGPUSamplerBindingType_Filtering;
    WGPUBindGroupLayoutDescriptor bgld = WGPU_BIND_GROUP_LAYOUT_DESCRIPTOR_INIT; bgld.entryCount = 3; bgld.entries = e; g_host.bgl = g_api.wgpuDeviceCreateBindGroupLayout(g_host.device, &bgld);
    WGPUPipelineLayoutDescriptor pld = WGPU_PIPELINE_LAYOUT_DESCRIPTOR_INIT; pld.bindGroupLayoutCount = 1; pld.bindGroupLayouts = &g_host.bgl; g_host.pipe_layout = g_api.wgpuDeviceCreatePipelineLayout(g_host.device, &pld);
    WGPUBindGroupLayoutEntry c[3u + CHAIN_INPUTS]; c[0] = e[0]; c[1] = e[2]; c[1].binding = 1; for (uint32_t i = 2; i < 3u + CHAIN_INPUTS; i++) { c[i] = e[1]; c[i].binding = i; } for (uint32_t i = 1; i < 3u + CHAIN_INPUTS; i++) c[i].visibility |= WGPUShaderStage_Vertex;
    bgld.entryCount = 3u + CHAIN_INPUTS; bgld.entries = c; g_host.chain_bgl = g_api.wgpuDeviceCreateBindGroupLayout(g_host.device, &bgld); pld.bindGroupLayouts = &g_host.chain_bgl; g_host.chain_pipe_layout = g_api.wgpuDeviceCreatePipelineLayout(g_host.device, &pld);
    g_host.uniform_buf = create_buf(384, WGPUBufferUsage_Uniform, NULL, 0);
    g_host.sampler = make_sampler(WGPUFilterMode_Nearest); g_host.smooth_sampler = make_sampler(WGPUFilterMode_Linear);
}
int32_t wgpu_host_init(uint32_t width, uint32_t height) {
    int lrc = load_wgpu_api(); if (lrc != 0) return lrc;
    wgpu_host_shutdown(); if (!width || !height) return -1;
    WGPUInstanceDescriptor idesc = WGPU_INSTANCE_DESCRIPTOR_INIT; if (!(g_host.instance = g_api.wgpuCreateInstance(&idesc))) return -2;
    WGPURequestAdapterOptions aopt = WGPU_REQUEST_ADAPTER_OPTIONS_INIT; aopt.powerPreference = WGPUPowerPreference_HighPerformance;
    AdapterReq areq = { NULL, 0 }; WGPURequestAdapterCallbackInfo acb = WGPU_REQUEST_ADAPTER_CALLBACK_INFO_INIT; acb.mode = WGPUCallbackMode_AllowSpontaneous; acb.callback = on_adapter; acb.userdata1 = &areq;
    g_api.wgpuInstanceRequestAdapter(g_host.instance, &aopt, acb);
    if (!areq.adapter) { aopt.forceFallbackAdapter = WGPU_TRUE; g_api.wgpuInstanceRequestAdapter(g_host.instance, &aopt, acb); }
    if (!(g_host.adapter = areq.adapter)) return -3;
    WGPUAdapterInfo info = WGPU_ADAPTER_INFO_INIT;
    if (g_api.wgpuAdapterGetInfo(g_host.adapter, &info) == WGPUStatus_Success) {
        size_t n = info.device.length < sizeof(g_host.adapter_name) ? info.device.length : sizeof(g_host.adapter_name) - 1;
        if (info.device.data && n > 0) memcpy(g_host.adapter_name, info.device.data, n);
        g_host.adapter_name[n] = '\0'; g_api.wgpuAdapterInfoFreeMembers(info);
    }
    WGPUDeviceDescriptor ddesc = WGPU_DEVICE_DESCRIPTOR_INIT; ddesc.label = sv("mc_hyper_blood_device"); ddesc.uncapturedErrorCallbackInfo.callback = on_error;
    DeviceReq dreq = { NULL, 0 }; WGPURequestDeviceCallbackInfo dcb = WGPU_REQUEST_DEVICE_CALLBACK_INFO_INIT; dcb.mode = WGPUCallbackMode_AllowSpontaneous; dcb.callback = on_device; dcb.userdata1 = &dreq;
    g_api.wgpuAdapterRequestDevice(g_host.adapter, &ddesc, dcb); if (!(g_host.device = dreq.device)) return -4;
    g_host.queue = g_api.wgpuDeviceGetQueue(g_host.device); init_layouts_and_resources(); return create_render_targets(width, height);
}
int32_t wgpu_host_create_shader(uint32_t shader_id, const uint8_t *wgsl, size_t len) {
    if (!g_host.device || shader_id >= NUM_SHADERS || !wgsl || !len) return -1;
    if (g_host.shaders[shader_id]) { g_api.wgpuShaderModuleRelease(g_host.shaders[shader_id]); g_host.shaders[shader_id] = NULL; }
    WGPUShaderSourceWGSL src = WGPU_SHADER_SOURCE_WGSL_INIT; src.code = (WGPUStringView){ (const char *)wgsl, len }; WGPUShaderSourceGLSL text = { { NULL, (WGPUSType)WGPUSType_ShaderSourceGLSL }, ((shader_id - OWN_SHADERS) & 1u) ? WGPUShaderStage_Fragment : WGPUShaderStage_Vertex, { (const char *)wgsl, len }, 0, NULL }; WGPUShaderModuleDescriptor smd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT; smd.nextInChain = shader_id < OWN_SHADERS ? &src.chain : &text.chain;
    g_wrong = shader_id < OWN_SHADERS ? -1 : 0; g_host.shaders[shader_id] = g_api.wgpuDeviceCreateShaderModule(g_host.device, &smd); int bad = g_wrong > 0; g_wrong = -1; return (g_host.shaders[shader_id] && !bad) ? 0 : -5;
}
int32_t wgpu_host_upload_unit_mesh(uint32_t kind, const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen) {
    if (!g_host.device || kind >= 2u || !verts || !inds || !vlen || !ilen) return -1;
    if (g_host.unit_vbo[kind]) g_api.wgpuBufferRelease(g_host.unit_vbo[kind]); if (g_host.unit_ibo[kind]) g_api.wgpuBufferRelease(g_host.unit_ibo[kind]);
    g_host.unit_vbo[kind] = create_buf((vlen + 3u) & ~3u, WGPUBufferUsage_Vertex, verts, vlen); g_host.unit_ibo[kind] = create_buf((ilen + 3u) & ~3u, WGPUBufferUsage_Index, inds, ilen);
    return (g_host.unit_vbo[kind] && g_host.unit_ibo[kind]) ? 0 : -2;
}
static WGPURenderPipeline make_color_pipe(WGPUPipelineLayout layout, WGPUShaderModule mod, WGPUShaderModule fmod, const char *vs, const char *fs, const WGPUVertexBufferLayout *vbls, size_t vbl_count, WGPUCullMode cull, int depth_write, WGPUCompareFunction depth_cmp, const WGPUBlendState *blend) {
    WGPUColorTargetState ct = WGPU_COLOR_TARGET_STATE_INIT; ct.format = WGPUTextureFormat_BGRA8Unorm; ct.writeMask = WGPUColorWriteMask_All; ct.blend = blend;
    WGPUFragmentState frag = WGPU_FRAGMENT_STATE_INIT; frag.module = fmod; frag.entryPoint = sv(fs); frag.targetCount = 1; frag.targets = &ct;
    WGPUDepthStencilState depth = WGPU_DEPTH_STENCIL_STATE_INIT; depth.format = WGPUTextureFormat_Depth24Plus; depth.depthWriteEnabled = depth_write ? WGPUOptionalBool_True : WGPUOptionalBool_False; depth.depthCompare = depth_cmp;
    WGPURenderPipelineDescriptor rpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT; rpd.layout = layout; rpd.vertex.module = mod; rpd.vertex.entryPoint = sv(vs); rpd.vertex.bufferCount = vbl_count; rpd.vertex.buffers = vbls; rpd.primitive.topology = WGPUPrimitiveTopology_TriangleList; rpd.primitive.frontFace = WGPUFrontFace_CCW; rpd.primitive.cullMode = cull; rpd.depthStencil = depth_cmp == WGPUCompareFunction_Undefined ? NULL : &depth; rpd.multisample.count = 1; rpd.multisample.mask = 0xFFFFFFFFu; rpd.fragment = &frag;
    return g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &rpd);
}
int32_t wgpu_host_build_pipelines(void) {
    if (!g_host.device) return -1;
    for (uint32_t i = 0; i < OWN_SHADERS; i++) if (!g_host.shaders[i]) return -15;
    WGPUVertexAttribute vox_attrs[4] = { { NULL, WGPUVertexFormat_Float32x3, 0, 0 }, { NULL, WGPUVertexFormat_Uint32, 12, 1 }, { NULL, WGPUVertexFormat_Uint32, 16, 2 }, { NULL, WGPUVertexFormat_Uint32, 20, 3 } };
    WGPUVertexBufferLayout vox_vbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT; vox_vbl.stepMode = WGPUVertexStepMode_Vertex; vox_vbl.arrayStride = 24; vox_vbl.attributeCount = 4; vox_vbl.attributes = vox_attrs;
    WGPUBlendState blend = WGPU_BLEND_STATE_INIT, add_blend = WGPU_BLEND_STATE_INIT;
    blend.color = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_SrcAlpha, WGPUBlendFactor_OneMinusSrcAlpha }; blend.alpha = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_One, WGPUBlendFactor_OneMinusSrcAlpha };
    add_blend.color = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_SrcAlpha, WGPUBlendFactor_One }; add_blend.alpha = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_One, WGPUBlendFactor_Zero };
    g_host.sky_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[0], g_host.shaders[0], "vs_sky", "fs_sky", NULL, 0, WGPUCullMode_None, 0, WGPUCompareFunction_Always, NULL);
    g_host.pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[1], g_host.shaders[1], "vs_main", "fs_opaque", &vox_vbl, 1, WGPUCullMode_Back, 1, WGPUCompareFunction_LessEqual, NULL);
    g_host.cutout_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[1], g_host.shaders[1], "vs_main", "fs_cutout", &vox_vbl, 1, WGPUCullMode_None, 1, WGPUCompareFunction_LessEqual, NULL);
    g_host.translucent_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[1], g_host.shaders[1], "vs_main", "fs_translucent", &vox_vbl, 1, WGPUCullMode_Back, 1, WGPUCompareFunction_LessEqual, &blend); g_host.additive_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[1], g_host.shaders[1], "vs_main", "fs_translucent", &vox_vbl, 1, WGPUCullMode_None, 0, WGPUCompareFunction_LessEqual, &add_blend);
    g_host.outline_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[1], g_host.shaders[1], "vs_main", "fs_outline", &vox_vbl, 1, WGPUCullMode_None, 0, WGPUCompareFunction_Undefined, NULL);
    if (!g_host.sky_pipeline || !g_host.pipeline || !g_host.cutout_pipeline || !g_host.translucent_pipeline || !g_host.additive_pipeline || !g_host.outline_pipeline) return -16;
    g_wrong = 0; for (uint32_t i = 0; i < 4u && g_host.shaders[OWN_SHADERS + 2u * i]; i++) g_host.terrain[i] = make_color_pipe(g_host.pipe_layout, g_host.shaders[OWN_SHADERS + 2u * i], g_host.shaders[OWN_SHADERS + 1u + 2u * i], "main", "main", &vox_vbl, 1, i == 1u || i == 2u ? WGPUCullMode_None : WGPUCullMode_Back, 1, WGPUCompareFunction_LessEqual, i == 3u ? &blend : NULL); if (g_wrong > 0) memset(g_host.terrain, 0, sizeof(g_host.terrain)); g_wrong = -1;
    WGPUVertexAttribute iattrs[2] = { { NULL, WGPUVertexFormat_Float32x4, 0, 2 }, { NULL, WGPUVertexFormat_Float32x4, 16, 3 } };
    WGPUVertexAttribute w_vattrs[2] = { { NULL, WGPUVertexFormat_Float32x3, 0, 0 }, { NULL, WGPUVertexFormat_Float32x2, 12, 1 } };
    WGPUVertexBufferLayout w_vbls[2] = { WGPU_VERTEX_BUFFER_LAYOUT_INIT, WGPU_VERTEX_BUFFER_LAYOUT_INIT };
    w_vbls[0].stepMode = WGPUVertexStepMode_Vertex; w_vbls[0].arrayStride = 20; w_vbls[0].attributeCount = 2; w_vbls[0].attributes = w_vattrs;
    w_vbls[1].stepMode = WGPUVertexStepMode_Instance; w_vbls[1].arrayStride = 32; w_vbls[1].attributeCount = 2; w_vbls[1].attributes = iattrs;
    g_host.weather_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[2], g_host.shaders[2], "vs_weather", "fs_weather", w_vbls, 2, WGPUCullMode_None, 0, WGPUCompareFunction_Less, &blend);
    WGPUVertexAttribute p_vattrs[2] = { { NULL, WGPUVertexFormat_Float32x2, 0, 0 }, { NULL, WGPUVertexFormat_Float32x2, 8, 1 } };
    WGPUVertexBufferLayout p_vbls[2] = { w_vbls[0], w_vbls[1] }; p_vbls[0].arrayStride = 16; p_vbls[0].attributes = p_vattrs; WGPUVertexAttribute q_iattrs[5] = { { NULL, WGPUVertexFormat_Float32x4, 0, 2 }, { NULL, WGPUVertexFormat_Float32x4, 16, 3 }, { NULL, WGPUVertexFormat_Float32x4, 32, 4 }, { NULL, WGPUVertexFormat_Float32x4, 48, 5 }, { NULL, WGPUVertexFormat_Float32x4, 64, 6 } }; p_vbls[1].arrayStride = 80; p_vbls[1].attributeCount = 5; p_vbls[1].attributes = q_iattrs;
    g_host.particle_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[3], g_host.shaders[3], "vs_particle", "fs_particle", p_vbls, 2, WGPUCullMode_None, 1, WGPUCompareFunction_LessEqual, &blend);
    WGPUVertexAttribute hattrs[3] = { { NULL, WGPUVertexFormat_Float32x2, 0, 0 }, { NULL, WGPUVertexFormat_Float32x2, 8, 1 }, { NULL, WGPUVertexFormat_Float32x4, 16, 2 } };
    WGPUVertexBufferLayout hvbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT; hvbl.stepMode = WGPUVertexStepMode_Vertex; hvbl.arrayStride = 32; hvbl.attributeCount = 3; hvbl.attributes = hattrs; WGPUBlendState inv_blend = WGPU_BLEND_STATE_INIT; inv_blend.color = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_OneMinusDst, WGPUBlendFactor_OneMinusSrc }; inv_blend.alpha = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_One, WGPUBlendFactor_Zero };
    WGPUBlendState hud_blend = blend; hud_blend.color.srcFactor = WGPUBlendFactor_One; g_host.hud_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[4], g_host.shaders[4], "vs_hud", "fs_hud", &hvbl, 1, WGPUCullMode_None, 0, WGPUCompareFunction_Always, &hud_blend); g_host.hud_invert_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[4], g_host.shaders[4], "vs_hud", "fs_hud_invert", &hvbl, 1, WGPUCullMode_None, 0, WGPUCompareFunction_Always, &inv_blend);
    return (g_host.weather_pipeline && g_host.particle_pipeline && g_host.hud_pipeline && g_host.hud_invert_pipeline) ? 0 : -24;
}
int32_t wgpu_host_resize(uint32_t width, uint32_t height) {
    if (!g_host.device || !width || !height) return -1; if (width == g_host.width && height == g_host.height) return 0; int32_t rc = create_render_targets(width, height); if (rc == 0) configure_attached_surface(); return rc;
}
/* `plan`: targets, passes, passes before the HUD that lies under a screen, the target what glows is drawn to first or 0; each target's width and height; each pass's target (one past the last: the window), smooth, bytes of vertex and fragment GLSL, inputs. */
int32_t wgpu_host_set_chain(const uint8_t *plan, size_t plen, const uint8_t *glsl, size_t glen) {
    if (!g_host.device || !plan || plen > sizeof(g_host.chain_plan)) return -1; release_chain(); if (!plen) return 0; uint32_t *c = g_host.chain_plan, n = 0; memcpy(c, plan, plen); if (plen < 16u || c[0] > CHAIN_TARGETS || c[1] > CHAIN_PASSES || plen != 16u + 8u * c[0] + 4u * (4u + CHAIN_INPUTS) * c[1]) return -2;
    g_wrong = 0;
    for (uint32_t i = 0; i < c[0]; i++) g_host.chain_tex[i] = make_tex2d(c[4u + 2u * i], c[5u + 2u * i], WGPUTextureFormat_BGRA8Unorm, WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_TextureBinding, &g_host.chain_view[i]);
    for (uint32_t *p = c + 4u + 2u * c[0]; n < c[1] && !g_wrong; n++, p += 4u + CHAIN_INPUTS) {
        if ((size_t)p[2] + p[3] > glen) { g_wrong = 1; break; } WGPUShaderModule m[2];
        for (uint32_t k = 0; k < 2u; glsl += p[2u + k], glen -= p[2u + k], k++) {
            WGPUShaderSourceGLSL src = { { NULL, (WGPUSType)WGPUSType_ShaderSourceGLSL }, k ? WGPUShaderStage_Fragment : WGPUShaderStage_Vertex, { (const char *)glsl, p[2u + k] }, 0, NULL };
            WGPUShaderModuleDescriptor smd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT; smd.nextInChain = &src.chain; m[k] = g_api.wgpuDeviceCreateShaderModule(g_host.device, &smd);
        }
        if (!g_wrong) g_host.chain_pipes[n] = make_color_pipe(g_host.chain_pipe_layout, m[0], m[1], "main", "main", NULL, 0, WGPUCullMode_None, 0, WGPUCompareFunction_Undefined, NULL);
        for (uint32_t k = 0; k < 2u; k++) if (m[k]) g_api.wgpuShaderModuleRelease(m[k]);
    }
    int bad = g_wrong; g_wrong = -1; if (bad) { release_chain(); return -4; } g_host.chain_len = n; return 0;
}
static WGPUBindGroup make_bind_group(void) {
    WGPUBindGroupEntry e[3] = { WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT }; for (uint32_t i = 0; i < 3u; i++) e[i].binding = i;
    e[0].buffer = g_host.uniform_buf; e[0].size = UNIFORM_BYTES; e[1].textureView = g_host.atlas_view; e[2].sampler = g_host.sampler;
    WGPUBindGroupDescriptor bgd = WGPU_BIND_GROUP_DESCRIPTOR_INIT; bgd.layout = g_host.bgl; bgd.entryCount = 3; bgd.entries = e; return g_api.wgpuDeviceCreateBindGroup(g_host.device, &bgd);
}
int32_t wgpu_host_upload_atlas(const uint8_t *rgba, size_t len, uint32_t w, uint32_t h) {
    if (!g_host.device || !rgba || len < (size_t)w * (size_t)h * 4u) return -1;
    if (g_host.bind_group) { g_api.wgpuBindGroupRelease(g_host.bind_group); g_host.bind_group = NULL; }
    if (g_host.atlas_view) { g_api.wgpuTextureViewRelease(g_host.atlas_view); g_host.atlas_view = NULL; } if (g_host.atlas_tex) { g_api.wgpuTextureRelease(g_host.atlas_tex); g_host.atlas_tex = NULL; }
    g_host.atlas_tex = make_tex2d(w, h, WGPUTextureFormat_RGBA8Unorm, WGPUTextureUsage_TextureBinding | WGPUTextureUsage_CopyDst, &g_host.atlas_view);
    WGPUTexelCopyTextureInfo dst = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT; dst.texture = g_host.atlas_tex; dst.aspect = WGPUTextureAspect_All;
    WGPUTexelCopyBufferLayout layout = WGPU_TEXEL_COPY_BUFFER_LAYOUT_INIT; layout.bytesPerRow = w * 4u; layout.rowsPerImage = h;
    WGPUExtent3D ext = { w, h, 1 }; g_api.wgpuQueueWriteTexture(g_host.queue, &dst, rgba, len, &layout, &ext);
    return (g_host.bind_group = make_bind_group()) ? 0 : -2;
}
int32_t wgpu_host_update_atlas_tile(uint32_t tile_id, const uint8_t *rgba, size_t len) {
    if (!g_host.device || !g_host.atlas_tex || !rgba || len < 1024u || tile_id >= 32768u) return -1;
    WGPUTexelCopyTextureInfo dst = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT; dst.texture = g_host.atlas_tex; dst.aspect = WGPUTextureAspect_All; dst.origin = (WGPUOrigin3D){ (tile_id & 63u) * 16u, (tile_id >> 6u) * 16u, 0u };
    WGPUTexelCopyBufferLayout layout = WGPU_TEXEL_COPY_BUFFER_LAYOUT_INIT; layout.bytesPerRow = 64u; layout.rowsPerImage = 16u; WGPUExtent3D ext = { 16u, 16u, 1u }; g_api.wgpuQueueWriteTexture(g_host.queue, &dst, rgba, 1024u, &layout, &ext); return 0;
}
static int upload_pooled_buf(int use_pool, ArenaPage *pages, uint32_t *page_count, uint64_t page_bytes, WGPUBufferUsage usage, const uint8_t *data, size_t dlen, uint64_t aligned, WGPUBuffer *buf, uint64_t *off, uint64_t *cap, uint8_t *pooled) {
    if (use_pool && *pooled && *buf && aligned <= *cap) { g_api.wgpuQueueWriteBuffer(g_host.queue, *buf, *off, data, (dlen + 3u) & ~3u); return 1; }
    if (*buf && !*pooled) g_api.wgpuBufferRelease(*buf);
    *buf = NULL; *pooled = 0; *off = 0; *cap = aligned;
    if (use_pool && alloc_from_arena(pages, page_count, page_bytes, usage, aligned, buf, off)) *pooled = 1;
    else if (!(*buf = create_buf(aligned, usage, NULL, 0))) return 0;
    g_api.wgpuQueueWriteBuffer(g_host.queue, *buf, *off, data, (dlen + 3u) & ~3u); return 1;
}
int32_t wgpu_host_upload_mesh_slot(uint32_t slot, const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen, uint32_t icount, uint32_t is_u16) {
    if (!g_host.device || slot >= MAX_MESH_SLOTS) return -1; if (!icount || !verts || !inds || !vlen || !ilen) { release_mesh_slot(slot); return 0; }
    MeshSlot *ms = &g_host.meshes[slot]; int use_pool = (slot < CHUNK_ARENA_SLOT_LIMIT);
    uint64_t v_al = (((uint64_t)vlen + 23u) / 24u) * 24u, i_al = ((uint64_t)ilen + 3u) & ~3u;
    if (!upload_pooled_buf(use_pool, g_host.vbo_pages, &g_host.vbo_page_count, VBO_PAGE_BYTES, WGPUBufferUsage_Vertex, verts, vlen, v_al, &ms->vbo, &ms->vbo_offset, &ms->vbo_cap, &ms->vbo_pooled)) { release_mesh_slot(slot); return -2; }
    if (!upload_pooled_buf(use_pool, g_host.ibo_pages, &g_host.ibo_page_count, IBO_PAGE_BYTES, WGPUBufferUsage_Index, inds, ilen, i_al, &ms->ibo, &ms->ibo_offset, &ms->ibo_cap, &ms->ibo_pooled)) { release_mesh_slot(slot); return -3; }
    ms->vbo_size = v_al; ms->ibo_size = i_al; ms->index_count = icount; ms->index_fmt = is_u16 ? WGPUIndexFormat_Uint16 : WGPUIndexFormat_Uint32; ms->active = 1;
    if (slot + 1u > g_host.max_slot_used) g_host.max_slot_used = slot + 1u; return 0;
}
int32_t wgpu_host_clear_mesh_slot(uint32_t slot) { if (!g_host.device || slot >= MAX_MESH_SLOTS) return -1; release_mesh_slot(slot); return 0; }
int32_t wgpu_host_flush_uploads(void) { if (!g_host.device || !g_host.queue) return -1; g_api.wgpuQueueSubmit(g_host.queue, 0, NULL); return 0; }
int32_t wgpu_host_set_pass_draw_list(uint32_t pass_id, const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device || pass_id >= NUM_DRAW_PASSES) return -1; if (!count || !slots_le || len < (size_t)count * 4u) { g_host.pass_counts[pass_id] = 0; g_host.pass_active[pass_id] = (!count && slots_le) ? 1u : 0u; return 0; }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS; memcpy(g_host.pass_lists[pass_id], slots_le, (size_t)count * 4u); g_host.pass_counts[pass_id] = count; g_host.pass_active[pass_id] = 1u; return 0;
}
int32_t wgpu_host_upload_hud(const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen, uint32_t icount) {
    if (!g_host.device) return -1; g_host.hud_index_count = 0; if (!icount || !verts || !inds || !vlen || !ilen) return 0;
    if (!upload_dynamic_buf(&g_host.hud_vbo, &g_host.hud_vbo_cap, 32768u, WGPUBufferUsage_Vertex, verts, vlen) || !upload_dynamic_buf(&g_host.hud_ibo, &g_host.hud_ibo_cap, 8192u, WGPUBufferUsage_Index, inds, ilen)) return -2;
    g_host.hud_index_count = icount; return 0;
}
int32_t wgpu_host_upload_instances(uint32_t kind, const uint8_t *instances, size_t ilen, uint32_t count) {
    if (!g_host.device || kind >= 2u) return -1; size_t stride = kind ? 80u : 32u; if (!count || !instances || ilen < (size_t)count * stride) { g_host.inst_count[kind] = 0; return 0; }
    if (!upload_dynamic_buf(&g_host.inst_buf[kind], &g_host.inst_cap[kind], 32768u, WGPUBufferUsage_Vertex, instances, (size_t)count * stride)) { g_host.inst_count[kind] = 0; return -2; }
    g_host.inst_count[kind] = count; return 0;
}
static void draw_slot_list(WGPURenderPassEncoder pass, const uint32_t *list, uint32_t count, uint32_t from, uint32_t to) { WGPUBuffer cur_vbo = NULL, cur_ibo = NULL; WGPUIndexFormat cur_ifmt = WGPUIndexFormat_Undefined;
    for (uint32_t j = 0; j < count; j++) {
        uint32_t slot = list[j]; if (slot < from || slot >= to) continue;
        MeshSlot *ms = &g_host.meshes[slot]; if (!ms->active || !ms->vbo || !ms->ibo || !ms->index_count) continue;
        if (ms->vbo != cur_vbo) { g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, ms->vbo, 0, WGPU_WHOLE_SIZE); cur_vbo = ms->vbo; }
        if (ms->ibo != cur_ibo || ms->index_fmt != cur_ifmt) { g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, ms->ibo, ms->index_fmt, 0, WGPU_WHOLE_SIZE); cur_ibo = ms->ibo; cur_ifmt = ms->index_fmt; }
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, (uint32_t)(ms->ibo_offset / (ms->index_fmt == WGPUIndexFormat_Uint16 ? 2u : 4u)), (int32_t)(ms->vbo_offset / 24u), 0);
    }
}
static void draw_world(WGPURenderPassEncoder pass, uint32_t kind, WGPURenderPipeline own, WGPURenderPipeline first, WGPURenderPipeline second) { if (first) { g_api.wgpuRenderPassEncoderSetPipeline(pass, first); draw_slot_list(pass, g_host.pass_lists[kind], g_host.pass_counts[kind], 0, CHUNK_ARENA_SLOT_LIMIT); if (second) { g_api.wgpuRenderPassEncoderSetPipeline(pass, second); draw_slot_list(pass, g_host.pass_lists[kind], g_host.pass_counts[kind], 0, CHUNK_ARENA_SLOT_LIMIT); } }
    g_api.wgpuRenderPassEncoderSetPipeline(pass, own); draw_slot_list(pass, g_host.pass_lists[kind], g_host.pass_counts[kind], first ? CHUNK_ARENA_SLOT_LIMIT : 0, MAX_MESH_SLOTS); }
static void draw_instanced_unit(WGPURenderPassEncoder pass, WGPURenderPipeline pipe, WGPUBuffer uvbo, WGPUBuffer uibo, WGPUBuffer ibuf, uint32_t icnt, uint32_t ninst) {
    if (!pipe || !ninst || !ibuf || !uvbo || !uibo) return;
    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL); g_api.wgpuRenderPassEncoderSetPipeline(pass, pipe);
    g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, uvbo, 0, WGPU_WHOLE_SIZE); g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 1, ibuf, 0, (uint64_t)ninst * (pipe == g_host.particle_pipeline ? 80u : 32u));
    g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, uibo, WGPUIndexFormat_Uint16, 0, WGPU_WHOLE_SIZE); g_api.wgpuRenderPassEncoderDrawIndexed(pass, icnt, ninst, 0, 0, 0);
}
static void run_chain(WGPUCommandEncoder enc, WGPUTextureView view, uint32_t from, uint32_t to) {
    for (uint32_t n = from; n < to; n++) {
        const uint32_t *p = g_host.chain_plan + 4u + 2u * g_host.chain_plan[0] + n * (4u + CHAIN_INPUTS); WGPUBindGroupEntry e[3u + CHAIN_INPUTS]; WGPUBindGroupEntry none = WGPU_BIND_GROUP_ENTRY_INIT;
        for (uint32_t i = 0; i < 3u + CHAIN_INPUTS; i++) { e[i] = none; e[i].binding = i; if (i > 1u) e[i].textureView = (i > 2u && p[1u + i] < g_host.chain_plan[0]) ? g_host.chain_view[p[1u + i]] : g_host.atlas_view; }
        e[0].buffer = g_host.uniform_buf; e[0].size = UNIFORM_BYTES; e[1].sampler = p[1] ? g_host.smooth_sampler : g_host.sampler;
        WGPUBindGroupDescriptor bgd = WGPU_BIND_GROUP_DESCRIPTOR_INIT; bgd.layout = g_host.chain_bgl; bgd.entryCount = 3u + CHAIN_INPUTS; bgd.entries = e; WGPUBindGroup group = g_api.wgpuDeviceCreateBindGroup(g_host.device, &bgd);
        WGPURenderPassColorAttachment ca = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT; ca.view = p[0] < g_host.chain_plan[0] ? g_host.chain_view[p[0]] : view; ca.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED; ca.loadOp = WGPULoadOp_Clear; ca.storeOp = WGPUStoreOp_Store;
        WGPURenderPassDescriptor rp = WGPU_RENDER_PASS_DESCRIPTOR_INIT; rp.colorAttachmentCount = 1; rp.colorAttachments = &ca; WGPURenderPassEncoder pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, group, 0, NULL); g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.chain_pipes[n]); g_api.wgpuRenderPassEncoderDraw(pass, 6, 1, 0, 0);
        g_api.wgpuRenderPassEncoderEnd(pass); g_api.wgpuRenderPassEncoderRelease(pass); g_api.wgpuBindGroupRelease(group);
    }
}
static void draw_hud(WGPURenderPassEncoder pass, uint32_t from, uint32_t to) {
    if (!g_host.hud_pipeline || !g_host.hud_vbo || !g_host.hud_ibo || to <= from) return; WGPURenderPipeline pipes[2] = { g_host.hud_pipeline, g_host.hud_invert_pipeline };
    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL); g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, g_host.hud_vbo, 0, WGPU_WHOLE_SIZE); g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, g_host.hud_ibo, WGPUIndexFormat_Uint32, 0, WGPU_WHOLE_SIZE);
    for (uint32_t i = 0; i < 2u; i++) if (pipes[i]) { g_api.wgpuRenderPassEncoderSetPipeline(pass, pipes[i]); g_api.wgpuRenderPassEncoderDrawIndexed(pass, to - from, 1, from, 0, 0); }
}
static int32_t encode_and_submit(WGPUTextureView view, const uint8_t *uni, size_t ulen, uint32_t under, int do_readback, uint32_t bpr) {
    if (!g_host.device || !g_host.bind_group || ulen < UNIFORM_BYTES) return -1;
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.uniform_buf, 0, uni, UNIFORM_BYTES);
    WGPUCommandEncoder enc = g_api.wgpuDeviceCreateCommandEncoder(g_host.device, NULL);
    uint32_t seen = g_host.chain_len; if (under > g_host.hud_index_count || !seen) under = 0u; /* so much of the HUD lies under a screen */
    WGPURenderPassColorAttachment ca = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT; ca.view = seen ? g_host.chain_view[0] : view; ca.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED; ca.loadOp = WGPULoadOp_Clear; ca.storeOp = WGPUStoreOp_Store; ca.clearValue = (WGPUColor){ 0.0, 0.0, 0.0, 1.0 };
    WGPURenderPassDepthStencilAttachment da = WGPU_RENDER_PASS_DEPTH_STENCIL_ATTACHMENT_INIT; da.view = g_host.depth_view; da.depthLoadOp = WGPULoadOp_Clear; da.depthStoreOp = WGPUStoreOp_Store; da.depthClearValue = 1.0f;
    WGPURenderPassDescriptor rp = WGPU_RENDER_PASS_DESCRIPTOR_INIT; rp.colorAttachmentCount = 1; rp.colorAttachments = &ca; rp.depthStencilAttachment = &da;
    WGPURenderPassEncoder pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);
    if (g_host.sky_pipeline) { g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL); g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.sky_pipeline); g_api.wgpuRenderPassEncoderDraw(pass, 3 + 6 * 780, 1, 0, 0); /* the sky, then STAR_COUNT quads */ }
    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL); if (g_host.pass_active[0]) draw_world(pass, 0, g_host.pipeline, g_host.terrain[0], NULL);
    if (g_host.cutout_pipeline && g_host.pass_counts[1] > 0) draw_world(pass, 1, g_host.cutout_pipeline, g_host.terrain[1], g_host.terrain[2]);
    if (g_host.translucent_pipeline && g_host.pass_counts[2] > 0) draw_world(pass, 2, g_host.translucent_pipeline, g_host.terrain[3], NULL);
    draw_instanced_unit(pass, g_host.weather_pipeline, g_host.unit_vbo[0], g_host.unit_ibo[0], g_host.inst_buf[0], 6, g_host.inst_count[0]);
    if (g_host.additive_pipeline && g_host.meshes[4090u].active) { uint32_t wb_s = 4090u; g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL); g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.additive_pipeline); draw_slot_list(pass, &wb_s, 1u, 0, MAX_MESH_SLOTS); } draw_instanced_unit(pass, g_host.particle_pipeline, g_host.unit_vbo[1], g_host.unit_ibo[1], g_host.inst_buf[1], 6, g_host.inst_count[1]);
    if (g_host.meshes[VIEWMODEL_GPU_SLOT].active) { /* the hand, over everything */
        uint32_t hand = VIEWMODEL_GPU_SLOT; g_api.wgpuRenderPassEncoderEnd(pass); g_api.wgpuRenderPassEncoderRelease(pass); ca.loadOp = WGPULoadOp_Load; pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL); g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline); draw_slot_list(pass, &hand, 1u, 0, MAX_MESH_SLOTS);
    }
    if (seen) { /* the frame so far goes through the chain's passes, the last of them onto the window */
        uint32_t before = g_host.chain_plan[2] < seen ? g_host.chain_plan[2] : seen; g_api.wgpuRenderPassEncoderEnd(pass); g_api.wgpuRenderPassEncoderRelease(pass); 
        if (g_host.chain_plan[3] && g_host.chain_plan[3] < g_host.chain_plan[0]) {
            uint32_t glowing = GLOWING_GPU_SLOT; ca.view = g_host.chain_view[g_host.chain_plan[3]]; ca.loadOp = WGPULoadOp_Clear; ca.clearValue.a = 0.0; rp.depthStencilAttachment = NULL; pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp); g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
            g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.outline_pipeline); draw_slot_list(pass, &glowing, 1u, 0, MAX_MESH_SLOTS); g_api.wgpuRenderPassEncoderEnd(pass); g_api.wgpuRenderPassEncoderRelease(pass); rp.depthStencilAttachment = &da; ca.view = g_host.chain_view[0];
        }
        ca.loadOp = WGPULoadOp_Load; run_chain(enc, view, 0, before);
        if (under) { pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp); draw_hud(pass, 0, under); g_api.wgpuRenderPassEncoderEnd(pass); g_api.wgpuRenderPassEncoderRelease(pass); }
        run_chain(enc, view, before, seen); ca.view = view; pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);
    }
    draw_hud(pass, under, g_host.hud_index_count);
    g_api.wgpuRenderPassEncoderEnd(pass); g_api.wgpuRenderPassEncoderRelease(pass);
    if (do_readback) {
        WGPUTexelCopyTextureInfo src = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT; src.texture = g_host.color_tex; src.aspect = WGPUTextureAspect_All;
        WGPUTexelCopyBufferInfo dst = WGPU_TEXEL_COPY_BUFFER_INFO_INIT; dst.buffer = g_host.readback_buf; dst.layout.bytesPerRow = bpr; dst.layout.rowsPerImage = g_host.height;
        WGPUExtent3D ext = { g_host.width, g_host.height, 1 }; g_api.wgpuCommandEncoderCopyTextureToBuffer(enc, &src, &dst, &ext);
    }
    WGPUCommandBuffer cmd = g_api.wgpuCommandEncoderFinish(enc, NULL); g_api.wgpuCommandEncoderRelease(enc); g_api.wgpuQueueSubmit(g_host.queue, 1, &cmd); g_api.wgpuCommandBufferRelease(cmd); return 0;
}
int32_t wgpu_host_render_only(const uint8_t *uni, size_t ulen, uint32_t under) { int32_t rc = encode_and_submit(g_host.color_view, uni, ulen, under, 0, 0); if (rc == 0) g_api.wgpuDevicePoll(g_host.device, WGPU_TRUE, NULL); return rc; }
int32_t wgpu_host_render_frame(const uint8_t *uni, size_t ulen, uint32_t under, uint8_t *out_bgra, size_t out_len, uint32_t bpr) {
    if (!out_bgra || (uint64_t)out_len < g_host.readback_size) return -2;
    if (!g_host.readback_buf) { WGPUBufferDescriptor rbd = WGPU_BUFFER_DESCRIPTOR_INIT; rbd.size = g_host.readback_size; rbd.usage = WGPUBufferUsage_CopyDst | WGPUBufferUsage_MapRead; if (!(g_host.readback_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &rbd))) return -9; }
    int32_t rc = encode_and_submit(g_host.color_view, uni, ulen, under, 1, bpr); if (rc != 0) return rc;
    MapReq mreq = { -1, 0 }; WGPUBufferMapCallbackInfo mcb = WGPU_BUFFER_MAP_CALLBACK_INFO_INIT; mcb.mode = WGPUCallbackMode_AllowSpontaneous; mcb.callback = on_map; mcb.userdata1 = &mreq;
    g_api.wgpuBufferMapAsync(g_host.readback_buf, WGPUMapMode_Read, 0, (size_t)g_host.readback_size, mcb); g_api.wgpuDevicePoll(g_host.device, WGPU_TRUE, NULL);
    if (!mreq.done || mreq.status != 0) return -3;
    const void *mapped = g_api.wgpuBufferGetConstMappedRange(g_host.readback_buf, 0, (size_t)g_host.readback_size); if (!mapped) { g_api.wgpuBufferUnmap(g_host.readback_buf); return -4; }
    memcpy(out_bgra, mapped, (size_t)g_host.readback_size); g_api.wgpuBufferUnmap(g_host.readback_buf); return 0;
}
int32_t wgpu_host_attach_window_win32(uint64_t hinstance, uint64_t hwnd) {
    if (!g_host.instance || !g_host.device || !hwnd) return -1; if (g_host.surface) g_api.wgpuSurfaceRelease(g_host.surface);
    WGPUSurfaceSourceWindowsHWND wsrc = WGPU_SURFACE_SOURCE_WINDOWS_HWND_INIT; wsrc.hinstance = (void *)(uintptr_t)hinstance; wsrc.hwnd = (void *)(uintptr_t)hwnd; WGPUSurfaceDescriptor sdesc = WGPU_SURFACE_DESCRIPTOR_INIT; sdesc.nextInChain = &wsrc.chain;
    if (!(g_host.surface = g_api.wgpuInstanceCreateSurface(g_host.instance, &sdesc))) return -2;
    configure_attached_surface(); return 0;
}
int32_t wgpu_host_present_window(const uint8_t *uni, size_t ulen, uint32_t under) {
    if (!g_host.surface) return -1;
    WGPUSurfaceTexture st = WGPU_SURFACE_TEXTURE_INIT; g_api.wgpuSurfaceGetCurrentTexture(g_host.surface, &st);
    if (!st.texture || (st.status != WGPUSurfaceGetCurrentTextureStatus_SuccessOptimal && st.status != WGPUSurfaceGetCurrentTextureStatus_SuccessSuboptimal)) { if (st.texture) g_api.wgpuTextureRelease(st.texture); configure_attached_surface(); return 0; }
    WGPUTextureView view = g_api.wgpuTextureCreateView(st.texture, NULL); int32_t rc = encode_and_submit(view, uni, ulen, under, 0, 0);
    g_api.wgpuTextureViewRelease(view); if (rc == 0) g_api.wgpuSurfacePresent(g_host.surface); g_api.wgpuTextureRelease(st.texture); return rc;
}
uint64_t wgpu_host_adapter_name(uint8_t *out, size_t out_len) { size_t n = strlen(g_host.adapter_name); if (!out || !out_len) return (uint64_t)n; if (n > out_len) n = out_len; memcpy(out, g_host.adapter_name, n); return (uint64_t)n; }
