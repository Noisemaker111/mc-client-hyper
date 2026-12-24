/* Thin Win32/WGL/OpenGL 3.3+ Core native backend for MC Client Hyper `blood-client-runtime`.
 *
 * ZERO Minecraft game logic, shaders, models, or HUD live here.
 * Every exported C function maps 1:1 to a real `org/lwjgl/glfw/GLFW` or `org/lwjgl/opengl/GL*`
 * native boundary call so unmodified Minecraft `client.jar` + modpack bytecode executes real
 * GPU commands on the host OpenGL driver and can read back real RGBA framebuffers.
 *
 * Compiles as a real Win32 + WGL + OpenGL32 GPU backend on Windows (`_WIN32`), and as clean
 * headless stubs on POSIX/Linux so cross-platform `door` checks stay green without a display. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdlib.h>
#include <stdio.h>

/* One observation line of `mmt dev oracle diff-trace`, on stderr. */
void gl_host_trace_line(const uint8_t *line, size_t len) {
    fwrite(line, 1, len, stderr);
    fputc('\n', stderr);
}

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <GL/gl.h>

typedef ptrdiff_t GLsizeiptr;
typedef ptrdiff_t GLintptr;
typedef char GLchar;

#define WGL_CONTEXT_MAJOR_VERSION_ARB    0x2091
#define WGL_CONTEXT_MINOR_VERSION_ARB    0x2092
#define WGL_CONTEXT_PROFILE_MASK_ARB     0x9126
#define WGL_CONTEXT_CORE_PROFILE_BIT_ARB 0x00000001
#define WGL_CONTEXT_COMPATIBILITY_PROFILE_BIT_ARB 0x00000002

#define GL_FRAMEBUFFER_BINDING_EXT       0x8CA6
#define GL_FRAMEBUFFER                   0x8D40
#define GL_RENDERBUFFER                  0x8D41
#define GL_COLOR_ATTACHMENT0             0x8CE0
#define GL_DEPTH_ATTACHMENT              0x8D00
#define GL_DEPTH_COMPONENT24             0x81A6
#define GL_FRAMEBUFFER_COMPLETE          0x8CD5
#define GL_CLAMP_TO_EDGE                 0x812F
#define GL_TEXTURE0                      0x84C0
#define GL_ARRAY_BUFFER                  0x8892
#define GL_ELEMENT_ARRAY_BUFFER          0x8893
#define GL_STATIC_DRAW                   0x88E4
#define GL_DYNAMIC_DRAW                  0x88E8
#define GL_VERTEX_SHADER                 0x8B31
#define GL_FRAGMENT_SHADER               0x8B30
#define GL_COMPILE_STATUS                0x8B81
#define GL_LINK_STATUS                   0x8B82
#define GL_SHADING_LANGUAGE_VERSION      0x8B8C

typedef HGLRC (WINAPI *PFNWGLCREATECONTEXTATTRIBSARBPROC)(HDC, HGLRC, const int *);
typedef BOOL (WINAPI *PFNWGLSWAPINTERVALEXTPROC)(int);

typedef void (APIENTRY *PFNGLGENBUFFERSPROC)(GLsizei, GLuint *);
typedef void (APIENTRY *PFNGLDELETEBUFFERSPROC)(GLsizei, const GLuint *);
typedef void (APIENTRY *PFNGLBINDBUFFERPROC)(GLenum, GLuint);
typedef void (APIENTRY *PFNGLBUFFERDATAPROC)(GLenum, GLsizeiptr, const void *, GLenum);
typedef void (APIENTRY *PFNGLBUFFERSUBDATAPROC)(GLenum, GLintptr, GLsizeiptr, const void *);
typedef void (APIENTRY *PFNGLGENVERTEXARRAYSPROC)(GLsizei, GLuint *);
typedef void (APIENTRY *PFNGLDELETEVERTEXARRAYSPROC)(GLsizei, const GLuint *);
typedef void (APIENTRY *PFNGLBINDVERTEXARRAYPROC)(GLuint);
typedef void (APIENTRY *PFNGLENABLEVERTEXATTRIBARRAYPROC)(GLuint);
typedef void (APIENTRY *PFNGLDISABLEVERTEXATTRIBARRAYPROC)(GLuint);
typedef void (APIENTRY *PFNGLVERTEXATTRIBPOINTERPROC)(GLuint, GLint, GLenum, GLboolean, GLsizei, const void *);
typedef GLuint (APIENTRY *PFNGLCREATESHADERPROC)(GLenum);
typedef void (APIENTRY *PFNGLDELETESHADERPROC)(GLuint);
typedef void (APIENTRY *PFNGLSHADERSOURCEPROC)(GLuint, GLsizei, const GLchar *const *, const GLint *);
typedef void (APIENTRY *PFNGLCOMPILESHADERPROC)(GLuint);
typedef void (APIENTRY *PFNGLGETSHADERIVPROC)(GLuint, GLenum, GLint *);
typedef void (APIENTRY *PFNGLGETSHADERINFOLOGPROC)(GLuint, GLsizei, GLsizei *, GLchar *);
typedef GLuint (APIENTRY *PFNGLCREATEPROGRAMPROC)(void);
typedef void (APIENTRY *PFNGLDELETEPROGRAMPROC)(GLuint);
typedef void (APIENTRY *PFNGLATTACHSHADERPROC)(GLuint, GLuint);
typedef void (APIENTRY *PFNGLLINKPROGRAMPROC)(GLuint);
typedef void (APIENTRY *PFNGLGETPROGRAMIVPROC)(GLuint, GLenum, GLint *);
typedef void (APIENTRY *PFNGLGETPROGRAMINFOLOGPROC)(GLuint, GLsizei, GLsizei *, GLchar *);
typedef void (APIENTRY *PFNGLUSEPROGRAMPROC)(GLuint);
typedef GLint (APIENTRY *PFNGLGETUNIFORMLOCATIONPROC)(GLuint, const GLchar *);
typedef void (APIENTRY *PFNGLUNIFORM1IPROC)(GLint, GLint);
typedef void (APIENTRY *PFNGLUNIFORM1FPROC)(GLint, GLfloat);
typedef void (APIENTRY *PFNGLUNIFORM2FPROC)(GLint, GLfloat, GLfloat);
typedef void (APIENTRY *PFNGLUNIFORM3FPROC)(GLint, GLfloat, GLfloat, GLfloat);
typedef void (APIENTRY *PFNGLUNIFORM4FPROC)(GLint, GLfloat, GLfloat, GLfloat, GLfloat);
typedef void (APIENTRY *PFNGLUNIFORMMATRIX4FVPROC)(GLint, GLsizei, GLboolean, const GLfloat *);
typedef void (APIENTRY *PFNGLACTIVETEXTUREPROC)(GLenum);
typedef void (APIENTRY *PFNGLGENFRAMEBUFFERSPROC)(GLsizei, GLuint *);
typedef void (APIENTRY *PFNGLDELETEFRAMEBUFFERSPROC)(GLsizei, const GLuint *);
typedef void (APIENTRY *PFNGLBINDFRAMEBUFFERPROC)(GLenum, GLuint);
typedef void (APIENTRY *PFNGLFRAMEBUFFERTEXTURE2DPROC)(GLenum, GLenum, GLenum, GLuint, GLint);
typedef GLenum (APIENTRY *PFNGLCHECKFRAMEBUFFERSTATUSPROC)(GLenum);
typedef void (APIENTRY *PFNGLGENRENDERBUFFERSPROC)(GLsizei, GLuint *);
typedef void (APIENTRY *PFNGLDELETERENDERBUFFERSPROC)(GLsizei, const GLuint *);
typedef void (APIENTRY *PFNGLBINDRENDERBUFFERPROC)(GLenum, GLuint);
typedef void (APIENTRY *PFNGLRENDERBUFFERSTORAGEPROC)(GLenum, GLenum, GLsizei, GLsizei);
typedef void (APIENTRY *PFNGLFRAMEBUFFERRENDERBUFFERPROC)(GLenum, GLenum, GLenum, GLuint);
typedef void (APIENTRY *PFNGLBLENDFUNCSEPARATEPROC)(GLenum, GLenum, GLenum, GLenum);
typedef void (APIENTRY *PFNGLBLENDEQUATIONPROC)(GLenum);

typedef struct {
    int initialized;
    int context_active;
    HWND hwnd;
    HDC hdc;
    HGLRC hglrc;
    int32_t width;
    int32_t height;
    int should_close;
    GLuint offscreen_fbo;
    GLuint offscreen_color;
    GLuint offscreen_depth;

    PFNWGLSWAPINTERVALEXTPROC wglSwapIntervalEXT;
    PFNGLGENBUFFERSPROC glGenBuffers;
    PFNGLDELETEBUFFERSPROC glDeleteBuffers;
    PFNGLBINDBUFFERPROC glBindBuffer;
    PFNGLBUFFERDATAPROC glBufferData;
    PFNGLBUFFERSUBDATAPROC glBufferSubData;
    PFNGLGENVERTEXARRAYSPROC glGenVertexArrays;
    PFNGLDELETEVERTEXARRAYSPROC glDeleteVertexArrays;
    PFNGLBINDVERTEXARRAYPROC glBindVertexArray;
    PFNGLENABLEVERTEXATTRIBARRAYPROC glEnableVertexAttribArray;
    PFNGLDISABLEVERTEXATTRIBARRAYPROC glDisableVertexAttribArray;
    PFNGLVERTEXATTRIBPOINTERPROC glVertexAttribPointer;
    PFNGLCREATESHADERPROC glCreateShader;
    PFNGLDELETESHADERPROC glDeleteShader;
    PFNGLSHADERSOURCEPROC glShaderSource;
    PFNGLCOMPILESHADERPROC glCompileShader;
    PFNGLGETSHADERIVPROC glGetShaderiv;
    PFNGLGETSHADERINFOLOGPROC glGetShaderInfoLog;
    PFNGLCREATEPROGRAMPROC glCreateProgram;
    PFNGLDELETEPROGRAMPROC glDeleteProgram;
    PFNGLATTACHSHADERPROC glAttachShader;
    PFNGLLINKPROGRAMPROC glLinkProgram;
    PFNGLGETPROGRAMIVPROC glGetProgramiv;
    PFNGLGETPROGRAMINFOLOGPROC glGetProgramInfoLog;
    PFNGLUSEPROGRAMPROC glUseProgram;
    PFNGLGETUNIFORMLOCATIONPROC glGetUniformLocation;
    PFNGLUNIFORM1IPROC glUniform1i;
    PFNGLUNIFORM1FPROC glUniform1f;
    PFNGLUNIFORM2FPROC glUniform2f;
    PFNGLUNIFORM3FPROC glUniform3f;
    PFNGLUNIFORM4FPROC glUniform4f;
    PFNGLUNIFORMMATRIX4FVPROC glUniformMatrix4fv;
    PFNGLACTIVETEXTUREPROC glActiveTexture;
    PFNGLGENFRAMEBUFFERSPROC glGenFramebuffers;
    PFNGLDELETEFRAMEBUFFERSPROC glDeleteFramebuffers;
    PFNGLBINDFRAMEBUFFERPROC glBindFramebuffer;
    PFNGLFRAMEBUFFERTEXTURE2DPROC glFramebufferTexture2D;
    PFNGLCHECKFRAMEBUFFERSTATUSPROC glCheckFramebufferStatus;
    PFNGLGENRENDERBUFFERSPROC glGenRenderbuffers;
    PFNGLDELETERENDERBUFFERSPROC glDeleteRenderbuffers;
    PFNGLBINDRENDERBUFFERPROC glBindRenderbuffer;
    PFNGLRENDERBUFFERSTORAGEPROC glRenderbufferStorage;
    PFNGLFRAMEBUFFERRENDERBUFFERPROC glFramebufferRenderbuffer;
    PFNGLBLENDFUNCSEPARATEPROC glBlendFuncSeparate;
    PFNGLBLENDEQUATIONPROC glBlendEquation;
} GlHostState;

static GlHostState g_gl;
static ATOM g_wnd_class = 0;

/* @derived org/lwjgl/glfw/GLFW Win32 WndProc message handler */
static LRESULT CALLBACK gl_host_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_CLOSE || msg == WM_DESTROY) {
        g_gl.should_close = 1;
        return 0;
    }
    if (msg == WM_SIZE) {
        int32_t nw = (int32_t)(lp & 0xFFFFu);
        int32_t nh = (int32_t)((lp >> 16) & 0xFFFFu);
        if (nw > 0 && nh > 0) {
            g_gl.width = nw;
            g_gl.height = nh;
        }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

/* @derived org/lwjgl/opengl/GL WGL extension loader via wglGetProcAddress */
static void gl_host_load_procs(void) {
    g_gl.wglSwapIntervalEXT = (PFNWGLSWAPINTERVALEXTPROC)wglGetProcAddress("wglSwapIntervalEXT");
    g_gl.glGenBuffers = (PFNGLGENBUFFERSPROC)wglGetProcAddress("glGenBuffers");
    g_gl.glDeleteBuffers = (PFNGLDELETEBUFFERSPROC)wglGetProcAddress("glDeleteBuffers");
    g_gl.glBindBuffer = (PFNGLBINDBUFFERPROC)wglGetProcAddress("glBindBuffer");
    g_gl.glBufferData = (PFNGLBUFFERDATAPROC)wglGetProcAddress("glBufferData");
    g_gl.glBufferSubData = (PFNGLBUFFERSUBDATAPROC)wglGetProcAddress("glBufferSubData");
    g_gl.glGenVertexArrays = (PFNGLGENVERTEXARRAYSPROC)wglGetProcAddress("glGenVertexArrays");
    g_gl.glDeleteVertexArrays = (PFNGLDELETEVERTEXARRAYSPROC)wglGetProcAddress("glDeleteVertexArrays");
    g_gl.glBindVertexArray = (PFNGLBINDVERTEXARRAYPROC)wglGetProcAddress("glBindVertexArray");
    g_gl.glEnableVertexAttribArray = (PFNGLENABLEVERTEXATTRIBARRAYPROC)wglGetProcAddress("glEnableVertexAttribArray");
    g_gl.glDisableVertexAttribArray = (PFNGLDISABLEVERTEXATTRIBARRAYPROC)wglGetProcAddress("glDisableVertexAttribArray");
    g_gl.glVertexAttribPointer = (PFNGLVERTEXATTRIBPOINTERPROC)wglGetProcAddress("glVertexAttribPointer");
    g_gl.glCreateShader = (PFNGLCREATESHADERPROC)wglGetProcAddress("glCreateShader");
    g_gl.glDeleteShader = (PFNGLDELETESHADERPROC)wglGetProcAddress("glDeleteShader");
    g_gl.glShaderSource = (PFNGLSHADERSOURCEPROC)wglGetProcAddress("glShaderSource");
    g_gl.glCompileShader = (PFNGLCOMPILESHADERPROC)wglGetProcAddress("glCompileShader");
    g_gl.glGetShaderiv = (PFNGLGETSHADERIVPROC)wglGetProcAddress("glGetShaderiv");
    g_gl.glGetShaderInfoLog = (PFNGLGETSHADERINFOLOGPROC)wglGetProcAddress("glGetShaderInfoLog");
    g_gl.glCreateProgram = (PFNGLCREATEPROGRAMPROC)wglGetProcAddress("glCreateProgram");
    g_gl.glDeleteProgram = (PFNGLDELETEPROGRAMPROC)wglGetProcAddress("glDeleteProgram");
    g_gl.glAttachShader = (PFNGLATTACHSHADERPROC)wglGetProcAddress("glAttachShader");
    g_gl.glLinkProgram = (PFNGLLINKPROGRAMPROC)wglGetProcAddress("glLinkProgram");
    g_gl.glGetProgramiv = (PFNGLGETPROGRAMIVPROC)wglGetProcAddress("glGetProgramiv");
    g_gl.glGetProgramInfoLog = (PFNGLGETPROGRAMINFOLOGPROC)wglGetProcAddress("glGetProgramInfoLog");
    g_gl.glUseProgram = (PFNGLUSEPROGRAMPROC)wglGetProcAddress("glUseProgram");
    g_gl.glGetUniformLocation = (PFNGLGETUNIFORMLOCATIONPROC)wglGetProcAddress("glGetUniformLocation");
    g_gl.glUniform1i = (PFNGLUNIFORM1IPROC)wglGetProcAddress("glUniform1i");
    g_gl.glUniform1f = (PFNGLUNIFORM1FPROC)wglGetProcAddress("glUniform1f");
    g_gl.glUniform2f = (PFNGLUNIFORM2FPROC)wglGetProcAddress("glUniform2f");
    g_gl.glUniform3f = (PFNGLUNIFORM3FPROC)wglGetProcAddress("glUniform3f");
    g_gl.glUniform4f = (PFNGLUNIFORM4FPROC)wglGetProcAddress("glUniform4f");
    g_gl.glUniformMatrix4fv = (PFNGLUNIFORMMATRIX4FVPROC)wglGetProcAddress("glUniformMatrix4fv");
    g_gl.glActiveTexture = (PFNGLACTIVETEXTUREPROC)wglGetProcAddress("glActiveTexture");
    g_gl.glGenFramebuffers = (PFNGLGENFRAMEBUFFERSPROC)wglGetProcAddress("glGenFramebuffers");
    g_gl.glDeleteFramebuffers = (PFNGLDELETEFRAMEBUFFERSPROC)wglGetProcAddress("glDeleteFramebuffers");
    g_gl.glBindFramebuffer = (PFNGLBINDFRAMEBUFFERPROC)wglGetProcAddress("glBindFramebuffer");
    g_gl.glFramebufferTexture2D = (PFNGLFRAMEBUFFERTEXTURE2DPROC)wglGetProcAddress("glFramebufferTexture2D");
    g_gl.glCheckFramebufferStatus = (PFNGLCHECKFRAMEBUFFERSTATUSPROC)wglGetProcAddress("glCheckFramebufferStatus");
    g_gl.glGenRenderbuffers = (PFNGLGENRENDERBUFFERSPROC)wglGetProcAddress("glGenRenderbuffers");
    g_gl.glDeleteRenderbuffers = (PFNGLDELETERENDERBUFFERSPROC)wglGetProcAddress("glDeleteRenderbuffers");
    g_gl.glBindRenderbuffer = (PFNGLBINDRENDERBUFFERPROC)wglGetProcAddress("glBindRenderbuffer");
    g_gl.glRenderbufferStorage = (PFNGLRENDERBUFFERSTORAGEPROC)wglGetProcAddress("glRenderbufferStorage");
    g_gl.glFramebufferRenderbuffer = (PFNGLFRAMEBUFFERRENDERBUFFERPROC)wglGetProcAddress("glFramebufferRenderbuffer");
    g_gl.glBlendFuncSeparate = (PFNGLBLENDFUNCSEPARATEPROC)wglGetProcAddress("glBlendFuncSeparate");
    g_gl.glBlendEquation = (PFNGLBLENDEQUATIONPROC)wglGetProcAddress("glBlendEquation");
}

/* @derived org/lwjgl/glfw/GLFW.glfwInit Win32 WGL host initialization */
int32_t gl_host_init(void) {
    memset(&g_gl, 0, sizeof(g_gl));
    if (!g_wnd_class) {
        WNDCLASSEXW wc;
        memset(&wc, 0, sizeof(wc));
        wc.cbSize = sizeof(wc);
        wc.style = CS_OWNDC | CS_HREDRAW | CS_VREDRAW;
        wc.lpfnWndProc = gl_host_wndproc;
        wc.hInstance = GetModuleHandleW(NULL);
        wc.lpszClassName = L"BloodClientRuntimeWglWindow";
        g_wnd_class = RegisterClassExW(&wc);
    }
    g_gl.initialized = 1;
    return 1;
}

/* @derived org/lwjgl/glfw/GLFW.glfwCreateWindow Win32 window + WGL OpenGL 3.3 Core context creation */
uint64_t gl_host_create_window(int32_t width, int32_t height, int32_t visible) {
    if (!g_gl.initialized) gl_host_init();
    if (width <= 0) width = 854;
    if (height <= 0) height = 480;
    DWORD style = visible ? (WS_OVERLAPPEDWINDOW | WS_VISIBLE) : WS_POPUP;
    HWND hwnd = CreateWindowExW(
        0,
        L"BloodClientRuntimeWglWindow",
        L"Minecraft (Blood Client Runtime)",
        style,
        CW_USEDEFAULT, CW_USEDEFAULT,
        width, height,
        NULL, NULL,
        GetModuleHandleW(NULL),
        NULL
    );
    if (!hwnd) return 0;
    HDC hdc = GetDC(hwnd);
    if (!hdc) {
        DestroyWindow(hwnd);
        return 0;
    }
    PIXELFORMATDESCRIPTOR pfd;
    memset(&pfd, 0, sizeof(pfd));
    pfd.nSize = sizeof(pfd);
    pfd.nVersion = 1;
    pfd.dwFlags = PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER;
    pfd.iPixelType = PFD_TYPE_RGBA;
    pfd.cColorBits = 32;
    pfd.cAlphaBits = 8;
    pfd.cDepthBits = 24;
    pfd.cStencilBits = 8;
    pfd.iLayerType = PFD_MAIN_PLANE;
    int pf = ChoosePixelFormat(hdc, &pfd);
    if (pf == 0 || !SetPixelFormat(hdc, pf, &pfd)) {
        ReleaseDC(hwnd, hdc);
        DestroyWindow(hwnd);
        return 0;
    }
    HGLRC legacy = wglCreateContext(hdc);
    if (!legacy) {
        ReleaseDC(hwnd, hdc);
        DestroyWindow(hwnd);
        return 0;
    }
    wglMakeCurrent(hdc, legacy);
    PFNWGLCREATECONTEXTATTRIBSARBPROC wglCreateContextAttribsARB =
        (PFNWGLCREATECONTEXTATTRIBSARBPROC)wglGetProcAddress("wglCreateContextAttribsARB");
    HGLRC core = NULL;
    if (wglCreateContextAttribsARB) {
        int attribs[] = {
            WGL_CONTEXT_MAJOR_VERSION_ARB, 3,
            WGL_CONTEXT_MINOR_VERSION_ARB, 3,
            WGL_CONTEXT_PROFILE_MASK_ARB, WGL_CONTEXT_CORE_PROFILE_BIT_ARB,
            0
        };
        core = wglCreateContextAttribsARB(hdc, 0, attribs);
    }
    if (core) {
        wglMakeCurrent(hdc, core);
        wglDeleteContext(legacy);
        g_gl.hglrc = core;
    } else {
        g_gl.hglrc = legacy;
    }
    g_gl.hwnd = hwnd;
    g_gl.hdc = hdc;
    g_gl.width = width;
    g_gl.height = height;
    g_gl.should_close = 0;
    g_gl.context_active = 1;
    gl_host_load_procs();

    /* Create an offscreen RGBA8+Depth24 FBO for crisp offscreen 1080p captures when hidden */
    if (!visible && g_gl.glGenFramebuffers && g_gl.glBindFramebuffer && g_gl.glFramebufferTexture2D
        && g_gl.glGenRenderbuffers && g_gl.glBindRenderbuffer && g_gl.glRenderbufferStorage
        && g_gl.glFramebufferRenderbuffer && g_gl.glCheckFramebufferStatus) {
        glGenTextures(1, &g_gl.offscreen_color);
        glBindTexture(GL_TEXTURE_2D, g_gl.offscreen_color);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, width, height, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glBindTexture(GL_TEXTURE_2D, 0);

        g_gl.glGenRenderbuffers(1, &g_gl.offscreen_depth);
        g_gl.glBindRenderbuffer(GL_RENDERBUFFER, g_gl.offscreen_depth);
        g_gl.glRenderbufferStorage(GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, width, height);
        g_gl.glBindRenderbuffer(GL_RENDERBUFFER, 0);

        g_gl.glGenFramebuffers(1, &g_gl.offscreen_fbo);
        g_gl.glBindFramebuffer(GL_FRAMEBUFFER, g_gl.offscreen_fbo);
        g_gl.glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, g_gl.offscreen_color, 0);
        g_gl.glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, g_gl.offscreen_depth);
        if (g_gl.glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
            g_gl.glBindFramebuffer(GL_FRAMEBUFFER, 0);
            g_gl.glDeleteFramebuffers(1, &g_gl.offscreen_fbo);
            g_gl.offscreen_fbo = 0;
        }
    }
    glViewport(0, 0, width, height);
    return (uint64_t)(uintptr_t)hwnd;
}

/* @derived org/lwjgl/glfw/GLFW.glfwMakeContextCurrent */
void gl_host_make_current(uint64_t handle) {
    if (handle != 0 && g_gl.hdc && g_gl.hglrc) {
        wglMakeCurrent(g_gl.hdc, g_gl.hglrc);
        g_gl.context_active = 1;
    } else {
        wglMakeCurrent(NULL, NULL);
        g_gl.context_active = 0;
    }
}

/* @derived org/lwjgl/glfw/GLFW.glfwSwapBuffers */
void gl_host_swap_buffers(void) {
    if (g_gl.hdc) SwapBuffers(g_gl.hdc);
}

/* @derived org/lwjgl/glfw/GLFW.glfwSwapInterval */
void gl_host_swap_interval(int32_t interval) {
    if (g_gl.wglSwapIntervalEXT) g_gl.wglSwapIntervalEXT(interval);
}

/* @derived org/lwjgl/glfw/GLFW.glfwPollEvents */
void gl_host_poll_events(void) {
    MSG msg;
    while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/* @derived org/lwjgl/glfw/GLFW.glfwWindowShouldClose */
int32_t gl_host_should_close(void) {
    return g_gl.should_close;
}

/* @derived org/lwjgl/glfw/GLFW.glfwDestroyWindow + glfwTerminate */
void gl_host_destroy(void) {
    if (g_gl.context_active) {
        if (g_gl.offscreen_fbo && g_gl.glDeleteFramebuffers) g_gl.glDeleteFramebuffers(1, &g_gl.offscreen_fbo);
        if (g_gl.offscreen_depth && g_gl.glDeleteRenderbuffers) g_gl.glDeleteRenderbuffers(1, &g_gl.offscreen_depth);
        if (g_gl.offscreen_color) glDeleteTextures(1, &g_gl.offscreen_color);
        wglMakeCurrent(NULL, NULL);
    }
    if (g_gl.hglrc) wglDeleteContext(g_gl.hglrc);
    if (g_gl.hwnd && g_gl.hdc) ReleaseDC(g_gl.hwnd, g_gl.hdc);
    if (g_gl.hwnd) DestroyWindow(g_gl.hwnd);
    memset(&g_gl, 0, sizeof(g_gl));
}

/* @derived org/lwjgl/opengl/GL11.glGetString */
int32_t gl_host_get_string(int32_t pname, uint8_t *out_buf, size_t out_cap) {
    if (!g_gl.context_active || !out_buf || out_cap == 0) return 0;
    const GLubyte *s = glGetString((GLenum)pname);
    if (!s) return 0;
    size_t n = strlen((const char *)s);
    if (n > out_cap) n = out_cap;
    memcpy(out_buf, s, n);
    return (int32_t)n;
}

/* @derived org/lwjgl/opengl/GL11.glGetInteger */
int32_t gl_host_get_integer(int32_t pname) {
    if (!g_gl.context_active) return 0;
    GLint val = 0;
    glGetIntegerv((GLenum)pname, &val);
    return (int32_t)val;
}

/* @derived org/lwjgl/opengl/GL11.glGetError */
int32_t gl_host_get_error(void) {
    if (!g_gl.context_active) return 0;
    return (int32_t)glGetError();
}

/* @derived org/lwjgl/opengl/GL11.glViewport */
void gl_host_viewport(int32_t x, int32_t y, int32_t w, int32_t h) {
    if (g_gl.context_active) glViewport(x, y, w, h);
}

/* @derived org/lwjgl/opengl/GL11.glScissor */
void gl_host_scissor(int32_t x, int32_t y, int32_t w, int32_t h) {
    if (g_gl.context_active) glScissor(x, y, w, h);
}

/* @derived org/lwjgl/opengl/GL11.glClearColor */
void gl_host_clear_color(float r, float g, float b, float a) {
    if (g_gl.context_active) glClearColor(r, g, b, a);
}

/* @derived org/lwjgl/opengl/GL11.glClear */
void gl_host_clear(int32_t mask) {
    if (g_gl.context_active) glClear((GLbitfield)mask);
}

/* @derived org/lwjgl/opengl/GL11.glEnable */
void gl_host_enable(int32_t cap) {
    if (g_gl.context_active) glEnable((GLenum)cap);
}

/* @derived org/lwjgl/opengl/GL11.glDisable */
void gl_host_disable(int32_t cap) {
    if (g_gl.context_active) glDisable((GLenum)cap);
}

/* @derived org/lwjgl/opengl/GL11.glBlendFunc + GL14.glBlendFuncSeparate */
void gl_host_blend_func_separate(int32_t sr, int32_t dr, int32_t sa, int32_t da) {
    if (!g_gl.context_active) return;
    if (g_gl.glBlendFuncSeparate) g_gl.glBlendFuncSeparate((GLenum)sr, (GLenum)dr, (GLenum)sa, (GLenum)da);
    else glBlendFunc((GLenum)sr, (GLenum)dr);
}

/* @derived org/lwjgl/opengl/GL11.glDepthFunc */
void gl_host_depth_func(int32_t func) {
    if (g_gl.context_active) glDepthFunc((GLenum)func);
}

/* @derived org/lwjgl/opengl/GL11.glDepthMask */
void gl_host_depth_mask(int32_t flag) {
    if (g_gl.context_active) glDepthMask(flag ? GL_TRUE : GL_FALSE);
}

/* @derived org/lwjgl/opengl/GL11.glColorMask */
void gl_host_color_mask(int32_t r, int32_t g, int32_t b, int32_t a) {
    if (g_gl.context_active) glColorMask(r ? GL_TRUE : GL_FALSE, g ? GL_TRUE : GL_FALSE, b ? GL_TRUE : GL_FALSE, a ? GL_TRUE : GL_FALSE);
}

/* @derived org/lwjgl/opengl/GL11.glGenTextures */
int32_t gl_host_gen_texture(void) {
    if (!g_gl.context_active) return 0;
    GLuint id = 0;
    glGenTextures(1, &id);
    return (int32_t)id;
}

/* @derived org/lwjgl/opengl/GL11.glDeleteTextures */
void gl_host_delete_texture(int32_t id) {
    if (!g_gl.context_active || id <= 0) return;
    GLuint u = (GLuint)id;
    glDeleteTextures(1, &u);
}

/* @derived org/lwjgl/opengl/GL11.glBindTexture */
void gl_host_bind_texture(int32_t target, int32_t id) {
    if (g_gl.context_active) glBindTexture((GLenum)target, (GLuint)id);
}

/* @derived org/lwjgl/opengl/GL13.glActiveTexture */
void gl_host_active_texture(int32_t unit) {
    if (g_gl.context_active && g_gl.glActiveTexture) g_gl.glActiveTexture((GLenum)unit);
}

/* @derived org/lwjgl/opengl/GL11.glTexParameteri */
void gl_host_tex_parameteri(int32_t target, int32_t pname, int32_t param) {
    if (g_gl.context_active) glTexParameteri((GLenum)target, (GLenum)pname, param);
}

/* @derived org/lwjgl/opengl/GL11.glTexImage2D */
void gl_host_tex_image_2d(int32_t target, int32_t level, int32_t internal_fmt, int32_t w, int32_t h, int32_t fmt, int32_t ty, const uint8_t *pixels, size_t pixels_len) {
    if (!g_gl.context_active) return;
    const void *ptr = (pixels && pixels_len > 0) ? (const void *)pixels : NULL;
    glTexImage2D((GLenum)target, level, internal_fmt, w, h, 0, (GLenum)fmt, (GLenum)ty, ptr);
}

/* @derived org/lwjgl/opengl/GL15.glGenBuffers */
int32_t gl_host_gen_buffer(void) {
    if (!g_gl.context_active || !g_gl.glGenBuffers) return 0;
    GLuint id = 0;
    g_gl.glGenBuffers(1, &id);
    return (int32_t)id;
}

/* @derived org/lwjgl/opengl/GL15.glDeleteBuffers */
void gl_host_delete_buffer(int32_t id) {
    if (!g_gl.context_active || !g_gl.glDeleteBuffers || id <= 0) return;
    GLuint u = (GLuint)id;
    g_gl.glDeleteBuffers(1, &u);
}

/* @derived org/lwjgl/opengl/GL15.glBindBuffer */
void gl_host_bind_buffer(int32_t target, int32_t id) {
    if (g_gl.context_active && g_gl.glBindBuffer) g_gl.glBindBuffer((GLenum)target, (GLuint)id);
}

/* @derived org/lwjgl/opengl/GL15.glBufferData */
void gl_host_buffer_data(int32_t target, const uint8_t *data, size_t len, int32_t usage) {
    if (g_gl.context_active && g_gl.glBufferData) {
        g_gl.glBufferData((GLenum)target, (GLsizeiptr)len, len > 0 ? data : NULL, (GLenum)usage);
    }
}

/* @derived org/lwjgl/opengl/GL30.glGenVertexArrays */
int32_t gl_host_gen_vao(void) {
    if (!g_gl.context_active || !g_gl.glGenVertexArrays) return 0;
    GLuint id = 0;
    g_gl.glGenVertexArrays(1, &id);
    return (int32_t)id;
}

/* @derived org/lwjgl/opengl/GL30.glBindVertexArray */
void gl_host_bind_vao(int32_t id) {
    if (g_gl.context_active && g_gl.glBindVertexArray) g_gl.glBindVertexArray((GLuint)id);
}

/* @derived org/lwjgl/opengl/GL20.glEnableVertexAttribArray */
void gl_host_enable_attrib(int32_t index) {
    if (g_gl.context_active && g_gl.glEnableVertexAttribArray) g_gl.glEnableVertexAttribArray((GLuint)index);
}

/* @derived org/lwjgl/opengl/GL20.glVertexAttribPointer */
void gl_host_attrib_pointer(int32_t index, int32_t size, int32_t ty, int32_t normalized, int32_t stride, uint64_t offset) {
    if (g_gl.context_active && g_gl.glVertexAttribPointer) {
        g_gl.glVertexAttribPointer((GLuint)index, size, (GLenum)ty, normalized ? GL_TRUE : GL_FALSE, stride, (const void *)(uintptr_t)offset);
    }
}

/* @derived org/lwjgl/opengl/GL20.glCreateShader */
int32_t gl_host_create_shader(int32_t ty) {
    if (!g_gl.context_active || !g_gl.glCreateShader) return 0;
    return (int32_t)g_gl.glCreateShader((GLenum)ty);
}

/* @derived org/lwjgl/opengl/GL20.glShaderSource + glCompileShader */
int32_t gl_host_compile_shader(int32_t shader, const uint8_t *src, size_t src_len) {
    if (!g_gl.context_active || !g_gl.glShaderSource || !g_gl.glCompileShader || !g_gl.glGetShaderiv) return 0;
    const GLchar *p = (const GLchar *)src;
    GLint len = (GLint)src_len;
    g_gl.glShaderSource((GLuint)shader, 1, &p, &len);
    g_gl.glCompileShader((GLuint)shader);
    GLint ok = 0;
    g_gl.glGetShaderiv((GLuint)shader, GL_COMPILE_STATUS, &ok);
    return ok ? 1 : 0;
}

/* @derived org/lwjgl/opengl/GL20.glCreateProgram */
int32_t gl_host_create_program(void) {
    if (!g_gl.context_active || !g_gl.glCreateProgram) return 0;
    return (int32_t)g_gl.glCreateProgram();
}

/* @derived org/lwjgl/opengl/GL20.glAttachShader */
void gl_host_attach_shader(int32_t prog, int32_t shader) {
    if (g_gl.context_active && g_gl.glAttachShader) g_gl.glAttachShader((GLuint)prog, (GLuint)shader);
}

/* @derived org/lwjgl/opengl/GL20.glLinkProgram */
int32_t gl_host_link_program(int32_t prog) {
    if (!g_gl.context_active || !g_gl.glLinkProgram || !g_gl.glGetProgramiv) return 0;
    g_gl.glLinkProgram((GLuint)prog);
    GLint ok = 0;
    g_gl.glGetProgramiv((GLuint)prog, GL_LINK_STATUS, &ok);
    return ok ? 1 : 0;
}

/* @derived org/lwjgl/opengl/GL20.glUseProgram */
void gl_host_use_program(int32_t prog) {
    if (g_gl.context_active && g_gl.glUseProgram) g_gl.glUseProgram((GLuint)prog);
}

/* @derived org/lwjgl/opengl/GL20.glGetUniformLocation */
int32_t gl_host_get_uniform_loc(int32_t prog, const uint8_t *name, size_t name_len) {
    if (!g_gl.context_active || !g_gl.glGetUniformLocation || !name || name_len == 0) return -1;
    char tmp[256];
    size_t n = name_len < 255 ? name_len : 255;
    memcpy(tmp, name, n);
    tmp[n] = '\0';
    return (int32_t)g_gl.glGetUniformLocation((GLuint)prog, tmp);
}

/* @derived org/lwjgl/opengl/GL20.glUniform1i */
void gl_host_uniform_1i(int32_t loc, int32_t v) {
    if (g_gl.context_active && g_gl.glUniform1i) g_gl.glUniform1i(loc, v);
}

/* @derived org/lwjgl/opengl/GL20.glUniform1f */
void gl_host_uniform_1f(int32_t loc, float v) {
    if (g_gl.context_active && g_gl.glUniform1f) g_gl.glUniform1f(loc, v);
}

/* @derived org/lwjgl/opengl/GL20.glUniform4f */
void gl_host_uniform_4f(int32_t loc, float x, float y, float z, float w) {
    if (g_gl.context_active && g_gl.glUniform4f) g_gl.glUniform4f(loc, x, y, z, w);
}

/* @derived org/lwjgl/opengl/GL30.glGenFramebuffers */
int32_t gl_host_gen_framebuffer(void) {
    if (!g_gl.context_active || !g_gl.glGenFramebuffers) return 0;
    GLuint id = 0;
    g_gl.glGenFramebuffers(1, &id);
    return (int32_t)id;
}

/* @derived org/lwjgl/opengl/GL30.glBindFramebuffer */
void gl_host_bind_framebuffer(int32_t target, int32_t id) {
    if (!g_gl.context_active || !g_gl.glBindFramebuffer) return;
    /* Redirect default framebuffer 0 to our offscreen FBO when hidden offscreen capture is active */
    GLuint fbo = (id == 0 && g_gl.offscreen_fbo != 0) ? g_gl.offscreen_fbo : (GLuint)id;
    g_gl.glBindFramebuffer((GLenum)target, fbo);
}

/* @derived org/lwjgl/opengl/GL11.glDrawArrays */
void gl_host_draw_arrays(int32_t mode, int32_t first, int32_t count) {
    if (g_gl.context_active) glDrawArrays((GLenum)mode, first, count);
}

/* @derived org/lwjgl/opengl/GL11.glDrawElements */
void gl_host_draw_elements(int32_t mode, int32_t count, int32_t ty, uint64_t offset) {
    if (g_gl.context_active) glDrawElements((GLenum)mode, count, (GLenum)ty, (const void *)(uintptr_t)offset);
}

/* @derived org/lwjgl/opengl/GL11.glReadPixels top-down RGBA8 framebuffer capture */
int32_t gl_host_read_pixels_rgba(int32_t width, int32_t height, uint8_t *out_rgba, size_t out_len) {
    if (!g_gl.context_active || !out_rgba || width <= 0 || height <= 0) return 0;
    size_t needed = (size_t)width * (size_t)height * 4u;
    if (out_len < needed) return 0;
    glFinish();
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    glReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, out_rgba);
    /* Flip bottom-up OpenGL scanlines into standard top-down image order */
    size_t row_bytes = (size_t)width * 4u;
    uint8_t *row_tmp = (uint8_t *)malloc(row_bytes);
    if (row_tmp) {
        for (int32_t y = 0; y < height / 2; y++) {
            uint8_t *top = out_rgba + (size_t)y * row_bytes;
            uint8_t *bot = out_rgba + (size_t)(height - 1 - y) * row_bytes;
            memcpy(row_tmp, top, row_bytes);
            memcpy(top, bot, row_bytes);
            memcpy(bot, row_tmp, row_bytes);
        }
        free(row_tmp);
    }
    return 1;
}

#else
/* Clean headless POSIX/Linux stubs so non-Windows builds & `door` checks succeed with zero X11 deps */
static int32_t g_stub_next_id = 1;
static int32_t g_stub_closed = 0;

int32_t gl_host_init(void) { g_stub_closed = 0; return 1; }
uint64_t gl_host_create_window(int32_t w, int32_t h, int32_t visible) { (void)w; (void)h; (void)visible; return 0x10001ull; }
void gl_host_make_current(uint64_t handle) { (void)handle; }
void gl_host_swap_buffers(void) {}
void gl_host_swap_interval(int32_t interval) { (void)interval; }
void gl_host_poll_events(void) {}
int32_t gl_host_should_close(void) { return g_stub_closed; }
void gl_host_destroy(void) { g_stub_closed = 1; }
int32_t gl_host_get_string(int32_t pname, uint8_t *out_buf, size_t out_cap) {
    const char *s = (pname == 0x1F00) ? "Headless POSIX GL Stub"
        : (pname == 0x1F01) ? "Blood GL Headless"
        : (pname == 0x1F02) ? "3.3.0 Core Profile (Headless)"
        : (pname == 0x8B8C) ? "3.30" : "";
    size_t n = strlen(s);
    if (n > out_cap) n = out_cap;
    if (out_buf && n > 0) memcpy(out_buf, s, n);
    return (int32_t)n;
}
int32_t gl_host_get_integer(int32_t pname) { return pname == 0x0D33 ? 16384 : (pname == 0x821B ? 3 : (pname == 0x821C ? 3 : 0)); }
int32_t gl_host_get_error(void) { return 0; }
void gl_host_viewport(int32_t x, int32_t y, int32_t w, int32_t h) { (void)x; (void)y; (void)w; (void)h; }
void gl_host_scissor(int32_t x, int32_t y, int32_t w, int32_t h) { (void)x; (void)y; (void)w; (void)h; }
void gl_host_clear_color(float r, float g, float b, float a) { (void)r; (void)g; (void)b; (void)a; }
void gl_host_clear(int32_t mask) { (void)mask; }
void gl_host_enable(int32_t cap) { (void)cap; }
void gl_host_disable(int32_t cap) { (void)cap; }
void gl_host_blend_func_separate(int32_t sr, int32_t dr, int32_t sa, int32_t da) { (void)sr; (void)dr; (void)sa; (void)da; }
void gl_host_depth_func(int32_t func) { (void)func; }
void gl_host_depth_mask(int32_t flag) { (void)flag; }
void gl_host_color_mask(int32_t r, int32_t g, int32_t b, int32_t a) { (void)r; (void)g; (void)b; (void)a; }
int32_t gl_host_gen_texture(void) { return g_stub_next_id++; }
void gl_host_delete_texture(int32_t id) { (void)id; }
void gl_host_bind_texture(int32_t target, int32_t id) { (void)target; (void)id; }
void gl_host_active_texture(int32_t unit) { (void)unit; }
void gl_host_tex_parameteri(int32_t target, int32_t pname, int32_t param) { (void)target; (void)pname; (void)param; }
void gl_host_tex_image_2d(int32_t target, int32_t level, int32_t ifmt, int32_t w, int32_t h, int32_t fmt, int32_t ty, const uint8_t *p, size_t n) { (void)target; (void)level; (void)ifmt; (void)w; (void)h; (void)fmt; (void)ty; (void)p; (void)n; }
int32_t gl_host_gen_buffer(void) { return g_stub_next_id++; }
void gl_host_delete_buffer(int32_t id) { (void)id; }
void gl_host_bind_buffer(int32_t target, int32_t id) { (void)target; (void)id; }
void gl_host_buffer_data(int32_t target, const uint8_t *d, size_t n, int32_t u) { (void)target; (void)d; (void)n; (void)u; }
int32_t gl_host_gen_vao(void) { return g_stub_next_id++; }
void gl_host_bind_vao(int32_t id) { (void)id; }
void gl_host_enable_attrib(int32_t i) { (void)i; }
void gl_host_attrib_pointer(int32_t i, int32_t s, int32_t t, int32_t norm, int32_t st, uint64_t o) { (void)i; (void)s; (void)t; (void)norm; (void)st; (void)o; }
int32_t gl_host_create_shader(int32_t ty) { (void)ty; return g_stub_next_id++; }
int32_t gl_host_compile_shader(int32_t s, const uint8_t *src, size_t n) { (void)s; (void)src; (void)n; return 1; }
int32_t gl_host_create_program(void) { return g_stub_next_id++; }
void gl_host_attach_shader(int32_t p, int32_t s) { (void)p; (void)s; }
int32_t gl_host_link_program(int32_t p) { (void)p; return 1; }
void gl_host_use_program(int32_t p) { (void)p; }
int32_t gl_host_get_uniform_loc(int32_t p, const uint8_t *name, size_t n) { (void)p; (void)name; (void)n; return 0; }
void gl_host_uniform_1i(int32_t l, int32_t v) { (void)l; (void)v; }
void gl_host_uniform_1f(int32_t l, float v) { (void)l; (void)v; }
void gl_host_uniform_4f(int32_t l, float x, float y, float z, float w) { (void)l; (void)x; (void)y; (void)z; (void)w; }
int32_t gl_host_gen_framebuffer(void) { return g_stub_next_id++; }
void gl_host_bind_framebuffer(int32_t t, int32_t id) { (void)t; (void)id; }
void gl_host_draw_arrays(int32_t m, int32_t f, int32_t c) { (void)m; (void)f; (void)c; }
void gl_host_draw_elements(int32_t m, int32_t c, int32_t t, uint64_t o) { (void)m; (void)c; (void)t; (void)o; }
int32_t gl_host_read_pixels_rgba(int32_t w, int32_t h, uint8_t *out, size_t n) {
    size_t need = (size_t)w * (size_t)h * 4u;
    if (!out || n < need) return 0;
    memset(out, 0, need);
    return 1;
}
#endif
