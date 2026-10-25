# Vendored Slint patches

Slint 1.18.1, and the wgpu-hal versions it uses, with our fixes on top. The installer's workspace uses the patched winit backend; the GUI benchmark uses all of them. Only the patches are
committed: `vendor.py` downloads the release crates (or takes them from Cargo's cache), checks them
against the checksums in `Cargo.lock`, unpacks them into `crates/` and applies `patches/*.patch` in
order. Workspaces that use them point `[patch.crates-io]` at `crates/<name>-<version>`, so run the
script before building:

```sh
python vendor/slint/vendor.py
```

| Patch | Fixes | Upstream |
| --- | --- | --- |
| `0001-transparent-windows-on-dx12.patch` | Transparent windows (Mica, acrylic) with the wgpu renderers on DX12: present through DirectComposition (`Dx12SwapchainKind::DxgiFromVisual`), create the swapchain translucent (DX12 can't change its alpha mode later), clear the redirection bitmap under it on `WM_ERASEBKGND`, and leave Vulkan out on Windows (its swapchain can't be transparent; loading its driver as well costs startup time and memory). | Backport of [slint#13235](https://github.com/slint-ui/slint/pull/13235) (open); issues [#13572](https://github.com/slint-ui/slint/issues/13572), [#4120](https://github.com/slint-ui/slint/issues/4120) |
| `0002-vello-premultiply-for-composition.patch` | Vello stores unpremultiplied colour but DirectComposition only composites premultiplied: multiply by alpha when copying to the surface, or translucent areas come out too light. | Not reported |
| `0003-frame-rate-cap.patch` | `BackendBuilder::with_max_frame_rate`, or else the `SLINT_MAX_FPS` environment variable, caps animations below the display's refresh rate; the frame interval is computed in microseconds instead of truncated milliseconds. The installer caps at 60. | — |
| `0004-wgpu-skip-warp-next-to-a-gpu.patch` | wgpu-hal leaves WARP out of the adapters when a GPU is present: creating a D3D12 device on WARP, as exposing an adapter does, takes down a Windows Sandbox VM with a virtual GPU (`0x80370106`). | Not reported |

## Changing a patch

Edit the sources under `crates/`, then write the difference against the release plus the
patches before it, for example for `0002`:

```sh
python vendor/slint/vendor.py diff 0002 > vendor/slint/patches/0002-….patch
```

`python vendor/slint/vendor.py` afterwards must reproduce `crates/` exactly. To move to a newer
Slint, update the versions and checksums in `vendor.py` and rebase the patches; drop those that
upstream has merged.
