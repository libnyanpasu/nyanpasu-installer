"""Drive only our Windows Sandbox instance; never execute fixture installers on the host.

First prepare the inputs as described in docs/testing.md. wsb exec returns an exit
code, not stdout: guest stdout/stderr and screenshots go to the writable mapping.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parents[3]
ENV = {key: value for key, value in os.environ.items() if "proxy" not in key.lower()}


def wsb(*args, timeout=120):
    result = subprocess.run(
        ["wsb", *args, "--raw"], capture_output=True, env=ENV, timeout=timeout
    )
    output = result.stdout.decode("utf-8", "replace")
    if not output.strip() and result.returncode == 0:
        return {"CommandExitCode": 0}
    try:
        return json.loads(output)
    except json.JSONDecodeError:
        return {"error": output + result.stderr.decode("utf-8", "replace"), "CommandExitCode": result.returncode}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, default=ROOT / "target/e2e-sandbox/input")
    parser.add_argument("--out", type=Path, default=ROOT / "target/e2e-sandbox/results")
    parser.add_argument("--vgpu", choices=["Enable", "Disable"], default="Enable")
    parser.add_argument("--script", choices=["guest.ps1", "production.ps1"], default="guest.ps1")
    parser.add_argument("--scenario", choices=["update", "kill", "foreign", "interactive", "tauri1"], default="update")
    parser.add_argument("--networking", choices=["Enable", "Disable"], default="Disable")
    parser.add_argument("--timeout", type=int, default=600)
    args = parser.parse_args()
    source = args.input.resolve(strict=True)
    assert (source / "SANDBOX-ONLY.txt").is_file(), "prepare the Sandbox fixture first"
    args.out.mkdir(parents=True, exist_ok=True)
    out = args.out.resolve()
    assert not (out / "done.json").exists(), "use a new output directory for each run"

    def mapping(host, guest, readonly):
        return (f"<MappedFolder><HostFolder>{escape(str(host))}</HostFolder>"
                f"<SandboxFolder>{guest}</SandboxFolder><ReadOnly>{readonly}</ReadOnly></MappedFolder>")

    config = (f"<Configuration><vGPU>{args.vgpu}</vGPU><Networking>{args.networking}</Networking>"
              "<MappedFolders>" + mapping(source, r"C:\e2e-input", "true")
              + mapping(Path(__file__).parent, r"C:\e2e-tools", "true")
              + mapping(out, r"C:\e2e-output", "false") + "</MappedFolders></Configuration>")
    started = wsb("start", "--config", config)
    (out / "start.json").write_text(json.dumps(started, indent=2), encoding="utf-8")
    sandbox_id = started.get("Id")
    if not sandbox_id:
        raise RuntimeError(f"wsb start failed; see {out / 'start.json'}")
    connect = subprocess.Popen(["wsb", "connect", "--id", sandbox_id], env=ENV,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 180
        while wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", "cmd /c exit 0").get("ExitCode") != 0:
            if time.monotonic() >= deadline:
                raise RuntimeError("No ExistingLogin desktop after 180s; open wsb connect interactively")
            time.sleep(2)
        command = (r'cmd /c "powershell.exe -NoProfile -ExecutionPolicy Bypass -File '
                   f'C:\\e2e-tools\\{args.script}' + (f' -Scenario {args.scenario}' if args.script == 'production.ps1' else '') + r' > C:\e2e-output\guest.log 2>&1"')
        result = wsb("exec", "--id", sandbox_id, "-r", "ExistingLogin", "-c", command, timeout=args.timeout)
        (out / "exec.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        # A transient gRPC failure may return before the guest command completes.
        deadline = time.monotonic() + 300
        while not (out / "done.json").exists() and time.monotonic() < deadline:
            time.sleep(2)
        if not (out / "done.json").exists():
            raise RuntimeError(f"Guest did not finish; inspect {out / 'guest.log'}")
        status = json.loads((out / "done.json").read_text(encoding="utf-8-sig"))
        print(json.dumps(status, indent=2))
        if not status.get("passed"):
            raise RuntimeError(f"Sandbox checks failed; inspect {out / 'guest.log'}")
    finally:
        (out / "stop.json").write_text(json.dumps(wsb("stop", "--id", sandbox_id)), encoding="utf-8")
        connect.terminate()
        connect.wait(timeout=10)


if __name__ == "__main__":
    main()
