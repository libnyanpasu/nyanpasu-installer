# nyanpasu-installer

Windows installer and bundler for [Clash Nyanpasu](https://github.com/libnyanpasu/clash-nyanpasu), replacing the Tauri NSIS installer. The installer UI is built with [Slint](https://slint.dev) using its software renderer.

Status: design only; nothing is implemented yet.

| Path                                                    | Contents                                                                            |
| ------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| [`docs/design.md`](docs/design.md)                      | Design: lifecycle plugins, payload format, bundler CLI, Tauri updater compatibility |
| [`docs/benchmark/`](docs/benchmark/gui-report.md)       | GUI framework selection plan and benchmark report                                   |
| [`bench/gui-selection/`](bench/gui-selection/README.md) | Standalone workspace with the benchmark PoCs and measurements                       |

## License

GPL-3.0, the same as Clash Nyanpasu. Slint is used under its GPL-3.0 option.
