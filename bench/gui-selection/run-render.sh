#!/usr/bin/env bash
# Renderer benchmark on the host (docs/benchmark/gui-report.md §11). Run from this directory
# after build-render.sh, build-render-extra.sh and the WPF publish; leave the machine idle.
set -euo pipefail
B=target/release/bench.exe
S=target/stage
C=(--candidate software=$S/poc-render-software.exe
   --candidate femtovg=$S/poc-render-femtovg.exe
   --candidate femtovg-wgpu=$S/poc-render-femtovg-wgpu.exe
   --candidate skia=$S/poc-render-skia.exe
   --candidate skia-opengl=$S/poc-render-skia.exe --candidate-arg skia-opengl=--renderer --candidate-arg skia-opengl=skia-opengl
   --candidate skia-software=$S/poc-render-skia.exe --candidate-arg skia-software=--renderer --candidate-arg skia-software=skia-software
   --candidate vello=$S/poc-render-vello.exe
   --candidate wpf=$S/poc-wpf/poc-wpf.exe)
# First frame and memory with the logo animating, then 10 s of animation.
$B start "${C[@]}" --runs 10 --warmup 2 --settle-ms 2000 --measure-ms 10000 --tag animated --out results/render-animated.jsonl
# The same page standing still: what the renderer costs when nothing moves.
$B start "${C[@]}" --arg --static --runs 5 --warmup 1 --settle-ms 2000 --measure-ms 10000 --tag static --out results/render-static.jsonl
