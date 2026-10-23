"""Clean and incremental release build times per PoC (plan §4.8), plus opt-level 3 sizes.

Each PoC gets its own target directory and the rustc wrapper is disabled, so no build reuses
another's artifacts. Dependencies are already downloaded; reactor's NuGet packages are already in
the local cache, so its first-build download is not included.
"""

import json
import shutil
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
RESULTS = ROOT / "results"
NO_WRAPPER = ["--config", 'build.rustc-wrapper=""']
BUILDS = [
    ("poc-win32", []),
    ("poc-slint", []),
    ("poc-iced", []),
    ("poc-iced", ["--no-default-features", "--features", "soft"]),
    ("poc-reactor", []),
]


def cargo(args: list[str], target_dir: Path | None = None) -> float:
    env = None
    if target_dir is not None:
        import os

        env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir))
    started = time.perf_counter()
    subprocess.run(["cargo", *args, "--quiet"], cwd=ROOT, env=env, check=True)
    return time.perf_counter() - started


def main() -> None:
    with (RESULTS / "buildtime.jsonl").open("a", encoding="utf-8") as out:
        for crate, features in BUILDS:
            name = crate + ("-soft" if features else "")
            target = ROOT / "target" / "buildtime" / name
            shutil.rmtree(target, ignore_errors=True)
            build = ["build", "--release", "-p", crate, *features, *NO_WRAPPER]
            clean = cargo(build, target)
            (ROOT / "crates" / crate / "src" / "main.rs").touch()
            incremental = cargo(build, target)
            record = {"tag": "buildtime", "crate": name, "clean_s": round(clean, 1), "incremental_s": round(incremental, 1)}
            print(json.dumps(record), flush=True)
            out.write(json.dumps(record) + "\n")

    o3 = ROOT / "target" / "release-o3"
    with (RESULTS / "size-o3.jsonl").open("a", encoding="utf-8") as out:
        for crate, features in BUILDS:
            name = crate + ("-soft" if features else "")
            cargo(["build", "--profile", "release-o3", "-p", crate, *features])
            exe = o3 / f"{crate}.exe"
            record = {"tag": "size-o3", "exe": name, "bytes": exe.stat().st_size}
            print(json.dumps(record), flush=True)
            out.write(json.dumps(record) + "\n")


if __name__ == "__main__":
    main()
