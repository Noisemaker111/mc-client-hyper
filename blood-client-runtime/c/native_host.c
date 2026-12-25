/* The hand-written half of the native boundary: real off-heap memory, calls into the generated LWJGL table
 * (mmt_lwjgl.c), the JNIEnv that array natives need, and upcalls. Nothing here answers for a library. */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <pthread.h>
#include <sys/mman.h>
#include <ucontext.h>
#endif

extern void *mmt_env;
uint64_t mmt_call(uint32_t id, uint64_t fn, const uint64_t *args, size_t n);
int32_t mmt_failed(void);

static void die(const char *what, uint64_t value) {
    fprintf(stderr, "native boundary: %s (0x%llx)\n", what, (unsigned long long)value);
    fflush(stderr);
    abort();
}

void nh_trace_line(const uint8_t *line, size_t len) {
    fwrite(line, 1, len, stderr);
    fputc('\n', stderr);
}

/* ── Off-heap memory: the addresses Java holds are the ones C reads. ── */

static void *at(uint64_t address) {
    if (address < 4096) die("null pointer dereference", address);
    return (void *)(uintptr_t)address;
}

/* A JDK ships lib<name>.so for its own natives, which the VM implements itself. */
int32_t nh_file_exists(const uint8_t *path, size_t len) {
    char buf[4096];
    if (len >= sizeof buf) return 0;
    memcpy(buf, path, len);
    buf[len] = 0;
    FILE *f = fopen(buf, "rb");
    if (f) fclose(f);
    return f != 0;
}

uint64_t nh_alloc(uint64_t size) { return (uint64_t)(uintptr_t)calloc(1, size ? size : 1); }
uint64_t nh_realloc(uint64_t address, uint64_t size) {
    return (uint64_t)(uintptr_t)realloc((void *)(uintptr_t)address, size ? size : 1);
}
void nh_free(uint64_t address) { free((void *)(uintptr_t)address); }

/* `width` bytes, little-endian, at any alignment. */
uint64_t nh_peek(uint64_t address, uint32_t width) {
    uint64_t v = 0;
    memcpy(&v, at(address), width > 8 ? 8 : width);
    return v;
}
void nh_poke(uint64_t address, uint32_t width, uint64_t value) { memcpy(at(address), &value, width > 8 ? 8 : width); }
void nh_copy(uint64_t from, uint64_t to, uint64_t len) {
    if (len) memmove(at(to), at(from), len);
}
void nh_set(uint64_t address, uint64_t len, uint8_t value) {
    if (len) memset(at(address), value, len);
}
void nh_write(uint64_t address, const uint8_t *from, size_t len) {
    if (len) memcpy(at(address), from, len);
}
void nh_read(uint64_t address, uint8_t *to, size_t len) {
    if (len) memcpy(to, at(address), len);
}
uint64_t nh_strlen(uint64_t address) { return strlen((const char *)at(address)); }

/* ── JNIEnv ──
 * Array natives are handed the address of a native copy of the array as their `jarray`, with its element count in
 * the eight bytes before it, so the env only has to hand that address back. Every other JNI function aborts. */

#define SLOTS 233
typedef void (*Fn)(void);

#define S(n) static void unimplemented_##n(void) { die("unimplemented JNI function, table slot", n); }
#define S10(n) S(n##0) S(n##1) S(n##2) S(n##3) S(n##4) S(n##5) S(n##6) S(n##7) S(n##8) S(n##9)
S(0) S(1) S(2) S(3) S(4) S(5) S(6) S(7) S(8) S(9)
S10(1) S10(2) S10(3) S10(4) S10(5) S10(6) S10(7) S10(8) S10(9) S10(10) S10(11) S10(12) S10(13) S10(14) S10(15)
S10(16) S10(17) S10(18) S10(19) S10(20) S10(21) S10(22) S(230) S(231) S(232)
#define R(n) unimplemented_##n,
#define R10(n) R(n##0) R(n##1) R(n##2) R(n##3) R(n##4) R(n##5) R(n##6) R(n##7) R(n##8) R(n##9)

static int32_t array_length(void *env, void *array) {
    (void)env;
    uint64_t n;
    memcpy(&n, (uint8_t *)array - 8, 8);
    return (int32_t)n;
}
static void *array_elements(void *env, void *array, uint8_t *is_copy) {
    (void)env;
    if (is_copy) *is_copy = 0;
    return array;
}
static void release_elements(void *env, void *array, void *elements, int32_t mode) {
    (void)env; (void)array; (void)elements; (void)mode;
}

static Fn array_table[SLOTS] = {
    R(0) R(1) R(2) R(3) R(4) R(5) R(6) R(7) R(8) R(9)
    R10(1) R10(2) R10(3) R10(4) R10(5) R10(6) R10(7) R10(8) R10(9) R10(10) R10(11) R10(12) R10(13) R10(14) R10(15)
    R10(16) R10(17) R10(18) R10(19) R10(20) R10(21) R10(22) R(230) R(231) R(232)
};
static Fn *array_env = array_table;
/* What org.lwjgl.system.ThreadLocalUtil sees. It rewrites this env's table pointer with its capability copy. */
static Fn lwjgl_table[SLOTS];
static Fn *lwjgl_env = lwjgl_table;

static void function_missing(void) { die("called a function the current context does not provide", 0); }

uint64_t nh_init_env(void) {
    /* Once: ThreadLocalUtil later rewrites lwjgl_env's table pointer. */
    static int ready;
    if (ready) return (uint64_t)(uintptr_t)&lwjgl_env;
    ready = 1;
    array_table[171] = (Fn)array_length;
    for (int i = 183; i <= 190; i++) array_table[i] = (Fn)array_elements;
    for (int i = 191; i <= 198; i++) array_table[i] = (Fn)release_elements;
    array_table[222] = (Fn)array_elements;
    array_table[223] = (Fn)release_elements;
    /* Slots 0..3 are reserved. Windows' LWJGL saves `GetLastError` at offset 28 of the block in slot 2 whenever
     * it differs from slot 0, and otherwise asks Java for one. */
    static uint64_t env_data[8];
    array_table[0] = array_table[1] = array_table[3] = 0;
    array_table[2] = (Fn)env_data;
    memcpy(lwjgl_table, array_table, sizeof lwjgl_table);
    /* The reserved slots are null in a JVM's table; ThreadLocalUtil keeps its capabilities in the fourth. */
    for (int i = 0; i < 4; i++) lwjgl_table[i] = 0;
    mmt_env = &array_env;
    return (uint64_t)(uintptr_t)&lwjgl_env;
}

#ifdef _WIN32
/* Windows' LWJGL asks the `JavaVM` it got in `JNI_OnLoad` whether an exiting thread is attached (`DllMain`).
 * No other thread of the process is ever attached to this VM. */
static int32_t get_env(void *vm, void **env, int32_t version) {
    (void)vm; (void)version;
    *env = 0;
    return -2; /* JNI_EDETACHED */
}
static void unimplemented_invoke(void) { die("unimplemented JavaVM function", 0); }
static void *invoke_table[8] = {0, 0, 0, (void *)unimplemented_invoke, (void *)unimplemented_invoke,
                                (void *)unimplemented_invoke, (void *)get_env, (void *)unimplemented_invoke};
static void **java_vm = invoke_table;
#endif

/* `System.load` runs the library's `JNI_OnLoad`. */
void nh_on_load(const uint8_t *path, size_t len) {
#ifdef _WIN32
    char name[4096];
    if (len >= sizeof name) die("library path too long", len);
    memcpy(name, path, len);
    name[len] = 0;
    HMODULE module = GetModuleHandleA(name);
    int32_t (*on_load)(void *, void *) = module ? (int32_t (*)(void *, void *))(void *)GetProcAddress(module, "JNI_OnLoad") : 0;
    if (on_load) on_load(&java_vm, 0);
#else
    (void)path, (void)len;
#endif
}

uint64_t nh_function_missing(void) { return (uint64_t)(uintptr_t)function_missing; }

/* ── Upcalls ──
 * A library may call back into Java in the middle of a native call, and the interpreter is not re-entrant from C.
 * So once a callback exists, each native call runs on its own stack: the callback handler switches back to the
 * interpreter, which runs the Java method and then resumes the call where it stopped. Callbacks stay synchronous. */

#define LEVELS 32
#define STACK (8u << 20)

typedef struct {
#ifdef _WIN32
    void *caller, *own;
#else
    ucontext_t caller, own;
    void *stack;
#endif
    uint32_t id;
    uint64_t fn, args[64], result, ret, cargs, user;
    size_t n;
    int32_t failed, pending, done, ready;
} Level;

static Level *levels[LEVELS];
static int depth;
static int upcalls;
static int32_t last_failed;
/* Whether the last nh_call/nh_resume stopped in a callback. The level below may itself be suspended in one, so its
 * `pending` flag does not say this: every call a callback makes would look like another callback. */
static int32_t suspended;
#ifdef _WIN32
static DWORD main_thread;
#define ON_MAIN_THREAD() (GetCurrentThreadId() == main_thread)
#define SWITCH(from, to) SwitchToFiber(to)
#else
static pthread_t main_thread;
#define ON_MAIN_THREAD() pthread_equal(pthread_self(), main_thread)
#define SWITCH(from, to) swapcontext(&(from), &(to))
#endif

static void serve(Level *level) {
    for (;;) {
        level->result = mmt_call(level->id, level->fn, level->args, level->n);
        level->failed = mmt_failed();
        level->done = 1;
        SWITCH(level->own, level->caller);
    }
}

#ifdef _WIN32
static void CALLBACK fiber_entry(void *level) { serve(level); }
#else
static void context_entry(int index) { serve(levels[index]); }
#endif

static Level *level_at(int index) {
    if (index >= LEVELS) die("native calls nested too deeply through callbacks", index);
    Level *level = levels[index];
    if (!level) {
        level = levels[index] = calloc(1, sizeof *level);
        if (!level) die("out of memory", sizeof *level);
    }
    if (!level->ready) {
#ifdef _WIN32
        if (!IsThreadAFiber()) ConvertThreadToFiber(0);
        level->own = CreateFiber(STACK, fiber_entry, level);
        if (!level->own) die("cannot create a fiber", GetLastError());
#else
        level->stack = mmap(0, STACK, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_STACK, -1, 0);
        if (level->stack == MAP_FAILED || mprotect(level->stack, 4096, PROT_NONE)) die("cannot map a call stack", STACK);
        getcontext(&level->own);
        level->own.uc_stack.ss_sp = (uint8_t *)level->stack + 4096;
        level->own.uc_stack.ss_size = STACK - 4096;
        level->own.uc_link = 0;
        makecontext(&level->own, (void (*)(void))context_entry, 1, index);
#endif
        level->ready = 1;
    }
    return level;
}

static uint64_t run(Level *level) {
#ifdef _WIN32
    level->caller = GetCurrentFiber();
#endif
    SWITCH(level->caller, level->own);
    suspended = !level->done;
    if (suspended) return 0;
    depth--;
    last_failed = level->failed;
    return level->result;
}

/* Calls binding `id`. If nh_pending() is set afterwards the call is suspended inside a callback: run it, then
 * nh_resume(), whose result is this call's. */
uint64_t nh_call(uint32_t id, uint64_t fn, const uint64_t *args, size_t n) {
    if (!upcalls) {
        uint64_t result = mmt_call(id, fn, args, n);
        last_failed = mmt_failed();
        suspended = 0;
        return result;
    }
    if (n > 64) die("too many arguments", n);
    Level *level = level_at(depth);
    depth++;
    level->id = id;
    level->fn = fn;
    level->n = n;
    memcpy(level->args, args, n * sizeof *args);
    level->done = 0;
    level->pending = 0;
    return run(level);
}

uint64_t nh_resume(void) {
    if (!depth || !levels[depth - 1]->pending) die("no callback to return from", depth);
    levels[depth - 1]->pending = 0;
    return run(levels[depth - 1]);
}

int32_t nh_pending(void) { return suspended; }
uint64_t nh_pending_user(void) { return levels[depth - 1]->user; }
uint64_t nh_pending_ret(void) { return levels[depth - 1]->ret; }
uint64_t nh_pending_args(void) { return levels[depth - 1]->cargs; }
int32_t nh_failed(void) { return last_failed; }

/* The libffi closure handler LWJGL registers. */
static void callback_handler(void *cif, void *ret, void **args, void *user) {
    (void)cif;
    if (!ON_MAIN_THREAD()) die("callback on a thread the runtime does not run", (uint64_t)(uintptr_t)user);
    if (!depth || levels[depth - 1]->pending) die("callback outside a native call", (uint64_t)(uintptr_t)user);
    Level *level = levels[depth - 1];
    level->user = (uint64_t)(uintptr_t)user;
    level->ret = (uint64_t)(uintptr_t)ret;
    level->cargs = (uint64_t)(uintptr_t)args;
    level->pending = 1;
    SWITCH(level->own, level->caller);
}

// With `BLOOD_RT_FRAME_DIR` set, the back buffer about to be shown is written there as `frame-<seconds>.bmp`: the
// first one and then one every 20 s (or every `BLOOD_RT_FRAME_EVERY` seconds). A window on a hidden desktop cannot be screenshotted. Windows only.
void nh_frame(uint64_t window, uint64_t swap) {
#ifdef _WIN32
    static const char *dir;
    static int read_env;
    static ULONGLONG start, next, every = 20000;
    if (!read_env) {
        read_env = 1;
        dir = getenv("BLOOD_RT_FRAME_DIR");
        start = GetTickCount64();
        const char *seconds = getenv("BLOOD_RT_FRAME_EVERY");
        if (seconds && atoi(seconds) > 0) every = 1000ULL * (ULONGLONG)atoi(seconds);
    }
    if (!dir || GetTickCount64() < next) return;
    next = GetTickCount64() + every;
    HMODULE glfw = 0;
    DWORD flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    if (!GetModuleHandleExA(flags, (LPCSTR)(uintptr_t)swap, &glfw)) return;
    void (*size)(void *, int *, int *) = (void (*)(void *, int *, int *))(void *)GetProcAddress(glfw, "glfwGetFramebufferSize");
    void(__stdcall *pixels)(int, int, int, int, unsigned, unsigned, void *) =
        (void(__stdcall *)(int, int, int, int, unsigned, unsigned, void *))(void *)GetProcAddress(GetModuleHandleA("opengl32.dll"), "glReadPixels");
    int w = 0, h = 0;
    if (!pixels) return;
    if (size) {
        size((void *)(uintptr_t)window, &w, &h);
    } else {
        // An SDL client (26.3) swaps with `SDL_GL_SwapWindow`.
        _Bool (*sdl_size)(void *, int *, int *) = (_Bool (*)(void *, int *, int *))(void *)GetProcAddress(glfw, "SDL_GetWindowSizeInPixels");
        if (!sdl_size || !sdl_size((void *)(uintptr_t)window, &w, &h)) return;
    }
    if (w <= 0 || h <= 0 || w > 8192 || h > 8192) return;
    size_t bytes = (size_t)w * (size_t)h * 4;
    unsigned char *image = malloc(bytes);
    if (!image) return;
    pixels(0, 0, w, h, 0x80E1 /* GL_BGRA */, 0x1401 /* GL_UNSIGNED_BYTE */, image);
    char path[1024];
    snprintf(path, sizeof path, "%s/frame-%llu.bmp", dir, (unsigned long long)((GetTickCount64() - start) / 1000));
    FILE *out = fopen(path, "wb");
    if (out) {
        BITMAPFILEHEADER file = {0x4d42, (DWORD)(54 + bytes), 0, 0, 54};
        BITMAPINFOHEADER info = {40, w, h, 1, 32, BI_RGB, (DWORD)bytes, 0, 0, 0, 0};
        fwrite(&file, sizeof file, 1, out);
        fwrite(&info, sizeof info, 1, out);
        fwrite(image, 1, bytes, out);
        fclose(out);
        fprintf(stderr, "frame written: %s %dx%d\n", path, w, h);
    }
    free(image);
#else
    (void)window;
    (void)swap;
#endif
}

// Whether `address` is the loaded library export `name` (NUL-terminated).
int32_t nh_symbol_is(uint64_t address, const uint8_t *name, size_t len) {
    (void)len;
    void *at = (void *)(uintptr_t)address;
#ifdef _WIN32
    HMODULE module = 0;
    DWORD flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    if (!GetModuleHandleExA(flags, (LPCSTR)at, &module)) return 0;
    return (void *)GetProcAddress(module, (const char *)name) == at;
#else
    Dl_info info;
    return dladdr(at, &info) && info.dli_saddr == at && info.dli_sname && strcmp(info.dli_sname, (const char *)name) == 0;
#endif
}

uint64_t nh_callback_handler(void) {
    upcalls = 1;
#ifdef _WIN32
    main_thread = GetCurrentThreadId();
#else
    main_thread = pthread_self();
#endif
    return (uint64_t)(uintptr_t)callback_handler;
}
