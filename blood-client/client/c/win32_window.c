/* Thin native Win32 desktop window + WASD/mouse input shim for MC Hyper's pure-Blood client.
 * Compiles as a real CreateWindowExW + PeekMessageW loop on Windows and clean stubs on POSIX. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>

#ifdef _WIN32
#define UNICODE
#define _UNICODE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

typedef struct {
    HINSTANCE hinst;
    HWND hwnd;
    uint32_t width, height;
    uint32_t keys;
    int32_t mouse_dx, mouse_dy;
    int32_t scroll_delta;
    uint32_t hotbar_key;
    uint32_t buttons_held;
    int32_t last_x, last_y;
    int closed, resized, captured, ldrag, cursor_hidden;
    int lmb_clicked, rmb_clicked, toggle_fly, toggle_f3, toggle_inv, escape_pressed, drop_pressed, swap_offhand;
    int chat_mode;
    uint8_t chat_queue[64];
    uint32_t chat_len;
} WinState;

static WinState g_win;

static void push_chat_byte(uint8_t b) {
    if (g_win.chat_len < sizeof(g_win.chat_queue)) {
        g_win.chat_queue[g_win.chat_len++] = b;
    }
}

static void set_capture_mode(int enable) {
    if (!g_win.hwnd || g_win.captured == enable) return;
    g_win.captured = enable;
    if (enable) {
        RECT r;
        GetClientRect(g_win.hwnd, &r);
        POINT tl = { r.left, r.top }, br = { r.right, r.bottom };
        ClientToScreen(g_win.hwnd, &tl);
        ClientToScreen(g_win.hwnd, &br);
        RECT clip = { tl.x, tl.y, br.x, br.y };
        ClipCursor(&clip);
        if (!g_win.cursor_hidden) { ShowCursor(FALSE); g_win.cursor_hidden = 1; }
        int cx = (tl.x + br.x) / 2, cy = (tl.y + br.y) / 2;
        SetCursorPos(cx, cy);
        g_win.last_x = (r.right - r.left) / 2;
        g_win.last_y = (r.bottom - r.top) / 2;
    } else {
        ClipCursor(NULL);
        if (g_win.cursor_hidden) { ShowCursor(TRUE); g_win.cursor_hidden = 0; }
    }
}

static uint32_t vk_to_bit(WPARAM vk) {
    if (vk == 'W') return 1u;
    if (vk == 'S') return 2u;
    if (vk == 'A') return 4u;
    if (vk == 'D') return 8u;
    if (vk == VK_SPACE) return 16u;
    if (vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT) return 32u;
    if (vk == VK_CONTROL || vk == VK_LCONTROL || vk == VK_RCONTROL) return 64u;
    return 0u;
}

static LRESULT CALLBACK win_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
        case WM_CLOSE:
            set_capture_mode(0);
            g_win.closed = 1;
            return 0;
        case WM_DESTROY:
            set_capture_mode(0);
            g_win.closed = 1;
            return 0;
        case WM_SIZE: {
            uint32_t nw = (uint32_t)(lp & 0xFFFFu);
            uint32_t nh = (uint32_t)((lp >> 16) & 0xFFFFu);
            if (nw > 0 && nh > 0 && (nw != g_win.width || nh != g_win.height)) {
                g_win.width = nw; g_win.height = nh; g_win.resized = 1;
            }
            return 0;
        }
        case WM_KEYDOWN:
        case WM_SYSKEYDOWN:
            if (g_win.chat_mode) {
                if (wp == VK_ESCAPE) {
                    g_win.chat_mode = 0;
                    push_chat_byte(0x1Bu);
                } else if (wp == VK_RETURN) {
                    g_win.chat_mode = 0;
                    push_chat_byte(0x0Du);
                } else if (wp == VK_BACK) {
                    push_chat_byte(0x08u);
                }
                return 0;
            }
            if (wp == VK_ESCAPE) { set_capture_mode(0); g_win.escape_pressed = 1; return 0; }
            if ((lp & 0x40000000) == 0) {
                if (wp == 'T') {
                    set_capture_mode(0);
                    g_win.keys = 0;
                    g_win.chat_mode = 1;
                    push_chat_byte(0x02u); // STX: open chat bar
                    return 0;
                } else if (wp == VK_OEM_2) {
                    set_capture_mode(0);
                    g_win.keys = 0;
                    g_win.chat_mode = 1;
                    push_chat_byte(0x03u); // ETX: open command bar with '/'
                    return 0;
                } else if (wp == 'F') g_win.toggle_fly = 1;
                else if (wp == 'E') g_win.toggle_inv = 1;
                else if (wp == 'Q') g_win.drop_pressed = 1;
                else if (wp == 'G') g_win.swap_offhand = 1;
                else if (wp == VK_F3) g_win.toggle_f3 = 1;
                else if (wp >= '1' && wp <= '9') g_win.hotbar_key = (uint32_t)(wp - '0');
            }
            g_win.keys |= vk_to_bit(wp);
            return 0;
        case WM_CHAR:
            if (g_win.chat_mode && wp >= 32 && wp <= 126) {
                // Suppress the initial 't'/'T'/'/' char that just opened chat mode
                if (g_win.chat_len > 0 && (g_win.chat_queue[g_win.chat_len - 1] == 0x02u || g_win.chat_queue[g_win.chat_len - 1] == 0x03u) && (wp == 't' || wp == 'T' || wp == '/')) {
                    return 0;
                }
                push_chat_byte((uint8_t)wp);
            }
            return 0;
        case WM_KEYUP:
        case WM_SYSKEYUP:
            g_win.keys &= ~vk_to_bit(wp);
            return 0;
        case WM_LBUTTONDOWN:
            g_win.last_x = (int16_t)(lp & 0xFFFFu);
            g_win.last_y = (int16_t)((lp >> 16) & 0xFFFFu);
            if (!g_win.captured) {
                set_capture_mode(1);
            } else {
                g_win.lmb_clicked = 1;
            }
            g_win.buttons_held |= 1u;
            g_win.ldrag = 1;
            return 0;
        case WM_LBUTTONUP:
            g_win.buttons_held &= ~1u;
            g_win.ldrag = 0;
            return 0;
        case WM_RBUTTONDOWN:
            g_win.buttons_held |= 2u;
            g_win.rmb_clicked = 1;
            return 0;
        case WM_RBUTTONUP:
            g_win.buttons_held &= ~2u;
            return 0;
        case WM_MOUSEWHEEL: {
            int16_t zdelta = (int16_t)((wp >> 16) & 0xFFFFu);
            if (zdelta > 0) g_win.scroll_delta += 1;
            else if (zdelta < 0) g_win.scroll_delta -= 1;
            return 0;
        }
        case WM_MOUSEMOVE: {
            int32_t mx = (int16_t)(lp & 0xFFFFu);
            int32_t my = (int16_t)((lp >> 16) & 0xFFFFu);
            if (g_win.captured) {
                RECT r; GetClientRect(hwnd, &r);
                int32_t cx = (r.right - r.left) / 2, cy = (r.bottom - r.top) / 2;
                int32_t dx = mx - cx, dy = my - cy;
                if (dx != 0 || dy != 0) {
                    g_win.mouse_dx += dx; g_win.mouse_dy += dy;
                    POINT pt = { cx, cy }; ClientToScreen(hwnd, &pt);
                    SetCursorPos(pt.x, pt.y);
                }
            } else if (g_win.ldrag) {
                g_win.mouse_dx += mx - g_win.last_x;
                g_win.mouse_dy += my - g_win.last_y;
                g_win.last_x = mx; g_win.last_y = my;
            }
            return 0;
        }
        case WM_KILLFOCUS:
            g_win.keys = 0; g_win.ldrag = 0; set_capture_mode(0);
            return 0;
        default:
            return DefWindowProcW(hwnd, msg, wp, lp);
    }
}

static void utf8_to_wide(const uint8_t *s, size_t len, wchar_t *dst, int cap) {
    if (!s || len == 0) { dst[0] = L'\0'; return; }
    int n = MultiByteToWideChar(CP_UTF8, 0, (const char *)s, (int)len, dst, cap - 1);
    dst[n > 0 ? n : 0] = L'\0';
}

int32_t win32_window_open(const uint8_t *title, size_t title_len, uint32_t width, uint32_t height) {
    memset(&g_win, 0, sizeof(g_win));
    g_win.hinst = GetModuleHandleW(NULL);
    g_win.width = width ? width : 1280u;
    g_win.height = height ? height : 720u;
    WNDCLASSW wc; memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = win_proc; wc.hInstance = g_win.hinst;
    wc.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    wc.lpszClassName = L"McHyperBloodWindow";
    RegisterClassW(&wc);
    RECT r = { 0, 0, (LONG)g_win.width, (LONG)g_win.height };
    AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, FALSE);
    wchar_t wtitle[256];
    utf8_to_wide(title, title_len, wtitle, 256);
    g_win.hwnd = CreateWindowExW(
        0, wc.lpszClassName, wtitle[0] ? wtitle : L"MC Hyper Blood Client",
        WS_OVERLAPPEDWINDOW | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT,
        r.right - r.left, r.bottom - r.top, NULL, NULL, g_win.hinst, NULL);
    return g_win.hwnd ? 0 : -1;
}

int32_t win32_window_poll(uint8_t *out, size_t out_len) {
    if (!g_win.hwnd || !out || out_len < 40u) return 0;
    MSG msg;
    while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    uint32_t flags =
        (g_win.closed ? 1u : 0u) | (g_win.resized ? 2u : 0u) | (g_win.captured ? 4u : 0u) |
        (g_win.lmb_clicked ? 8u : 0u) | (g_win.rmb_clicked ? 16u : 0u) | (g_win.toggle_fly ? 32u : 0u) |
        (g_win.toggle_f3 ? 64u : 0u) | (g_win.toggle_inv ? 128u : 0u) | (g_win.escape_pressed ? 256u : 0u) |
        (g_win.drop_pressed ? 512u : 0u) | (g_win.swap_offhand ? 1024u : 0u);
    uint32_t cursor_xy = ((uint32_t)(g_win.last_x & 0xFFFF)) | (((uint32_t)(g_win.last_y & 0xFFFF)) << 16u);
    uint32_t vals[10] = {
        flags, g_win.keys, g_win.width, g_win.height,
        (uint32_t)g_win.mouse_dx, (uint32_t)g_win.mouse_dy,
        (uint32_t)g_win.scroll_delta, g_win.hotbar_key,
        g_win.buttons_held, cursor_xy
    };
    g_win.resized = g_win.mouse_dx = g_win.mouse_dy = g_win.scroll_delta = 0;
    g_win.lmb_clicked = g_win.rmb_clicked = g_win.toggle_fly = g_win.toggle_f3 = 0;
    g_win.toggle_inv = g_win.escape_pressed = g_win.drop_pressed = g_win.swap_offhand = 0;
    g_win.hotbar_key = 0;
    memcpy(out, vals, sizeof(vals));
    return g_win.closed ? 0 : 1;
}

int32_t win32_window_poll_chat(uint8_t *out, size_t out_len) {
    if (!out || out_len == 0 || g_win.chat_len == 0) return 0;
    size_t n = g_win.chat_len < out_len ? g_win.chat_len : out_len;
    memcpy(out, g_win.chat_queue, n);
    g_win.chat_len = 0;
    return (int32_t)n;
}

int32_t win32_window_set_title(const uint8_t *title, size_t title_len) {
    if (!g_win.hwnd) return -1;
    wchar_t wtitle[256];
    utf8_to_wide(title, title_len, wtitle, 256);
    return SetWindowTextW(g_win.hwnd, wtitle) ? 0 : -1;
}

uint64_t win32_window_hinstance(void) { return (uint64_t)(uintptr_t)g_win.hinst; }
uint64_t win32_window_hwnd(void) { return (uint64_t)(uintptr_t)g_win.hwnd; }

int32_t win32_window_close(void) {
    set_capture_mode(0);
    if (g_win.hwnd) { DestroyWindow(g_win.hwnd); g_win.hwnd = NULL; }
    g_win.closed = 1;
    return 0;
}
#else
int32_t win32_window_open(const uint8_t *t, size_t l, uint32_t w, uint32_t h) { (void)t; (void)l; (void)w; (void)h; return -1; }
int32_t win32_window_poll(uint8_t *o, size_t l) { (void)o; (void)l; return 0; }
int32_t win32_window_poll_chat(uint8_t *o, size_t l) { (void)o; (void)l; return 0; }
int32_t win32_window_set_title(const uint8_t *t, size_t l) { (void)t; (void)l; return -1; }
uint64_t win32_window_hinstance(void) { return 0; }
uint64_t win32_window_hwnd(void) { return 0; }
int32_t win32_window_close(void) { return 0; }
#endif
