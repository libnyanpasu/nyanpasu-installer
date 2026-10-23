#!/usr/bin/env bash
# Cold start (plan §4.4): standby list purged before every launch. The bench process stays
# unelevated and purges through gsudo with a cache session limited to its own PID; approve the
# single UAC prompt when it appears.
set -euo pipefail
B=target/release/bench.exe
D=target/dist
$B start --candidate win32=$D/win32/poc-win32.exe --candidate slint=$D/slint/poc-slint.exe \
  --candidate iced=$D/iced/poc-iced.exe --candidate iced-soft=$D/iced-soft/poc-iced.exe \
  --candidate reactor=$D/reactor/poc-reactor.exe \
  --runs 10 --warmup 0 --settle-ms 2000 --cold --gsudo-cache \
  --purge-cmd gsudo --purge-cmd "$(cygpath -w "$PWD/$B")" --purge-cmd purge \
  --tag cold --out results/cold.jsonl
