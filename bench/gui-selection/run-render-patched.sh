#!/usr/bin/env bash
# Host renderer benchmark with the vendored Slint patches (gui-report.md §11.8): run after
# `STAGE=target/stage-patched build-render.sh`; leave the machine idle.
set -euo pipefail
B=target/release/bench.exe
S=target/stage-patched
C=(--candidate software=$S/poc-render-software.exe
   --candidate femtovg=$S/poc-render-femtovg.exe
   --candidate femtovg-wgpu=$S/poc-render-femtovg-wgpu.exe
   --candidate skia=$S/poc-render-skia.exe
   --candidate skia-opengl=$S/poc-render-skia-opengl.exe
   --candidate skia-software=$S/poc-render-skia.exe --candidate-arg skia-software=--renderer --candidate-arg skia-software=skia-software
   --candidate vello=$S/poc-render-vello.exe
   --candidate comp-hardware=$S/poc-render-software-comp.exe --candidate-arg comp-hardware=--comp-hardware
   --candidate comp=$S/poc-render-software-comp.exe)
$B start "${C[@]}" --runs 10 --warmup 2 --settle-ms 2000 --measure-ms 10000 --tag animated --out results/render-patched-animated.jsonl
$B start "${C[@]}" --arg --static --runs 5 --warmup 1 --settle-ms 2000 --measure-ms 10000 --tag static --out results/render-patched-static.jsonl
