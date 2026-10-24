"""Where a candidate's CPU goes while it animates: per-thread CPU over a window, grouped by the
module each thread started in (the main thread runs Slint and the renderer; driver threads start
in the graphics driver's DLL).

Usage: python thread_cpu.py [--settle S] [--window S] EXE [ARG ...]
"""

import argparse
import ctypes
import subprocess
import time
from collections import defaultdict
from ctypes import wintypes

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll")

# 64-bit handles and pointers need explicit prototypes; ctypes defaults to C int.
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.OpenThread.restype = wintypes.HANDLE
kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.GetThreadTimes.argtypes = [wintypes.HANDLE] + [ctypes.c_void_p] * 4
kernel32.Thread32First.argtypes = kernel32.Thread32Next.argtypes = [wintypes.HANDLE, ctypes.c_void_p]
ntdll.NtQueryInformationThread.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.ULONG, ctypes.c_void_p]
psapi.EnumProcessModulesEx.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
psapi.GetModuleInformation.argtypes = [wintypes.HANDLE, wintypes.HMODULE, ctypes.c_void_p, wintypes.DWORD]
psapi.GetModuleBaseNameW.argtypes = [wintypes.HANDLE, wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]

TH32CS_SNAPTHREAD = 0x4
THREAD_QUERY_INFORMATION = 0x40
PROCESS_QUERY_INFORMATION = 0x400
PROCESS_VM_READ = 0x10


class THREADENTRY32(ctypes.Structure):
    _fields_ = [
        ("dwSize", wintypes.DWORD),
        ("cntUsage", wintypes.DWORD),
        ("th32ThreadID", wintypes.DWORD),
        ("th32OwnerProcessID", wintypes.DWORD),
        ("tpBasePri", wintypes.LONG),
        ("tpDeltaPri", wintypes.LONG),
        ("dwFlags", wintypes.DWORD),
    ]


class MODULEINFO(ctypes.Structure):
    _fields_ = [("lpBaseOfDll", ctypes.c_void_p), ("SizeOfImage", wintypes.DWORD), ("EntryPoint", ctypes.c_void_p)]


def threads(pid: int) -> list[int]:
    snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
    entry = THREADENTRY32(dwSize=ctypes.sizeof(THREADENTRY32))
    ids = []
    ok = kernel32.Thread32First(snap, ctypes.byref(entry))
    while ok:
        if entry.th32OwnerProcessID == pid:
            ids.append(entry.th32ThreadID)
        ok = kernel32.Thread32Next(snap, ctypes.byref(entry))
    kernel32.CloseHandle(snap)
    return ids


def thread_info(tid: int) -> tuple[int, int] | None:
    """(CPU time in 100 ns units, start address)."""
    handle = kernel32.OpenThread(THREAD_QUERY_INFORMATION, False, tid)
    if not handle:
        return None
    times = [wintypes.FILETIME() for _ in range(4)]
    kernel32.GetThreadTimes(handle, *[ctypes.byref(t) for t in times])
    start = ctypes.c_void_p()
    # ThreadQuerySetWin32StartAddress
    ntdll.NtQueryInformationThread(handle, 9, ctypes.byref(start), ctypes.sizeof(start), None)
    kernel32.CloseHandle(handle)
    cpu = sum((t.dwHighDateTime << 32) | t.dwLowDateTime for t in times[2:])
    return cpu, start.value or 0


def modules(pid: int) -> list[tuple[int, int, str]]:
    process = kernel32.OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, False, pid)
    array = (wintypes.HMODULE * 2048)()
    needed = wintypes.DWORD()
    psapi.EnumProcessModulesEx(process, array, ctypes.sizeof(array), ctypes.byref(needed), 3)
    out = []
    for module in array[: needed.value // ctypes.sizeof(wintypes.HMODULE)]:
        info = MODULEINFO()
        psapi.GetModuleInformation(process, module, ctypes.byref(info), ctypes.sizeof(info))
        name = ctypes.create_unicode_buffer(260)
        psapi.GetModuleBaseNameW(process, module, name, 260)
        out.append((info.lpBaseOfDll or 0, info.SizeOfImage, name.value))
    kernel32.CloseHandle(process)
    return out


def owner(address: int, mods: list[tuple[int, int, str]]) -> str:
    for base, size, name in mods:
        if base <= address < base + size:
            return name
    return "?"


class DwmCounter:
    """dwm.exe's CPU, percent of one core, from the performance counter: the process itself
    refuses even limited queries from an unelevated caller."""

    def __init__(self) -> None:
        self.pdh = ctypes.WinDLL("pdh")
        self.query, self.counter = ctypes.c_void_p(), ctypes.c_void_p()
        self.pdh.PdhOpenQueryW(None, None, ctypes.byref(self.query))
        self.pdh.PdhAddEnglishCounterW(self.query, r"\Process(dwm)\% Processor Time", None, ctypes.byref(self.counter))
        self.pdh.PdhCollectQueryData(self.query)

    def finish(self) -> float:
        self.pdh.PdhCollectQueryData(self.query)

        class Value(ctypes.Structure):
            _fields_ = [("status", wintypes.DWORD), ("pad", wintypes.DWORD), ("value", ctypes.c_double)]

        value = Value()
        # PDH_FMT_DOUBLE | PDH_FMT_NOCAP100
        self.pdh.PdhGetFormattedCounterValue(self.counter, 0x200 | 0x8000, None, ctypes.byref(value))
        self.pdh.PdhCloseQuery(self.query)
        return value.value


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--settle", type=float, default=3.0)
    parser.add_argument("--window", type=float, default=10.0)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    process = subprocess.Popen(args.command)
    try:
        time.sleep(args.settle)
        # Toolhelp lists a process's threads in creation order; the first is the main thread.
        first_thread = threads(process.pid)[0]
        before = {tid: thread_info(tid) for tid in threads(process.pid)}
        dwm_counter = DwmCounter()
        time.sleep(args.window)
        dwm = dwm_counter.finish()
        after = {tid: thread_info(tid) for tid in threads(process.pid)}
        mods = modules(process.pid)
    finally:
        process.kill()
    per_module = defaultdict(float)
    for tid, info in after.items():
        if info is None:
            continue
        spent = info[0] - (before.get(tid) or (0, 0))[0]
        name = "main" if tid == first_thread else owner(info[1], mods)
        per_module[name] += spent / 1e7 / args.window * 100
    for name, pct in sorted(per_module.items(), key=lambda kv: -kv[1]):
        if pct >= 0.05:
            print(f"{pct:6.2f}%  {name}")
    print(f"{sum(per_module.values()):6.2f}%  total")
    print(f"{dwm:6.2f}%  dwm.exe (whole desktop)")


if __name__ == "__main__":
    main()
