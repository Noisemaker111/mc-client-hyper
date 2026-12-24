/* Thin OpenGL 3.3+ Core native backend (Win32/WGL, Linux/EGL) for MC Client Hyper `blood-client-runtime`.
 *
 * ZERO Minecraft game logic, shaders, models, or HUD live here.
 * Every exported C function maps 1:1 to a real `org/lwjgl/glfw/GLFW` or `org/lwjgl/opengl/GL*`
 * native boundary call so unmodified Minecraft `client.jar` + modpack bytecode executes real
 * GPU commands on the host OpenGL driver and can read back real RGBA framebuffers.
 *
 * Windows uses a WGL window; Linux uses an EGL surfaceless context (GPU driver or Mesa llvmpipe). */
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

typedef HGLRC (WINAPI *PFNWGLCREATECONTEXTATTRIBSARBPROC)(HDC, HGLRC, const int *);
typedef BOOL (WINAPI *PFNWGLSWAPINTERVALEXTPROC)(int);

#define GL_HOST_PROC(name) wglGetProcAddress(name)
#else
#include <dlfcn.h>
#define APIENTRY
typedef unsigned int GLenum;
typedef unsigned int GLuint;
typedef unsigned int GLbitfield;
typedef unsigned char GLboolean;
typedef unsigned char GLubyte;
typedef int GLint;
typedef int GLsizei;
typedef float GLfloat;
#define GL_FALSE 0
#define GL_TRUE 1
#define GL_TEXTURE_2D 0x0DE1
#define GL_UNSIGNED_BYTE 0x1401
#define GL_RGBA 0x1908
#define GL_NEAREST 0x2600
#define GL_TEXTURE_MAG_FILTER 0x2800
#define GL_TEXTURE_MIN_FILTER 0x2801
#define GL_RGBA8 0x8058
#define GL_PACK_ALIGNMENT 0x0D05
typedef void (*PFN_glViewport)(GLint, GLint, GLsizei, GLsizei);
typedef void (*PFN_glScissor)(GLint, GLint, GLsizei, GLsizei);
typedef void (*PFN_glClearColor)(GLfloat, GLfloat, GLfloat, GLfloat);
typedef void (*PFN_glClear)(GLbitfield);
typedef void (*PFN_glEnable)(GLenum);
typedef void (*PFN_glDisable)(GLenum);
typedef void (*PFN_glBlendFunc)(GLenum, GLenum);
typedef void (*PFN_glDepthFunc)(GLenum);
typedef void (*PFN_glDepthMask)(GLboolean);
typedef void (*PFN_glColorMask)(GLboolean, GLboolean, GLboolean, GLboolean);
typedef void (*PFN_glGenTextures)(GLsizei, GLuint *);
typedef void (*PFN_glDeleteTextures)(GLsizei, const GLuint *);
typedef void (*PFN_glBindTexture)(GLenum, GLuint);
typedef void (*PFN_glTexParameteri)(GLenum, GLenum, GLint);
typedef void (*PFN_glTexImage2D)(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, const void *);
typedef void (*PFN_glDrawArrays)(GLenum, GLint, GLsizei);
typedef void (*PFN_glDrawElements)(GLenum, GLsizei, GLenum, const void *);
typedef const GLubyte * (*PFN_glGetString)(GLenum);
typedef void (*PFN_glGetIntegerv)(GLenum, GLint *);
typedef GLenum (*PFN_glGetError)(void);
typedef void (*PFN_glFinish)(void);
typedef void (*PFN_glPixelStorei)(GLenum, GLint);
typedef void (*PFN_glReadPixels)(GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, void *);
typedef ptrdiff_t GLsizeiptr;
typedef ptrdiff_t GLintptr;
typedef char GLchar;
static void *gl_host_egl_proc(const char *name);
#define GL_HOST_PROC(name) gl_host_egl_proc(name)
#endif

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
#ifdef _WIN32
    HWND hwnd;
    HDC hdc;
    HGLRC hglrc;
    PFNWGLSWAPINTERVALEXTPROC wglSwapIntervalEXT;
#else
    void *egl_display;
    void *egl_context;
    PFN_glViewport glViewport;
    PFN_glScissor glScissor;
    PFN_glClearColor glClearColor;
    PFN_glClear glClear;
    PFN_glEnable glEnable;
    PFN_glDisable glDisable;
    PFN_glBlendFunc glBlendFunc;
    PFN_glDepthFunc glDepthFunc;
    PFN_glDepthMask glDepthMask;
    PFN_glColorMask glColorMask;
    PFN_glGenTextures glGenTextures;
    PFN_glDeleteTextures glDeleteTextures;
    PFN_glBindTexture glBindTexture;
    PFN_glTexParameteri glTexParameteri;
    PFN_glTexImage2D glTexImage2D;
    PFN_glDrawArrays glDrawArrays;
    PFN_glDrawElements glDrawElements;
    PFN_glGetString glGetString;
    PFN_glGetIntegerv glGetIntegerv;
    PFN_glGetError glGetError;
    PFN_glFinish glFinish;
    PFN_glPixelStorei glPixelStorei;
    PFN_glReadPixels glReadPixels;
#endif
    int32_t width;
    int32_t height;
    int should_close;
    GLuint offscreen_fbo;
    GLuint offscreen_color;
    GLuint offscreen_depth;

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
#ifdef _WIN32
static ATOM g_wnd_class = 0;
#endif

/* @derived org/lwjgl/opengl/GL.createCapabilities function-pointer loader (WGL / EGL) */
static void gl_host_load_procs(void) {
#ifndef _WIN32
    g_gl.glViewport = (PFN_glViewport)GL_HOST_PROC("glViewport");
    g_gl.glScissor = (PFN_glScissor)GL_HOST_PROC("glScissor");
    g_gl.glClearColor = (PFN_glClearColor)GL_HOST_PROC("glClearColor");
    g_gl.glClear = (PFN_glClear)GL_HOST_PROC("glClear");
    g_gl.glEnable = (PFN_glEnable)GL_HOST_PROC("glEnable");
    g_gl.glDisable = (PFN_glDisable)GL_HOST_PROC("glDisable");
    g_gl.glBlendFunc = (PFN_glBlendFunc)GL_HOST_PROC("glBlendFunc");
    g_gl.glDepthFunc = (PFN_glDepthFunc)GL_HOST_PROC("glDepthFunc");
    g_gl.glDepthMask = (PFN_glDepthMask)GL_HOST_PROC("glDepthMask");
    g_gl.glColorMask = (PFN_glColorMask)GL_HOST_PROC("glColorMask");
    g_gl.glGenTextures = (PFN_glGenTextures)GL_HOST_PROC("glGenTextures");
    g_gl.glDeleteTextures = (PFN_glDeleteTextures)GL_HOST_PROC("glDeleteTextures");
    g_gl.glBindTexture = (PFN_glBindTexture)GL_HOST_PROC("glBindTexture");
    g_gl.glTexParameteri = (PFN_glTexParameteri)GL_HOST_PROC("glTexParameteri");
    g_gl.glTexImage2D = (PFN_glTexImage2D)GL_HOST_PROC("glTexImage2D");
    g_gl.glDrawArrays = (PFN_glDrawArrays)GL_HOST_PROC("glDrawArrays");
    g_gl.glDrawElements = (PFN_glDrawElements)GL_HOST_PROC("glDrawElements");
    g_gl.glGetString = (PFN_glGetString)GL_HOST_PROC("glGetString");
    g_gl.glGetIntegerv = (PFN_glGetIntegerv)GL_HOST_PROC("glGetIntegerv");
    g_gl.glGetError = (PFN_glGetError)GL_HOST_PROC("glGetError");
    g_gl.glFinish = (PFN_glFinish)GL_HOST_PROC("glFinish");
    g_gl.glPixelStorei = (PFN_glPixelStorei)GL_HOST_PROC("glPixelStorei");
    g_gl.glReadPixels = (PFN_glReadPixels)GL_HOST_PROC("glReadPixels");
#endif
    g_gl.glGenBuffers = (PFNGLGENBUFFERSPROC)GL_HOST_PROC("glGenBuffers");
    g_gl.glDeleteBuffers = (PFNGLDELETEBUFFERSPROC)GL_HOST_PROC("glDeleteBuffers");
    g_gl.glBindBuffer = (PFNGLBINDBUFFERPROC)GL_HOST_PROC("glBindBuffer");
    g_gl.glBufferData = (PFNGLBUFFERDATAPROC)GL_HOST_PROC("glBufferData");
    g_gl.glBufferSubData = (PFNGLBUFFERSUBDATAPROC)GL_HOST_PROC("glBufferSubData");
    g_gl.glGenVertexArrays = (PFNGLGENVERTEXARRAYSPROC)GL_HOST_PROC("glGenVertexArrays");
    g_gl.glDeleteVertexArrays = (PFNGLDELETEVERTEXARRAYSPROC)GL_HOST_PROC("glDeleteVertexArrays");
    g_gl.glBindVertexArray = (PFNGLBINDVERTEXARRAYPROC)GL_HOST_PROC("glBindVertexArray");
    g_gl.glEnableVertexAttribArray = (PFNGLENABLEVERTEXATTRIBARRAYPROC)GL_HOST_PROC("glEnableVertexAttribArray");
    g_gl.glDisableVertexAttribArray = (PFNGLDISABLEVERTEXATTRIBARRAYPROC)GL_HOST_PROC("glDisableVertexAttribArray");
    g_gl.glVertexAttribPointer = (PFNGLVERTEXATTRIBPOINTERPROC)GL_HOST_PROC("glVertexAttribPointer");
    g_gl.glCreateShader = (PFNGLCREATESHADERPROC)GL_HOST_PROC("glCreateShader");
    g_gl.glDeleteShader = (PFNGLDELETESHADERPROC)GL_HOST_PROC("glDeleteShader");
    g_gl.glShaderSource = (PFNGLSHADERSOURCEPROC)GL_HOST_PROC("glShaderSource");
    g_gl.glCompileShader = (PFNGLCOMPILESHADERPROC)GL_HOST_PROC("glCompileShader");
    g_gl.glGetShaderiv = (PFNGLGETSHADERIVPROC)GL_HOST_PROC("glGetShaderiv");
    g_gl.glGetShaderInfoLog = (PFNGLGETSHADERINFOLOGPROC)GL_HOST_PROC("glGetShaderInfoLog");
    g_gl.glCreateProgram = (PFNGLCREATEPROGRAMPROC)GL_HOST_PROC("glCreateProgram");
    g_gl.glDeleteProgram = (PFNGLDELETEPROGRAMPROC)GL_HOST_PROC("glDeleteProgram");
    g_gl.glAttachShader = (PFNGLATTACHSHADERPROC)GL_HOST_PROC("glAttachShader");
    g_gl.glLinkProgram = (PFNGLLINKPROGRAMPROC)GL_HOST_PROC("glLinkProgram");
    g_gl.glGetProgramiv = (PFNGLGETPROGRAMIVPROC)GL_HOST_PROC("glGetProgramiv");
    g_gl.glGetProgramInfoLog = (PFNGLGETPROGRAMINFOLOGPROC)GL_HOST_PROC("glGetProgramInfoLog");
    g_gl.glUseProgram = (PFNGLUSEPROGRAMPROC)GL_HOST_PROC("glUseProgram");
    g_gl.glGetUniformLocation = (PFNGLGETUNIFORMLOCATIONPROC)GL_HOST_PROC("glGetUniformLocation");
    g_gl.glUniform1i = (PFNGLUNIFORM1IPROC)GL_HOST_PROC("glUniform1i");
    g_gl.glUniform1f = (PFNGLUNIFORM1FPROC)GL_HOST_PROC("glUniform1f");
    g_gl.glUniform2f = (PFNGLUNIFORM2FPROC)GL_HOST_PROC("glUniform2f");
    g_gl.glUniform3f = (PFNGLUNIFORM3FPROC)GL_HOST_PROC("glUniform3f");
    g_gl.glUniform4f = (PFNGLUNIFORM4FPROC)GL_HOST_PROC("glUniform4f");
    g_gl.glUniformMatrix4fv = (PFNGLUNIFORMMATRIX4FVPROC)GL_HOST_PROC("glUniformMatrix4fv");
    g_gl.glActiveTexture = (PFNGLACTIVETEXTUREPROC)GL_HOST_PROC("glActiveTexture");
    g_gl.glGenFramebuffers = (PFNGLGENFRAMEBUFFERSPROC)GL_HOST_PROC("glGenFramebuffers");
    g_gl.glDeleteFramebuffers = (PFNGLDELETEFRAMEBUFFERSPROC)GL_HOST_PROC("glDeleteFramebuffers");
    g_gl.glBindFramebuffer = (PFNGLBINDFRAMEBUFFERPROC)GL_HOST_PROC("glBindFramebuffer");
    g_gl.glFramebufferTexture2D = (PFNGLFRAMEBUFFERTEXTURE2DPROC)GL_HOST_PROC("glFramebufferTexture2D");
    g_gl.glCheckFramebufferStatus = (PFNGLCHECKFRAMEBUFFERSTATUSPROC)GL_HOST_PROC("glCheckFramebufferStatus");
    g_gl.glGenRenderbuffers = (PFNGLGENRENDERBUFFERSPROC)GL_HOST_PROC("glGenRenderbuffers");
    g_gl.glDeleteRenderbuffers = (PFNGLDELETERENDERBUFFERSPROC)GL_HOST_PROC("glDeleteRenderbuffers");
    g_gl.glBindRenderbuffer = (PFNGLBINDRENDERBUFFERPROC)GL_HOST_PROC("glBindRenderbuffer");
    g_gl.glRenderbufferStorage = (PFNGLRENDERBUFFERSTORAGEPROC)GL_HOST_PROC("glRenderbufferStorage");
    g_gl.glFramebufferRenderbuffer = (PFNGLFRAMEBUFFERRENDERBUFFERPROC)GL_HOST_PROC("glFramebufferRenderbuffer");
    g_gl.glBlendFuncSeparate = (PFNGLBLENDFUNCSEPARATEPROC)GL_HOST_PROC("glBlendFuncSeparate");
    g_gl.glBlendEquation = (PFNGLBLENDEQUATIONPROC)GL_HOST_PROC("glBlendEquation");
}

#ifndef _WIN32
#define glViewport g_gl.glViewport
#define glScissor g_gl.glScissor
#define glClearColor g_gl.glClearColor
#define glClear g_gl.glClear
#define glEnable g_gl.glEnable
#define glDisable g_gl.glDisable
#define glBlendFunc g_gl.glBlendFunc
#define glDepthFunc g_gl.glDepthFunc
#define glDepthMask g_gl.glDepthMask
#define glColorMask g_gl.glColorMask
#define glGenTextures g_gl.glGenTextures
#define glDeleteTextures g_gl.glDeleteTextures
#define glBindTexture g_gl.glBindTexture
#define glTexParameteri g_gl.glTexParameteri
#define glTexImage2D g_gl.glTexImage2D
#define glDrawArrays g_gl.glDrawArrays
#define glDrawElements g_gl.glDrawElements
#define glGetString g_gl.glGetString
#define glGetIntegerv g_gl.glGetIntegerv
#define glGetError g_gl.glGetError
#define glFinish g_gl.glFinish
#define glPixelStorei g_gl.glPixelStorei
#define glReadPixels g_gl.glReadPixels
#endif

/* @derived org/lwjgl/opengl/GL30 offscreen default framebuffer for windowless capture */
static void gl_host_make_offscreen(int32_t width, int32_t height) {
    /* Create an offscreen RGBA8+Depth24 FBO for crisp offscreen 1080p captures when hidden */
    if (g_gl.glGenFramebuffers && g_gl.glBindFramebuffer && g_gl.glFramebufferTexture2D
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
}

#ifdef _WIN32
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
    if (!visible) gl_host_make_offscreen(width, height);
    else glViewport(0, 0, width, height);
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

#else
/* Linux: a real desktop-GL context through Mesa's EGL surfaceless platform (no X11, no window).
 * libEGL is loaded at run time, so building needs no GL headers; with no driver, init and
 * create_window report failure instead of pretending to render. */
#define EGL_PLATFORM_SURFACELESS_MESA 0x31DD
#define EGL_OPENGL_API 0x30A2
#define EGL_OPENGL_BIT 0x0008
#define EGL_RENDERABLE_TYPE 0x3040
#define EGL_SURFACE_TYPE 0x3033
#define EGL_NONE 0x3038
#define EGL_CONTEXT_MAJOR_VERSION 0x3098
#define EGL_CONTEXT_MINOR_VERSION 0x30FB
#define EGL_CONTEXT_PROFILE_MASK 0x30FD
#define EGL_CONTEXT_CORE_PROFILE_BIT 1

static void *(*p_eglGetProcAddress)(const char *);
static void *(*p_eglGetPlatformDisplay)(unsigned int, void *, const intptr_t *);
static unsigned int (*p_eglInitialize)(void *, int32_t *, int32_t *);
static unsigned int (*p_eglBindAPI)(unsigned int);
static unsigned int (*p_eglChooseConfig)(void *, const int32_t *, void **, int32_t, int32_t *);
static void *(*p_eglCreateContext)(void *, void *, void *, const int32_t *);
static unsigned int (*p_eglMakeCurrent)(void *, void *, void *, void *);
static unsigned int (*p_eglDestroyContext)(void *, void *);

/* @derived org/lwjgl/glfw/GLFW.glfwInit EGL 1.5 display initialization */
int32_t gl_host_init(void) {
    if (g_gl.initialized) return 1;
    void *lib = dlopen("libEGL.so.1", RTLD_NOW | RTLD_GLOBAL);
    if (!lib) return 0;
    *(void **)&p_eglGetProcAddress = dlsym(lib, "eglGetProcAddress");
    *(void **)&p_eglGetPlatformDisplay = dlsym(lib, "eglGetPlatformDisplay");
    *(void **)&p_eglInitialize = dlsym(lib, "eglInitialize");
    *(void **)&p_eglBindAPI = dlsym(lib, "eglBindAPI");
    *(void **)&p_eglChooseConfig = dlsym(lib, "eglChooseConfig");
    *(void **)&p_eglCreateContext = dlsym(lib, "eglCreateContext");
    *(void **)&p_eglMakeCurrent = dlsym(lib, "eglMakeCurrent");
    *(void **)&p_eglDestroyContext = dlsym(lib, "eglDestroyContext");
    if (!p_eglGetProcAddress || !p_eglGetPlatformDisplay || !p_eglInitialize || !p_eglBindAPI
        || !p_eglChooseConfig || !p_eglCreateContext || !p_eglMakeCurrent || !p_eglDestroyContext) return 0;
    void *dpy = p_eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL);
    if (!dpy || !p_eglInitialize(dpy, NULL, NULL)) return 0;
    g_gl.egl_display = dpy;
    g_gl.initialized = 1;
    return 1;
}

/* @derived org/lwjgl/glfw/GLFW.glfwCreateWindow OpenGL 3.3 Core context + offscreen default framebuffer */
uint64_t gl_host_create_window(int32_t width, int32_t height, int32_t visible) {
    (void)visible;
    if (!gl_host_init()) return 0;
    if (width <= 0) width = 854;
    if (height <= 0) height = 480;
    if (!p_eglBindAPI(EGL_OPENGL_API)) return 0;
    const int32_t cfg_attribs[] = { EGL_SURFACE_TYPE, 0, EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT, EGL_NONE };
    void *cfg = NULL;
    int32_t n = 0;
    if (!p_eglChooseConfig(g_gl.egl_display, cfg_attribs, &cfg, 1, &n) || n < 1) return 0;
    const int32_t ctx_attribs[] = {
        EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 3,
        EGL_CONTEXT_PROFILE_MASK, EGL_CONTEXT_CORE_PROFILE_BIT, EGL_NONE
    };
    void *ctx = p_eglCreateContext(g_gl.egl_display, cfg, NULL, ctx_attribs);
    if (!ctx) return 0;
    if (!p_eglMakeCurrent(g_gl.egl_display, NULL, NULL, ctx)) {
        p_eglDestroyContext(g_gl.egl_display, ctx);
        return 0;
    }
    g_gl.egl_context = ctx;
    g_gl.width = width;
    g_gl.height = height;
    g_gl.should_close = 0;
    g_gl.context_active = 1;
    gl_host_load_procs();
    gl_host_make_offscreen(width, height);
    return 0x10001ull;
}

/* @derived org/lwjgl/glfw/GLFW.glfwMakeContextCurrent */
void gl_host_make_current(uint64_t handle) {
    if (!g_gl.egl_context) return;
    void *ctx = handle != 0 ? g_gl.egl_context : NULL;
    if (p_eglMakeCurrent(g_gl.egl_display, NULL, NULL, ctx)) g_gl.context_active = ctx != NULL;
}

/* @derived org/lwjgl/glfw/GLFW.glfwSwapBuffers: no surface to present, so submit the frame */
void gl_host_swap_buffers(void) {
    if (g_gl.context_active) glFinish();
}

/* @derived org/lwjgl/glfw/GLFW.glfwSwapInterval: no presentation surface to pace */
void gl_host_swap_interval(int32_t interval) { (void)interval; }

/* @derived org/lwjgl/glfw/GLFW.glfwPollEvents: a surfaceless context receives no window events */
void gl_host_poll_events(void) {}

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
        p_eglMakeCurrent(g_gl.egl_display, NULL, NULL, NULL);
    }
    if (g_gl.egl_context) p_eglDestroyContext(g_gl.egl_display, g_gl.egl_context);
    memset(&g_gl, 0, sizeof(g_gl));
}

static void *gl_host_egl_proc(const char *name) { return p_eglGetProcAddress(name); }
#endif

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
