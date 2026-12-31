# Installer core: B1 corrections and B2 handoff

This crate owns installer policy, the session facade, the worker, portable ports,
and `cfg(windows)` adapters. The Slint frontend consumes `InstallerClient` and
`Snapshot`; the stub is the composition root. No GUI framework is required.

## Card C wiring

1. Parse the raw command line **after the executable** with `Args::parse`. Do not
   reconstruct it from argv: `/ARGS` quotes distinguish application arguments
   from installer switches. Hidden elevation JSON is hex encoded and preserves
   every choice. The flag never proves elevation; the OS token does.
2. For setup, locate/bound the mapped payload using format's placeholder. Convert
   its header with `model::Manifest::try_from`. PerMachine maps to AllUsers;
   `has_license` is derived from `EntryKind::License`. Wrap the installation reader
   in `payload::StreamPayload`. Its `Option<PayloadReader>` supports format's
   consuming `finish(self)` and verifies/skips auxiliary entries in stream order.
3. Open an independent bounded reader over the same mapped file for
   `payload::AuxiliaryReader`. Pass it to `WindowsWebView::new` so BeforeInstall
   can obtain the verified WebView2Bootstrapper before transaction extraction.
   Give `WindowsVcRuntime::new` another `AuxiliaryReader` over the same image;
   put it in `Ports::vc_runtime` for VC++ acquisition/signature verification.
   Read the License auxiliary with another reader and put its decoded text in
   `Ports::license_text`. No composition-root protocol list is accepted.
4. Detect with `detect::detect`: it returns `(Scope, Result<Option<ExistingInstall>>)`
   for **each** scope. Select a scope explicitly; show/log the other scope's error
   without hiding a valid result. Collect detection events and pass them in
   `Ports::initial_events` so recovery/corrupt-record warnings reach the session log.
5. For a bare uninstaller, load format's `InstallRecord::from_json` beside the
   original installed executable, then `UninstallSpec::try_from(record)`. Build
   the wizard from `spec.manifest()` (policy only, no payload entries),
   `Some(spec.existing(original_dir))`, and `Workflow::Uninstall`. Use `NoPayload`.
   `Plan::for_uninstall` also supports non-wizard engine consumers. The signed bare
   stub's temporary self-copy/relaunch is still composition-root work in card C;
   `WindowsFs::delete_on_reboot` is available for the running temporary copy.
6. Resolve defaults with `KnownFolders::defaults(product_name)`. Construct a
   `Wizard`, then call `Session::spawn(wizard, ports, Engine::new(builtins()),
   environment, log, clock)`. Windows implementations are `WindowsFs::default`,
   `WindowsRegistry`, `WindowsShell::default`, `WindowsProcesses`, `WindowsCommands`,
   `KnownFolders`, `WindowsWebView`, `WindowsElevation`, `WindowsEnvironment`,
   `FileLog::default`, and `MonotonicClock::default`. All dependencies are explicit.
7. The returned `InstallerClient` is cloneable. `subscribe()` immediately sends a
   complete current snapshot and then revisioned updates. `snapshot()` returns
   the latest published value. Forward updates into the Slint event loop and discard
   older revisions. Do not block the GUI thread receiving updates.

## Frontend operations and render contract

The facade exposes `customize`, `quick_install`, `next`, `back`, `show_license`,
`select_scope`, `set_install_dir`, `choose_maintenance`, `set_option`,
`set_remove_data`, `set_launch_after`, `set_language`, `start`, `answer`, `cancel`,
and `finish`. Calls acknowledge policy changes; engine work stays on a separate
thread. Rejected actions return a typed `session::Error` and do not start effects.

Render `screen`, `primary_action`, `choices`, `actions`, `scopes`, `maintenance_choices`,
`location_locked`, `directory_unwritable`, `has_license`/`license_text`,
`existing_version`/`relation`, `steps`, `dependencies`, `progress`, `detail`, `pending_prompt`,
`failure`, `log_lines`, and `log_path` directly. `ready`, `busy`, `can_cancel`,
`can_finish`, `can_close`, `should_close`, and `exit_code` are already evaluated.
Product identity is in `snapshot.product`. Types are re-exported at the crate root;
the frontend does not import the engine or decide page-flow rules.

After Next/QuickInstall reaches Progress, call `start` when it appears in `actions`.
For `/P`, do this after `ready`; close on `should_close`. For `/S`, call
`run_headless(&client)`, which attaches to the parent's console, drives Start,
prints technical failure information to stderr, and returns the exact exit code
(including an elevated child's). Interactive Finished waits for `finish`; only
launch-after can affect completion. `answer(prompt.id, answer)` rejects stale IDs.
Prompts block the worker while the session remains responsive. Cancel releases a
pending prompt and rolls back before commit; after commit cancellation is disabled.
Dropping the last client cancels outstanding work and lets the worker unwind.

Only Progress and dependency Downloading updates are coalesced: the latest value is published at intervals
of at least 17 ms (under 60 Hz). Structural updates and terminal results are
immediate; each flushes remaining progress before applying the new event. All UI text is translated
by the frontend from typed values. Log entries carry typed events; technical
errors remain diagnostic strings. The log appends to
`%TEMP%/<product>-installer.log`, sanitizing filename-invalid characters.

## Corrected behavior and decisions

- License is a viewer, not a gate. `show_license` is available on Welcome/Options;
  Back returns to the actual origin. Installing implies acceptance. Card C should
  display the localized license notice with the configured license name. No acceptance
  boolean survives in choices or elevated continuation.
- Only `/UPDATE` sets update mode. An interactive upgrade is an ordinary install
  and restores/creates shortcuts. Options/quick-install determine desktop creation
  before execution. Both `/P` and `/S` create desktop links for ordinary installs;
  `/NS` and `/UPDATE` suppress creation. Finish performs no shortcut operations.
- Existing locations are normalized/canonicalized through Fs and compared without
  ASCII case sensitivity, then pinned. Unwritable CurrentUser locations return to
  Options with `directory_unwritable`; quiet modes fail with exit code 1. They never
  elevate. AllUsers can elevate.
  Existing installations retain their original scope; moving scopes is not migration.
- Languages map to NSIS numeric IDs (1033, 1041, 1042, 1049, 2052, 1028). Unknown
  input maps to English/1033, including private continuations and system defaults.
- Record version **3** carries product identity, scope, installed paths, file
  hashes, fixed-runtime variant, integration receipts and an extensions array.
  Version 2 records are accepted without claiming ownership of an existing PATH.
  The locator and postcard payload use version **6**. Earlier/unknown layouts
  are rejected. Corrupt existing records warn and use the current known NSIS file
  set plus old main binary and uninstall.exe. That shared helper lives in format.
  Corrupt records use a distinct KnownFiles takeover mode, so uninstall-first
  never invokes our bare stub as a legacy NSIS uninstaller.
  Files from historical configurations that are no longer known remain untouched.
- GracefulStop sends the bounded session-end handshake before StopCoreViaService
  and StopProcesses. Updates let the app restore its own proxy.
- BeforeUninstall obtains authorization for privileged cleanup. A waiting
  broker receives its go-ahead after the file commit. Declining authorization
  stops removal. The ARP entry, uninstall record and stub survive a failed
  cleanup so that running the uninstaller again can finish removal.
- User proxy, integration and data cleanup runs through the user-task mode when an
  unelevated Explorer token exists; UAC-off desktops run it locally. Proxy and URL
  protocol ownership is checked immediately before mutation. AppDir targets are
  logged and preserved. See `system_state` and design §4.4.
- `[integrations] run-value` and `protocols` flow from TOML through the payload and
  record. Omitted integrations do nothing. Protocol names are validated as URI schemes.
- Plugins' Context exposes effect ports/events/prompts only. Payload and record
  encoding remain engine/transaction concerns. AppHook remains protocol only.
- The bounded main-process wait is five seconds. Restart Manager sees installed
  directory files (excluding work/lock files and `preserve-running` images), then configured names are checked.
  CurrentUser filters to the current session; the installer itself is always excluded.
- Unpinning is deliberately skipped: current Windows does not provide a supported
  equivalent of the NSIS shell verb. Verified owned .lnk files are still removed.
  No undocumented localized shell automation is invoked. This is the B2 skip option.
- VcRuntime checks installs and updates against payload-derived v14 requirements.
  The 32-bit HKLM registry detector is portable over Registry; acquisition and
  Authenticode verification are behind Runtime. InstallVcRuntime executes in the
  self-elevated batch and verifies Microsoft again while holding a sharing lock.
  Failures prompt interactively and warn/continue in quiet modes; exit 3010 sets
  `Snapshot::reboot_required`. Runtime files never enter the uninstall record.
- WebView2 checks native HKLM, 32-bit HKLM, and HKCU; empty/0.0.0.0 does not count.
  Its registry identity and bootstrapper behavior follow Microsoft's
  [distribution guidance](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution).
  Network/bootstrapper/service/elevation/process termination paths are compiled but
  are not executed by host unit tests; they require the card E Sandbox scenarios.

## Transaction guarantees

Every transaction exclusively owns its install directory and creates
`.nyanpasu-txn-<random>/` containing staging, backup, and an atomic JSON journal.
The Windows port holds `.nyanpasu-installer.lock` open without sharing, with
DeleteOnClose, so a second live session cannot mistake active work for stale work.
No global mutable state is used. Existing legacy staging/backup directories are
reserved and left untouched; they cannot block the new unique directories.

The journal records original and incoming names **before** renames. Recovery uses
backup existence and staging disappearance to replay interrupted moves. A durable
`committed` marker precedes backup cleanup; successful recovery similarly marks the
journal recovered before best-effort purge. Locked committed backups only produce
warnings and never block later transactions. Cleanup removes staging/backups before
removing the decision marker; the real Windows locked-file test covers partial deletion. Backups survive AfterFiles, registry,
shortcuts, and the last cancellation check. Flush/sync errors abort before commit.

Uncommitted backups that cannot actually be restored, or an invalid journal, produce
an explicit recovery error and retain evidence; proceeding would risk deleting the
only old copy. Permission-denied recovery can be deferred until AllUsers elevation;
CurrentUser gets the unwritable-location UI. A successful file restoration with
cleanup failure is marked recovered so it cannot undo a newer install on a later run.
The scoped registry key beside the product preferences holds the serialized
`HookJournal`. Recovery replays registry values and links in reverse order
before rolling back files. Both use the same commit marker. Explicit uninstall-first is a separate committed
operation; a failed later install cannot undo a successful legacy NSIS uninstall.

The port rejects reparse traversal. Installed names use format's `validate_paths`
plus core's reserved names. The engine never recursively removes the install root;
uninstall deletes recorded files and empty directories only. Ordinary unknown files
and unrelated shortcut targets survive. The Windows port releases its live lock and
attempts final empty-root cleanup when dropped.

## Verification

Portable tests cover all original B1 fault sweeps, record-only uninstall, both
scope results, language/quote/license/update policies, real format streaming,
crashes at each file move, locked cleanup, and every requested session scenario.
The progress clock test is deterministic; session synchronization uses channels,
not sleeps. Windows tests write only temporary filesystem/link paths and a unique
`HKCU/Software/nyanpasu-installer-tests-<random>` key with RAII cleanup. No real
shortcuts, Run values, protocols, services, or process termination are exercised.

Run fmt/check, strict clippy, and tests for core, format, bundler. The Windows-host
nightly Linux cross-check encountered an upstream rustc ICE in bumpalo; the same
three-crate Linux check passes under WSL with a separate /tmp target directory.


Card J exposes one Dependencies step and a separate `Snapshot::dependencies` list
of its children (kind, state, optional required version). Plugins retain detection,
continue/abort and reboot policy. The frontend only translates and maps these values.
Per-file `Detail::Copying::done/len` is independent of overall Progress bytes.
FileStarted/FileExtracted and DownloadStarted/Downloaded are explicit operation
boundaries; successful finals survive coalescing. `log_lines` holds at most one
replaceable progress entry, while `Log::append` never receives chunk progress.
The shared Download port supports fake streams and an injectable Windows transport;
its WinINet adapter must be tested only in Sandbox.
