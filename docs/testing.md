# Installer verification

Run from the repository root on Windows 11 with the workspace nightly toolchain:

```powershell
python vendor/slint/vendor.py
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


## Card G production simulation (2026-10-24)

The new `sandbox/production.ps1` is separate from card E's fake-application UI
fixture. It runs the **released** rc.1 NSIS setup and an installer packed from the
released rc.2 main executable, all eight sidecars and all five resources. The
source assets and real `tauri.conf.json` are read-only inputs: preparation copies
and hashes them, overrides only the version to `2.0.0-rc.2`, and uses
`sandbox/production-installer.toml` (the configuration in design §7.2). Released
binaries already marked `__TAURI_BUNDLE_TYPE_VAR_NSS` are accepted unchanged.
The resulting installed files are checked against the extracted release hashes.

Host verification uses fakes for proxy/ownership/elevation decisions, a private
throwaway registry key for native binary-value roundtrips, and unique fake-product
names for the ignored host matrix. **No host test calls the WinINet adapter, runs
the real product, installs/removes its service, or kills its processes.** All of
those operations below execute exclusively in the disposable Sandbox. TUN and
machine-wide UWP loopback exemptions are not changed by installer cleanup.

Preparation and execution (PowerShell; substitute the read-only asset directory
and installed Visual Studio redistributable directory):

```powershell
cargo build --release -p nyanpasu-installer -p nyanpasu-bundler --config "build.rustc-wrapper=''"
python crates/nyanpasu-installer-e2e/sandbox/prepare-production.py `
  --assets '<release-assets>' `
  --tauri G:/Programs/Rust/clash-nyanpasu/backend/tauri/tauri.conf.json `
  --stub target/release/nyanpasu-installer.exe `
  --bundler target/release/nyanpasu-bundler.exe `
  --vc-redist '<Visual Studio>/VC/Redist/MSVC/14.51.36231/vc_redist.x64.exe' `
  --out target/e2e-sandbox/production/input-v2
python crates/nyanpasu-installer-e2e/sandbox/run.py `
  --input target/e2e-sandbox/production/input-v2 `
  --out target/e2e-sandbox/production/update-repeat `
  --script production.ps1 --scenario update
```

Run `tauri1`, `kill`, `foreign`, and `interactive` in separate fresh Sandboxes and
new output directories. Only one Sandbox can run at a time on this machine.
Networking is disabled. Input/tools mappings are read-only; only evidence output
is writable. Never execute `production-setup.exe` or `old-nsis.exe` on the host.
`input-v2/inputs.json` records source, runtime, stub and setup SHA-256 hashes;
`input-v2/pack.log` records packaging. No source asset changed.

The guest supplies three complete first-start documents (`application.yaml`,
`clash-config.yaml`, `session-state.yaml`) in `%APPDATA%/Clash Nyanpasu/config`.
The first two checked-in YAML fixtures derive from the released application's
emitted documents, with system proxy/autostart enabled, silent start enabled,
update checks disabled, fixed test port 7890 and a test-only controller secret.
A partial application document or the absence of the other documents triggers
the application's migration dialog; those were harness errors, fixed before the
successful runs. App-generated integrations are captured before missing entries
are explicitly seeded to test removal of all four Run/StartupApproved values.

Production results (all paths relative to `target/e2e-sandbox/production/`):

| Scenario | Evidence | Result |
| --- | --- | --- |
| Real rc.1 `/S` → rc.2 Tauri 2 `/P /UPDATE /R /ARGS -- "a b" "/x"`, then `/S` uninstall | `update-12/` | Passed: graceful proxy restoration before relaunch, all released file hashes, record/registry takeover, replaced NSIS uninstaller, forwarded args, integrations/service retained through update; graceful uninstall, direct proxy, all four autostart values and owned HKCU/HKLM protocols removed, foreign clash handler/user file/app data preserved, service and ProgramData directory removed. |
| Fresh rc.2, forced app kill, missing service executable, `/S /DELETEAPPDATA` | `kill-01/` | Passed: dead proxy flags 3→1 by ResetSystemProxy; running service removed through SCM fallback; app data and AppDir pointer removed; arbitrary pointer target preserved. |
| Fresh rc.2, kill, user proxy `10.0.0.1:3128`, delete-data uninstall | `foreign-01/` | Passed: foreign proxy and foreign clash handler preserved, configured integrations/data removed. |
| Interactive real-identity uninstall | `interactive-01/` | Passed; confirm/progress/finished PNGs inspected at 1280x960 (200% scale, zh_CN). |
| Tauri 1 `/P /R /NS /UPDATE /ARGS -- a b`, then `/S` uninstall | `tauri1-01/` | Passed: same update/cleanup assertions, exact forwarded args, proxy 3→1→3. |

Every completed scenario has `done.json`, `guest.log`, `exec.json`, `stop.json`,
proxy snapshots, integration snapshots and installer logs. Success means
`done.json.passed=true`, guest exit 0 and successful Sandbox stop. The update's
`update-proxy-timeline.tsv` sampled WinINet every 10 ms and observed flags
3→1→3: the installer skips ResetSystemProxy during updates, so the middle state
is the application's own graceful restoration. `relaunched-process.json` records
the exact forwarded argument tail. `kill-01/uninstall-installer.log` explicitly
records `executable missing; SCM fallback` and the proxy flags before/after.
Both hidden task modes also execute a throwaway registry task and return checked
structured results (`elevated-task.json`, `user-task.json`) in each guest.

Findings and limits:

* The released service imports `VCRUNTIME140.dll`, absent from clean Sandbox.
  Without it, the app blocks waiting for `nyanpasu-service status --json` and a
  loader dialog. The official VC redistributable MSI also stalled in this guest
  (`update-09/redist-diagnostic.txt`). The successful simulation copies Microsoft's
  installed VC145 redistributable DLLs into **guest System32 only**. It does not
  modify the released binaries or add them to the installer payload. This was
  the Card G workaround; Card H below replaces it with the signed redistributable
  installed by the payload-derived dependency plugin.
* Service `install --user <SID> --nyanpasu-data-dir ... --nyanpasu-config-dir ...
  --nyanpasu-app-dir ...` registers the service; it does not start it. The harness
  follows with the service's `start` command and verifies Running. The existing
  optional `rpc stop-core` returns 1 for this test service configuration; the
  warning is logged, while graceful app shutdown and service uninstall/SCM cleanup
  succeed. Helpers are now bounded to 30 seconds so a loader hang cannot prevent
  SCM fallback indefinitely.
* The app's clap raw argument tail requires `--`. Arbitrary probe arguments
  without it caused immediate app exit (`update-11/`); forwarding itself was
  correct. Production simulations now use valid app arguments after `/ARGS`.
  Both original arbitrary-argument updater shapes also pass the fake-app host
  matrix, where the exact received argv and unelevated token are asserted.
* Sandbox reports `EnableLUA=0` and an elevated Explorer. Real UAC consent/refusal,
  an unelevated caller dispatching the single elevated batch, genuine medium-token
  user cleanup/relaunch, and an over-the-shoulder administrator account require a
  UAC-enabled disposable VM. The portable tests cover dispatch and interactive
  cancel/continue versus passive/silent warning policy. The guest proves the
  UAC-off in-process fallback and both task entry/result protocols, not consent.
* PAC ownership/foreign-PAC behavior and preservation of existing AUTO_DETECT are
  covered by memory fakes. The live Sandbox scenarios use static proxies. No live
  PAC or WinINet writes run on the host.
* Payload version is now 3; repackage with the matching stub. JSON records remain
  version 2 with defaulted new optional fields, but pre-release service records
  without the newly required SCM name must be regenerated. No claim is made for
  updating an already distributed version of this experimental record schema.

Final local checks: `cargo fmt --all --check`, strict workspace clippy and all 89 workspace tests pass (two opt-in tests ignored);
`cargo test -p nyanpasu-installer-e2e -- --ignored` with the final release stub
passes in 116.51 s, including StartupApproved and custom-pointer preservation.
Logs: `target/card-g-fmt-final.log`, `target/card-g-clippy-final.log`, `target/card-g-test-final.log`,
`target/card-g-host-final.log`. A stale serde_json metadata ICE was resolved with
`cargo clean -p serde_json --config "build.rustc-wrapper=''"`; the compiler reports
are retained under `target/`. `target/e2e-sandbox/production/results.json` indexes the five successful scenarios and hashes the reviewed screenshots. No commit or push was made.

## Card H — payload-derived Visual C++ v14 runtime

The Card G commands above now build Card H's **embed** variant. Use a new input
and evidence directory. Preparation hashes read-only release inputs, passes
`--vc-redist embed=<path>` and asserts the bundler reports **14.51.0.0 (x64)**.
The runtime installer is auxiliary and excluded from installed file hashes and
uninstall records. For the updater-sized alternative pass `--vc-mode download`.
The bundler itself now downloads by default and embeds only when asked (see the
design); the script keeps embedding because the Sandbox runs without a network
and without the runtime.
No runtime installer or real-product executable is executed on the host.

`production.ps1` no longer copies CRT DLLs into System32. In `update`/`tauri1`,
it installs the signed redist inside the fresh guest before establishing the
rc.1 baseline (rc.1's service also needs it), then checks our update's **skip** log.
In `kill`/`foreign`/`interactive`, it first asserts the runtime registry key is
absent, installs rc.2 with our installer, requires registry version >=14.51,
launches `clash-rs --version` with exit 0, and runs `/S /UPDATE` to prove the
already-present skip path. The remaining Card G application, service, proxy,
kill, SCM fallback and uninstall checks run unchanged. `kill` therefore supplies
the required clean fresh-install, service-start, dependent-core and skip evidence.

```powershell
python crates/nyanpasu-installer-e2e/sandbox/run.py `
  --input target/e2e-sandbox/card-h/final-embed-input `
  --out target/e2e-sandbox/card-h/kill-final --script production.ps1 --scenario kill
# Run update in another fresh Sandbox. Only one Sandbox at a time.
# For a prepared download input, also pass --networking Enable.
```

Evidence includes `inputs.json`, `pack.log`, `vc-runtime-after.json`,
`fresh-installer.log`, `runtime-present-installer.log`, `vc-core-stdout.txt`,
`update-installer.log`, `guest.log`, `done.json` and the existing Card G snapshots.
Networking remains disabled unless `run.py --networking Enable` is explicit.
The driver keeps input and tool mappings read-only and only evidence writable.
Sandbox has UAC disabled: actual consent/refusal still needs a UAC-enabled VM;
fakes cover declined elevation and all interactive/passive/silent decisions.

Unit tests cover PE descriptor parsing (case-insensitive runtime families,
non-importers, mixed linker versions), max/raise-only/skip policy, auxiliary
exclusion, both modes, registry view/version, exit 0/3010/1638/failure, missing or
old runtime on updates, acquisition/signature/elevation failures, and persistence
of reboot state in a finished session. Slint checks all messages and renders the
new step, failure prompt and reboot notice in all six languages and both themes.

Payload/locator version is **4**; old Card G version 3 setups are historical
artifacts. JSON install records remain version 2. Historical Card G CRT-copy
notes and evidence above describe those old runs only.

Card H verification (2026-10-24): `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`
pass (96 tests, two opt-in tests ignored). The requested ignored host E2E matrix
passes in 104.22 s with `NYANPASU_E2E_STUB=target/release/nyanpasu-installer.exe`.
Builds used `--config "build.rustc-wrapper=''"`, `CARGO_INCREMENTAL=0`, and the
workspace checks used `--target-dir target/card-h-check`: the existing debug tree
had an ICU metadata compiler ICE and a locked Slint macro DLL. The clean build
directory resolved both without changing the toolchain or killing host processes.
Logs are `target/card-h-{fmt,clippy,workspace-tests,host}.log`; previews are
`target/card-h-previews/`. Microsoft HEAD redirects/HTTP 200 are retained in
`target/card-h-vc-{x64,arm64}-head.txt`.

Real rc.2 packaging in both modes asserted 14.51.0.0/x64 and verified source hashes
were unchanged. Final inputs are `target/e2e-sandbox/card-h/final-embed-input/`
and `download-input/` (108,227,386 and 89,899,195 byte setup files respectively).
`target/e2e-sandbox/card-h/results.json` records artifact hashes and evidence.
The first `kill-01/` attempt hit the harness's old 180-second timeout after the
minimum-runtime MSI succeeded; the additional-runtime MSI was still running.
The harness now allows ten minutes and retains Microsoft's `dd_vcredist*` logs.
The final clean `kill-final/` run passed: 14.51.36231.0, redist exit 0,
`clash-rs 0.10.10`/exit 0, service Running, runtime skip on `/UPDATE`, and all
Card G forced-kill, proxy, SCM fallback and uninstall assertions.
The `update-final/` run also passed: guest redist establishes rc.1's baseline,
our real rc.2 update logs the runtime skip, and all original Tauri 2 forwarding,
proxy restoration/relaunch, service retention, hashes, takeover and uninstall
assertions pass. Both final embed scenarios ran with networking disabled.

The networking-enabled `download-final/` run passed all 44 fresh/kill checks.
Its log records `source=Download` and the permanent x64 URL, redist exit 0 and
14.51.36247.0 after installation; the dependent core, service, repeat-update skip
and cleanup checks all passed. Download mode was actually executed in Sandbox.

| Final scenario | Evidence under `target/e2e-sandbox/card-h/` | Result |
| --- | --- | --- |
| Clean fresh embed, then runtime-present `/UPDATE`, kill and uninstall | `kill-final/` | 44 checks passed; registry 14.51.36231.0, clash-rs 0.10.10/exit 0, service Running, skip logged. |
| Real rc.1 NSIS to rc.2 update; guest-installed runtime baseline | `update-final/` | 52 checks passed; runtime skip, service retained, original Card G assertions pass. |
| Clean fresh download with networking enabled, repeat update, kill and uninstall | `download-final/` | 44 checks passed; downloaded redist verified/executed, registry 14.51.36247.0, core/service work. |

Actual UAC consent/refusal is not exercised because Sandbox reports EnableLUA=0;
it remains covered by fakes pending a UAC-enabled VM. ARM64 download URLs and
metadata policy are covered, but no ARM64 guest execution was performed. No
commits, pushes, real-product host execution, host redistributable execution,
host service commands or host WinINet mutations were performed.

## Card J — dependency children and terminal progress

Workspace checks: fmt, strict Clippy and 106 tests pass; the ignored host matrix
passes with the release stub. The release stub grows from 8,955,392 to
8,991,744 bytes (+36,352).

Previews (`target/card-j-before/` → `target/card-j2-after/`): 276 existing PNGs are
byte-identical, 120 change on purpose and 60 are new (five dependency states × six
locales × two schemes). New cases render after all existing ones, so they cannot
shift the shared animation clock of unaffected spinners.

| Group | Images | Reason |
| --- | ---: | --- |
| passive-install, passive-uninstall, passiveprogress | 36 | Per-file percentage and byte detail. |
| progress, progress-prompt, progress-elevation-declined | 36 | Per-file detail, including behind prompts. |
| progress-log | 12 | Step-start lines, live line, following the log end. |
| progress-rollback | 12 | The WebView2 step becomes Dependencies; extraction detail. |
| progress-vc-runtime, progress-vc-runtime-failed | 24 | Dependencies parent with the VC child. |

Sandbox, VC embed input (derived minimum 14.51.0.0/x64, real rc.2 payload):

```powershell
python crates/nyanpasu-installer-e2e/sandbox/run.py --input target/e2e-sandbox/card-j/embed-input-2 --out target/e2e-sandbox/card-j/run-kill --script production.ps1 --scenario kill
python crates/nyanpasu-installer-e2e/sandbox/run.py --input target/e2e-sandbox/card-j/embed-input-2 --out target/e2e-sandbox/card-j/run-update --script production.ps1 --scenario update
```

Both pass. The guest's `Verify-SessionLog` selects the latest session in the
append-only log and asserts one VC `Checking` and one `Satisfied`/`Installed`
observation, no `Progress` or `Downloading` chunk lines on disk, and exactly one
`FileExtracted` per installed path of the record. It runs for the fresh install
(the runtime is installed: `Installed { version: Some("14.51.36231.0") }`), the
repeat update (runtime present, skipped) and the rc.1 → rc.2 update. On disk,
`StepStarted { CopyFiles }` precedes the first `FileStarted` (rerun in
`target/e2e-sandbox/card-j/run2-kill`).

## Card K — Mica backdrop

The render test adds six `backdrop-*` previews (welcome, progress with log, compact
update window; light and dark) and asserts the window is transparent (alpha 0) where
Mica shows through and the footer is a translucent layer. All 456 previews without
the backdrop are byte-identical to card J.

Sandbox (build 26100, real rc.2 setup from `target/e2e-sandbox/card-k/input`, guest
screenshots of the composited screen, `target/e2e-sandbox/card-k/vgpu-{on,off}/`):

| Session | Default | Transparency effects off |
| --- | --- | --- |
| vGPU on | Mica, tinted by the wallpaper | Solid system colour |
| vGPU off | Solid system colour | Solid system colour |

In no case does the window show the windows behind it. High contrast and builds
before 22621 keep the opaque background; neither was run here.

## Card L — Windows 11 layering and the welcome illustration

All previews change: the page header and footer sit on the window base and the
content on a translucent layer, so no preview stays byte-identical to card K. The
backdrop previews now assert that the base is transparent (alpha 0 in the footer
corner) and that the content layer is translucent. The welcome page in every locale
keeps its 640×480 size; the footer spans the window, so the longest button labels
(ja, ru) fit beside the language box.

On the host (build 26300, test-product setup, active window), the welcome page
draws Mica in the title bar, the footer and around the illustration, and the
content layer shows as a lighter band, matching WinUI Gallery's content area.

## Card M — Acrylic before Windows 11 22H2, off when saving power

No Windows 10 or build 22000 machine was available. On the host (build 26300) a
local, uncommitted override forced the acrylic path: the test-product setup opened
with the accent applied (footer pixels follow what is behind the window instead of
the solid base), and its title bar stays the system's because only Mica covers the
frame. On AC power with no saver, `saving()` is false and the backdrop stays on.
Not run: switching to battery or toggling energy saver while the window is open,
the transparency-effects switch, and dragging on 1903+/22000, where the accent
policy is known to lag.


## Card N — Details on a card, copied from where they are shown

The progress, finished and failed pages show their details on a WinUI card under a
"Details" title, with "Open log location" and "Copy" beside it; the footers keep only
the details toggle and the primary action, and the log path is no longer shown.
Previews in all six locales and both schemes keep their size, and the longest labels
(ja, ru) fit on the title row. The progress page's details fill the content layer.
Not run: clicking either button in a real window (the clipboard and Explorer are not
reachable from the headless render test).

## Card O — The finish animation

The finished-install previews show the logo at rest after the entrance. On the host
(build 26300, release test binary, a temporary ignored probe that showed the
finished page in a real window for 12 s and was not committed), process CPU time
was 2.86 s with an endless sway, 1.73 s with a PNG in place of the SVG, 1.20 s with
only a plain rectangle animating, and 0.12 s for the static uninstall page. With
the sway settling after two periods: 1.41 s over 12 s and 1.48 s over 24 s, so
nothing redraws once it rests.

The composed logo that replaced this animation (see the design) was checked in a
vGPU Windows Sandbox (3840x2160, 200%) with a test-product setup, clicking through
a quick install and capturing the window from the screen: the blurred entrance,
the sway, four clicks shaking and settling, the logo leaving with the details and
entering again when they close, Tab showing the focus visual and Space shaking,
and the dark colours when the setup starts in dark mode. One capture of 136 was
blank white in the first run; 234 captures over three more click-and-settle rounds
had none. Not checked: a live switch between light and dark (the broadcast setting
change did not reach the window in the Sandbox), moving to a monitor with another
scale, and Windows 10 before 1803.
