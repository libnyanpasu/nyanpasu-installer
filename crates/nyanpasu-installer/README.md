# Stub composition and Card C checks

The composition root reads the original Windows command line, maps its own file with
write/delete sharing denied, and opens independently bounded readers for extraction
and auxiliaries. It selects an explicitly requested detection scope, otherwise the
first valid allowed installation (CurrentUser before AllUsers), retaining errors from
other scopes in the session log. Bare uninstallers load the installed record before
self-copy. The original process exits after handoff; the temporary child waits for
that parent before touching installed files. A hidden PowerShell process waits for
the temporary child and deletes only its executable and empty temporary directory.
This avoids the administrator requirement of delete-on-reboot. Elevation itself stays
in core; the GUI hides while `Snapshot::elevating` and forwards the child's exact code.

Silent uninstall keeps application data by default. Pass `/S /DELETEAPPDATA` to
opt into the record's configured app-data cleanup; `/DELETEAPPDATA` is ignored by
setup. See [the E2E guide](../../docs/testing.md) for isolated test-product runs.

The executable embeds only the application manifest and payload locator. Product icon
and version resources are added by the bundler. Both Windows MSVC targets use static
CRT and the workspace size-oriented release profile.

Before ordinary startup, the stub recognizes private `--nyanpasu-elevated-task`
and `--nyanpasu-user-task` modes. Core supplies a hex-encoded typed JSON request
and a pre-created result file; these modes do not load a payload, show the wizard,
or perform uninstall self-copy. They execute only the appropriate task context and
return per-task outcomes plus an exit code. Per-user installation never elevates
the whole session. The ordinary uninstall self-copy cleanup remains separate from
the same-executable privileged teardown.

## Verification

From the repository root in PowerShell:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --config "build.rustc-wrapper=''" -- -D warnings
cargo test --workspace --config "build.rustc-wrapper=''"
cargo build -p nyanpasu-installer --release --target x86_64-pc-windows-msvc --config "build.rustc-wrapper=''"
cargo build -p nyanpasu-installer --release --target aarch64-pc-windows-msvc --config "build.rustc-wrapper=''"
```

`NYANPASU_INSTALLER_PREVIEW_DIR` enables PNG output from the Slint crate's headless
render test. All six languages and both schemes always render every snapshot case;
interactive pages are checked at 640×480 and the passive window at 440×150. The lead
reviews the PNGs and real-window DPI, folder-picker, keyboard and elevation behavior.

## Actual release PE packaging and safe host smoke

The ignored test below compiles a dummy executable and packs a uniquely named
`Nyanpasu Card C Test <pid>` product with a distinct identifier and binary name,
CurrentUser-only policy, test process names, no service, no integrations and a dummy
fixed-runtime fixture. It verifies the real release stub's patched locator, complete
payload hashes, icon, version information and retained manifest. It never runs setup.
Set the descriptor variable to retain this fixture for the separate smoke script.

```powershell
$env:NYANPASU_INSTALLER_RELEASE_STUB = (Resolve-Path target/x86_64-pc-windows-msvc/release/nyanpasu-installer.exe).Path
$env:NYANPASU_INSTALLER_SMOKE_DESCRIPTOR = Join-Path $env:TEMP 'nyanpasu-card-c-smoke.json'
cargo test -p nyanpasu-installer --test release_pack --config "build.rustc-wrapper=''" -- --ignored --nocapture
./crates/nyanpasu-installer/tests/smoke.ps1 -Descriptor $env:NYANPASU_INSTALLER_SMOKE_DESCRIPTOR
```

The smoke script validates the fixture's identity and paths, runs only `/S /CurrentUser
/D=<temporary directory>`, uninstalls using `/S`, and waits for the asynchronous
self-copy handoff and cleanup. It verifies that the product's HKCU uninstall key and
main executable and shortcuts are gone, then removes its retained test language preference. The
fixture and installer log remain available for inspection. Never substitute a real
product identity or a real installation directory. ARM64 is built, not executed on
the x64 host. Network, service and elevated execution belong to the Sandbox checks.

On this host, the installed nightly's prebuilt ARM64 standard library causes a rustc
metadata ICE (`STR_SENTINEL` / NEON attributes), including with a clean target directory.
Building the same nightly's installed sources succeeds without changing the toolchain:

```powershell
cargo build -p nyanpasu-installer --release --target aarch64-pc-windows-msvc '-Zbuild-std=std,panic_abort' --target-dir target/card-c-arm64-std --config "build.rustc-wrapper=''"
```
