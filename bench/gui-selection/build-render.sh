#!/usr/bin/env bash
# Builds poc-render once per renderer feature into target/stage/poc-render-<feature>.exe.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p target/stage
for feature in "${@:-software femtovg femtovg-wgpu skia vello}"; do
  for f in $feature; do
    cargo build --release -p poc-render --no-default-features --features "$f" --config "build.rustc-wrapper=''"
    cp target/release/poc-render.exe "target/stage/poc-render-$f.exe"
  done
done
ls -l target/stage/poc-render-*.exe
