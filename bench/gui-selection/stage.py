"""Assemble each candidate's deliverable under target/dist and record its size.

Run after the release builds listed in README.md. A deliverable contains every file the PoC
needs on a clean Windows install; see docs/plan/2026-10-16-installer-gui-poc-benchmark.md §4.1.
"""

import json
import os
import lzma
import shutil
import sys
import tarfile
import time
from io import BytesIO
from pathlib import Path

ROOT = Path(__file__).resolve().parent
RELEASE = ROOT / "target" / "release"
STAGE = ROOT / "target" / "stage"
DIST = ROOT / "target" / "dist"
RESULTS = ROOT / "results"

def reactor_runtime_names() -> list[str]:
    """The list windows-reactor-setup copies next to the executable, plus the WebView2
    projection it always deploys."""
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    candidates = list(
        (cargo_home / "registry" / "src").glob("*/windows-reactor-setup-0.100.0/assets/runtime.txt")
    )
    if not candidates:
        sys.exit("windows-reactor-setup sources not found in the cargo registry")
    names = [l.strip() for l in candidates[0].read_text().splitlines() if l.strip()]
    return names + ["Microsoft.Web.WebView2.Core.dll"]


def copy_entry(src_dir: Path, name: str, dest: Path) -> None:
    matches = [p for p in src_dir.iterdir() if p.name.lower() == name.lower()]
    if not matches:
        raise FileNotFoundError(f"{name} not staged in {src_dir}")
    src = matches[0]
    if src.is_dir():
        shutil.copytree(src, dest / src.name)
    else:
        shutil.copy2(src, dest / src.name)


def stage() -> dict[str, Path]:
    if DIST.exists():
        shutil.rmtree(DIST)
    layouts = {
        "win32": [(RELEASE / "poc-win32.exe", "poc-win32.exe")],
        "slint": [(RELEASE / "poc-slint.exe", "poc-slint.exe")],
        "iced": [(STAGE / "poc-iced-gpu.exe", "poc-iced.exe")],
        "iced-soft": [(STAGE / "poc-iced-soft.exe", "poc-iced.exe")],
        "reactor": [(RELEASE / "poc-reactor.exe", "poc-reactor.exe")],
    }
    dirs = {}
    for label, files in layouts.items():
        dest = DIST / label
        dest.mkdir(parents=True)
        for src, name in files:
            shutil.copy2(src, dest / name)
        dirs[label] = dest

    for name in reactor_runtime_names():
        copy_entry(RELEASE, name, dirs["reactor"])

    # Pruned variant: no WebView2 projection, only en-US and zh-CN resource directories.
    pruned = DIST / "reactor-pruned"
    shutil.copytree(dirs["reactor"], pruned)
    (pruned / "Microsoft.Web.WebView2.Core.dll").unlink()
    for entry in pruned.iterdir():
        if entry.is_dir() and "-" in entry.name and entry.name.lower() not in ("en-us", "zh-cn"):
            shutil.rmtree(entry)
    dirs["reactor-pruned"] = pruned
    return dirs


def size(label: str, directory: Path) -> dict:
    files = [p for p in directory.rglob("*") if p.is_file()]
    raw = sum(p.stat().st_size for p in files)
    buf = BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as tar:
        for p in sorted(files):
            tar.add(p, arcname=str(p.relative_to(directory)))
    started = time.perf_counter()
    xz = lzma.compress(buf.getvalue(), preset=9 | lzma.PRESET_EXTREME)
    compress_s = time.perf_counter() - started
    started = time.perf_counter()
    lzma.decompress(xz)
    decompress_ms = (time.perf_counter() - started) * 1000
    return {
        "tag": "size",
        "label": label,
        "files": len(files),
        "bytes": raw,
        "exe_bytes": next(p.stat().st_size for p in files if p.suffix == ".exe"),
        "xz_bytes": len(xz),
        "xz_decompress_ms": round(decompress_ms, 1),
        "xz_compress_s": round(compress_s, 2),
    }


def main() -> None:
    dirs = stage()
    RESULTS.mkdir(exist_ok=True)
    with (RESULTS / "size.jsonl").open("a", encoding="utf-8") as out:
        for label, directory in dirs.items():
            record = size(label, directory)
            print(json.dumps(record))
            out.write(json.dumps(record) + "\n")
    o3 = RESULTS / "size-o3.jsonl"
    for exe in (ROOT / "target" / "release-o3").glob("*.exe"):
        record = {"tag": "size-o3", "exe": exe.name, "bytes": exe.stat().st_size}
        print(json.dumps(record))
        with o3.open("a", encoding="utf-8") as out:
            out.write(json.dumps(record) + "\n")


if __name__ == "__main__":
    main()
