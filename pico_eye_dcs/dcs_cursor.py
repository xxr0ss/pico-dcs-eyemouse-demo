"""Win32 DCS window locator, DPI-aware multi-monitor cursor injector, and global hotkeys."""

from __future__ import annotations

import ctypes
from ctypes import Structure, Union, byref, c_int, c_long, c_uint, c_ulong, c_ulonglong, c_ushort, c_void_p, c_wchar_p, sizeof
from dataclasses import dataclass
import threading
import winsound

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

# Virtual key codes (DCS-safe: no bare F1-F12 view keys!)
VK_LBUTTON = 0x01
VK_RBUTTON = 0x02
VK_MBUTTON = 0x04
VK_SHIFT = 0x10
VK_CONTROL = 0x11
VK_C = 0x43
VK_E = 0x45
VK_L = 0x4C
VK_M = 0x4D
VK_R = 0x52
VK_S = 0x53

# System metrics
SM_CXSCREEN = 0
SM_CYSCREEN = 1
SM_XVIRTUALSCREEN = 76
SM_YVIRTUALSCREEN = 77
SM_CXVIRTUALSCREEN = 78
SM_CYVIRTUALSCREEN = 79

# SendInput flags
INPUT_MOUSE = 0
MOUSEEVENTF_MOVE = 0x0001
MOUSEEVENTF_VIRTUALDESK = 0x4000
MOUSEEVENTF_ABSOLUTE = 0x8000

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000


class POINT(Structure):
    _fields_ = [("x", c_long), ("y", c_long)]


class RECT(Structure):
    _fields_ = [("left", c_long), ("top", c_long), ("right", c_long), ("bottom", c_long)]


class MOUSEINPUT(Structure):
    _fields_ = [
        ("dx", c_long),
        ("dy", c_long),
        ("mouseData", c_ulong),
        ("dwFlags", c_ulong),
        ("time", c_ulong),
        ("dwExtraInfo", c_ulonglong),
    ]


class _INPUT_UNION(Union):
    _fields_ = [("mi", MOUSEINPUT)]


class INPUT(Structure):
    _anonymous_ = ("u",)
    _fields_ = [("type", c_ulong), ("u", _INPUT_UNION)]


@dataclass(slots=True)
class WindowRect:
    left: int
    top: int
    width: int
    height: int
    label: str

    @property
    def valid(self) -> bool:
        return self.width > 10 and self.height > 10


def enable_per_monitor_dpi_awareness() -> None:
    """Ensure GetClientRect / SetCursorPos / SendInput use true physical pixels."""
    try:
        # DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = (HANDLE)-4
        user32.SetProcessDpiAwarenessContext(c_void_p(-4))
    except Exception:
        try:
            user32.SetProcessDPIAware()
        except Exception:
            pass


def beep_async(freq_hz: int, duration_ms: int, enabled: bool = True) -> None:
    if not enabled:
        return

    def _run() -> None:
        try:
            winsound.Beep(freq_hz, duration_ms)
        except Exception:
            pass

    threading.Thread(target=_run, daemon=True).start()


def get_cursor_pos() -> tuple[int, int]:
    pt = POINT()
    if user32.GetCursorPos(byref(pt)):
        return int(pt.x), int(pt.y)
    return 0, 0


def is_key_down(vk: int) -> bool:
    return bool(user32.GetAsyncKeyState(vk) & 0x8000)


def is_mouse_button_held() -> bool:
    return is_key_down(VK_LBUTTON) or is_key_down(VK_RBUTTON) or is_key_down(VK_MBUTTON)


def get_foreground_process_name() -> tuple[int, str]:
    hwnd = user32.GetForegroundWindow()
    if not hwnd:
        return 0, ""
    pid = c_ulong(0)
    user32.GetWindowThreadProcessId(c_void_p(hwnd), byref(pid))
    if not pid.value:
        return int(hwnd), ""
    hproc = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid.value)
    if not hproc:
        return int(hwnd), ""
    try:
        buf_len = c_ulong(512)
        buf = ctypes.create_unicode_buffer(512)
        if kernel32.QueryFullProcessImageNameW(c_void_p(hproc), 0, buf, byref(buf_len)):
            full = buf.value
            exe = full.rsplit("\\", 1)[-1]
            return int(hwnd), exe
    finally:
        kernel32.CloseHandle(c_void_p(hproc))
    return int(hwnd), ""


def get_client_rect_screen(hwnd: int, label: str) -> WindowRect | None:
    rc = RECT()
    if not user32.GetClientRect(c_void_p(hwnd), byref(rc)):
        return None
    pt = POINT(rc.left, rc.top)
    if not user32.ClientToScreen(c_void_p(hwnd), byref(pt)):
        return None
    w = int(rc.right - rc.left)
    h = int(rc.bottom - rc.top)
    if w <= 10 or h <= 10:
        return None
    return WindowRect(left=int(pt.x), top=int(pt.y), width=w, height=h, label=label)


def get_primary_monitor_rect() -> WindowRect:
    w = int(user32.GetSystemMetrics(SM_CXSCREEN))
    h = int(user32.GetSystemMetrics(SM_CYSCREEN))
    return WindowRect(left=0, top=0, width=w, height=h, label="Desktop")


def get_dcs_foreground_rect() -> WindowRect | None:
    hwnd, exe = get_foreground_process_name()
    if not hwnd:
        return None
    if exe.lower() == "dcs.exe":
        return get_client_rect_screen(hwnd, "DCS.exe")
    return None


def move_cursor(px: int, py: int, mode: str = "sendinput") -> None:
    """Move Windows cursor to exact physical pixel (px, py) across single or multi-monitor desktops."""
    if mode == "setcursorpos":
        user32.SetCursorPos(c_int(px), c_int(py))
        return

    vx = int(user32.GetSystemMetrics(SM_XVIRTUALSCREEN))
    vy = int(user32.GetSystemMetrics(SM_YVIRTUALSCREEN))
    vw = max(1, int(user32.GetSystemMetrics(SM_CXVIRTUALSCREEN)))
    vh = max(1, int(user32.GetSystemMetrics(SM_CYVIRTUALSCREEN)))

    # Map pixel center onto [0, 65535] virtual desktop space
    norm_x = int(round(((px - vx) + 0.5) * 65535.0 / vw))
    norm_y = int(round(((py - vy) + 0.5) * 65535.0 / vh))
    norm_x = max(0, min(65535, norm_x))
    norm_y = max(0, min(65535, norm_y))

    inp = INPUT()
    inp.type = INPUT_MOUSE
    inp.mi.dx = norm_x
    inp.mi.dy = norm_y
    inp.mi.mouseData = 0
    inp.mi.dwFlags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK
    inp.mi.time = 0
    inp.mi.dwExtraInfo = 0
    user32.SendInput(1, byref(inp), sizeof(INPUT))


class HotkeyTracker:
    """Edge-triggered DCS-safe global hotkeys (Ctrl+Shift+<key>, never triggers DCS F-key views)."""

    def __init__(self) -> None:
        self._prev: dict[int, bool] = {}

    def poll(self) -> list[str]:
        combo = is_key_down(VK_CONTROL) and is_key_down(VK_SHIFT)
        checks = [
            (VK_E, "toggle_pause"),
            (VK_C, "start_calibrate"),
            (VK_R, "recenter"),
            (VK_L, "toggle_lock"),
            (VK_S, "toggle_snap"),
            (VK_M, "toggle_inject_mode"),
        ]
        events: list[str] = []
        for vk, name in checks:
            pressed = combo and is_key_down(vk)
            if pressed and not self._prev.get(vk, False):
                events.append(name)
            self._prev[vk] = pressed
        return events
