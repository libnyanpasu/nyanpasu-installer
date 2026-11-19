# Installer GUI benchmark

Standalone workspace for the installer GUI PoCs and their measurements. The plan and metric
definitions are in [docs/benchmark/gui-plan.md](../../docs/benchmark/gui-plan.md);
results are reported in [docs/benchmark/gui-report.md](../../docs/benchmark/gui-report.md). Windows x86_64 only. It does not compile Tauri.

| Crate            | Contents                                                                            |
| ---------------- | ----------------------------------------------------------------------------------- |
| `installer-core` | GUI-independent wizard state, payload extraction, UAC helpers, folder picker        |
| `poc-win32`      | windows-rs + Win32 (USER32, ComCtl32 v6, GDI)                                       |
| `poc-slint`      | Slint, winit backend, software renderer                                             |
| `poc-iced`       | Iced; feature `gpu` (default, wgpu + tiny-skia fallback) or `soft` (tiny-skia only) |
| `poc-reactor`    | windows-reactor (WinUI 3), self-contained Windows App SDK runtime                   |
| `poc-render`     | Finish page with the animated logo on Mica, one Slint renderer per feature          |
| `fake-app`       | Stand-in installed application for update handoff                                   |
| `bench`          | Measurement driver                                                                  |

`poc-wpf/` (not a crate) is the WPF reference for the renderer benchmark: .NET 10, Fluent theme.

## Reproduce

Run from this directory. `poc-reactor`'s build script downloads the Windows App SDK runtime and
WebView2 packages from NuGet on its first build.

```sh
cargo test -p installer-core
cargo build --release -p poc-win32 -p poc-slint -p poc-reactor -p bench -p fake-app
cargo build --release -p poc-iced && mkdir -p target/stage && cp target/release/poc-iced.exe target/stage/poc-iced-gpu.exe
cargo build --release -p poc-iced --no-default-features --features soft && cp target/release/poc-iced.exe target/stage/poc-iced-soft.exe
python stage.py                                   # target/dist/<label>/ and results/size.jsonl
target/release/bench.exe gen-payload --out target/payload/install-64.bin --files 200 --mib 64
target/release/bench.exe gen-payload --out target/payload/update-32.bin --files 50 --mib 32 --app target/release/fake-app.exe
./run-host.sh                                     # warm start, screen probe, progress, handoff
./run-cold.sh                                     # cold start; one UAC prompt for the gsudo cache
python sandbox/run_sandbox.py --reps 3            # clean-system first launch, vGPU on
python sandbox/run_sandbox.py --reps 1 --vgpu Disable
target/release/bench.exe uia --candidate win32=target/dist/win32/poc-win32.exe ... --out results/uia.jsonl
python buildtime.py                               # clean/incremental build time, opt-level 3 sizes
python summarize.py                               # report tables
```

`sandbox/run_sandbox.py` drives the `wsb` CLI (Windows 11 24H2 or later) and strips proxy
variables from its environment; with an HTTP proxy set, `wsb` fails with a gRPC HTTP/2 error.

The PoCs open windows on the desktop while measurements run; leave the machine idle. `bench`
reads the first frame from the window's own content (`PrintWindow`), so overlapping topmost
windows do not affect `t_frame_ms`; the `warm-screen` samples read the screen instead and include
the Windows window-open animation.

Raw results are JSON lines under `results/`; every record carries `host_elevated`.

### Renderer benchmark (report §11)

```sh
./build-render.sh                                 # every renderer, and software,comp (§11.10)
./build-skia-static.sh                            # Skia alone; build-render.sh sets up the same
(cd poc-wpf && dotnet publish -c Release -r win-x64 --self-contained false -o ../target/stage/poc-wpf)
(cd poc-wpf && dotnet publish -c Release -r win-x64 --self-contained true -o ../target/stage/poc-wpf-sc)
./run-render.sh                                   # host: first frame, memory, 10 s animated and static
python sandbox/run_render_sandbox.py --reps 2     # clean system, vGPU on; then --reps 1 --vgpu Disable
python summarize-render.py
```

The report measured Slint 1.18.1: the baseline (§11.3–§11.6) unpatched, §11.7–§11.8 with the
patches that were under `vendor/slint/`. Those were removed when the installer moved to upstream
Slint 1.19, and this workspace now builds upstream 1.19.0; check out a commit from before then to
rerun the patched set-up (§11.7):

```sh
STAGE=target/stage-patched ./build-render.sh
./run-render-patched.sh
python sandbox/run_render_sandbox.py --patched --reps 2   # then --patched --reps 1 --vgpu Disable
python thread_cpu.py target/stage-patched/poc-render-skia.exe --renderer skia-software   # §11.8
```

Windows Sandbox runs one instance at a time, and closing its window leaves the VM running:
stop other Sandboxes with `wsb stop` first.
