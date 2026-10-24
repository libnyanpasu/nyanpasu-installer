"""Unpack the Slint crates we patch and apply our patches on top.

Usage:
  python vendor/slint/vendor.py         unpack into vendor/slint/crates and apply patches/*.patch
  python vendor/slint/vendor.py diff    print the crates' changes against the release, as a patch
  python vendor/slint/vendor.py diff 0003   ... against the release with the patches before 0003

The archives come from Cargo's download cache when present, otherwise from crates.io, and are
checked against the checksums Cargo.lock records for them. `[patch.crates-io]` entries point at
vendor/slint/crates/<name>-<version>, which is not committed.
"""

import hashlib
import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

# Crate name and version → sha256 of the .crate, as in Cargo.lock. Unpacked into crates/<name>-<version>.
CRATES = {
    ("i-slint-backend-winit", "1.18.1"): "dae4fcf1b19e9cb109984d2af87d2b9485388c619265bff71dd523133888bee2",
    ("i-slint-core", "1.18.1"): "ed2ea15059d70bc31b1a8b1eb4c34f2c5df04cb7e53f36179b43c0261231d646",
    ("i-slint-renderer-anyrender", "1.18.1"): "87c76e3ac9b737b35e33a99a790057986eab0ea16f4627b690b6b03bc99e58af",
    ("i-slint-renderer-femtovg", "1.18.1"): "eb0de504d57cdadf80c2abf7bcb8b7135a3716aee1f41b6ebb90ea93e3649d7c",
    ("i-slint-renderer-skia", "1.18.1"): "dc9c1cf02385f1d26fc1f423544e52390a8e5c2d89420a8042aa94b4fe109d1f",
    ("i-slint-renderer-software", "1.18.1"): "2f8c641e138a2cc96537cac4481f5c7c8bb8dcc66d09acaed269329c8738628a",
    # Slint's vello renderer is on wgpu 29, the others on 30.
    ("wgpu-hal", "29.0.4"): "97ace1c17727311c22a46e4e3faf56ea6de81af99dcc839bdfb54857b94d448d",
    ("wgpu-hal", "30.0.1"): "b6b7fb58561a792bc237628ba0792e332de418fefe145f13b5ed8201e6d52f58",
}

HERE = Path(__file__).resolve().parent
CRATES_DIR = HERE / "crates"
ROOT = HERE.parents[1]
PATCHES = HERE / "patches"


def archive(name: str, version: str) -> bytes:
    file = f"{name}-{version}.crate"
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    for cached in sorted((cargo_home / "registry" / "cache").glob(f"*/{file}")):
        return cached.read_bytes()
    with urllib.request.urlopen(f"https://static.crates.io/crates/{name}/{file}") as response:
        return response.read()


def unpack(into: Path) -> None:
    if into.exists():
        shutil.rmtree(into)
    into.mkdir(parents=True)
    for (name, version), checksum in CRATES.items():
        data = archive(name, version)
        actual = hashlib.sha256(data).hexdigest()
        if actual != checksum:
            sys.exit(f"{name}-{version}.crate: sha256 {actual}, expected {checksum}")
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tar:
            tar.extractall(into, filter="data")


def patch(into: Path, before: str | None = None) -> None:
    for patch in sorted(PATCHES.glob("*.patch")):
        if before is not None and patch.name >= before:
            break
        print(f"applying {patch.name}", file=sys.stderr)
        # From the repository root when inside it: there git apply skips paths outside the
        # working directory.
        inside = into.is_relative_to(ROOT)
        directory = [f"--directory={into.relative_to(ROOT).as_posix()}"] if inside else []
        subprocess.run(
            ["git", "apply", "--whitespace=nowarn", *directory, str(patch)],
            cwd=ROOT if inside else into,
            check=True,
        )


def apply() -> None:
    unpack(CRATES_DIR)
    patch(CRATES_DIR)


def diff() -> None:
    with tempfile.TemporaryDirectory() as temp:
        temp = Path(temp)
        unpack(temp / "a")
        if len(sys.argv) > 2:
            patch(temp / "a", sys.argv[2])
        shutil.copytree(CRATES_DIR, temp / "b")
        result = subprocess.run(
            ["git", "diff", "--no-index", "--no-prefix", "--", "a", "b"],
            cwd=temp,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        # Bytes: on Windows, text-mode stdout would turn the patch into CRLF.
        sys.stdout.buffer.write(result.stdout.encode("utf-8"))


if __name__ == "__main__":
    {"diff": diff}.get(sys.argv[1] if len(sys.argv) > 1 else "", apply)()
