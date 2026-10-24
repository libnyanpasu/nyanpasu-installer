# Rust 安装器 GUI：Benchmark 报告

**日期：** 2026-10-16

**依据：** [PoC 与 Benchmark 计划](gui-plan.md)。PoC、测量器与原始数据在 [`bench/gui-selection/`](../../bench/gui-selection/README.md)（测量时位于 clash-nyanpasu 仓库的 `tools/installer-gui-bench/`），本文每个数字都可在其 `results/` 中找到对应的 JSON 行。

**基线：** `main@0f7c150a1`；`rustc 1.101.0-nightly (822182db4 2026-10-13)`；Windows 11 Pro 10.0.26300（Insider），i9-14900KF，RTX 4090，主显示器 200% 缩放。

**补测：** Slint 各渲染器与 WPF 在 Mica 与 logo 动画下的对比见 [§11](#11-补测slint-渲染器与-wpf-对照2026-10-25)（2026-10-25）。

**结论摘要（只陈述测量结果，不做选型）：**

- **体积**：Win32 为 376 KB 的单个 exe；Iced 软渲染 2.5 MB、Iced 默认 5.3 MB、Slint 8.6 MB，都是单文件。reactor 的交付物是 207 个文件、61 MB（xz 后 14.8 MB），而且不能做成单文件。
- **启动**：热启动首帧的中位数为 Win32 89 ms、Iced 软渲染 133 ms、Slint 162 ms、reactor 256 ms、Iced 默认 871 ms。冷启动与热启动差别不大，只有 reactor 从 256 ms 增加到 313 ms。
- **内存**（工作集 / 私有）：Win32 16 / 2.3 MiB；Slint 与 Iced 软渲染约 27 / 8–11 MiB；reactor 87 / 86 MiB；Iced 默认 153 / 195 MiB。
- **硬性门槛**：Iced 默认（wgpu）在 Windows Sandbox 的虚拟 GPU 上 5/5 次导致 Sandbox 虚拟机意外退出；关闭 vGPU 后可以运行。其余方案在干净系统、提权、无 GPU 下都能正常显示中文。
- **更新交接**：所有方案 10/10 成功。旧版退出到新版启动约 40 ms，等待期间界面保持响应，新版以未提权身份启动。
- **开发成本**：Win32 的界面层代码最多（727 行，其他 238–278 行），需要手写布局与 DPI 处理，不跟随深色模式。Iced 的界面内容不暴露给 UI Automation。reactor 构建时需要联网下载 NuGet 包，且不暴露窗口句柄。

## 1. 测量条件

- 统一构建：`opt-level = "z"`、`lto = "fat"`、`codegen-units = 1`、`panic = "abort"`、`strip`，静态 CRT；测量时 clash-nyanpasu 仓库根 `.cargo/config.toml` 的 `+aes` 同样生效；迁入本仓库后不再继承该标志，复现结果可能有细微差异。
- 统一界面：640×480 逻辑尺寸，四页向导 + 更新模式，界面文字相同（含中文）；与 GUI 无关的逻辑都在共享的 `installer-core` 中。
- **首帧（T_frame）**：从 `CreateProcess` 到窗口自身内容（`PrintWindow` + `PW_RENDERFULLCONTENT`）中出现品牌色横幅。**显示（T_show）**：`EVENT_OBJECT_SHOW`。同一指标的各方案交错运行。
- Windows Sandbox 每次启动是全新系统：账户为管理员、高完整性级别，`EnableLUA=0`（UAC 关闭），没有 `vcruntime140.dll`/`msvcp140.dll`，网络关闭。每次 Sandbox 启动只测一个方案的首次启动。
- 数字格式“a / b”为中位数 / P90。

## 2. 发布文件体积

来源：`results/size.jsonl`、`results/size-o3.jsonl`。xz 为 LZMA2 preset 9e，用来近似下载体积。

| 方案           | 文件数 |   未压缩 |    xz 后 | exe（`z`） | exe（`O3`） |
| -------------- | -----: | -------: | -------: | ---------: | ----------: |
| win32          |      1 |   376 KB |   161 KB |     376 KB |      400 KB |
| slint          |      1 |  8.63 MB |  3.71 MB |    8.63 MB |    10.74 MB |
| iced           |      1 |  5.34 MB |  1.87 MB |    5.34 MB |     7.78 MB |
| iced-soft      |      1 |  2.55 MB |  0.91 MB |    2.55 MB |     3.32 MB |
| reactor        |    207 | 61.22 MB | 14.84 MB |    1.51 MB |     2.12 MB |
| reactor-pruned |     38 | 56.91 MB | 14.27 MB |    1.51 MB |           — |
| reactor-fd     |      1 |  1.39 MB |        — |    1.39 MB |           — |

- reactor 的交付物是 `windows-reactor-setup` 0.100.0 的 self-contained 模式自动放到 exe 旁边的内容：Windows App SDK Runtime 2.4 的约 30 个 DLL、`.pri`、`Microsoft.UI.Xaml` 目录、约 90 个语言资源目录，外加无论是否使用都会部署的 `Microsoft.Web.WebView2.Core.dll`。`reactor-pruned` 删掉了 WebView2 投影和除 en-US、zh-CN 之外的语言目录，体积仍有 57 MB，主体是 XAML 与合成引擎的 DLL。剪裁版只统计了体积，没有做运行测试。
- reactor 若要做成单文件安装器，只能先自解压再启动：本机 xz 解压 61 MB 需要 578 ms（`xz_decompress_ms`），这部分要加在启动时间上，还没算写盘时间。
- **框架依赖模式（`reactor-fd`，补测）**：不调用 `windows-reactor-setup`，exe 旁边不放任何 DLL。启动时 reactor 用 Windows 的动态依赖 API（`TryCreatePackageDependency`/`AddPackageDependency`）把已安装的 `Microsoft.WindowsAppRuntime.2_8wekyb3d8bbwe` 框架包加入进程。
  - 主机上装有 2.2–2.5 版本（由其他应用带入），可以正常运行：热启动首帧 247 ms，私有内存 86 MiB，与 self-contained 版本一致（`results/reactor-fd.jsonl`）。
  - 干净 Sandbox 中弹出“You must install Windows App Runtime (2.4.0.0, x64)”，界面无法显示（截图 `results/sandbox/shots/sandbox-vgpu-reactor-fd-0.png`）。干净镜像（10.0.26100）里只有系统组件用的 `Microsoft.WindowsAppRuntime.CBS.1.6` 和 `Microsoft.WindowsAppRuntime.CBS.2 2.4.1.100`，包族名与 reactor 依赖的不同（`results/sandbox/appruntime-clean.txt`）。所以这个运行时不是系统自带的。
  - 安装器正是要在用户机器上第一个运行的程序，不能假设运行时已经存在；要先装运行时，就得另有一个不依赖 WinUI 的引导程序，这就回到了“非单文件”或“两段式”。
- 两种构建的 exe 都在加载时静态导入 `api-ms-win-appmodel-runtime-l1-1-5.dll`（`llvm-objdump -p`）。微软文档标注这组 API 最低支持 Windows 11（10.0.22000）。据此推断：reactor 0.100.0 的 exe 在 Windows 10 上无法被加载，与部署模式无关。本轮没有 Windows 10 环境，这一点未实测。

## 3. 启动时间

### 3.1 主机热启动与冷启动

来源：`results/warm.jsonl`（20 次，预热 2 次）与 `results/cold.jsonl`（10 次，每次启动前清空备用列表）。

| 方案      | 热 T_show | 热 T_frame | 冷 T_show | 冷 T_frame | 启动 CPU（热） |
| --------- | --------: | ---------: | --------: | ---------: | -------------: |
| win32     |   60 / 66 |    89 / 96 |   59 / 62 |    88 / 92 |          47 ms |
| slint     | 124 / 127 |  162 / 171 | 127 / 133 |  168 / 177 |          62 ms |
| iced      | 819 / 851 |  871 / 904 | 854 / 867 |  915 / 993 |         609 ms |
| iced-soft |   95 / 99 |  133 / 141 | 115 / 133 |  157 / 272 |          86 ms |
| reactor   |  93 / 105 |  256 / 272 | 211 / 218 |  313 / 331 |         266 ms |

- 在本机 NVMe 上，清空备用列表几乎不影响单 exe 方案；reactor 需要读入约 30 个 DLL，冷启动多出约 57 ms。被其他进程映射着的系统 DLL 无法被清出缓存，所以这里的“冷启动”不等于重启后的第一次启动；那种情形以 §3.2 的 Sandbox 首次启动为准。
- Iced 默认的 600 ms CPU 和 800 ms 以上的首帧时间，主要花在窗口显示之前（T_show 已经是 819 ms），对应 wgpu 选择适配器、加载 NVIDIA 驱动的开销。同样代码改用 tiny-skia 后，首帧只要 133 ms。
- **用户实际看到内容的时间**：`results/warm-screen.jsonl` 读的是屏幕像素，包含 Windows 11 窗口打开动画。中位数为 win32 211 ms、iced-soft 247 ms、reactor 255 ms、slint 280 ms、iced 914 ms。动画给所有方案加上了约 120–150 ms 的下限；屏幕取样会受遮挡影响（10 次中有 0–2 次失败，P90 离群），只作参考。

### 3.2 干净系统首次启动（Windows Sandbox）

来源：`results/sandbox/sandbox.jsonl`。首次启动：vGPU 开 3 次、关 1 次；每次首次启动后在同一个 Sandbox 里再热启动 5 次。截图在 `results/sandbox/shots/`。

| 方案      | 首次 T_frame（vGPU 开） | 热 T_frame（vGPU 开） | 首次 T_frame（vGPU 关） | 热 T_frame（vGPU 关） |
| --------- | ----------------------: | --------------------: | ----------------------: | --------------------: |
| win32     |               139 / 153 |              96 / 103 |                     109 |              94 / 104 |
| slint     |               255 / 259 |             104 / 127 |                     218 |              96 / 100 |
| iced      |  **Sandbox 虚拟机崩溃** |                     — |                     645 |             222 / 272 |
| iced-soft |               483 / 634 |             103 / 120 |                     380 |             103 / 131 |
| reactor   |               636 / 684 |             336 / 647 |                     277 |             148 / 152 |

- 在没有 VC++ 运行库的干净系统上，所有 PoC 都能启动；reactor 携带的 Windows App SDK DLL 也没有引发缺 DLL 的问题。截图核对过：中文字体回退正确，各方案都跟随了 Sandbox 的浅色主题。
- **Iced + vGPU**：5 次尝试（3 次正式测试 + 2 次单独复现）都在启动时让整个 Sandbox 虚拟机意外退出，`wsb` 报告 `0x80370106`（虚拟机或容器意外退出）。用 `WGPU_BACKEND=dx12` 强制 DX12 结果相同；强制 Vulkan 时 300 s 内没有首帧（`sandbox/iced_backend_probe.py`）。关闭 vGPU 后，wgpu 能正常回退。这次只在 Sandbox 的 GPU 半虚拟化环境下复现，没有在其他显卡或驱动上验证；但它表明 Iced 的 wgpu 路径一旦崩溃或挂起，不会自动回退到 tiny-skia。
- reactor 在 vGPU 开启时，Sandbox 内的热启动也要 336 ms，P90 达到 647 ms；关闭 vGPU 时反而更快（148 ms）。

## 4. 运行内存

来源：`results/warm.jsonl`（首帧后静置 2 s）与 `results/progress.jsonl`（更新模式下以 32 MiB/s 解包 64 MiB 载荷，200 个文件，每 100 ms 采样，各 5 次，全部成功）。

| 方案      | 欢迎页 工作集 / 私有 MiB | 进度页峰值 工作集 / 私有 MiB | 进度页进程 CPU |
| --------- | -----------------------: | ---------------------------: | -------------: |
| win32     |               15.9 / 2.3 |                   17.3 / 3.8 |         188 ms |
| slint     |               27.6 / 8.3 |                   28.7 / 9.9 |         188 ms |
| iced      |            152.6 / 194.9 |                155.1 / 197.4 |         750 ms |
| iced-soft |              26.9 / 11.4 |                  27.8 / 12.9 |         328 ms |
| reactor   |              87.2 / 86.0 |                  89.7 / 87.2 |         438 ms |

- 进度页 CPU 包含解包本身（各方案相同）和每秒最多 60 次的进度刷新。软渲染的 Slint 与 Win32 持平，iced-soft 多出约 140 ms。
- reactor 在 Sandbox 中的私有内存是 57 MiB（vGPU 开）和 19 MiB（vGPU 关），而在主机上是 86 MiB，差值与 GPU 驱动有关。Iced 默认在 Sandbox 关闭 vGPU 时为 53 / 47 MiB；主机上的 195 MiB 私有内存主要来自 NVIDIA 驱动。

## 5. UAC / 权限提升

| 检查                                    | 结果                                                                                                                          |
| --------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| U1 以管理员身份运行                     | Sandbox 中所有记录都是 `host_elevated: true`，各方案均正常显示和操作（iced 仅限 vGPU 关闭）                                   |
| U2 通过 `runas` 启动提权实例并接续安装  | Sandbox 中 17/17 次子进程为提权、出现首帧。首帧：win32 126–142 ms、slint 130–182 ms、iced-soft 132–161 ms、reactor 185–398 ms |
| U3 提权实例以未提权身份启动应用         | 主机上更新交接 50/50 次，新版应用记录 `elevated: false`；Sandbox 中 UAC 关闭、Explorer 本身提权，无法验证                     |
| U4 提权窗口中的文件夹选择框与中文输入法 | **未测**（需要交互，按决定不在主机上人工操作）                                                                                |
| U5 Sandbox 默认管理员首次启动           | 同 §3.2                                                                                                                       |

提权与降权由共享的 `installer-core` 实现，与 GUI 框架无关。各框架之间可比的差异只在于提权进程能否正常渲染，而本轮测得的方案（iced + vGPU 除外）都可以。

## 6. 更新进程交接

来源：`results/handoff.jsonl`（主机，每方案 10 次）。假应用启动 `--update` 安装器后，模拟 1000 ms 的关闭流程再退出；安装器等它退出后替换文件，再重启新版。

| 方案      | 成功  | 交接 → 安装器首帧 | 交接 → 新版启动 | 旧版退出 → 新版启动 | 等待期间 `WM_NULL` 往返 |
| --------- | ----- | ----------------: | --------------: | ------------------: | ----------------------: |
| win32     | 10/10 |           87 / 95 |     1055 / 1102 |             41 / 88 |                  0.1 ms |
| slint     | 10/10 |         167 / 180 |     1124 / 1126 |             42 / 44 |                  0.3 ms |
| iced      | 10/10 |         772 / 973 |     1096 / 1107 |             40 / 51 |                  0.2 ms |
| iced-soft | 10/10 |         137 / 146 |     1072 / 1080 |             40 / 47 |                  0.2 ms |
| reactor   | 10/10 |         320 / 394 |     1063 / 1071 |             39 / 40 |                  0.1 ms |

- 安装器在旧版仍在关闭时就显示了进度窗口，等待在工作线程上进行，各方案的界面都保持响应。
- 只要首帧早于旧版退出，“交接 → 新版启动”的时间就由模拟的关闭流程决定，与框架无关。Sandbox 中的交接（每方案 3 次 × 4 轮，iced 仅 vGPU 关闭的 3 次）也全部成功。

## 7. UI 开发与维护成本

| 项目                       | win32                          | slint                                               | iced / iced-soft                    | reactor                                                             |
| -------------------------- | ------------------------------ | --------------------------------------------------- | ----------------------------------- | ------------------------------------------------------------------- |
| 界面层代码行（rustfmt 后） | 727                            | 278（含约 100 行 `.slint` 标记）                    | 238                                 | 265                                                                 |
| 依赖 crate（normal）       | 17                             | 229                                                 | 165 / 108                           | 29                                                                  |
| 全量 / 增量构建            | 13.7 s / 2.6 s                 | 71.4 s / 35.2 s                                     | 68.8 s / 48.9 s；39.7 s / 17.9 s    | 35.8 s / 14.2 s                                                     |
| 构建期联网                 | 否                             | 否                                                  | 否                                  | **是**：首次构建从 NuGet 下载 WinAppSDK 与 WebView2 包              |
| UIA 可发现性（选项页）     | 完整；编辑框自动取到标签名     | 完整；编辑框缺名称                                  | **无**：只有标题栏的 3 个系统按钮   | 完整；编辑框缺名称                                                  |
| 跟随系统深色模式           | 否（ComCtl32 没有深色主题）    | 是                                                  | 是                                  | 是                                                                  |
| 跨线程更新 UI              | `PostMessageW` + 自定义消息    | `upgrade_in_event_loop`                             | `Task::run(channel)`                | 每个事件一个 `spawn_background`（`LocalSender` 只能在 UI 线程使用） |
| 取得 HWND                  | 直接                           | `raw-window-handle`                                 | `window::run` + `raw-window-handle` | **不提供**，借用 `GetActiveWindow()`                                |
| 缺失控件或能力             | 无内置布局，DPI 与字体需手写   | 单选按钮只有 `RadioGroup` 的 `selected(value)` 接口 | 无原生文件夹选择框（共用 core）     | 尺寸约束不禁用最大化按钮                                            |
| 版本与成熟度               | windows 0.62（稳定，常规发版） | 1.18.1（1.x 稳定线）                                | 0.14（0.x，次版本会有破坏性变更）   | 0.100.0（2026 年首次发布，文档称 preview）                          |
| 许可                       | MIT / Apache-2.0               | GPL-3.0 / 免版税 / 商业三选一（本项目为 GPL-3.0）   | MIT                                 | MIT / Apache-2.0                                                    |

- 代码行与依赖数量来自 `results/loc.jsonl`、`results/deps.jsonl`；构建时间来自 `results/buildtime.jsonl`，每个 PoC 使用独立的 target 目录、关闭 kache，依赖已预先下载。增量构建是 touch 界面源文件后重新编译，fat LTO 链接占了大部分时间。
- 编辑框缺名称是 PoC 没有设置可访问标签造成的，不是框架限制；Iced 的问题则是 0.14 本身不提供 UI Automation 支持。

## 8. 硬性门槛（计划 §7）

| 门槛                       | win32 | slint | iced                     | iced-soft | reactor                       |
| -------------------------- | ----- | ----- | ------------------------ | --------- | ----------------------------- |
| 干净系统无需额外运行库     | 满足  | 满足  | 满足                     | 满足      | 满足（需随附约 60 MB 运行时） |
| 中文正确显示               | 满足  | 满足  | 满足                     | 满足      | 满足                          |
| 管理员身份运行正常         | 满足  | 满足  | 满足（vGPU 关闭时）      | 满足      | 满足                          |
| 无 GPU 时能显示            | 满足  | 满足  | 满足                     | 满足      | 满足                          |
| 虚拟 GPU（GPU-PV）下能显示 | 满足  | 满足  | **不满足**（虚拟机崩溃） | 满足      | 满足                          |

最后一行是本轮新增的观察，不在原计划的门槛中。

## 9. 局限

- 只有一台主机（Insider 版本、高端 GPU、200% 缩放），没有 Windows 10、低端 GPU 或机械硬盘的数据；Sandbox 与主机共享同一 OS 版本。
- 冷启动只清空了备用列表，没有清掉仍被映射的系统 DLL；Sandbox 首次启动更接近重启后的第一次启动，但每个方案只有 3 + 1 个样本。
- U4 没有测；U3 只在主机上验证过。
- reactor 剪裁版只统计了体积，没有运行验证；也没有实现并测量 reactor 的自解压单文件形态。
- PoC 的界面细节不完全一致（例如 Iced 默认字号更大、Slint 单选项更高），但不影响首帧判定和测量项目。

## 10. 过程中修正的问题

- 首帧最初按屏幕像素判定，Win32 的 T_frame 比 T_show 晚约 150 ms，原因是 Windows 11 的窗口打开动画；改为读窗口自身内容（§1），屏幕判定保留为辅助指标。计划文档已同步修改。
- 进度页测试的第一次运行中，测量器传给 PoC 的载荷与目标目录是相对路径，而 PoC 以自己所在目录为工作目录，导致找不到载荷；改为绝对路径后，进度页与交接测试全部重跑。
- Windows Sandbox 的 `LogonCommand` 在本机没有执行；改用 `wsb start/connect/exec` 驱动。`wsb` 的本地 gRPC 连接会经过环境中的 HTTP 代理而失败，脚本因此去掉了代理变量。
- 托管的 `System.Windows.Automation` 把 ComCtl32 v6 控件都报告为 `Pane`；改用原生 `IUIAutomation`。

## 11. 补测：Slint 渲染器与 WPF 对照（2026-10-25）

**目的**：安装完成页要放应用 About 页的 logo 动画（入场模糊、淡入、缩放，2.4 s 周期的旋转加缩放摇摆，点击抖动）。Slint 1.18.1 的软件渲染器不支持旋转和缩放（`rotate`/`scale` 是空的 TODO，master 同样如此，见 [nyanpasu-installer#2](https://github.com/libnyanpasu/nyanpasu-installer/issues/2)）。本节测量 Slint 其他渲染器能否支撑这套动画、代价多大，并以 WPF 作对照。

**PoC**：`bench/gui-selection/crates/poc-render`，用安装器完成页的 Mica 分层（透明底、`LayerFillColorDefault` 内容层）和 logo 动画，每种渲染器单独编一个 exe。动画按 `animated-logo.tsx` 的曲线与时长实现，旋转和缩放用 `transform-rotation`/`transform-scale`。Slint 没有作用于元素本身的模糊（master 新增的 `backdrop-blur` 只模糊背后内容，也只有 Skia 支持），所以入场只淡入、缩放，不模糊。WPF 对照（`bench/gui-selection/poc-wpf`，.NET 10、`ThemeMode="System"` 的 Fluent 主题自带 Mica）用 `BlurEffect`、`RotateTransform`、`ScaleTransform` 与 `KeySpline` 完整复刻，包括模糊。

**条件**：同 §1 的主机（i9-14900KF、RTX 4090、Windows 11 10.0.26300），显示器 3840×2160、**160 Hz**、200% 缩放。Slint 的 winit 后端按显示器刷新率出帧（`frame_throttle.rs` 的 `TimerBasedFrameThrottle`），没有限制帧率的接口，所以 Slint 的动画开销按每秒 160 帧计。WPF 动画默认上限 60 fps；`wpf-160` 用 `--fps 160` 改写 `Timeline.DesiredFrameRate`，CPU 几乎不变，无法确认 WPF 实际的出帧率。测量器 `bench start` 新增 `--measure-ms`（稳定后再测一段时间的进程 CPU、GPU 3D 引擎平均占用与显存，取自 `GPU Engine`/`GPU Process Memory` 性能计数器）与 `--candidate-arg`。原始数据：`results/render-*.jsonl`；汇总：`python summarize-render.py`。

### 11.1 Windows 上各渲染器用的图形接口

来自 Slint 1.18.1 源码：

| 渲染器 | 接口 | 依据 |
| --- | --- | --- |
| `software` | CPU 光栅化，softbuffer 提交 | `i-slint-renderer-software` |
| `femtovg` | OpenGL（glutin/WGL） | `renderer/femtovg.rs` |
| `femtovg-wgpu` | wgpu 30，Windows 上排除 GL，即 DX12 或 Vulkan | `i-slint-core/graphics/wgpu_30.rs` `default_backends_to_avoid` |
| `skia` | Skia，默认经 wgpu 走 Direct3D 12 | `i-slint-renderer-skia/lib.rs:239` |
| `skia-opengl` | Skia，OpenGL | 同上 |
| `skia-software` | Skia CPU 光栅化 | `software_surface.rs` |
| `vello` | Vello（anyrender），wgpu 29 | `i-slint-backend-winit` 的 `renderer-vello` |

### 11.2 体积与构建

来源：`results/render-size.jsonl`（`z` 档、fat LTO、静态 CRT，与 §2 相同）。

| 方案 | 文件数 | 未压缩 | xz 后 |
| --- | ---: | ---: | ---: |
| software | 1 | 8.35 MB | 3.62 MB |
| femtovg | 1 | 8.26 MB | 3.63 MB |
| femtovg-wgpu | 1 | 10.96 MB | 4.57 MB |
| skia（含 skia-opengl、skia-software） | 1 | 15.92 MB | 6.26 MB |
| vello | 1 | 11.25 MB | 4.56 MB |
| wpf（框架依赖） | 4 | 0.18 MB | 0.07 MB |
| wpf（自包含） | 399 | 146.0 MB | 43.8 MB |

- **Skia 需要从源码编译**：rust-skia 只发布动态 CRT 的预编译库，静态 CRT 组合会 404（`skia-binaries-…-static.tar.gz`），`skia-bindings` 随即从源码编译 Skia。本机需要 LLVM（`LLVM_HOME`）、为 git 开 `core.longpaths`、用 `SKIA_GN_ARGS` 指定不在 C 盘的 Windows SDK，并把 target 目录放在盘符根附近（ninja 在超过 `MAX_PATH` 的路径上失败），见 `build-skia-static.sh`。首次构建 812 s。动态 CRT 版只有 15.40 MB，但干净系统上缺 VC++ 运行库，安装器不能用。
- WPF 框架依赖版要求机器上已有 .NET 10 Desktop Runtime；Windows 不自带。自包含版 399 个文件，WPF 不支持裁剪。

### 11.3 Mica

方法：打开 PoC 并激活窗口，读页脚（窗口底层）一个屏幕像素的颜色，不保存截图。对照：`software --no-mica`（纯色底）为 32,32,32。

| 方案 | 页脚像素 | 结论 |
| --- | --- | --- |
| software | 37,30,27 | Mica |
| femtovg | 36,30,29 | Mica |
| skia-software | 36,31,30 | Mica |
| wpf | 34,31,31 | Mica |
| femtovg-wgpu | 255,255,255 | 不透明白底，没有 Mica |
| skia（D3D12） | 0,0,0 | 透明部分画成黑色 |
| skia-opengl | 0,0,0 | 同上 |
| vello | 255,255,255 | 不透明白底 |

在 Slint 1.18.1 里，所有经 wgpu 的渲染器以及 skia-opengl 都画不出透明窗口，与 Mica/亚克力分层不兼容；要用它们，窗口只能改回纯色底。

原因在 Slint 对 wgpu 的接入，不在 wgpu 或 Windows：wgpu 默认用 HWND 交换链（`Dx12SwapchainKind::DxgiFromHwnd`，文档注明不支持透明），透明需要改用 DirectComposition（`DxgiFromVisual`，wgpu 30 已支持）。Slint 1.18.1 没有选它；就算用环境变量 `WGPU_DX12_PRESENTATION_SYSTEM=Visual` 也无效，因为 Slint 构建 wgpu 时没开 `std` 特性，读不到环境变量；而且预乘 alpha 模式是在交换链建好之后才设的，DX12 下改不了。上游：[slint-ui/slint#13572](https://github.com/slint-ui/slint/issues/13572)（Skia wgpu 黑底，含上述分析，open）、[#4120](https://github.com/slint-ui/slint/issues/4120)（Skia 透明黑底，open）、修复 PR [#13235](https://github.com/slint-ui/slint/pull/13235)（改用 `DxgiFromVisual`，覆盖 femtovg-wgpu 与 Skia，open）。skia-opengl 的黑底原因未查明：#4120 中维护者称 OpenGL 路径透明可用，另有用户报告 AMD 上不行，本机 NVIDIA 上同样黑底，而同机的 femtovg（同为 OpenGL）正常。

### 11.4 首帧与内存

来源：`results/render-animated.jsonl`，主机热启动 10 次（预热 2 次）。内存在首帧 2 s 后取；启动 CPU 包含这 2 s 里的入场动画。

| 方案 | T_show | T_frame | 工作集 MiB | 私有 MiB | 启动 CPU ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| software | 137 / 148 | 195 / 208 | 27.8 / 27.9 | 8.4 / 8.5 | 344 / 391 |
| femtovg | 311 / 329 | 372 / 389 | 77.9 / 77.9 | 87.0 / 88.1 | 430 / 500 |
| femtovg-wgpu | 1026 / 1043 | 1094 / 1128 | 137.3 / 137.4 | 174.1 / 174.6 | 969 / 1062 |
| skia | 639 / 663 | 689 / 716 | 223.5 / 223.7 | 262.1 / 262.8 | 539 / 625 |
| skia-opengl | 637 / 643 | 687 / 703 | 223.5 / 223.6 | 262.0 / 263.0 | 625 / 672 |
| skia-software | 218 / 220 | 273 / 302 | 105.2 / 105.2 | 47.9 / 48.0 | 391 / 422 |
| vello | 1028 / 1073 | 1079 / 1125 | 144.5 / 144.9 | 440.1 / 441.2 | 992 / 1047 |
| wpf（框架依赖） | 493 / 504 | 609 / 644 | 115.8 / 116.0 | 123.8 / 127.4 | 820 / 906 |

- 经 wgpu 的三个方案首帧都在 0.7–1.1 s，与 §3.1 的 Iced 默认（wgpu，871 ms）同一量级，主要花在窗口显示之前（选择适配器、加载驱动）。
- 主机上的私有内存大部分来自 NVIDIA 驱动；§4 的经验是 Sandbox 中会小很多。

### 11.5 动画开销

来源：同上，首帧 2 s 后再测 10 s；静态一列为 `--static`（logo 不动）5 次。CPU 为单核百分比。

| 方案 | CPU 动画 | CPU 静态 | GPU 3D 动画 | 独占显存 MiB | 共享显存 MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| software | 2.1 / 3.4（见下） | 0.0 | — | — | — |
| femtovg | 9.9 / 11.9 | 0.0 | 0.5 / 0.9 | 34.9 | 23.8 |
| femtovg-wgpu | 16.5 / 19.2 | 0.2 | 1.3 / 1.5 | 75.4 | 42.4 |
| skia | 15.2 / 17.3 | 0.3 | 0.6 / 0.6 | 108.9 | 65.9 |
| skia-opengl | 14.2 / 16.2 | 0.0 | 0.6 / 0.6 | 108.9 | 65.9 |
| skia-software | 13.2 / 15.6 | 0.0 | — | — | — |
| vello | 19.7 / 22.8 | 0.2 | 6.3 / 7.2 | 321.0 | 42.4 |
| wpf | 14.6 / 18.3 | 0.0 | 1.0 / 1.1 | 24.6 | 4.0 |
| wpf-160 | 13.9 / 16.4 | — | 1.1 / 1.1 | 24.6 | 4.0 |

- **software 的数字不可比**：它忽略旋转和缩放，摇摆期间画面基本不变。安装器里用宽高模拟缩放、SVG 每帧重新光栅化的实现，12 s 内 CPU 为 2.86 s（约 24%，见 `docs/testing.md` Card O）。
- 动画停下后所有方案都回到 0 附近，开销只发生在动画期间。
- GPU 渲染器的 CPU 并不低：Slint 每帧仍在 CPU 上遍历、提交整棵元素树，按 160 Hz 出帧。60 Hz 显示器上按帧数比例估算会低得多，但本轮没有在 60 Hz 下实测。

### 11.6 干净系统（Windows Sandbox）

**未测**：Windows Sandbox 同一时间只能运行一个实例（`wsb start` 返回 `CO_E_APPSINGLEUSE`），测量时另一个 Sandbox 正在使用。驱动脚本 `sandbox/run_render_sandbox.py` 已就绪（vGPU 开/关、首次启动、热启动与动画 CPU；只停止自己启动的实例）。§3.2 中 Iced 的 wgpu 路径在 vGPU 下让 Sandbox 虚拟机崩溃，经 wgpu 的渲染器在这一项得到结果之前不能视为可用；femtovg 在没有 OpenGL 驱动的系统上也可能无法创建上下文，同样待测。

### 11.7 局限

- 只有一台主机、一种显示器刷新率（160 Hz）；没有 60 Hz、核显或 Windows 10 的数据。
- Slint 没有元素模糊，所有 Slint 方案的入场都少了模糊；WPF 包含模糊。
- 点击抖动只做了功能实现，没有单独测量开销。
- 各方案的界面细节不完全一致（WPF 的字体和控件样式来自 Fluent 主题）。
