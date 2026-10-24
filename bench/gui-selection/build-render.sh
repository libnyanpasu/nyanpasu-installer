#!/usr/bin/env bash
# Builds poc-render once per feature set into $STAGE/poc-render-<features>.exe (commas become
# dashes). Skia builds use build-skia-static.sh's environment and target directory.
# PROFILE=release-o3 builds at opt-level 3; STAGE defaults to target/stage.
set -euo pipefail
cd "$(dirname "$0")"
profile="${PROFILE:-release}"
stage="${STAGE:-target/stage}"
mkdir -p "$stage"
for features in ${@:-software femtovg femtovg-wgpu skia skia-opengl vello software,comp}; do
  target=target
  if [[ $features == skia* ]]; then
    export LLVM_HOME="${LLVM_HOME:-G:/scoop/apps/llvm/current}"
    export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.longpaths GIT_CONFIG_VALUE_0=true
    export SKIA_GN_ARGS="${SKIA_GN_ARGS:-win_sdk=\"D:/Windows Kits/10\"}"
    target="${SKIA_TARGET_DIR:-G:/nsk}"
  fi
  cargo build --profile "$profile" -p poc-render --no-default-features --features "$features" \
    --target-dir "$target" --config "build.rustc-wrapper=''"
  cp "$target/$profile/poc-render.exe" "$stage/poc-render-${features//,/-}.exe"
done
ls -l "$stage"/poc-render-*.exe
