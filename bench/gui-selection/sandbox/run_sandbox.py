"""Clean-system first launch in Windows Sandbox (plan §4.3). One candidate per Sandbox boot.

Usage: python sandbox/run_sandbox.py [--reps N] [--vgpu Enable|Disable] [label ...]

Drives the `wsb` CLI: start a fresh Sandbox, open a session with `wsb connect` (a logged-on
desktop is required for GUI measurements), run run-in-sandbox.cmd through `wsb exec`, then stop.
`LogonCommand` is not used: it did not run for Sandboxes started this way. Proxy variables are
removed for `wsb`, whose local gRPC connection otherwise fails through an HTTP proxy.
"""

import argparse
import json
import os
import shutil
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "target" / "dist"
TOOLS = ROOT / "target" / "sandbox-tools"
OUT = ROOT / "results" / "sandbox"
EXES = {
    "win32": "poc-win32.exe",
    "slint": "poc-slint.exe",
    "iced": "poc-iced.exe",
    "iced-soft": "poc-iced.exe",
    "reactor": "poc-reactor.exe",
    "reactor-pruned": "poc-reactor.exe",
    "reactor-fd": "poc-reactor.exe",
}
ENV = {k: v for k, v in os.environ.items() if "proxy" not in k.lower()}


def wsb(*args: str, timeout: float = 120) -> dict:
    result = subprocess.run(
        ["wsb", *args, "--raw"], capture_output=True, env=ENV, timeout=timeout
    )
    text = result.stdout.decode("utf-8", "replace")
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return {"error": text + result.stderr.decode("utf-8", "replace")}


def config(vgpu: str) -> str:
    def mapped(host: Path, sandbox: str, read_only: bool) -> str:
        return (
            f"<MappedFolder><HostFolder>{host}</HostFolder><SandboxFolder>{sandbox}</SandboxFolder>"
            f"<ReadOnly>{str(read_only).lower()}</ReadOnly></MappedFolder>"
        )

    return (
        "<Configuration>"
        f"<vGPU>{vgpu}</vGPU><Networking>Disable</Networking>"
        "<MappedFolders>"
        + mapped(DIST, r"C:\bench\dist", True)
        + mapped(TOOLS, r"C:\bench\tools", True)
        + mapped(OUT, r"C:\bench\out", False)
        + "</MappedFolders></Configuration>"
    )


def stop_all() -> None:
    for env in wsb("list").get("WindowsSandboxEnvironments", []):
        sandbox_id = env.get("Id") if isinstance(env, dict) else env
        wsb("stop", "--id", sandbox_id)


def run_one(label: str, tag: str, rep: int, vgpu: str) -> str:
    started = time.time()
    sandbox_id = wsb("start", "--config", config(vgpu), timeout=300).get("Id")
    if not sandbox_id:
        return "start failed"
    connect = subprocess.Popen(
        ["wsb", "connect", "--id", sandbox_id],
        env=ENV,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        # Wait for the logged-on session.
        while time.time() - started < 180:
            if wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", "cmd /c exit 0").get("ExitCode") == 0:
                break
            time.sleep(3)
        command = (
            rf'cmd /c "C:\bench\tools\run-in-sandbox.cmd {label} {EXES[label]} {tag} {rep}'
            rf' > C:\bench\out\log-{tag}-{label}-{rep}.txt 2>&1"'
        )
        result = wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", command, timeout=600)
        # `wsb exec` can return early with a transport error while the script keeps running.
        done = OUT / f"done-{tag}-{label}-{rep}.txt"
        while not done.exists() and time.time() - started < 420:
            time.sleep(2)
        status = result.get("ExitCode", str(result.get("error", ""))[:200].replace("\n", " "))
        return f"exec {status}; {'done' if done.exists() else 'NOT DONE'} in {time.time() - started:.0f}s"
    finally:
        wsb("stop", "--id", sandbox_id)
        connect.kill()


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--reps", type=int, default=3)
    parser.add_argument("--vgpu", default="Enable")
    parser.add_argument("labels", nargs="*", default=["win32", "slint", "iced", "iced-soft", "reactor"])
    args = parser.parse_args()

    if TOOLS.exists():
        shutil.rmtree(TOOLS)
    TOOLS.mkdir(parents=True)
    shutil.copy2(ROOT / "target" / "release" / "bench.exe", TOOLS)
    shutil.copy2(ROOT / "target" / "release" / "fake-app.exe", TOOLS)
    shutil.copy2(ROOT / "target" / "payload" / "update-32.bin", TOOLS)
    for name in ("shot.ps1", "run-in-sandbox.cmd"):
        shutil.copy2(ROOT / "sandbox" / name, TOOLS)
    OUT.mkdir(parents=True, exist_ok=True)
    tag = "sandbox-vgpu" if args.vgpu == "Enable" else "sandbox-novgpu"

    stop_all()
    for rep in range(args.reps):
        for label in args.labels:
            if (OUT / f"done-{tag}-{label}-{rep}.txt").exists():
                continue
            print(f"{tag} {label} rep {rep}: {run_one(label, tag, rep, args.vgpu)}", flush=True)
            time.sleep(5)


if __name__ == "__main__":
    main()
