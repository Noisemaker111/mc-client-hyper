/* Thin C11 wgpu-native FFI bridge for MC Hyper's pure-Blood Minecraft 1.21.1 client.
 * Blood owns all WGSL shaders (`shaders.blood`), unit meshes, index packing, and game/render logic;
 * this file only dynamically loads `wgpu_native` and wraps WebGPU C structs/calls. */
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
#define NUM_SHADERS 6u
#define NUM_DRAW_PASSES 5u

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

typedef struct { WGPUBuffer buf; uint64_t used, cap; } ArenaPage;

typedef struct {
    WGPUBuffer vbo, ibo;
    uint64_t vbo_offset, vbo_size, vbo_cap;
    uint64_t ibo_offset, ibo_size, ibo_cap;
    uint32_t index_count;
    WGPUIndexFormat index_fmt;
    uint8_t active, vbo_pooled, ibo_pooled;
} MeshSlot;

typedef struct {
    WGPUInstance instance;
    WGPUAdapter adapter;
    WGPUDevice device;
    WGPUQueue queue;
    WGPUShaderModule shaders[NUM_SHADERS];
    WGPUBindGroupLayout bgl, main_bgl;
    WGPUPipelineLayout pipe_layout, main_pipe_layout;
    WGPURenderPipeline shadow_opaque_pipeline, shadow_cutout_pipeline, sky_pipeline;
    WGPURenderPipeline pipeline, cutout_pipeline, translucent_pipeline;
    WGPURenderPipeline weather_pipeline, particle_pipeline, hud_pipeline;
    WGPUBuffer uniform_buf, readback_buf;
    WGPUBuffer unit_vbo[2], unit_ibo[2];
    WGPUBuffer weather_inst_buf, particle_inst_buf, hud_vbo, hud_ibo;
    uint32_t weather_inst_count, particle_inst_count, hud_index_count;
    uint64_t weather_inst_cap, particle_inst_cap;
    float weather_params[4];
    WGPUTexture atlas_tex, color_tex, depth_tex, shadow_tex;
    WGPUTextureView atlas_view, color_view, depth_view, shadow_view;
    WGPUSampler sampler, shadow_sampler;
    WGPUBindGroup bind_group, main_bind_group;
    WGPUSurface surface;
    ArenaPage vbo_pages[MAX_ARENA_PAGES], ibo_pages[MAX_ARENA_PAGES];
    uint32_t vbo_page_count, ibo_page_count;
    MeshSlot meshes[MAX_MESH_SLOTS];
    uint32_t max_slot_used;
    uint32_t pass_lists[NUM_DRAW_PASSES][MAX_MESH_SLOTS];
    uint32_t pass_counts[NUM_DRAW_PASSES];
    uint8_t pass_active[NUM_DRAW_PASSES];
    uint32_t width, height;
    uint64_t readback_size;
    char adapter_name[256];
} HostState;

static WgpuApi g_api;
static HostState g_host;

static WGPUStringView sv(const char *s) { return (WGPUStringView){ s, s ? strlen(s) : 0 }; }
static uint32_t align256(uint32_t v) { return (v + 255u) & ~255u; }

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
        size_t hl = strlen(home), sl = strlen(suffix);
        if (hl + sl + 1 < sizeof(home_buf)) {
            memcpy(home_buf, home, hl);
            memcpy(home_buf + hl, suffix, sl + 1);
            home_path = home_buf;
        }
    }
    const char *candidates[] = {
        env_path,
#ifdef _WIN32
        "wgpu_native.dll", home_path,
#else
        home_path, "./libwgpu_native.so", "libwgpu_native.so",
#endif
        NULL
    };
    for (int i = 0; i < (int)(sizeof(candidates) / sizeof(candidates[0])); i++) {
        if (!candidates[i] || !candidates[i][0]) continue;
        g_api.lib = dyn_open(candidates[i]);
        if (g_api.lib) break;
    }
    if (!g_api.lib) return -10;
#define LOAD_PROC(T, fn) g_api.fn = (WGPUProc##T)dyn_sym(g_api.lib, #fn); if (!g_api.fn) return -11;
    WGPU_PROCS(LOAD_PROC)
#undef LOAD_PROC
    g_api.wgpuDevicePoll = (ProcDevicePoll)dyn_sym(g_api.lib, "wgpuDevicePoll");
    return g_api.wgpuDevicePoll ? 0 : -12;
}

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
typedef struct { int status, done; } MapReq;
static void on_map(WGPUMapAsyncStatus st, WGPUStringView m, void *u1, void *u2) {
    (void)m; (void)u2;
    MapReq *r = (MapReq *)u1;
    r->status = (st == WGPUMapAsyncStatus_Success) ? 0 : -1;
    r->done = 1;
}

static WGPUBuffer create_buf(uint64_t size, WGPUBufferUsage usage, const void *data, size_t dlen) {
    WGPUBufferDescriptor bd = WGPU_BUFFER_DESCRIPTOR_INIT;
    bd.size = size;
    bd.usage = usage | WGPUBufferUsage_CopyDst;
    WGPUBuffer buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &bd);
    if (buf && data && dlen > 0) g_api.wgpuQueueWriteBuffer(g_host.queue, buf, 0, data, dlen);
    return buf;
}

static void release_mesh_slot(uint32_t slot) {
    if (slot >= MAX_MESH_SLOTS) return;
    MeshSlot *ms = &g_host.meshes[slot];
    if (ms->ibo && !ms->ibo_pooled) g_api.wgpuBufferRelease(ms->ibo);
    if (ms->vbo && !ms->vbo_pooled) g_api.wgpuBufferRelease(ms->vbo);
    memset(ms, 0, sizeof(*ms));
}

static int alloc_from_arena(
    ArenaPage *pages, uint32_t *page_count, uint64_t page_bytes,
    WGPUBufferUsage usage, uint64_t aligned_bytes, WGPUBuffer *out_buf, uint64_t *out_off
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
    WGPUBuffer buf = create_buf(page_bytes, usage, NULL, 0);
    if (!buf) return 0;
    uint32_t idx = (*page_count)++;
    pages[idx] = (ArenaPage){ buf, aligned_bytes, page_bytes };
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

    WGPUTextureDescriptor td = WGPU_TEXTURE_DESCRIPTOR_INIT;
    td.size = (WGPUExtent3D){ width, height, 1 };
    td.mipLevelCount = 1; td.sampleCount = 1;
    td.dimension = WGPUTextureDimension_2D;
    td.format = WGPUTextureFormat_BGRA8Unorm;
    td.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_CopySrc;
    g_host.color_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &td);
    if (!g_host.color_tex) return -7;
    g_host.color_view = g_api.wgpuTextureCreateView(g_host.color_tex, NULL);

    td.format = WGPUTextureFormat_Depth24Plus;
    td.usage = WGPUTextureUsage_RenderAttachment;
    g_host.depth_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &td);
    if (!g_host.depth_tex) return -8;
    g_host.depth_view = g_api.wgpuTextureCreateView(g_host.depth_tex, NULL);

    g_host.readback_size = (uint64_t)align256(width * 4u) * (uint64_t)height;
    return 0;
}

static void configure_attached_surface(void) {
    if (!g_host.surface || !g_host.device || !g_host.width || !g_host.height) return;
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
    if (!g_api.lib) { g_host.max_slot_used = 0; return 0; }
    for (uint32_t i = 0; i < g_host.max_slot_used && i < MAX_MESH_SLOTS; i++) release_mesh_slot(i);
    for (uint32_t i = 0; i < g_host.vbo_page_count; i++) {
        if (g_host.vbo_pages[i].buf) g_api.wgpuBufferRelease(g_host.vbo_pages[i].buf);
    }
    for (uint32_t i = 0; i < g_host.ibo_page_count; i++) {
        if (g_host.ibo_pages[i].buf) g_api.wgpuBufferRelease(g_host.ibo_pages[i].buf);
    }
    memset(g_host.vbo_pages, 0, sizeof(g_host.vbo_pages));
    memset(g_host.ibo_pages, 0, sizeof(g_host.ibo_pages));
    g_host.vbo_page_count = 0;
    g_host.ibo_page_count = 0;
    g_host.max_slot_used = 0;
    return 0;
}

int32_t wgpu_host_shutdown(void) {
    if (!g_api.lib) { memset(&g_host, 0, sizeof(g_host)); return 0; }
    wgpu_host_clear_all_meshes();
    WGPUBuffer bufs[] = {
        g_host.hud_ibo, g_host.hud_vbo, g_host.weather_inst_buf, g_host.particle_inst_buf,
        g_host.unit_vbo[0], g_host.unit_ibo[0], g_host.unit_vbo[1], g_host.unit_ibo[1], g_host.uniform_buf
    };
    for (size_t i = 0; i < sizeof(bufs) / sizeof(bufs[0]); i++) {
        if (bufs[i]) g_api.wgpuBufferRelease(bufs[i]);
    }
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
    WGPURenderPipeline pipes[] = {
        g_host.hud_pipeline, g_host.particle_pipeline, g_host.weather_pipeline,
        g_host.translucent_pipeline, g_host.cutout_pipeline, g_host.pipeline,
        g_host.sky_pipeline, g_host.shadow_cutout_pipeline, g_host.shadow_opaque_pipeline
    };
    for (size_t i = 0; i < sizeof(pipes) / sizeof(pipes[0]); i++) {
        if (pipes[i]) g_api.wgpuRenderPipelineRelease(pipes[i]);
    }
    if (g_host.main_pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.main_pipe_layout);
    if (g_host.pipe_layout) g_api.wgpuPipelineLayoutRelease(g_host.pipe_layout);
    if (g_host.main_bgl) g_api.wgpuBindGroupLayoutRelease(g_host.main_bgl);
    if (g_host.bgl) g_api.wgpuBindGroupLayoutRelease(g_host.bgl);
    for (uint32_t i = 0; i < NUM_SHADERS; i++) {
        if (g_host.shaders[i]) g_api.wgpuShaderModuleRelease(g_host.shaders[i]);
    }
    if (g_host.queue) g_api.wgpuQueueRelease(g_host.queue);
    if (g_host.device) g_api.wgpuDeviceRelease(g_host.device);
    if (g_host.adapter) g_api.wgpuAdapterRelease(g_host.adapter);
    if (g_host.instance) g_api.wgpuInstanceRelease(g_host.instance);
    memset(&g_host, 0, sizeof(g_host));
    return 0;
}

static void init_layouts_and_resources(void) {
    WGPUBindGroupLayoutEntry e[5] = {
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT,
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT, WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT,
        WGPU_BIND_GROUP_LAYOUT_ENTRY_INIT
    };
    e[0].binding = 0; e[0].visibility = WGPUShaderStage_Vertex | WGPUShaderStage_Fragment;
    e[0].buffer.type = WGPUBufferBindingType_Uniform;
    e[1].binding = 1; e[1].visibility = WGPUShaderStage_Fragment;
    e[1].texture.sampleType = WGPUTextureSampleType_Float;
    e[1].texture.viewDimension = WGPUTextureViewDimension_2D;
    e[2].binding = 2; e[2].visibility = WGPUShaderStage_Fragment;
    e[2].sampler.type = WGPUSamplerBindingType_Filtering;
    e[3].binding = 3; e[3].visibility = WGPUShaderStage_Fragment;
    e[3].texture.sampleType = WGPUTextureSampleType_Depth;
    e[3].texture.viewDimension = WGPUTextureViewDimension_2D;
    e[4].binding = 4; e[4].visibility = WGPUShaderStage_Fragment;
    e[4].sampler.type = WGPUSamplerBindingType_Comparison;

    WGPUBindGroupLayoutDescriptor bgld = WGPU_BIND_GROUP_LAYOUT_DESCRIPTOR_INIT;
    bgld.entryCount = 3; bgld.entries = e;
    g_host.bgl = g_api.wgpuDeviceCreateBindGroupLayout(g_host.device, &bgld);
    WGPUPipelineLayoutDescriptor pld = WGPU_PIPELINE_LAYOUT_DESCRIPTOR_INIT;
    pld.bindGroupLayoutCount = 1; pld.bindGroupLayouts = &g_host.bgl;
    g_host.pipe_layout = g_api.wgpuDeviceCreatePipelineLayout(g_host.device, &pld);

    bgld.entryCount = 5;
    g_host.main_bgl = g_api.wgpuDeviceCreateBindGroupLayout(g_host.device, &bgld);
    pld.bindGroupLayouts = &g_host.main_bgl;
    g_host.main_pipe_layout = g_api.wgpuDeviceCreatePipelineLayout(g_host.device, &pld);

    g_host.uniform_buf = create_buf(384, WGPUBufferUsage_Uniform, NULL, 0);

    WGPUTextureDescriptor shtd = WGPU_TEXTURE_DESCRIPTOR_INIT;
    shtd.size = (WGPUExtent3D){ SHADOW_MAP_SIZE, SHADOW_MAP_SIZE, 1 };
    shtd.mipLevelCount = 1; shtd.sampleCount = 1;
    shtd.dimension = WGPUTextureDimension_2D; shtd.format = WGPUTextureFormat_Depth32Float;
    shtd.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_TextureBinding;
    g_host.shadow_tex = g_api.wgpuDeviceCreateTexture(g_host.device, &shtd);
    if (g_host.shadow_tex) g_host.shadow_view = g_api.wgpuTextureCreateView(g_host.shadow_tex, NULL);

    WGPUSamplerDescriptor ssd = WGPU_SAMPLER_DESCRIPTOR_INIT;
    ssd.addressModeU = WGPUAddressMode_ClampToEdge; ssd.addressModeV = WGPUAddressMode_ClampToEdge;
    ssd.addressModeW = WGPUAddressMode_ClampToEdge;
    ssd.magFilter = WGPUFilterMode_Linear; ssd.minFilter = WGPUFilterMode_Linear;
    ssd.mipmapFilter = WGPUMipmapFilterMode_Nearest; ssd.compare = WGPUCompareFunction_LessEqual;
    ssd.maxAnisotropy = 1;
    g_host.shadow_sampler = g_api.wgpuDeviceCreateSampler(g_host.device, &ssd);

    WGPUSamplerDescriptor sd = WGPU_SAMPLER_DESCRIPTOR_INIT;
    sd.addressModeU = WGPUAddressMode_ClampToEdge; sd.addressModeV = WGPUAddressMode_ClampToEdge;
    sd.addressModeW = WGPUAddressMode_ClampToEdge; sd.magFilter = WGPUFilterMode_Nearest;
    sd.minFilter = WGPUFilterMode_Nearest; sd.mipmapFilter = WGPUMipmapFilterMode_Nearest;
    sd.maxAnisotropy = 1;
    g_host.sampler = g_api.wgpuDeviceCreateSampler(g_host.device, &sd);
}

int32_t wgpu_host_init(uint32_t width, uint32_t height) {
    int lrc = load_wgpu_api();
    if (lrc != 0) return lrc;
    wgpu_host_shutdown();
    if (!width || !height) return -1;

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

    init_layouts_and_resources();
    if (!g_host.shadow_tex) return -22;
    return create_render_targets(width, height);
}

int32_t wgpu_host_create_shader(uint32_t shader_id, const uint8_t *wgsl, size_t len) {
    if (!g_host.device || shader_id >= NUM_SHADERS || !wgsl || len == 0) return -1;
    if (g_host.shaders[shader_id]) {
        g_api.wgpuShaderModuleRelease(g_host.shaders[shader_id]);
        g_host.shaders[shader_id] = NULL;
    }
    WGPUShaderSourceWGSL src = WGPU_SHADER_SOURCE_WGSL_INIT;
    src.code = (WGPUStringView){ (const char *)wgsl, len };
    WGPUShaderModuleDescriptor smd = WGPU_SHADER_MODULE_DESCRIPTOR_INIT;
    smd.nextInChain = &src.chain;
    g_host.shaders[shader_id] = g_api.wgpuDeviceCreateShaderModule(g_host.device, &smd);
    return g_host.shaders[shader_id] ? 0 : -5;
}

int32_t wgpu_host_upload_unit_mesh(uint32_t kind, const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen) {
    if (!g_host.device || kind >= 2u || !verts || !inds || !vlen || !ilen) return -1;
    if (g_host.unit_vbo[kind]) g_api.wgpuBufferRelease(g_host.unit_vbo[kind]);
    if (g_host.unit_ibo[kind]) g_api.wgpuBufferRelease(g_host.unit_ibo[kind]);
    g_host.unit_vbo[kind] = create_buf((vlen + 3u) & ~3u, WGPUBufferUsage_Vertex, verts, vlen);
    g_host.unit_ibo[kind] = create_buf((ilen + 3u) & ~3u, WGPUBufferUsage_Index, inds, ilen);
    return (g_host.unit_vbo[kind] && g_host.unit_ibo[kind]) ? 0 : -2;
}

static WGPURenderPipeline make_color_pipe(
    WGPUPipelineLayout layout, WGPUShaderModule mod, const char *vs, const char *fs,
    const WGPUVertexBufferLayout *vbls, size_t vbl_count, WGPUCullMode cull,
    int depth_write, WGPUCompareFunction depth_cmp, const WGPUBlendState *blend
) {
    WGPUColorTargetState ct = WGPU_COLOR_TARGET_STATE_INIT;
    ct.format = WGPUTextureFormat_BGRA8Unorm;
    ct.writeMask = WGPUColorWriteMask_All;
    ct.blend = blend;
    WGPUFragmentState frag = WGPU_FRAGMENT_STATE_INIT;
    frag.module = mod; frag.entryPoint = sv(fs); frag.targetCount = 1; frag.targets = &ct;
    WGPUDepthStencilState depth = WGPU_DEPTH_STENCIL_STATE_INIT;
    depth.format = WGPUTextureFormat_Depth24Plus;
    depth.depthWriteEnabled = depth_write ? WGPUOptionalBool_True : WGPUOptionalBool_False;
    depth.depthCompare = depth_cmp;
    WGPURenderPipelineDescriptor rpd = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    rpd.layout = layout;
    rpd.vertex.module = mod; rpd.vertex.entryPoint = sv(vs);
    rpd.vertex.bufferCount = vbl_count; rpd.vertex.buffers = vbls;
    rpd.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    rpd.primitive.frontFace = WGPUFrontFace_CCW; rpd.primitive.cullMode = cull;
    rpd.depthStencil = &depth; rpd.multisample.count = 1; rpd.multisample.mask = 0xFFFFFFFFu;
    rpd.fragment = &frag;
    return g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &rpd);
}

int32_t wgpu_host_build_pipelines(void) {
    if (!g_host.device) return -1;
    for (uint32_t i = 0; i < NUM_SHADERS; i++) {
        if (!g_host.shaders[i]) return -15;
    }

    WGPUVertexAttribute vox_attrs[4] = {
        { NULL, WGPUVertexFormat_Float32x3, 0,  0 },
        { NULL, WGPUVertexFormat_Uint32,    12, 1 },
        { NULL, WGPUVertexFormat_Uint32,    16, 2 },
        { NULL, WGPUVertexFormat_Uint32,    20, 3 }
    };
    WGPUVertexBufferLayout vox_vbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    vox_vbl.stepMode = WGPUVertexStepMode_Vertex; vox_vbl.arrayStride = 24;
    vox_vbl.attributeCount = 4; vox_vbl.attributes = vox_attrs;

    WGPUVertexBufferLayout pos_vbl = vox_vbl;
    pos_vbl.attributeCount = 1;

    /* Shadow map pipelines (shader 1) */
    WGPUDepthStencilState sh_depth = WGPU_DEPTH_STENCIL_STATE_INIT;
    sh_depth.format = WGPUTextureFormat_Depth32Float;
    sh_depth.depthWriteEnabled = WGPUOptionalBool_True;
    sh_depth.depthCompare = WGPUCompareFunction_Less;
    sh_depth.depthBias = 2; sh_depth.depthBiasSlopeScale = 2.0f;
    WGPURenderPipelineDescriptor shop = WGPU_RENDER_PIPELINE_DESCRIPTOR_INIT;
    shop.layout = g_host.pipe_layout;
    shop.vertex.module = g_host.shaders[1]; shop.vertex.entryPoint = sv("vs_shadow_opaque");
    shop.vertex.bufferCount = 1; shop.vertex.buffers = &pos_vbl;
    shop.primitive.topology = WGPUPrimitiveTopology_TriangleList;
    shop.primitive.frontFace = WGPUFrontFace_CCW; shop.primitive.cullMode = WGPUCullMode_None;
    shop.depthStencil = &sh_depth; shop.multisample.count = 1; shop.multisample.mask = 0xFFFFFFFFu;
    g_host.shadow_opaque_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &shop);
    if (!g_host.shadow_opaque_pipeline) return -20;

    WGPUFragmentState shcfrag = WGPU_FRAGMENT_STATE_INIT;
    shcfrag.module = g_host.shaders[1]; shcfrag.entryPoint = sv("fs_shadow_cutout");
    shop.vertex.entryPoint = sv("vs_shadow_cutout"); shop.vertex.buffers = &vox_vbl; shop.fragment = &shcfrag;
    g_host.shadow_cutout_pipeline = g_api.wgpuDeviceCreateRenderPipeline(g_host.device, &shop);
    if (!g_host.shadow_cutout_pipeline) return -21;

    WGPUBlendState blend = WGPU_BLEND_STATE_INIT;
    blend.color = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_SrcAlpha, WGPUBlendFactor_OneMinusSrcAlpha };
    blend.alpha = (WGPUBlendComponent){ WGPUBlendOperation_Add, WGPUBlendFactor_One, WGPUBlendFactor_OneMinusSrcAlpha };

    g_host.sky_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[0], "vs_sky", "fs_sky", NULL, 0, WGPUCullMode_None, 0, WGPUCompareFunction_Always, NULL);
    g_host.pipeline = make_color_pipe(g_host.main_pipe_layout, g_host.shaders[2], "vs_main", "fs_opaque", &vox_vbl, 1, WGPUCullMode_Back, 1, WGPUCompareFunction_Less, NULL);
    g_host.cutout_pipeline = make_color_pipe(g_host.main_pipe_layout, g_host.shaders[2], "vs_main", "fs_cutout", &vox_vbl, 1, WGPUCullMode_None, 1, WGPUCompareFunction_Less, NULL);
    g_host.translucent_pipeline = make_color_pipe(g_host.main_pipe_layout, g_host.shaders[2], "vs_main", "fs_translucent", &vox_vbl, 1, WGPUCullMode_Back, 0, WGPUCompareFunction_Less, &blend);
    if (!g_host.sky_pipeline || !g_host.pipeline || !g_host.cutout_pipeline || !g_host.translucent_pipeline) return -16;

    WGPUVertexAttribute iattrs[2] = { { NULL, WGPUVertexFormat_Float32x4, 0, 2 }, { NULL, WGPUVertexFormat_Float32x4, 16, 3 } };
    WGPUVertexAttribute w_vattrs[2] = { { NULL, WGPUVertexFormat_Float32x3, 0, 0 }, { NULL, WGPUVertexFormat_Float32x2, 12, 1 } };
    WGPUVertexBufferLayout w_vbls[2] = { WGPU_VERTEX_BUFFER_LAYOUT_INIT, WGPU_VERTEX_BUFFER_LAYOUT_INIT };
    w_vbls[0].stepMode = WGPUVertexStepMode_Vertex; w_vbls[0].arrayStride = 20; w_vbls[0].attributeCount = 2; w_vbls[0].attributes = w_vattrs;
    w_vbls[1].stepMode = WGPUVertexStepMode_Instance; w_vbls[1].arrayStride = 32; w_vbls[1].attributeCount = 2; w_vbls[1].attributes = iattrs;
    g_host.weather_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[3], "vs_weather", "fs_weather", w_vbls, 2, WGPUCullMode_None, 0, WGPUCompareFunction_Less, &blend);

    WGPUVertexAttribute p_vattrs[2] = { { NULL, WGPUVertexFormat_Float32x2, 0, 0 }, { NULL, WGPUVertexFormat_Float32x2, 8, 1 } };
    WGPUVertexBufferLayout p_vbls[2] = { w_vbls[0], w_vbls[1] };
    p_vbls[0].arrayStride = 16; p_vbls[0].attributes = p_vattrs;
    g_host.particle_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[4], "vs_particle", "fs_particle", p_vbls, 2, WGPUCullMode_None, 0, WGPUCompareFunction_Less, &blend);

    WGPUVertexAttribute hattrs[3] = {
        { NULL, WGPUVertexFormat_Float32x2, 0,  0 },
        { NULL, WGPUVertexFormat_Float32x2, 8,  1 },
        { NULL, WGPUVertexFormat_Float32x4, 16, 2 }
    };
    WGPUVertexBufferLayout hvbl = WGPU_VERTEX_BUFFER_LAYOUT_INIT;
    hvbl.stepMode = WGPUVertexStepMode_Vertex; hvbl.arrayStride = 32; hvbl.attributeCount = 3; hvbl.attributes = hattrs;
    g_host.hud_pipeline = make_color_pipe(g_host.pipe_layout, g_host.shaders[5], "vs_hud", "fs_hud", &hvbl, 1, WGPUCullMode_None, 0, WGPUCompareFunction_Always, &blend);
    return (g_host.weather_pipeline && g_host.particle_pipeline && g_host.hud_pipeline) ? 0 : -24;
}

int32_t wgpu_host_resize(uint32_t width, uint32_t height) {
    if (!g_host.device || !width || !height) return -1;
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
    if (g_host.atlas_tex) { g_api.wgpuTextureRelease(g_host.atlas_tex); g_host.atlas_tex = NULL; }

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

    WGPUBindGroupEntry e[5] = {
        WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT,
        WGPU_BIND_GROUP_ENTRY_INIT, WGPU_BIND_GROUP_ENTRY_INIT
    };
    e[0].binding = 0; e[0].buffer = g_host.uniform_buf; e[0].size = UNIFORM_BYTES + 16u;
    e[1].binding = 1; e[1].textureView = g_host.atlas_view;
    e[2].binding = 2; e[2].sampler = g_host.sampler;
    e[3].binding = 3; e[3].textureView = g_host.shadow_view;
    e[4].binding = 4; e[4].sampler = g_host.shadow_sampler;

    WGPUBindGroupDescriptor bgd = WGPU_BIND_GROUP_DESCRIPTOR_INIT;
    bgd.layout = g_host.bgl; bgd.entryCount = 3; bgd.entries = e;
    g_host.bind_group = g_api.wgpuDeviceCreateBindGroup(g_host.device, &bgd);
    bgd.layout = g_host.main_bgl; bgd.entryCount = 5;
    g_host.main_bind_group = g_api.wgpuDeviceCreateBindGroup(g_host.device, &bgd);
    return (g_host.bind_group && g_host.main_bind_group) ? 0 : -2;
}

int32_t wgpu_host_update_atlas_tile(uint32_t tile_id, const uint8_t *rgba, size_t len) {
    if (!g_host.device || !g_host.atlas_tex || !rgba || len < 1024u || tile_id >= 2048u) return -1;
    WGPUTexelCopyTextureInfo dst = WGPU_TEXEL_COPY_TEXTURE_INFO_INIT;
    dst.texture = g_host.atlas_tex; dst.aspect = WGPUTextureAspect_All;
    dst.origin = (WGPUOrigin3D){ (tile_id & 63u) * 16u, ((tile_id >> 6u) & 31u) * 16u, 0u };
    WGPUTexelCopyBufferLayout layout = WGPU_TEXEL_COPY_BUFFER_LAYOUT_INIT;
    layout.bytesPerRow = 64u; layout.rowsPerImage = 16u;
    WGPUExtent3D ext = { 16u, 16u, 1u };
    g_api.wgpuQueueWriteTexture(g_host.queue, &dst, rgba, 1024u, &layout, &ext);
    return 0;
}

static int upload_pooled_buf(
    int use_pool, ArenaPage *pages, uint32_t *page_count, uint64_t page_bytes,
    WGPUBufferUsage usage, const uint8_t *data, size_t dlen, uint64_t aligned,
    WGPUBuffer *buf, uint64_t *off, uint64_t *cap, uint8_t *pooled
) {
    if (use_pool && *pooled && *buf && aligned <= *cap) {
        g_api.wgpuQueueWriteBuffer(g_host.queue, *buf, *off, data, (dlen + 3u) & ~3u);
        return 1;
    }
    if (*buf && !*pooled) g_api.wgpuBufferRelease(*buf);
    *buf = NULL; *pooled = 0; *off = 0; *cap = aligned;
    if (use_pool && alloc_from_arena(pages, page_count, page_bytes, usage, aligned, buf, off)) {
        *pooled = 1;
    } else {
        *buf = create_buf(aligned, usage, NULL, 0);
        if (!*buf) return 0;
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, *buf, *off, data, (dlen + 3u) & ~3u);
    return 1;
}

int32_t wgpu_host_upload_mesh_slot(
    uint32_t slot, const uint8_t *verts, size_t vlen,
    const uint8_t *inds, size_t ilen, uint32_t icount, uint32_t is_u16
) {
    if (!g_host.device || slot >= MAX_MESH_SLOTS) return -1;
    if (icount == 0 || !verts || !inds || !vlen || !ilen) { release_mesh_slot(slot); return 0; }
    MeshSlot *ms = &g_host.meshes[slot];
    int use_pool = (slot < CHUNK_ARENA_SLOT_LIMIT);
    uint64_t v_aligned = (((uint64_t)vlen + 23u) / 24u) * 24u;
    uint64_t i_aligned = ((uint64_t)ilen + 3u) & ~3u;

    if (!upload_pooled_buf(use_pool, g_host.vbo_pages, &g_host.vbo_page_count, VBO_PAGE_BYTES,
            WGPUBufferUsage_Vertex, verts, vlen, v_aligned, &ms->vbo, &ms->vbo_offset, &ms->vbo_cap, &ms->vbo_pooled)) {
        release_mesh_slot(slot);
        return -2;
    }
    if (!upload_pooled_buf(use_pool, g_host.ibo_pages, &g_host.ibo_page_count, IBO_PAGE_BYTES,
            WGPUBufferUsage_Index, inds, ilen, i_aligned, &ms->ibo, &ms->ibo_offset, &ms->ibo_cap, &ms->ibo_pooled)) {
        release_mesh_slot(slot);
        return -3;
    }
    ms->vbo_size = v_aligned;
    ms->ibo_size = i_aligned;
    ms->index_count = icount;
    ms->index_fmt = is_u16 ? WGPUIndexFormat_Uint16 : WGPUIndexFormat_Uint32;
    ms->active = 1;
    if (slot + 1u > g_host.max_slot_used) g_host.max_slot_used = slot + 1u;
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

int32_t wgpu_host_set_pass_draw_list(uint32_t pass_id, const uint8_t *slots_le, size_t len, uint32_t count) {
    if (!g_host.device || pass_id >= NUM_DRAW_PASSES) return -1;
    if (count == 0 || !slots_le || len < (size_t)count * 4u) {
        g_host.pass_counts[pass_id] = 0;
        g_host.pass_active[pass_id] = (count == 0 && slots_le != NULL) ? 1u : 0u;
        return 0;
    }
    if (count > MAX_MESH_SLOTS) count = MAX_MESH_SLOTS;
    memcpy(g_host.pass_lists[pass_id], slots_le, (size_t)count * 4u);
    g_host.pass_counts[pass_id] = count;
    g_host.pass_active[pass_id] = 1u;
    return 0;
}

int32_t wgpu_host_upload_hud(const uint8_t *verts, size_t vlen, const uint8_t *inds, size_t ilen, uint32_t icount) {
    if (!g_host.device) return -1;
    if (g_host.hud_ibo) { g_api.wgpuBufferRelease(g_host.hud_ibo); g_host.hud_ibo = NULL; }
    if (g_host.hud_vbo) { g_api.wgpuBufferRelease(g_host.hud_vbo); g_host.hud_vbo = NULL; }
    g_host.hud_index_count = 0;
    if (icount == 0 || !verts || !inds || !vlen || !ilen) return 0;
    g_host.hud_vbo = create_buf((vlen + 3u) & ~3u, WGPUBufferUsage_Vertex, verts, vlen);
    g_host.hud_ibo = create_buf((ilen + 3u) & ~3u, WGPUBufferUsage_Index, inds, ilen);
    if (!g_host.hud_vbo || !g_host.hud_ibo) return -2;
    g_host.hud_index_count = icount;
    return 0;
}

static int32_t upload_instance_buf(
    const uint8_t *instances, size_t ilen, uint32_t count,
    WGPUBuffer *buf, uint64_t *cap, uint32_t *out_count
) {
    if (count == 0 || !instances || ilen < (size_t)count * 32u) { *out_count = 0; return 0; }
    uint64_t need = ((uint64_t)count * 32u + 3u) & ~3u;
    if (!*buf || need > *cap) {
        if (*buf) g_api.wgpuBufferRelease(*buf);
        uint64_t ncap = need < 32768u ? 32768u : need;
        *buf = create_buf(ncap, WGPUBufferUsage_Vertex, NULL, 0);
        if (!*buf) { *cap = 0; *out_count = 0; return -2; }
        *cap = ncap;
    }
    g_api.wgpuQueueWriteBuffer(g_host.queue, *buf, 0, instances, (size_t)need);
    *out_count = count;
    return 0;
}

int32_t wgpu_host_upload_weather(
    const uint8_t *instances, size_t ilen, uint32_t count,
    float rain_level, float anim_time, float thunder_level
) {
    if (!g_host.device) return -1;
    g_host.weather_params[0] = rain_level;
    g_host.weather_params[1] = anim_time;
    g_host.weather_params[2] = thunder_level;
    g_host.weather_params[3] = 0.0f;
    return upload_instance_buf(instances, ilen, count, &g_host.weather_inst_buf, &g_host.weather_inst_cap, &g_host.weather_inst_count);
}

int32_t wgpu_host_upload_particles(const uint8_t *instances, size_t ilen, uint32_t count, float anim_time) {
    if (!g_host.device) return -1;
    g_host.weather_params[1] = anim_time;
    return upload_instance_buf(instances, ilen, count, &g_host.particle_inst_buf, &g_host.particle_inst_cap, &g_host.particle_inst_count);
}

static void draw_slot_list(WGPURenderPassEncoder pass, const uint32_t *list, uint32_t count) {
    WGPUBuffer cur_vbo = NULL, cur_ibo = NULL;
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
            cur_ibo = ms->ibo; cur_ifmt = ms->index_fmt;
        }
        uint32_t first_idx = (uint32_t)(ms->ibo_offset / (ms->index_fmt == WGPUIndexFormat_Uint16 ? 2u : 4u));
        int32_t base_vtx = (int32_t)(ms->vbo_offset / 24u);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, first_idx, base_vtx, 0);
    }
}

static void draw_instanced_unit(
    WGPURenderPassEncoder pass, WGPURenderPipeline pipe,
    WGPUBuffer unit_vbo, WGPUBuffer unit_ibo, WGPUBuffer inst_buf,
    uint32_t idx_count, uint32_t inst_count
) {
    if (!pipe || !inst_count || !inst_buf || !unit_vbo || !unit_ibo) return;
    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
    g_api.wgpuRenderPassEncoderSetPipeline(pass, pipe);
    g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, unit_vbo, 0, WGPU_WHOLE_SIZE);
    g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 1, inst_buf, 0, (uint64_t)inst_count * 32u);
    g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, unit_ibo, WGPUIndexFormat_Uint16, 0, WGPU_WHOLE_SIZE);
    g_api.wgpuRenderPassEncoderDrawIndexed(pass, idx_count, inst_count, 0, 0, 0);
}

static int32_t encode_and_submit(WGPUTextureView view, const uint8_t *uni, size_t ulen, uint32_t pass_flags, int do_readback, uint32_t bpr) {
    if (!g_host.device || !g_host.bind_group || !g_host.main_bind_group || ulen < UNIFORM_BYTES) return -1;
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.uniform_buf, 0, uni, ulen);
    g_api.wgpuQueueWriteBuffer(g_host.queue, g_host.uniform_buf, UNIFORM_BYTES, g_host.weather_params, sizeof(g_host.weather_params));

    WGPUCommandEncoder enc = g_api.wgpuDeviceCreateCommandEncoder(g_host.device, NULL);

    if ((pass_flags & 1u) && g_host.shadow_view && g_host.shadow_opaque_pipeline && g_host.shadow_cutout_pipeline) {
        WGPURenderPassDepthStencilAttachment sda = WGPU_RENDER_PASS_DEPTH_STENCIL_ATTACHMENT_INIT;
        sda.view = g_host.shadow_view; sda.depthLoadOp = WGPULoadOp_Clear;
        sda.depthStoreOp = WGPUStoreOp_Store; sda.depthClearValue = 1.0f;
        WGPURenderPassDescriptor srp = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
        srp.depthStencilAttachment = &sda;
        WGPURenderPassEncoder spass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &srp);
        g_api.wgpuRenderPassEncoderSetBindGroup(spass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(spass, g_host.shadow_opaque_pipeline);
        uint32_t sh_op_id = g_host.pass_active[3] ? 3u : 0u;
        if (g_host.pass_active[sh_op_id]) draw_slot_list(spass, g_host.pass_lists[sh_op_id], g_host.pass_counts[sh_op_id]);
        uint32_t sh_cut_id = g_host.pass_active[3] ? 4u : 1u;
        if (g_host.pass_counts[sh_cut_id] > 0) {
            g_api.wgpuRenderPassEncoderSetPipeline(spass, g_host.shadow_cutout_pipeline);
            draw_slot_list(spass, g_host.pass_lists[sh_cut_id], g_host.pass_counts[sh_cut_id]);
        }
        g_api.wgpuRenderPassEncoderEnd(spass);
        g_api.wgpuRenderPassEncoderRelease(spass);
    }

    WGPURenderPassColorAttachment ca = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT;
    ca.view = view; ca.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED;
    ca.loadOp = WGPULoadOp_Clear; ca.storeOp = WGPUStoreOp_Store;
    ca.clearValue = (WGPUColor){ 0.0, 0.0, 0.0, 1.0 };
    WGPURenderPassDepthStencilAttachment da = WGPU_RENDER_PASS_DEPTH_STENCIL_ATTACHMENT_INIT;
    da.view = g_host.depth_view; da.depthLoadOp = WGPULoadOp_Clear;
    da.depthStoreOp = WGPUStoreOp_Store; da.depthClearValue = 1.0f;
    WGPURenderPassDescriptor rp = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
    rp.colorAttachmentCount = 1; rp.colorAttachments = &ca; rp.depthStencilAttachment = &da;

    WGPURenderPassEncoder pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);
    if (g_host.sky_pipeline) {
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.sky_pipeline);
        g_api.wgpuRenderPassEncoderDraw(pass, 3, 1, 0, 0);
    }

    g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.main_bind_group, 0, NULL);
    g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.pipeline);
    if (g_host.pass_active[0]) {
        draw_slot_list(pass, g_host.pass_lists[0], g_host.pass_counts[0]);
    } else {
        for (uint32_t i = 0; i < g_host.max_slot_used && i < MAX_MESH_SLOTS; i++) {
            MeshSlot *ms = &g_host.meshes[i];
            if (!ms->active || !ms->vbo || !ms->ibo || !ms->index_count) continue;
            g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, ms->vbo, ms->vbo_offset, ms->vbo_size);
            g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, ms->ibo, ms->index_fmt, ms->ibo_offset, ms->ibo_size);
            g_api.wgpuRenderPassEncoderDrawIndexed(pass, ms->index_count, 1, 0, 0, 0);
        }
    }
    if (g_host.cutout_pipeline && g_host.pass_counts[1] > 0) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline);
        draw_slot_list(pass, g_host.pass_lists[1], g_host.pass_counts[1]);
    }
    if (g_host.translucent_pipeline && g_host.pass_counts[2] > 0) {
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.translucent_pipeline);
        draw_slot_list(pass, g_host.pass_lists[2], g_host.pass_counts[2]);
    }

    draw_instanced_unit(pass, g_host.weather_pipeline, g_host.unit_vbo[0], g_host.unit_ibo[0], g_host.weather_inst_buf, 12, g_host.weather_inst_count);
    draw_instanced_unit(pass, g_host.particle_pipeline, g_host.unit_vbo[1], g_host.unit_ibo[1], g_host.particle_inst_buf, 6, g_host.particle_inst_count);

    MeshSlot *vm = &g_host.meshes[VIEWMODEL_GPU_SLOT];
    if (g_host.cutout_pipeline && vm->active && vm->vbo && vm->ibo && vm->index_count > 0) {
        g_api.wgpuRenderPassEncoderEnd(pass);
        g_api.wgpuRenderPassEncoderRelease(pass);
        ca.loadOp = WGPULoadOp_Load;
        pass = g_api.wgpuCommandEncoderBeginRenderPass(enc, &rp);
        g_api.wgpuRenderPassEncoderSetBindGroup(pass, 0, g_host.main_bind_group, 0, NULL);
        g_api.wgpuRenderPassEncoderSetPipeline(pass, g_host.cutout_pipeline);
        g_api.wgpuRenderPassEncoderSetVertexBuffer(pass, 0, vm->vbo, vm->vbo_offset, vm->vbo_size);
        g_api.wgpuRenderPassEncoderSetIndexBuffer(pass, vm->ibo, vm->index_fmt, vm->ibo_offset, vm->ibo_size);
        g_api.wgpuRenderPassEncoderDrawIndexed(pass, vm->index_count, 1, 0, 0, 0);
    }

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

int32_t wgpu_host_render_only(const uint8_t *uni, size_t ulen, uint32_t pass_flags) {
    int32_t rc = encode_and_submit(g_host.color_view, uni, ulen, pass_flags, 0, 0);
    if (rc != 0) return rc;
    g_api.wgpuDevicePoll(g_host.device, WGPU_TRUE, NULL);
    return 0;
}

int32_t wgpu_host_render_frame(const uint8_t *uni, size_t ulen, uint32_t pass_flags, uint8_t *out_bgra, size_t out_len, uint32_t bpr) {
    if (!out_bgra || (uint64_t)out_len < g_host.readback_size) return -2;
    if (!g_host.readback_buf) {
        WGPUBufferDescriptor rbd = WGPU_BUFFER_DESCRIPTOR_INIT;
        rbd.size = g_host.readback_size; rbd.usage = WGPUBufferUsage_CopyDst | WGPUBufferUsage_MapRead;
        g_host.readback_buf = g_api.wgpuDeviceCreateBuffer(g_host.device, &rbd);
        if (!g_host.readback_buf) return -9;
    }
    int32_t rc = encode_and_submit(g_host.color_view, uni, ulen, pass_flags, 1, bpr);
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

int32_t wgpu_host_present_window(const uint8_t *uni, size_t ulen, uint32_t pass_flags) {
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
    int32_t rc = encode_and_submit(view, uni, ulen, pass_flags, 0, 0);
    g_api.wgpuTextureViewRelease(view);
    if (rc == 0) g_api.wgpuSurfacePresent(g_host.surface);
    g_api.wgpuTextureRelease(st.texture);
    return rc;
}

uint64_t wgpu_host_adapter_name(uint8_t *out, size_t out_len) {
    size_t n = strlen(g_host.adapter_name);
    if (!out || !out_len) return (uint64_t)n;
    if (n > out_len) n = out_len;
    memcpy(out, g_host.adapter_name, n);
    return (uint64_t)n;
}
