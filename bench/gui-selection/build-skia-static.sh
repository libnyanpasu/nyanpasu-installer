#!/usr/bin/env bash
# rust-skia publishes no static-CRT binaries, so skia-bindings builds Skia from source; it needs LLVM.
set -euo pipefail
cd "$(dirname "$0")"
export LLVM_HOME="${LLVM_HOME:-G:/scoop/apps/llvm/current}"
# Skia's dependencies have paths beyond MAX_PATH; enable long paths for this build only.
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.longpaths GIT_CONFIG_VALUE_0=true
# Skia looks for the Windows SDK under C:/Program Files (x86) unless told otherwise.
export SKIA_GN_ARGS="${SKIA_GN_ARGS:-win_sdk=\"D:/Windows Kits/10\"}"
# Ninja fails past MAX_PATH, so the target directory sits near the drive root.
start=$(date +%s)
cargo build --release -p poc-render --no-default-features --features skia --target-dir "${SKIA_TARGET_DIR:-G:/nsk}" --config "build.rustc-wrapper=''"
echo "build_seconds=$(( $(date +%s) - start ))"
cp "${SKIA_TARGET_DIR:-G:/nsk}/release/poc-render.exe" target/stage/poc-render-skia.exe
ls -l target/stage/poc-render-skia.exe
