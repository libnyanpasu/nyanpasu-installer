# Windows installer E2E fixtures

Unpublished test tooling for card E. See [docs/testing.md](../../docs/testing.md)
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
