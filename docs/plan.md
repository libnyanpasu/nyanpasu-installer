# Implementation plan

Source of truth for behaviour: [`docs/design.md`](design.md) (Chinese). This plan splits it into cards that can be implemented and reviewed independently. When this plan and the design disagree, the design wins; report the conflict instead of guessing.

## Conventions (all cards)

- **Rust**: edition 2024, pinned stable toolchain (`rust-toolchain.toml`), `rustfmt.toml` at the root. `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` must pass on Windows. Code that is not Windows-specific must also build on Linux (`cargo check --workspace --target x86_64-unknown-linux-gnu` is not required for the Windows-only crates, but `format`, `core` without its `windows` adapters, and `bundler` must compile and test on Linux).
- **Errors**: one snafu error type per module, variants named after the failed step and carrying context (path, value). No crate-wide catch-all enum, no stringly context, no `anyhow` in libraries. Binaries may report with `snafu::Report`.
- **No global mutable state**: no `static` `OnceLock`/`Lazy` services, no `lazy_static`. Dependencies are passed explicitly (constructors, function arguments).
- **Ports**: everything touching the OS (registry, file system beyond plain paths, processes, shell links, elevation, network, clock) sits behind a narrow trait owned by its consumer in `core`. Engine, wizard and plugins are tested with in-memory fakes; no sleeps in tests, no global fixtures.
- **Repetition from structure**: enumerate variants with `strum` (`EnumIter`/`VariantArray`/`FromRepr`) and `#[repr(u8)]` explicit discriminants where a wire value is needed; serialise with serde (+ postcard for binary). Do not hand-write `ALL` arrays, tag tables or per-field hashing.
- **Dependencies**: shared third-party crates go into `[workspace.dependencies]` in the root `Cargo.toml` and are referenced with `workspace = true`. Prefer `windows` 0.62 (as in `bench/gui-selection`) for Win32/COM; do not mix `winapi`.
- **Comments**: explain why, not what; match the density of the surrounding code. Doc comments on public items.
- **Safety rule for manual testing on the development machine**: the developer runs the real Clash Nyanpasu. Never run an installer built with the real product identity (`Clash Nyanpasu`, `moe.elaina.clash.nyanpasu`) on the host, never call `nyanpasu-service`, never kill processes by the real names, never touch `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Clash Nyanpasu` or the `clash`/`clash-nyanpasu` URL handlers. Host E2E uses the test product of card E (distinct name, identifier, process names, service path disabled). Real-identity runs happen only in Windows Sandbox.
- **Git**: agents do not commit or push; the lead reviews and commits each card. Do not touch files owned by another card.

## Cards and order

```text
A  format + bundler ───────────────┐
B1 core: args, wizard, engine ─────┼─► B2 core: Windows adapters, session facade ─► C slint frontend + stub binary ─► E E2E, CI, release ─► F clash-nyanpasu integration
                                   │
(A and B1 run in parallel; they own disjoint crates)
```

### A — `nyanpasu-installer-format` and `nyanpasu-bundler`

Design: §5.1–5.3, §7 (including §7.4 signing: the bundler does not sign updater artifacts).

`format`:

1. Placeholder: a 48-byte block (`magic: [u8; 8]`, `payload_offset: u64`, `payload_len: u64`, `version: u16`, `flags: u16`, reserved) with a distinctive magic. Provide `Placeholder::find(bytes) -> Option<usize>` (exactly one occurrence required; error if zero or several), `patch(bytes, offset, len)` and `read`. The stub embeds it through a `#[used] #[unsafe(link_section = ".nyanpld")]` static exported from this crate (a macro or a pub static the stub references) so the linker keeps it.
2. Payload: zstd stream; header = `InstallManifest` (postcard) with product metadata (product name, version, identifier, manufacturer, main binary name, install mode, allow downgrades, webview2 mode, installer options from `installer.toml`), the list of entries (relative path with `/` separators, length, SHA-256, kind: installed file / auxiliary such as the WebView2 bootstrapper or license text) followed by file contents in entry order. Writer API used by the bundler; streaming reader API used by core that verifies each file's hash while extracting, with progress callbacks (bytes done/total, current entry index).
3. Install record (`install-manifest.json`, JSON via serde): format version, product version, installed relative paths. Plus the "known NSIS file set" constructor input type (core builds it).
4. Tests: round trip; corrupted byte detected; truncated payload detected; placeholder find/patch with zero and two occurrences; manifest version mismatch rejected.

`bundler` (lib + `main.rs` CLI with `clap` derive):

1. `pack` command exactly as design §7.1 (`--tauri-config`, repeated `-c`, `--installer-config`, `--target`, `--app-dir`, `--stub`, `--webview2 embed|download|fixed[=dir]`, `--out`, `--sign-command`, `--updater-zip`). Add `--webview2-bootstrapper <path>` for `embed` (CI downloads it; the bundler never touches the network).
2. Config: parse `tauri.conf.json` (serde_json, only the fields listed in §7.1, unknown fields ignored), apply each `-c` override as RFC 7386 JSON merge patch in order, parse `installer.toml` exactly as design §7.2 (`[processes]`, optional `[service]`, `[app-data]`; keep the `{ProgramData}`-style placeholders unresolved in the manifest, core resolves them). Resolve `externalBin` names with the `-<target-triple>.exe` suffix the way tauri-bundler does and install them without the suffix; copy `resources` preserving relative layout.
3. Steps from §7.1 in that order: copy the main binary and patch the Tauri bundle-type marker (`__TAURI_BUNDLE_TYPE_VAR_UNK` → `__TAURI_BUNDLE_TYPE_VAR_NSS`, check tauri-bundler source for the exact byte strings and replace all occurrences; error if absent); run the sign command on sidecars, main binary; produce a signed `uninstall.exe` from the bare stub; build the payload; copy the stub, rewrite PE resources (icon group from the Tauri `icons/icon.ico`, `VERSIONINFO` product name, file/product version, description, copyright); append payload, patch placeholder; sign setup; optionally produce `.nsis.zip` containing the setup exe.
4. PE resources: try the `editpe` crate first (prove icon + version replacement in a test against a real PE built in the test, e.g. the stub or a tiny fixture). If it cannot, fall back to leaving resources as compiled and record the decision in `docs/design.md` §7.1.
5. Output layout and names (§7.1): `<out>/Clash Nyanpasu_<version>_<x64|arm64>-setup.exe` (from `productName`), `download` variant under `<out>/nsis-updater/`, `.nsis.zip` next to it. Names derive from the config, not hard-coded strings.
6. Tests: config merge (fixture configs mirroring clash-nyanpasu's `tauri.conf.json` and `overrides/fixed-webview2.conf.json`), externalBin suffix mapping for both triples, marker patching, end-to-end pack of a fake app directory with a fake stub binary that contains the placeholder (read back with `format`), sign command template substitution with a fake command, output names.

### B1 — `nyanpasu-installer-core`: arguments, wizard, engine, plugins (portable)

Design: §3.2, §4, §5.2, §6, §8.2–8.4. Windows adapters are B2; here only ports and fakes.

1. `cli`: NSIS-compatible parser per §6.4 (`/S`, `/P`, `/UPDATE`, `/R`, `/ARGS`, `/NS`, `/D=`, `/CurrentUser`, `/AllUsers`), case-insensitive, `GetOptions` value-termination rules, unknown options kept for logging. Plus hidden internal options for the elevated relaunch (`--nyanpasu-elevated`, carrying the chosen scope, directory and wizard choices) and the uninstaller self-copy (`--nyanpasu-uninstall-from <dir>`). Table-driven tests including the exact Tauri 2 (`/P /UPDATE /R /ARGS "a b" "/x"` quoting) and Tauri 1 (`/P /R /NS /UPDATE /ARGS a b`) command lines and trailing `installerArgs`.
2. `detect`: read the existing installation through a `Registry` port: scope (HKCU vs HKLM uninstall key), install dir (`Software\<manufacturer>\<product>` default value, falling back to `InstallLocation`), `DisplayVersion`, `MainBinaryName`, whether it is an NSIS install (no `install-manifest.json`) or ours. Version comparison with `semver` including prereleases (`2.0.0-rc.2`, `2.0.0-alpha+abc`).
3. `wizard`: pure state machine owning screen and choices (design §3.2, §6.1). Inputs: parsed args, detected install, manifest options. Screens: Welcome, Options, Maintenance, License, Progress, Finished, Failed, Uninstall (confirm), plus the passive progress mode. Transitions: next/back/customize/quick install, maintenance choice, downgrade policy, same-version uninstall, elevation requirement (per-machine scope, unwritable dir, existing per-machine install). Exhaustive unit tests of transitions.
4. `engine`: `Plan` construction from wizard choices; lifecycle phases and the `Plugin` trait exactly as §4.1–4.2 (`Phase` repr(u8) + strum); file transaction per §5.2 over an `Fs` port (staging dir, backup dir, rename into place, rollback on any failure, remove files absent from the new record, write `install-manifest.json`); NSIS takeover file set (§5.2/§8.4); registry writes (§6.2 keys and values, including `MultiUser.InstallMode` value naming, `QuietUninstallString`, `EstimatedSize`), shortcuts via a `Shell` port (start menu always unless `/NS`/update, desktop per choice or passive non-update, AUMID = identifier, retarget old main binary name), uninstall (only recorded files, shortcuts verified by target before deletion, registry removal). Progress and log events typed per §3.2 (no user-facing English strings except technical error details).
5. Built-in plugins from §4.4 (`StopCoreViaService`, `StopProcesses`, `RemoveService`, `RemoveIntegrations`, `RemoveAppData`, `WebView2`), configured from the manifest options (service path optional; process names; app data dirs). `AppHook` is protocol only — do not implement. `StopProcesses` asks through a `Prompter` port; the policy that answers automatically under `/P`/`/S` lives in core.
6. Tests: every phase abort and the rollback it triggers; rollback after each transaction step fails; update from an NSIS install leaves no stale files from the known set; uninstall leaves unrecorded user files; update mode keeps integrations; plugins against fakes.

### B2 — core: Windows adapters, session facade, headless runner

Design: §3.2, §6.3, §8.2–8.3.

1. Windows implementations of every port (cfg(windows) module): registry (64-bit view; WebView2 keys read in the 32-bit view as the NSIS template does), file system (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING`, delete-on-reboot), processes (Restart Manager for files under the install dir, then name-based termination; per-user scope only touches the current session), shell links (`IShellLinkW` + `IPropertyStore` AUMID, unpin via the same verb the NSIS template uses or skip with a recorded decision), elevation (relaunch with `runas` and wait, forward exit code; launch the app unelevated — port the proven code from `bench/gui-selection/crates/installer-core/src/elevation.rs`), WebView2 detection and install (embedded bootstrapper from the payload, or `URLDownloadToFileW` for `download`), known folders.
2. `Session` + `InstallerClient` (§3.2): a session thread owns the wizard and runs the engine on a worker thread; `InstallerClient` exposes domain methods and `subscribe()`/`snapshot()`; snapshots carry a revision; progress coalesced to ≤60 Hz; prompts block the worker until answered; cancellation before the transaction commits triggers rollback. Unit tests drive a session with fake ports end to end (install, update with prompt, failure + rollback, uninstall).
3. `run_headless(client)` for `/S`: drives the session to completion, writes errors to the attached console like the NSIS template (`AttachConsole(-1)`), returns the exit code.
4. Log file: every session writes `%TEMP%\<product>-installer.log` (path from the manifest product name) through a port.

### C — `nyanpasu-installer-slint` and the `nyanpasu-installer` stub

Design: §3.2, §3.3, §6.1, §8.2.

1. Frontend: replace the draft's free-standing properties with a renderer of `Snapshot` (one function mapping a snapshot to window properties) and callbacks mapped to `InstallerClient` methods; nothing in the frontend decides page flow. Keep the visual design of the draft (`ui/installer.slint`); keep the headless render test producing previews for every screen from real snapshots. Localise typed values (steps, details, prompts, failure kinds) in Slint translations. Translations for all six languages (en default, ja, ko, ru, zh_CN, zh_TW) — the draft has zh_CN; add the others. Language: system UI language by default, selector on the welcome page, persisted through `InstallerClient::set_language`. Folder picker (`IFileOpenDialog` with `FOS_PICKFOLDERS`, from the bench's `dialog.rs`) lives here. Passive mode shows `UpdateWindow`. Bridge updates into the event loop with `upgrade_in_event_loop`.
2. Stub binary: composition root — parse args, locate and validate its own payload via the placeholder (no payload → uninstaller mode; uninstaller copies itself to `%TEMP%` and relaunches per §3.3), build Windows adapters, construct the session, choose frontend (`/S` → headless; otherwise Slint), exit code. Windows manifest embedded at build (`asInvoker`, PerMonitorV2, Common Controls v6, supportedOS Win10/11 — this also disables installer-detection auto-elevation), `windows_subsystem = "windows"`, static CRT (`.cargo/config.toml` with `+crt-static` for both Windows triples), release profile `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip`.
3. A real-window smoke check is manual (lead); the agent verifies with the headless render test and by running the stub with `/S` against the E2E test product only.

### E — E2E, CI, release (this repository)

1. Test product: `tests/fixtures/` with a fake app (a tiny exe that records its argv and elevation to a file and exits, plus fake sidecars/resources), a `tauri.conf.json` with a distinct product name/identifier/main binary, and an `installer.toml` with test process names and no service. An `xtask`-style test harness (Rust integration test or `cargo run -p e2e`) that builds the stub, packs with the bundler, and runs scenarios with `/S` and `/P` in per-user scope on the host, cleaning up registry keys and directories afterwards: fresh install, update over an NSIS-like layout (seeded files + registry), update via Tauri 2 and Tauri 1 argument shapes with relaunch (`/R /ARGS`), uninstall with and without data deletion, failure injection (locked file) with rollback verified, downgrade policy.
2. Sandbox scenarios (per-machine, elevation, WebView2 absent) documented in `docs/testing.md` with the `wsb` driver adapted from `bench/gui-selection/sandbox`; run by the lead.
3. GitHub Actions: `ci.yml` (fmt, clippy, test on `windows-latest`; format/bundler/core-portable tests on `ubuntu-latest`), `release.yml` on `v*` tags building the stub for `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` and the bundler for x86_64 Windows (and Linux x86_64), uploading assets with a `SHA256SUMS` file (two-space format, not the Git Bash `*` form).

### F — clash-nyanpasu integration (separate repository, draft PR)

Design §9. Submodule `backend/nyanpasu-installer`, download of release assets by the submodule's version with SHA-256 verification in `scripts/src/prepare/`, `backend/tauri/installer.toml`, `pnpm run ops release bundle-windows`, `pnpm run ops release sign-windows-updater`, workflow changes for nightly only. Blocked on release-asset access: the installer repository is private, so the public clash-nyanpasu CI cannot download its releases without a token or making the repository public. The lead decides with the user before this card starts.
