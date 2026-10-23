#!/usr/bin/env bash
# Host measurements that need no elevation (plan §4.2, §4.5, §4.7). Run from this directory.
set -euo pipefail
B=target/release/bench.exe
D=target/dist
C=(--candidate win32=$D/win32/poc-win32.exe --candidate slint=$D/slint/poc-slint.exe
   --candidate iced=$D/iced/poc-iced.exe --candidate iced-soft=$D/iced-soft/poc-iced.exe
   --candidate reactor=$D/reactor/poc-reactor.exe)
$B start "${C[@]}" --runs 20 --warmup 2 --settle-ms 2000 --tag warm --out results/warm.jsonl
$B start "${C[@]}" --runs 10 --warmup 1 --settle-ms 300 --probe screen --tag warm-screen --out results/warm-screen.jsonl
$B progress "${C[@]}" --runs 5 --payload target/payload/install-64.bin --work target/work --rate-mib 32 --out results/progress.jsonl
$B handoff "${C[@]}" --runs 10 --payload target/payload/update-32.bin --fake-app target/release/fake-app.exe --work target/work --shutdown-ms 1000 --out results/handoff.jsonl
