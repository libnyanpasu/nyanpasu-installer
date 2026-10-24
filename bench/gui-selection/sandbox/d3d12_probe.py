"""Runs crates/d3d12-probe or crates/wgpu-probe in a Windows Sandbox with vGPU and prints how far
it got before the VM died or the probe finished (report §11.6):

  python sandbox/d3d12_probe.py [d3d12-probe | wgpu-probe [hwnd | visual]]"""

import shutil
import subprocess
import sys
import time

import run_sandbox as rs

SHARE = rs.ROOT / "target" / "d3d12-probe-share"


def main() -> None:
    if SHARE.exists():
        shutil.rmtree(SHARE)
    SHARE.mkdir(parents=True)
    probe, *extra = sys.argv[1:] or ["d3d12-probe"]
    shutil.copy2(rs.ROOT / "target" / "release" / f"{probe}.exe", SHARE)
    config = (
        "<Configuration><vGPU>Enable</vGPU><Networking>Disable</Networking><MappedFolders>"
        f"<MappedFolder><HostFolder>{SHARE}</HostFolder><SandboxFolder>C:\\probe</SandboxFolder>"
        "<ReadOnly>false</ReadOnly></MappedFolder></MappedFolders></Configuration>"
    )
    started = time.time()
    sandbox_id = rs.wsb("start", "--config", config, timeout=300).get("Id")
    connect = subprocess.Popen(
        ["wsb", "connect", "--id", sandbox_id], env=rs.ENV, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    try:
        while time.time() - started < 180:
            if rs.wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", "cmd /c exit 0").get("ExitCode") == 0:
                break
            time.sleep(3)
        result = rs.wsb(
            "exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c",
            rf"C:\probe\{probe}.exe C:\probe\log.txt {' '.join(extra)}", timeout=120,
        )
        time.sleep(5)
        ids = [e.get("Id") for e in rs.wsb("list").get("WindowsSandboxEnvironments", []) if isinstance(e, dict)]
        print("exec:", result.get("ExitCode", str(result.get("error", ""))[:200]))
        print("vm alive:", sandbox_id in ids)
        log = SHARE / "log.txt"
        print("steps:", log.read_text().splitlines() if log.exists() else "no log")
    finally:
        rs.wsb("stop", "--id", sandbox_id)
        connect.kill()


if __name__ == "__main__":
    main()
