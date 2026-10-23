"""Lists the Windows App Runtime packages present in a fresh Sandbox: python sandbox/appx_probe.py."""

import sys, time, subprocess
sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
import run_sandbox as rs
started = time.time()
sid = rs.wsb("start", "--config", rs.config("Enable"), timeout=300).get("Id")
c = subprocess.Popen(["wsb", "connect", "--id", sid], env=rs.ENV, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    while time.time() - started < 180:
        if rs.wsb("exec", "--id", sid, "-r", "ExistingLogin", "-c", "cmd /c exit 0").get("ExitCode") == 0:
            break
        time.sleep(3)
    cmd = (r'powershell -NoProfile -Command "& { Get-AppxPackage -AllUsers -Name Microsoft.WindowsAppRuntime* | '
           r'Sort-Object Name, Version | Format-Table Name, Version, Architecture, IsFramework -AutoSize | Out-String -Width 200; '
           r'[Environment]::OSVersion.Version.ToString() } > C:\bench\out\appruntime-clean.txt"')
    print(rs.wsb("exec", "--id", sid, "-r", "ExistingLogin", "-c", cmd, timeout=120))
finally:
    rs.wsb("stop", "--id", sid); c.kill()
