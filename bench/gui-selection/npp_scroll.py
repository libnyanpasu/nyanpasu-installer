"""Notepad++'s main-thread CPU under the input `poc-render --scroll` gives itself: a wheel notch
every 100 ms, or the scroll bar dragged a step every TICK seconds (4 ms). The drag is posted as
SCI_SETFIRSTVISIBLELINE, the ScrollTo call the thumb's SB_THUMBTRACK makes; the real drag runs in
Windows' modal scroll-bar loop, which posted mouse messages can't drive.

Use a portable copy (an empty doLocalConf.xml next to notepad++.exe) so the user's settings stay
untouched; its Default Style set to Cascadia Mono 9 pt matches poc-render's 12 px text, and
writeTechnologyEngine="0" in config.xml switches DirectWrite off for GDI.

Usage: python npp_scroll.py [--tick S] NPP_EXE FILE {wheel,drag}
"""

import argparse
import ctypes
import subprocess
import time
from ctypes import wintypes

import thread_cpu

user32 = ctypes.WinDLL("user32", use_last_error=True)
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.SendMessageW.restype = ctypes.c_ssize_t
ENUM_PROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

WM_MOUSEWHEEL = 0x020A
SCI_GETLINECOUNT = 2154
SCI_SETMARGINWIDTHN = 2242
SCI_SETWRAPMODE = 2268
SCI_SETFIRSTVISIBLELINE = 2613


def windows(pid: int, parent=None) -> list[tuple[int, str]]:
    """(handle, class) of the process's top-level windows, or of `parent`'s children."""
    found = []

    def visit(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        name = ctypes.create_unicode_buffer(64)
        user32.GetClassNameW(hwnd, name, 64)
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            found.append((hwnd, name.value))
        return True

    callback = ENUM_PROC(visit)
    if parent is None:
        user32.EnumWindows(callback, 0)
    else:
        user32.EnumChildWindows(parent, callback, 0)
    return found


def size(hwnd: int, client: bool = False) -> tuple[int, int]:
    r = wintypes.RECT()
    (user32.GetClientRect if client else user32.GetWindowRect)(hwnd, ctypes.byref(r))
    return r.right - r.left, r.bottom - r.top


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--tick", type=float, default=0.004)
    parser.add_argument("--window", type=float, default=4.0)
    parser.add_argument("exe")
    parser.add_argument("file")
    parser.add_argument("scenario", choices=["wheel", "drag"])
    args = parser.parse_args()
    process = subprocess.Popen([args.exe, "-multiInst", "-nosession", "-notabbar", "-noPlugin", "-ro", args.file])
    try:
        frame = view = None
        for _ in range(100):
            time.sleep(0.1)
            frames = [h for h, name in windows(process.pid) if name == "Notepad++"]
            views = frames and [h for h, name in windows(process.pid, frames[0]) if name == "Scintilla"]
            if views:
                frame, view = frames[0], max(views, key=lambda h: size(h)[0] * size(h)[1])
                break
        assert view, "no Scintilla view"
        send = lambda message, w=0, l=0: user32.SendMessageW(view, message, w, l)
        send(SCI_SETWRAPMODE, 1)
        for margin in range(3):
            send(SCI_SETMARGINWIDTHN, margin, 0)
        # poc-render's text area at 200%: about 1216 x 800 device pixels.
        for _ in range(3):
            (w, h), (frame_w, frame_h) = size(view, True), size(frame)
            user32.SetWindowPos(frame, 0, 100, 100, frame_w + 1216 - w, frame_h + 800 - h, 0x14)
            time.sleep(0.3)
        print(f"view {size(view, True)}, {send(SCI_GETLINECOUNT)} lines")
        r = wintypes.RECT()
        user32.GetWindowRect(view, ctypes.byref(r))
        point = (((r.top + r.bottom) // 2) << 16) | ((r.left + r.right) // 2)
        send(SCI_SETFIRSTVISIBLELINE, 0)
        time.sleep(1.0)
        main_thread = thread_cpu.threads(process.pid)[0]
        before = thread_cpu.thread_info(main_thread)[0]
        start, posts = time.perf_counter(), 0
        interval = 0.1 if args.scenario == "wheel" else args.tick
        while time.perf_counter() - start < args.window:
            if args.scenario == "wheel":
                user32.PostMessageW(view, WM_MOUSEWHEEL, (-120 & 0xFFFF) << 16, point)
            else:
                # Down 600 lines and back, two a step, as poc-render's thumb goes down 300 px and back.
                step = posts % 600
                user32.PostMessageW(view, SCI_SETFIRSTVISIBLELINE, 2 * (step if step < 300 else 600 - step), 0)
            posts += 1
            time.sleep(max(0.0, start + posts * interval - time.perf_counter()))
        elapsed = time.perf_counter() - start
        spent = thread_cpu.thread_info(main_thread)[0] - before
        print(f"{args.scenario}: {posts} posts in {elapsed:.2f} s, main thread {spent / 1e7 / elapsed * 100:.1f}%")
    finally:
        process.kill()


if __name__ == "__main__":
    main()
