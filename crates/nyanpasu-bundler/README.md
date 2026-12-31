# Offline Windows bundler

`cargo run -p nyanpasu-bundler -- pack --help` lists the §7.1 arguments. The
bundler supports both Windows MSVC targets and also runs on Linux. It never
executes the app, stub, bootstrapper or sidecars. Only the explicitly configured
executable-signing command runs. Updater signing remains an external release step.

Use `--from-tauri tauri.conf.json` (legacy alias `--tauri-config`) to project
Tauri inputs into `PackageManifest`. Without that option the bundler reads
`[package]` from `--installer-config`. A plain Windows executable needs no
bundle marker. Pass `--webview2 none` when it has no browser dependency.

```toml
[package]
product-name = "Example"
version = "1.0.0"
identifier = "org.example.app"
manufacturer = "Example"
executable = "Example.exe"
icon = "icons/icon.ico"
install-mode = "both"
```

The default `--vc-redist auto` uses download for standard packages and embeds
`<app-dir>/vc_redist.<arch>.exe` for fixed WebView2. Override it with
`download`, `embed` or `embed=<file>`. The PE dependency scan determines whether
a redistributable is needed. Both sources require Microsoft Authenticode
verification at install time, including inside the elevated helper.

All packaging inputs are copied to private staging. In Tauri mode the bundler patches every
Tauri `UNK` marker in the main copy (accepting already patched `NSS` release inputs), signs sidecars then main, signs the bare stub
as `uninstall.exe`, hashes and compresses those signed files, rewrites setup PE
resources, appends and patches the payload, signs setup, then optionally writes
the `.nsis.zip` containing that exact setup. Failed preparation leaves no partial
setup in the output directory.

The pinned Tauri marker and path rules were checked against
[`bundle.rs`](https://github.com/tauri-apps/tauri/blob/c464ef928c35d7eedd64bcd5df16b62b3393b7fa/crates/tauri-bundler/src/bundle.rs),
[`resources.rs`](https://github.com/tauri-apps/tauri/blob/c464ef928c35d7eedd64bcd5df16b62b3393b7fa/crates/tauri-utils/src/resources.rs)
and the NSIS settings source. Config fixtures project the fields used by
clash-nyanpasu `2d988c696`; no test packs or executes the real product identity.

Implementation choices where the design leaves details open:

- Input paths in Tauri config are relative to its base config directory, even
  when supplied by an override. Overrides apply in order as RFC 7386 patches.
  Resource lists preserve Tauri's `_up_`/`_root_` layout; maps and globs are also
  supported. Symlinks and destination collisions are rejected explicitly.
- `mainBinaryName` defaults to `productName` when omitted because this standalone
  tool does not read Cargo metadata. Names append `.exe`, following Tauri's rule.
  Manufacturer uses publisher (or its `manufacturer` alias), then Tauri's second
  identifier component fallback. Scope defaults to `currentUser`; downgrades to
  allowed.
- `embed` is the default and requires the pre-downloaded bootstrapper path.
  `fixed=<dir>` resolves an explicit CLI directory relative to the current working
  directory. Bare `fixed` uses the merged config's runtime path, or `WebView2`,
  relative to the base config. Fixed runtime directories must contain files.
- Sign commands are shell-style quoted argument lists with `{file}` substituted
  after parsing; no implicit shell runs. For example:
  `--sign-command "'C:\Program Files\Signer\signer.exe' sign '{file}'"`.
  Invoke a shell explicitly if a signing workflow requires one.
- `editpe` 0.2.4 replaces icons and VERSIONINFO successfully, so the compiled-
  resource fallback and an edit to `docs/design.md` are unnecessary. A Windows
  test builds a real Rust PE, replaces its resources twice, reads them back using
  editpe and Windows version APIs, and packs it. Numeric PE versions use
  `major.minor.patch.0`; strings and the payload retain full semver prereleases.

Compression experiment (2026-10-24, local Windows release build):

| Measurement | Result |
| --- | --- |
| Read-only benchmark input | `bench/gui-selection/target/dist/slint/poc-slint.exe`, 8,629,248 bytes |
| Input SHA-256 | `f03c842a4b8d41e406611f99b1ef52d676e0f062d4cd9df1fafcb5b01402d17d` |
| Manifest + input uncompressed stream | 8,629,382 bytes |
| Production zstd writer (level 19/window 27/checksum) | 4,050,502 bytes, 1.576 s |
| NSIS 3.13 `/SOLID lzma`, 64 MiB dictionary, same stream | 3,712,050 compressed bytes (includes 3,612 bytes install code before compression) |
| zstd size difference | +9.12%, below the design's 10% reassessment threshold |
| Full pack with tiny fixture stub and updater ZIP | 1.681 s; setup 4,053,144 bytes; ZIP 4,049,984 bytes |

The NSIS comparison executable was only compiled, never run. These are local
single-sample measurements, not a claim about the complete Clash Nyanpasu payload
or CI speed. Repeat on release inputs when available. No xz change is warranted
by this sample.
