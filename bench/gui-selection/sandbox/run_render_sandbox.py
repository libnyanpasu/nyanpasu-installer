"""Renderer benchmark in Windows Sandbox: clean-system first launch, warm launches and animation
CPU, with vGPU on or off. One candidate per Sandbox boot.

Usage: python sandbox/run_render_sandbox.py [--reps N] [--vgpu Enable|Disable] [label ...]

Reuses run_sandbox.py's `wsb` helpers, but never stops Sandboxes it did not start.
"""

import argparse
import shutil
import subprocess
import time

import run_sandbox
from run_sandbox import ENV, ROOT, wsb

DIST = ROOT / "target" / "dist-render"
TOOLS = ROOT / "target" / "sandbox-tools-render"
OUT = ROOT / "results" / "sandbox-render"
STAGE = ROOT / "target" / "stage"
# label: (directory to stage from, executable, renderer override)
CANDIDATES = {
    "software": ("poc-render-software.exe", "poc-render-software.exe", None),
    "femtovg": ("poc-render-femtovg.exe", "poc-render-femtovg.exe", None),
    "femtovg-wgpu": ("poc-render-femtovg-wgpu.exe", "poc-render-femtovg-wgpu.exe", None),
    "skia": ("poc-render-skia.exe", "poc-render-skia.exe", None),
    "skia-opengl": ("poc-render-skia.exe", "poc-render-skia.exe", "skia-opengl"),
    "skia-software": ("poc-render-skia.exe", "poc-render-skia.exe", "skia-software"),
    "vello": ("poc-render-vello.exe", "poc-render-vello.exe", None),
    "wpf": ("poc-wpf-sc", "poc-wpf.exe", None),
    "wpf-fd": ("poc-wpf", "poc-wpf.exe", None),
}
# Built with the vendored Slint patches (STAGE=target/stage-patched build-render.sh).
PATCHED = {
    "software": ("poc-render-software.exe", "poc-render-software.exe", None),
    "femtovg": ("poc-render-femtovg.exe", "poc-render-femtovg.exe", None),
    "femtovg-wgpu": ("poc-render-femtovg-wgpu.exe", "poc-render-femtovg-wgpu.exe", None),
    "skia": ("poc-render-skia.exe", "poc-render-skia.exe", None),
    "skia-opengl": ("poc-render-skia-opengl.exe", "poc-render-skia-opengl.exe", None),
    "skia-software": ("poc-render-skia.exe", "poc-render-skia.exe", "skia-software"),
    "vello": ("poc-render-vello.exe", "poc-render-vello.exe", None),
    "comp": ("poc-render-software-comp.exe", "poc-render-software-comp.exe", None),
}


def stage() -> None:
    if DIST.exists():
        shutil.rmtree(DIST)
    for label, (source, _, _) in CANDIDATES.items():
        target = DIST / label
        if (STAGE / source).is_dir():
            shutil.copytree(STAGE / source, target)
        else:
            target.mkdir(parents=True)
            shutil.copy2(STAGE / source, target)


def run_one(label: str, tag: str, rep: int, vgpu: str) -> str:
    started = time.time()
    run_sandbox.DIST, run_sandbox.TOOLS, run_sandbox.OUT = DIST, TOOLS, OUT
    sandbox_id = wsb("start", "--config", run_sandbox.config(vgpu), timeout=300).get("Id")
    if not sandbox_id:
        return "start failed"
    connect = subprocess.Popen(
        ["wsb", "connect", "--id", sandbox_id], env=ENV,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        while time.time() - started < 180:
            if wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", "cmd /c exit 0").get("ExitCode") == 0:
                break
            time.sleep(3)
        _, exe, renderer = CANDIDATES[label]
        command = (
            rf'cmd /c "C:\bench\tools\run-render-in-sandbox.cmd {label} {exe} {tag} {rep} {renderer or ""}'
            rf' > C:\bench\out\log-{tag}-{label}-{rep}.txt 2>&1"'
        )
        result = wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", command, timeout=600)
        done = OUT / f"done-{tag}-{label}-{rep}.txt"
        while not done.exists() and time.time() - started < 420:
            # A crashed Sandbox VM disappears from `wsb list`.
            ids = [e.get("Id") for e in wsb("list").get("WindowsSandboxEnvironments", []) if isinstance(e, dict)]
            if sandbox_id not in ids:
                return f"SANDBOX GONE after {time.time() - started:.0f}s"
            time.sleep(3)
        status = result.get("ExitCode", str(result.get("error", ""))[:200].replace("\n", " "))
        return f"exec {status}; {'done' if done.exists() else 'NOT DONE'} in {time.time() - started:.0f}s"
    finally:
        wsb("stop", "--id", sandbox_id)
        connect.kill()


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--reps", type=int, default=2)
    parser.add_argument("--vgpu", default="Enable")
    parser.add_argument("--patched", action="store_true")
    parser.add_argument("labels", nargs="*")
    args = parser.parse_args()
    global STAGE, OUT, CANDIDATES
    if args.patched:
        STAGE, OUT, CANDIDATES = ROOT / "target" / "stage-patched", ROOT / "results" / "sandbox-render-patched", PATCHED
    args.labels = args.labels or list(CANDIDATES)

    stage()
    if TOOLS.exists():
        shutil.rmtree(TOOLS)
    TOOLS.mkdir(parents=True)
    shutil.copy2(ROOT / "target" / "release" / "bench.exe", TOOLS)
    for name in ("shot.ps1", "run-render-in-sandbox.cmd"):
        shutil.copy2(ROOT / "sandbox" / name, TOOLS)
    OUT.mkdir(parents=True, exist_ok=True)
    tag = "vgpu" if args.vgpu == "Enable" else "novgpu"
    for rep in range(args.reps):
        for label in args.labels:
            if (OUT / f"done-{tag}-{label}-{rep}.txt").exists():
                continue
            print(f"{tag} {label} rep {rep}: {run_one(label, tag, rep, args.vgpu)}", flush=True)
            time.sleep(5)


if __name__ == "__main__":
    main()
