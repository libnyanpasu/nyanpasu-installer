"""Forces a wgpu backend for the Iced PoC in a vGPU Sandbox: python sandbox/iced_backend_probe.py dx12|vulkan."""

import sys, time, subprocess
sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
import run_sandbox as rs
backend = sys.argv[1]
started = time.time()
sid = rs.wsb("start", "--config", rs.config("Enable"), timeout=300).get("Id")
c = subprocess.Popen(["wsb", "connect", "--id", sid], env=rs.ENV, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    while time.time() - started < 180:
        if rs.wsb("exec", "--id", sid, "-r", "ExistingLogin", "-c", "cmd /c exit 0").get("ExitCode") == 0:
            break
        time.sleep(3)
    cmd = (rf'cmd /c "set WGPU_BACKEND={backend}&& xcopy /e /i /q C:\bench\dist\iced C:\local\iced >nul && '
           rf'C:\bench\tools\bench.exe start --candidate iced-{backend}=C:\local\iced\poc-iced.exe --runs 3 --warmup 0 '
           rf'--settle-ms 1000 --tag sandbox-vgpu-backend --out C:\bench\out\backend.jsonl > C:\bench\out\backend-{backend}.txt 2>&1"')
    r = rs.wsb("exec", "--id", sid, "-r", "ExistingLogin", "-c", cmd, timeout=300)
    print(backend, r.get("ExitCode", str(r.get("error"))[:160]), f"{time.time()-started:.0f}s", flush=True)
finally:
    rs.wsb("stop", "--id", sid); c.kill()
