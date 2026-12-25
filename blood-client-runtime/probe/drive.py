"""Run a game window on a hidden desktop and drive it with posted input.

usage: drive.py <log> <seconds> <script> <argv...>
<script> is `;`-separated `at=action`, `at` seconds after launch: `click:x,y` (client pixels), `key:F2`,
`hold:W:seconds`, `mouse:left|right`, `focus:on`. With DRIVE_AFTER="<file>|<text>" set, `at` counts from the moment
<file> contains <text> instead.
"""
import ctypes as C, ctypes.wintypes as W, msvcrt, os, subprocess, sys, time

log, seconds, script, argv = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4:]
u32, k32 = C.WinDLL("user32", use_last_error=True), C.WinDLL("kernel32", use_last_error=True)
u32.CreateDesktopW.restype = W.HANDLE
u32.SetThreadDesktop.argtypes = [W.HANDLE]
u32.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]
u32.EnumDesktopWindows.argtypes = [W.HANDLE, C.c_void_p, W.LPARAM]
k32.WaitForSingleObject.argtypes = [W.HANDLE, W.DWORD]


class SI(C.Structure):
    _fields_ = [("cb", W.DWORD), ("r", W.LPWSTR), ("desktop", W.LPWSTR), ("title", W.LPWSTR)] + \
        [(n, W.DWORD) for n in "x y xs ys xc yc fill flags".split()] + \
        [("show", W.WORD), ("cb2", W.WORD), ("res2", C.c_void_p), ("i", W.HANDLE), ("o", W.HANDLE), ("e", W.HANDLE)]


class PI(C.Structure):
    _fields_ = [("p", W.HANDLE), ("t", W.HANDLE), ("pid", W.DWORD), ("tid", W.DWORD)]


desktop = u32.CreateDesktopW("blood-probe", None, None, 0, 0x10000000, None)
assert desktop and u32.SetThreadDesktop(desktop), C.get_last_error()


def window(pid):
    found = []

    @C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
    def each(h, _):
        owner = W.DWORD()
        u32.GetWindowThreadProcessId(W.HWND(h), C.byref(owner))
        name = C.create_unicode_buffer(64)
        u32.GetClassNameW(W.HWND(h), name, 64)
        if owner.value == pid and name.value.startswith(("GLFW", "SDL")):
            r = W.RECT()
            u32.GetClientRect(W.HWND(h), C.byref(r))
            title = C.create_unicode_buffer(64)
            u32.GetWindowTextW(W.HWND(h), title, 64)
            print("window %s %r %dx%d visible=%d" % (name.value, title.value, r.right, r.bottom, u32.IsWindowVisible(W.HWND(h))), flush=True)
            if u32.IsWindowVisible(W.HWND(h)) and r.right >= 640:
                found.append(h)
        return True

    u32.EnumDesktopWindows(desktop, C.cast(each, C.c_void_p), 0)
    return found[-1] if found else None


KEYS = {"F2": (0x71, 0x3C), "ESC": (0x1B, 0x01), "W": (0x57, 0x11), "F3": (0x72, 0x3D)}


def act(h, what):
    kind, arg = what.split(":", 1)
    if kind == "focus":
        for m, w in ((0x1C, 1), (0x6, 1), (0x7, 0)):
            u32.PostMessageW(h, m, w, 0)
    elif kind == "mouse":
        down, up, w = (0x201, 0x202, 1) if arg == "left" else (0x204, 0x205, 2)
        u32.PostMessageW(h, down, w, 240 << 16 | 427)
        time.sleep(0.05)  # a tap: holding repeats the place or break every few ticks
        u32.PostMessageW(h, up, 0, 240 << 16 | 427)
    elif kind == "click":
        x, y = map(int, arg.split(","))
        at = y << 16 | x
        for message, w in ((0x200, 0), (0x201, 1), (0x202, 0)):
            u32.PostMessageW(h, message, w, at)
            time.sleep(0.3)
    else:
        arg, held = (arg.split(":") + ["0.1"])[:2]
        vk, scan = KEYS[arg]
        u32.PostMessageW(h, 0x100, vk, 1 | scan << 16)
        time.sleep(float(held))
        u32.PostMessageW(h, 0x101, vk, 1 | scan << 16 | 0xC0000000)


todo = sorted((float(a.split("=")[0]), a.split("=")[1]) for a in script.split(";") if a)
with open(log, "wb") as out:
    handle = msvcrt.get_osfhandle(out.fileno())
    k32.SetHandleInformation(W.HANDLE(handle), 1, 1)
    info = SI(cb=C.sizeof(SI), desktop="blood-probe", flags=0x100, o=handle, e=handle)
    made = PI()
    line = C.create_unicode_buffer(subprocess.list2cmdline(argv))
    assert k32.CreateProcessW(None, line, None, None, True, 0x08000000, None, None, C.byref(info), C.byref(made)), C.get_last_error()
    start = time.time()
    after = os.environ.get("DRIVE_AFTER")
    t0 = None if after else start
    while k32.WaitForSingleObject(made.p, 200) and time.time() - start < seconds:
        if t0 is None:
            path, text = after.split("|", 1)
            if os.path.exists(path) and text in open(path, errors="replace").read():
                t0 = time.time()
                print("trigger %.1f" % (t0 - start), flush=True)
        if t0 and todo and time.time() - t0 >= todo[0][0]:
            at, what = todo.pop(0)
            h = window(made.pid)
            if h:
                act(h, what)
            print("at %.1f %s window=%s" % (time.time() - start, what, bool(h)), flush=True)
    k32.TerminateProcess(made.p, 124)
    code = W.DWORD()
    k32.GetExitCodeProcess(made.p, C.byref(code))
print("exit", code.value)
