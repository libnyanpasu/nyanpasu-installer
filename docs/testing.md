# Installer verification

Run from the repository root on Windows 11 with the workspace nightly toolchain:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --config "build.rustc-wrapper=''" -- -D warnings
cargo test --workspace --config "build.rustc-wrapper=''"
cargo test -p nyanpasu-installer-e2e --config "build.rustc-wrapper=''" -- --ignored --nocapture
```

The ignored test deliberately changes the current user's registry and shortcuts.
It builds the real dev stub, uses Cargo's compiled fake application, and calls the
bundler library. No NSIS compiler, Tauri checkout, network download, service, or
real Clash Nyanpasu process is needed. `--config` bypasses kache when it breaks
build scripts. Omitting it works with a functioning wrapper.

For faster packing, supply a newly built release stub; do not supply an old stub
when testing changes to core or startup:

```powershell
cargo build -p nyanpasu-installer --release --target x86_64-pc-windows-msvc --config "build.rustc-wrapper=''"
$env:NYANPASU_E2E_STUB = (Resolve-Path target/x86_64-pc-windows-msvc/release/nyanpasu-installer.exe).Path
cargo test -p nyanpasu-installer-e2e --config "build.rustc-wrapper=''" -- --ignored --nocapture
Remove-Item Env:NYANPASU_E2E_STUB
```

## Host isolation and assertions

`crates/nyanpasu-installer-e2e` is unpublished and test-only. Every scenario gets a
randomly suffixed `Nyanpasu E2E Test Only ...` product,
`invalid.nyanpasu.e2e....` identifier, test-only executable/process names and URL
scheme, and a unique temporary directory. Runtime checks reject other identities
at the launch boundary. The installer TOML has **no service section**. Run-value
and protocol cleanup uses only this test product's names. The fake app records
argv, token elevation, working directory and executable to `fake-app.json` beside
it (or `NYANPASU_E2E_APP_LOG`). The sibling fallback also works when de-elevation
does not inherit the caller's environment.

The guard removes its HKCU uninstall/preference/protocol keys, only its value in
the shared Run key, its known-folder shortcuts, both configured app-data
directories, logs and temporary installation inputs on normal return or unwind.
Children started by the harness have bounded waits and a kill/wait guard. Uninstall
uses a fixture-local TEMP/TMP, so asynchronous self-copy cleanup can be observed
without confusing another product's uninstaller with this test's child. Abrupt
termination of the entire test runner cannot run Rust destructors; CI uses a
throwaway runner. A failing assertion includes the unique identity/path.

The single ignored matrix runs these cases sequentially:

| Case | Assertions |
| --- | --- |
| Fresh `/S /CurrentUser /D=...` | Every installed payload hash/length, complete v2 record, sidecar suffix removal, resources, §6.2 registry strings/DWORDs/EstimatedSize, start-menu and default desktop links, AUMID |
| NSIS takeover, Tauri 2 | Exact `/P /UPDATE /R /ARGS "a b" "/x"`; NSIS-shaped preferences/uninstall registration and no record; old main removed, known resources replaced, branded bare uninstaller hash matches payload, unknown user file retained, integrations retained, no new shortcuts, app argv `['a b','/x']`, unelevated token (asserted when the harness itself is unelevated) and installed cwd |
| NSIS takeover, Tauri 1 | Exact `/P /R /NS /UPDATE /ARGS a b`; same checks, argv `['a','b']` |
| Our recorded update | Removed old resource disappears by record diff, new resource/version arrive, unknown user file and existing links/integrations survive |
| `uninstall.exe /S` | All recorded files, uninstall registration, owned links and test integrations disappear; unknown file and app data survive; temporary executable/directory eventually disappear |
| `uninstall.exe /S /DELETEAPPDATA` | Same checks, plus deletion of both configured app-data directories |
| Locked update | Acquire a no-sharing handle after StopProcesses while extraction is staging; nonzero exit, SHA-256 inventory of the entire previous file tree and registry byte/value equivalence; then seed an interrupted journal and verify the next update recovers it and succeeds |
| Denied downgrade | JSON override sets `allowDowngrades=false`; `/S /UPDATE` returns nonzero and the old tree/registry remain identical |
| Assertion failure cleanup | Inject an unwind after installing and seeding data/integrations; verify the guard removes the root, both data directories, product HKCU keys, Run value and shortcuts |

`/P` displays a small progress window in the two legacy updater cases. `/S` does
not. Expected locked-file and downgrade failures print diagnostics even when the
matrix passes. Historical NSIS files absent from the *current* known file set
remain user-owned; the test intentionally checks the known stale old-main name,
not arbitrary historical filenames.

The design leaves silent data deletion unspecified. Card E adds the public,
case-insensitive **`/DELETEAPPDATA`** switch. It initializes the existing
remove-data choice only for an uninstall workflow; setup ignores it. It survives
self-copy and elevated continuation. Without it, silent uninstall preserves data.
`/UPDATE` still preserves data/integrations regardless of this choice. Portable
CLI/wizard regressions cover the switch and the host matrix covers its effects.

## Windows Sandbox

The driver adapts `bench/gui-selection/sandbox/run_sandbox.py`: `wsb start`, a
logged-on desktop from `wsb connect`, then `wsb exec -r ExistingLogin`. It strips
all proxy environment variables from **wsb** commands to avoid the local gRPC
HTTP/2 proxy error. `exec` provides an exit code, so guest stdout/stderr is
redirected to the writable output mapping. It stops only the instance it created.
Input and script mappings are read-only; networking is disabled.

Prepare locally (packs only), then launch the isolated guest:

```powershell
cargo build -p nyanpasu-installer-e2e --bins --config "build.rustc-wrapper=''"
# Optional: set NYANPASU_E2E_STUB to a freshly built static-CRT release stub above.
cargo run -p nyanpasu-installer-e2e --bin prepare-sandbox --config "build.rustc-wrapper=''"
python crates/nyanpasu-installer-e2e/sandbox/run.py
# Repeat with a distinct result directory; --vgpu Disable is also supported.
python crates/nyanpasu-installer-e2e/sandbox/run.py --out target/e2e-sandbox/results-repeat
```

**Never run `SANDBOX-ONLY-real-setup.exe` on the host.** Preparation uses the
checked-in copy `fixtures/clash-tauri.conf.json` from the local Clash Nyanpasu
checkout (SHA-256
`a92a8c27b0878441b77345b975202adabb06bd4fb4d85183e9a92ad7e5f2e187`).
Its real name, identifier, main executable and externalBin layout are retained;
an override points to fake sidecars/resources, the fixture icon/license/fixed
runtime and both-scope policy. Plugin settings remain test-only, without service
actions. The guest refuses execution unless it is the clean WDAGUtilityAccount
desktop with the driver's mappings. This fixture is for UI inspection only and
must never be substituted into the host harness.

The guest exercises:

* Test-identity per-machine `/S /AllUsers` installation through `runas`, HKLM
  registration, AllUsers record, common start-menu/desktop links and uninstall.
  Sandbox starts elevated with UAC off: a real UAC consent prompt and the
  unelevated-parent/elevated-child continuation require a normal Windows VM.
* The production WebView2 detector with inbox registration, then with its three
  supported detection keys exported and temporarily removed, restored in
  `finally`. `webview-present.json` and `webview-absent.json` must report true and
  false. This simulates absent **detection**; it does not remove the inbox runtime
  or verify real embed/download bootstrapper installation. Use a disposable VM
  without WebView2 for those prerequisite tests.
* The actual packed real-identity installer, with client-area PrintWindow
  (`PW_CLIENTONLY | PW_RENDERFULLCONTENT`) PNGs for Welcome, Options, License,
  Progress, Finished, Maintenance, Failed, passive progress and Uninstall.
  Transient progress is stretched with a fake large resource. Failure is induced
  with a no-sharing file handle after process checks. A nonblank first visible
  frame is checked; the lead still reviews that each PNG shows its named screen.
  Mouse coordinates scale with the window's client size; rerun/review captures
  when the UI layout changes. These are window-content captures, not desktop
  screenshots or a first-frame latency benchmark.

Evidence lives under `target/e2e-sandbox/results*`: start/exec/stop JSON, guest.log,
done.json, WebView2 observations and PNGs. Missing `done.json` or a false `passed`
is a failure, not a skipped check. If desktop logon cannot be established, open
`wsb connect --id <id>` interactively and run the guest script through `wsb exec`
as above; preserve redirected output for the lead.

Windows 10, UAC consent and file picker/IME in an elevated window, real service
update/removal, actual WebView2 bootstrapper installation, and a previous nightly
through the real application's updater are remaining lead/integration checks.
Never use the real product or nyanpasu-service on this development host.

## CI and releases

Windows CI runs fmt, strict workspace clippy, workspace tests, and the ignored
host matrix on its throwaway machine. Linux CI continues to test/clippy format,
core without Windows adapters, and bundler.

`release.yml` triggers on `v*` tags and builds these assets with the locked
workspace dependency graph:

* `nyanpasu-installer-x86_64-pc-windows-msvc.exe`
* `nyanpasu-installer-aarch64-pc-windows-msvc.exe`
* `nyanpasu-bundler-x86_64-pc-windows-msvc.exe`
* `nyanpasu-bundler-x86_64-unknown-linux-gnu`

MSVC builds use the repository's static CRT settings. ARM64 uses nightly's
`-Zbuild-std=std,panic_abort` with rust-src, avoiding the prebuilt ARM64 std metadata
ICE found in card C. This is the same local workaround; see Cargo's
[build-std documentation](https://doc.rust-lang.org/cargo/reference/unstable.html#build-std).
Release CI itself must still be observed on the first tag. The publishing job
requires all four files, hashes the exact downloaded artifacts with `sha256sum`,
verifies the manifest, and uses `gh release create --verify-tag --generate-notes`.
`SHA256SUMS` uses `hash`, two spaces, filename (no binary `*` marker). A complete
rerun against an already-created release will fail creation; reconcile that
release deliberately. These are bare stubs/tools, not application updater
packages, Authenticode signatures or minisign signatures.

Locally validate both workflows with:

```powershell
actionlint .github/workflows/ci.yml .github/workflows/release.yml
```

## Card E local results (2026-10-24)

The complete default dev-stub host matrix, including cleanup after injected
assertion unwind, passed in 321.49 s. The release-stub matrix also passed.
Workspace fmt, strict clippy and workspace tests passed (80 tests, two opt-in
tests ignored). Both workflow files pass actionlint 1.7.12. Both x64 and ARM64
release stubs built locally; ARM64 used the build-std workaround above.

The complete Sandbox script passed non-interactively in
`target/e2e-sandbox/results-verified` (`exec.json` exit 0, `done.json` passed true,
`stop.json` exit 0):
per-machine install/uninstall through runas, WebView2 detected true with inbox
registration, false with detection keys hidden, and true after restoring them;
locked update failure and successful passive retry, interactive uninstall and
eventual self-copy deletion.
All ten PrintWindow PNGs were inspected and showed their named screen. Full UI
captures are 1280×960 and passive 880×300 on this guest (200% scale, zh_CN).
The guest had only the CLR-specific `vcruntime140*_clr0400.dll` files; the static
stub and probe ran without the redistributable. Real consent, actual absent-runtime
bootstrapper installation, and the manual/integration checks above remain for the
lead. The host never executed a real-identity installer or service.
