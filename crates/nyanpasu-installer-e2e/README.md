# Windows installer E2E fixtures

Unpublished test tooling for cards E/G. See [docs/testing.md](../../docs/testing.md)
for safety boundaries, coverage, Sandbox preparation, evidence and release checks.

```powershell
cargo test -p nyanpasu-installer-e2e -- --ignored --nocapture
```

This builds a real stub, packs unique test-product installers with the bundler
library and runs CurrentUser scenarios against real Windows adapters. The fake
application records handoff arguments, elevation and cwd. Each scenario owns its
temporary files, HKCU keys, test-only integrations, shortcuts and app-data paths
through a cleanup guard. Normal workspace tests leave this matrix ignored.

`prepare-sandbox` packs a separate real-identity fixture without executing it;
only `sandbox/run.py` may launch it, inside Windows Sandbox. `webview-probe`
queries the production runtime detector without installing anything.

Card G's `sandbox/prepare-production.py` copies the released rc.2 binaries into
Tauri's bundle layout and packs them with `production-installer.toml`. Inputs are
hashed before/after and never executed on the host. `sandbox/production.ps1` runs
only in a fresh Sandbox: real rc.1 NSIS takeover, both updater argument shapes,
graceful shutdown, forced-kill proxy recovery, service/SCM cleanup, foreign proxy
preservation and interactive uninstall captures. Its WinINet probes must never
be sourced on the host. Use `sandbox/run.py --script production.ps1 --scenario
update|tauri1|kill|foreign|interactive` with a separate output directory per run;
see the guide for the required input preparation and VC++ runtime prerequisite.
