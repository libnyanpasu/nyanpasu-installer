# Rust 安装器 GUI：PoC 与 Benchmark 计划

**日期：** 2026-10-16

**状态：** 已执行；PoC 与测量代码在 [`bench/gui-selection/`](../../bench/gui-selection/README.md)（执行时位于 clash-nyanpasu 仓库的 `tools/installer-gui-bench/`，2026-10-23 迁入本仓库），结果见 [Benchmark 报告](gui-report.md)。

## 1. 目标与边界

为替换当前 NSIS 安装器（`backend/tauri/templates/installer.nsi`）的 Rust 安装器选择 GUI 方案，先用**功能相同的最小 PoC** 测量各方案的成本。

- 只评估 Windows x86_64。Linux、macOS 安装器当前没有意义，不纳入；ARM64 不在本轮。
- PoC 是测量用的一次性代码，不接入 Tauri 打包、更新器或 CI，不实现真实的服务安装、注册表与卸载。
- 本轮只产出数据与观察，不做加权打分；§7 的硬性门槛只标记“不满足”，不替代后续决策。

参评方案（版本在 `Cargo.lock` 中精确锁定）：

| 代号        | 方案                       | 版本              | 渲染 / 呈现                                                             |
| ----------- | -------------------------- | ----------------- | ----------------------------------------------------------------------- |
| `slint`     | Slint，软件渲染            | `slint =1.18.1`   | `backend-winit` + `renderer-software` + `software-renderer-systemfonts` |
| `reactor`   | windows-reactor（WinUI 3） | `=0.100.0`        | WinUI 3 / Windows App SDK 2.4，`windows-reactor-setup` self-contained   |
| `win32`     | windows-rs + Win32         | `windows =0.62.2` | USER32 + ComCtl32 v6 通用控件，GDI                                      |
| `iced`      | Iced，默认特性             | `iced =0.14.0`    | wgpu，失败时回退 tiny-skia                                              |
| `iced-soft` | Iced，仅 tiny-skia（对照） | `iced =0.14.0`    | 软件渲染；用于与 `slint` 做同类对比，不是独立候选                       |

已知的结构性差异（PoC 验证，不预设结论）：

- `reactor` 的 self-contained 模式由 `windows-reactor-setup` 在构建期从 NuGet 下载 Windows App SDK Runtime 2.4，把约 30 个 DLL、`.pri` 和语言资源目录复制到 exe 旁边。它不能是单文件；单文件安装器只能“自解压到临时目录再启动”。依赖系统已装 Windows App Runtime 的 framework-dependent 模式对安装器是先有鸡还是先有蛋；执行后补测了这一模式，结果见报告 §2。
- `slint`、`iced`、`win32` 可以是单个静态链接的 exe。

## 2. PoC 功能规格（四方案相同）

每个 PoC 实现同一套安装流程，界面文案中英混排（含中文，用于验证 CJK 字体回退）：

1. **欢迎页**：顶部品牌色横幅（纯色 `#0F6CBD`，高 48 逻辑像素，同时作为测量哨兵，见 §4.2），标题“安装 Clash Nyanpasu”、版本号、一段说明，“下一步”按钮。
2. **选项页**：安装路径文本框 + “浏览…”按钮（原生文件夹选择框）；安装范围单选“仅当前用户 / 所有用户（需要管理员权限）”；复选框“创建桌面快捷方式”“开机自动启动”；“上一步 / 安装”。选“所有用户”且当前未提权时，“安装”触发 UAC 自我重启。
3. **进度页**：确定型进度条、当前文件名、“取消”按钮。解包在工作线程执行，进度回传 UI 线程。
4. **完成页**：复选框“启动 Clash Nyanpasu”，“完成”按钮；勾选时以**未提权**身份启动目标程序。
5. **更新模式**（`--update`）：不显示向导，只显示进度窗口；等待调用方进程退出，替换文件，重新启动应用后自行退出。

命令行（所有 PoC 一致，供测量脚本驱动）：

```text
--page <welcome|options|progress|finish>   直接进入某页（测量用）
--payload <file>                            安装载荷；缺省使用内置的小载荷
--target <dir>                              安装目录
--update --wait-pid <pid> --relaunch <exe>  更新交接模式
--elevated-child                            由 UAC 自我重启产生的实例
```

### 2.1 共享非 GUI 核心 `installer-core`

所有与 GUI 无关的逻辑放在一个共享 crate，四个 PoC 只写界面层，保证“开发与维护成本”比较的是界面代码：

- 载荷格式与解包（流式写文件，进度回调，可取消）。载荷不压缩：解压算法与 GUI 选型无关。
- 提权：`is_elevated()`、`relaunch_elevated(args)`（`ShellExecuteExW` + `runas`）。
- 降权启动：从已提权实例以当前桌面用户身份启动程序（借 Explorer 的 token）。
- 更新交接：按 PID 等待进程退出、替换文件、重新启动。
- 原生文件夹选择框（`IFileOpenDialog`，需要宿主 HWND）。

载荷不嵌入各 PoC 的 exe：体积指标只比较 GUI 外壳。测量用载荷由脚本生成（200 个文件、共 64 MiB，与当前安装目录量级相近），四方案共用同一文件。

### 2.2 统一构建配置

独立 Cargo workspace（不进入 `backend/` workspace，不影响主 `Cargo.lock`），使用仓库 `rust-toolchain.toml` 的 nightly：

```toml
[profile.release]
opt-level = 'z'  # 体积优先；另以 opt-level = 3 构建一次，只记录体积
lto = 'fat'
codegen-units = 1
panic = 'abort'
strip = true
```

- 全部 `-C target-feature=+crt-static`，避免依赖 VC++ 运行库；`reactor` 携带的 WinAppSDK DLL 自身的运行库依赖如实记录。
- 嵌入相同的应用清单：`asInvoker`、PerMonitorV2 DPI 感知、ComCtl32 v6、Windows 10/11 `supportedOS`。`reactor` 使用 `windows-reactor-setup` 生成的清单（只能嵌入一个 `RT_MANIFEST`），差异记录在报告中。
- 窗口初始逻辑尺寸统一为 640×480，不可调整大小。

## 3. 测量环境

| 项     | 值                                                         |
| ------ | ---------------------------------------------------------- |
| 主机   | Windows 11 Pro 10.0.26300（Insider），i9-14900KF，RTX 4090 |
| 干净机 | Windows Sandbox（`wsb` CLI），每次启动都是全新系统镜像     |
| 工具链 | 仓库 `rust-toolchain.toml`（nightly）；报告记录 `rustc -V` |
| 显示   | 报告记录主显示器分辨率与缩放；同一轮测量中不改变           |

测量时关闭其他重负载进程；同一指标的各方案**交错轮流**运行（ABCD ABCD …），而不是逐个方案连续跑完，避免温度与后台任务漂移偏向某一方案。

局限：主机是 Insider 版本；没有 Windows 10 实机 / 虚拟机，Windows 10 兼容性只做静态检查（清单与导入表），不做运行测量。

## 4. 指标与测量方法

### 4.1 发布文件总体积

- **交付物**：在干净 Sandbox 中能运行所需的全部文件（exe + DLL + 资源目录）。记录文件数、未压缩总字节。
- **下载体积**：交付物打包为 xz（LZMA2，preset 9 extreme）的字节数，近似 NSIS / 自解压包的下载成本。
- 对照：`opt-level = 3` 构建的 exe 体积。
- `reactor` 额外记录“单文件化成本”：同机测量 xz 解压到新临时目录的耗时，与冷启动相加作为自解压启动的估算。

### 4.2 启动时间（统一的外部测量）

测量器 `bench` 用 `CreateProcessW` 启动 PoC，以启动前的 QPC 时间为零点：

- **T_show**：`SetWinEventHook(EVENT_OBJECT_SHOW, WINEVENT_OUTOFCONTEXT)` 观察到该 PID 的顶层窗口显示。
- **T_frame（主指标）**：窗口自身合成内容中哨兵点（横幅内、距客户区左上角 (12, 12) 物理像素）的颜色等于 `#0F6CBD`（每通道容差 ±3）。用 `PrintWindow(PW_CLIENTONLY | PW_RENDERFULLCONTENT)` 读取，约每 1 ms 一次，不受系统窗口打开动画与其他置顶窗口遮挡的影响。窗口显示但内容未绘制（白屏/黑屏）不计入。
- **T_visible（辅助指标）**：同一哨兵在**屏幕**上可见（屏幕 DC 读像素，探测横幅左右两端）。它包含 Windows 11 窗口打开动画（自检中 Win32 PoC 的 T_frame ≈110 ms、T_visible ≈230 ms），代表用户实际看到内容的时刻；样本数较少。
- 测量完成后发送 `WM_CLOSE`，3 s 未退出则终止进程，记录为异常。

框架内部回调不作为计时依据，因为“第一帧”在各框架中语义不同；外部像素判定对四者一致。

### 4.3 干净系统首次启动

在 Windows Sandbox 中运行，覆盖“全新系统、无字体/着色器缓存、无 VC++ 运行库、无 Windows App Runtime”的情形：

- 每次 Sandbox 启动只测**一个**方案的首次启动（避免前一方案预热系统 DLL 与字体缓存）。
- vGPU 开启：每方案 3 次（3 次 Sandbox 启动）；vGPU 关闭（`<vGPU>Disable</vGPU>`，模拟远程桌面 / 无 GPU 虚拟机）：每方案 1 次。
- 记录：能否启动、缺失依赖（加载失败的 DLL 名）、T_show / T_frame、首屏截图（核对 CJK 文字与控件是否完整）。
- 同一 Sandbox 中紧接着再启动 5 次，得到“Sandbox 内热启动”对照。

### 4.4 冷启动时间（主机）

- 每次启动前清空系统备用列表（`NtSetSystemInformation(SystemMemoryListInformation, MemoryPurgeStandbyList)`，需要管理员），使 exe 与其 DLL 的文件页离开缓存；测量器本身不提权，清空操作经 `gsudo` 调用，缓存会话只授权给测量器自身 PID（`gsudo cache on -p <pid>`），用户同意一次 UAC。
- 每方案 10 次，交错运行，报告中位数与 P90。
- 同时测**热启动**：不清缓存，预热 2 次后每方案 20 次，交错运行。
- 预取（SysMain）保持系统默认，与用户真实环境一致；报告中注明。

### 4.5 运行内存

在 T_frame 之后静置 2 s 读取 `GetProcessMemoryInfo`：工作集、私有提交（`PrivateUsage`）、峰值工作集。分别测：

- 欢迎页静置；
- 进度页：解包 64 MiB 载荷全过程中每 100 ms 采样，取峰值；
- 进度页 CPU：解包期间进程用户态 + 内核态 CPU 时间（`GetProcessTimes`），反映重绘成本，特别是软件渲染方案。

每方案 5 次取中位数。

### 4.6 UAC / 权限提升

功能检查（逐项通过 / 失败 + 现象）与少量计时：

| 编号 | 场景                                                                | 判定                                         |
| ---- | ------------------------------------------------------------------- | -------------------------------------------- |
| U1   | 测量器以管理员运行，PoC 继承高完整性级别启动                        | T_frame 正常、控件可操作；记录与未提权的差值 |
| U2   | 未提权实例选择“所有用户”→ `runas` 自我重启 → 提权实例直接进入进度页 | 新窗口出现且接续流程；原实例退出             |
| U3   | 提权实例在完成页以未提权身份启动目标程序                            | 子进程完整性级别为 Medium                    |
| U4   | 提权窗口中的文件夹选择框、中文输入法输入路径                        | 可用                                         |
| U5   | Sandbox 中以管理员（Sandbox 默认账户）首次启动                      | 同 §4.3 判定                                 |

按决定，U2、U4 不在主机上人工点击，只在 Sandbox 中自动执行：U2 由测量器以 `runas` 启动提权实例（Sandbox 默认账户若无同意提示即可无人值守）；U4 需要交互输入，无法自动化时标为“未测”。U3 由更新交接流程验证：提权的安装器以未提权身份重启假应用，假应用记录自身是否提权。

### 4.7 更新进程交接

模拟“已安装应用下载更新后交给安装器”：

1. 假应用 `fake-app.exe` 从安装目录运行，记录时间戳，启动 `installer --update --wait-pid <自身PID> --relaunch <自身路径>`，然后模拟 300 ms 的关闭流程后退出。
2. 安装器在等待期间就显示进度窗口；调用方退出后替换 `fake-app.exe`（新版本号），重新启动它并退出。
3. 新版 `fake-app.exe` 启动后记录时间戳与版本号。

指标：交接到安装器 T_frame 的延迟、交接到新版应用启动的总耗时、成功率（每方案 10 次）、等待期间界面是否保持响应（等待期间向窗口发送 `WM_NULL` 的 `SendMessageTimeout` 是否在 100 ms 内返回）。另做一次需要提权的变体（未提权应用启动 `runas` 安装器），只做功能检查。

### 4.8 UI 开发与维护成本

客观记录，不打分：

- **代码量**：每个 PoC 界面层的非空、非注释行数（`installer-core` 不计入）。
- **依赖规模**：`cargo tree -e normal --prefix none` 去重后的 crate 数。
- **构建**：依赖已下载时的 release 全量构建时间；修改一处界面文案后的增量构建时间；构建期是否需要网络（`reactor` 的 NuGet 下载）、是否需要额外工具。
- **能力核对**（逐项通过 / 失败 / 需自行实现）：PerMonitorV2 下 100%/150% 缩放是否清晰、跟随系统深色模式、CJK 渲染、中文输入法、Tab 键盘导航、UI Automation 可发现性（用 UIA 枚举按钮、复选框、编辑框，名称是否正确）、跨线程更新 UI 的方式、获取 HWND 的方式。
- **成熟度与许可**：版本与发布节奏、近两个次版本的破坏性变更、许可证与本项目 GPL-3.0 的兼容性（Slint 为 GPL-3.0 / 免版税 / 商业三选一）。

## 5. 产物与目录

```text
bench/gui-selection/
  Cargo.toml            独立 workspace，精确锁定版本
  README.md             复现命令
  crates/installer-core/
  crates/poc-slint/ poc-reactor/ poc-win32/ poc-iced/   (poc-iced 以 feature 构建 iced-soft)
  crates/fake-app/
  crates/bench/         测量器：size / start / cold / memory / handoff / sandbox / uia
  results/              原始 JSONL 与截图
docs/benchmark/gui-report.md   结论报告
```

## 6. 执行步骤

```text
1. installer-core + fake-app + 载荷生成          -> verify: core 单元测试（解包、取消、等待 PID）通过
2. 四个 PoC 实现规格 §2                          -> verify: 每个 PoC 手动走通四页与更新模式；哨兵颜色被测量器识别
3. bench 测量器                                  -> verify: 对 win32 PoC 连续 20 次 T_frame 无异常值或超时
4. 体积 + 开发成本统计（§4.1, §4.8 客观部分）   -> verify: 结果写入 results/
5. 主机热/冷启动、内存、交接（§4.4, 4.5, 4.7）   -> verify: 每组样本数达标，异常单独记录
6. Sandbox 首次启动（§4.3, U5）                  -> verify: 每方案 vGPU 开 3 次、关 1 次的结果与截图
7. 需人工的 UAC 检查（U2, U4）                   -> 需要用户在主机上点击 UAC 同意
8. 报告                                          -> verify: 每个数字可追溯到 results/ 的原始记录
```

## 7. 硬性门槛（只标记，不打分）

- 干净的 Windows 11 上不需要额外安装运行库即可启动。
- 中文文字正确显示。
- 以管理员身份运行时功能正常。
- 无 GPU（vGPU 关闭）时仍能显示。

## 8. 风险与待验证假设

- `windows-reactor` 为 0.100.0 初始版本，API 可能缺少文件夹选择、单选组等控件，缺失项需要直接调用 WinRT / Win32，并计入代码量。
- `windows-reactor-setup` 在构建期联网下载，离线 CI 需要预置缓存；Sandbox 中 self-contained WinAppSDK 是否还依赖 VC++ 运行库由 §4.3 验证。
- Iced 启动时加载系统字体以支持 CJK，可能显著影响首帧；wgpu 在无 GPU 时回退的行为以 vGPU 关闭测试为准。
- Slint 软件渲染在 winit 下经 softbuffer 呈现，内存随窗口物理像素增长；进度动画重绘的 CPU 成本由 §4.5 测量。
- 屏幕像素判定要求窗口不被遮挡；测量期间不操作主机，异常样本单独记录。
