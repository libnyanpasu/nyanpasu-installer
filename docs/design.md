# Slint 安装器：替换 Tauri NSIS 安装器

**日期：** 2026-10-23

**状态：** 已定稿，未实施。§11 的决定已于 2026-10-23 裁定；下一步是界面视觉稿。

**基线：** clash-nyanpasu `main@2d988c696`；tauri-plugin-updater 2.14.0（`backend/Cargo.lock`）；tauri CLI 2.12.4；Slint `=1.18.1`（与 `nyanpasu-widget`、`nyanpasu-crash-reporter` 相同）。

**依据：** [GUI 选型 benchmark 报告](benchmark/gui-report.md)；当前 NSIS 模板 [`installer.nsi`](https://github.com/libnyanpasu/clash-nyanpasu/blob/2d988c696/backend/tauri/templates/installer.nsi)；Velopack `59d55caa` 与 Tauri `c464ef92` / `1.x@0a9a39b6` / plugins-workspace `c75459d8` 的源码（链接见 §12）。

**权威顺序：** clash-nyanpasu 的 [AGENTS.md](https://github.com/libnyanpasu/clash-nyanpasu/blob/2d988c696/AGENTS.md) 与 [development guides](https://github.com/libnyanpasu/clash-nyanpasu/blob/2d988c696/docs/development/README.md) 中适用于本仓库的部分（Rust 风格、snafu 错误、测试、提交规范）> 本文 > 后续实施计划。

**路径约定：** §2 等处未加链接的 `backend/`、`scripts/`、`.github/` 路径都相对 clash-nyanpasu 仓库。

## 1. 决策与范围

1. **GUI 框架选 Slint（软渲染）。** 依据 benchmark：单文件 8.6 MB（xz 3.7 MB），热启动首帧 162 ms，工作集 27 MiB，干净系统 / 提权 / 无 GPU / GPU-PV 下都能显示，跟随深色模式，UIA 可发现。WinUI（windows-reactor）需要随附约 60 MB 运行时或先装运行时、不能单文件、构建期联网，且只能在 Windows 11 加载，实施代价不成比例。仓库已有两个 Slint 进程（widget、crash reporter），沿用同一套依赖 pin 与软渲染后端。
2. **生命周期插件参考 Velopack 的 hooks。** 在固定的生命周期位置调用插件；Clash Nyanpasu 的定制逻辑（停核心、杀进程、卸服务、清注册表）全部改写为内置插件，引擎本身不含产品特有逻辑。
3. **功能对齐当前 NSIS 安装器**（§6 逐项列出保留 / 改变 / 删除）。
4. **打包用独立 CLI（`nyanpasu-bundler`），不在 `build.rs` 里打包。** 安装器 stub 每个架构只编译一次；打包是“预编译 stub + 追加载荷 + 回填偏移”，与应用编译解耦，秒级完成。
5. **安装器独立成仓库** `libnyanpasu/nyanpasu-installer`：安装器、打包 CLI、benchmark 工具都在本仓库；clash-nyanpasu 只保留产品配置与 CI 调用（§9）。
6. **兼容当前 Tauri 升级机制**：已发布的应用（Tauri 2 插件，以及更早的 Tauri 1 内置 updater）调用新安装器时传 NSIS 风格参数；updater 产物同时支持 `v1Compatible`（`.nsis.zip`）与将来的 v2（裸 `-setup.exe`），清单 JSON 与平台键不变。

包含：安装器 stub（安装 / 更新 / 卸载 / 维护）、插件接口与内置插件、打包 CLI、CI 接入、从现有 NSIS 安装原地接管。

不包含：macOS / Linux 打包（继续用 `tauri bundle`）、便携 zip（`scripts/src/release/portable.ts` 不变）、增量（delta）更新、应用内 updater 的下载逻辑（[app-updater-download spec](https://github.com/libnyanpasu/clash-nyanpasu/blob/2d988c696/docs/spec/2026-10-06-app-updater-download/design.md) 另行推进）、MSI 以及从 WiX/MSI 旧安装迁移。

## 2. 现状事实

### 2.1 构建与发布

| 事实                                                                                                                                                                           | 证据                                                                                            |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------- |
| Windows 只打 NSIS，目标 x86_64 / aarch64，无 i686                                                                                                                              | `tauri.windows.conf.json`；`deps-build-windows-nsis.yaml:33-40`                                 |
| 先 `tauri build --no-bundle` 编译一次，再 `tauri bundle --bundles nsis` 打包并用 `TAURI_SIGNING_PRIVATE_KEY` 签 updater 产物                                                   | `deps-build-windows-nsis.yaml:171-210`                                                          |
| fixed-WebView2 变体：解出 FixedVersionRuntime 到 `backend/tauri/WebView2`，用 `overrides/fixed-webview2.conf.json` 再打一次，再改文件名                                        | 同文件 `:266-324`                                                                               |
| `createUpdaterArtifacts: "v1Compatible"`：除 `-setup.exe(.sig)` 外，另用 `downloadBootstrapper` 模式重打一份到 `nsis-updater/`，压成 `.nsis.zip` 并签名                        | `tauri.conf.json`；tauri-bundler `nsis/mod.rs#L590-L596`、`updater_bundle.rs#L121-L196`         |
| 上传时 `nsis-updater/*-setup.exe` 改名为 `*-updater.exe`                                                                                                                       | `deps-upload-release-assets.yaml:34-39`；`scripts/src/artifacts/central-publication.ts:104-107` |
| 清单只收录 `*.nsis.zip`，平台键 `windows-x86_64` / `windows-aarch64` / `*-fixed-webview`（另有 `win64`），无 `-nsis` 键；生成器要求 `.sig` 可信注释中的 `version:` 与 tag 一致 | `scripts/src/updater/updater-platforms.ts:4-75`                                                 |
| nightly 用 `tauri signer sign --app-version` 重签 `.nsis.zip`                                                                                                                  | `scripts/src/release/sign-nightly-updater.ts:10-25`                                             |

### 2.2 应用侧更新

| 事实                                                                                                                                                                                 | 证据                                                                                                  |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------- |
| 应用用插件自带的 `Update::download` / `Update::install`；`on_before_exit` 先走 `shutdown_before_exit_blocking`                                                                       | `client/app_update/adapters.rs:35-186`；`utils/exit.rs:219-226`                                       |
| 未配置 `installMode` / `installerArgs`，即 Passive                                                                                                                                   | `tauri.conf.json`；plugin `config.rs:14-23`                                                           |
| 插件：zip 载荷解压后运行第一个 `.exe`/`.msi`，否则把 PE 写成临时 `<app>-<ver>-installer.exe`；`ShellExecuteW("open")`（不是 `runas`），然后 `exit(0)`                                | plugin `updater.rs#L1009-L1201`                                                                       |
| Tauri 2 插件参数：`/P /UPDATE /R /ARGS <argv[1..]，含空格、制表符或 / 的加引号> <installerArgs>`                                                                                     | plugin `updater.rs#L1053-L1083`、`#L2047`                                                             |
| Tauri 1 参数：`/P /R /NS /UPDATE /ARGS <argv[1..] 不转义> <installerArgs>`                                                                                                           | tauri `1.x` `updater/core.rs#L907-L1096`；`tauri-utils/config.rs#L2761-L2767`                         |
| 平台键查找：先 `{os}-{arch}-{installer}`（installer 来自 exe 内被 bundler 回填的 `__TAURI_BUNDLE_TYPE_VAR_NSS` 标记），再 `{os}-{arch}`；fixed 构建用自定义 target `*-fixed-webview` | plugin `updater.rs#L743-L773`；tauri-bundler `bundle.rs#L40-L98`；`backend/tauri/src/bundle.rs:60-77` |
| 便携模式禁用 updater                                                                                                                                                                 | `client/mod.rs:536-539`                                                                               |

### 2.3 安装态

| 事实                                                                                                                                                                  | 证据                                                       |
| --------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------- |
| 应用从 `current_exe()` 的父目录推导安装目录，**不读 NSIS 注册表**；便携看 `.config/PORTABLE`，fixed 看 `WebView2/`                                                    | `host_paths.rs:14-24`；`bundle.rs:27-45,80-82`             |
| nyanpasu-service 由应用安装（`runas`），运行于 `%ProgramData%\nyanpasu-service\data\`；安装器只负责停核心与卸载时移除                                                 | `core/service/control.rs:129-270`；`installer.nsi:578-635` |
| 开机自启由应用经 `auto_launch` 写 `HKCU\...\Run\Clash Nyanpasu`；`clash`/`clash-nyanpasu` 协议由应用运行时注册到 HKCU                                                 | `client/system_proxy/adapters.rs:66-133`；`lib.rs:387-388` |
| NSIS 写 `SHCTX\Software\<manufacturer>\Clash Nyanpasu`（默认值 = 安装目录）与 `SHCTX\...\Uninstall\Clash Nyanpasu`（含 `MultiUser.InstallMode`、`MainBinaryName` 等） | `installer.nsi:83-85,859-895`                              |

## 3. 架构

### 3.1 包与依赖方向

| 包                          | 拥有                                                                                                                         | 不得依赖                   |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | -------------------------- |
| `nyanpasu-installer-format` | 载荷与安装清单格式、stub 占位区布局；读写函数与纯类型                                                                        | 任何 GUI、Windows API      |
| `nyanpasu-installer-core`   | 参数解析、已有安装探测、`InstallerClient` 门面与会话状态机、生命周期引擎与内置插件、port trait 及其 Windows 实现、无界面运行 | 任何 GUI 框架              |
| `nyanpasu-installer-slint`  | Slint 前端：把会话快照渲染成页面，把用户操作翻译成门面调用；`.slint` 界面、翻译、文件夹选择框                                | 引擎内部模块（只用门面）   |
| `nyanpasu-installer`        | stub 二进制，组合根：解析参数、读自身载荷、组装适配器、选择前端（Slint / 无界面）、提权重启与卸载自复制                      | —                          |
| `nyanpasu-bundler`          | 打包 CLI：读配置、收集文件、压缩、写入 stub、改 PE 资源、调用签名                                                            | 任何 GUI、`installer-core` |

- 安装器是在用户机器上第一个运行、且必须独立工作的程序，不复用应用的 actor 体系；它不引入 tokio，用线程与通道。
- `format` 由 stub 与 bundler 共享，是两个真实消费者，不是预先抽象。
- 包位于本仓库 `crates/`，组成一个 workspace；`bench/gui-selection/` 是独立 workspace，不并入。
- Slint 版本与 clash-nyanpasu 保持一致（当前 `=1.19.0`），直接用 `i-slint-backend-winit` + `renderer-software`，理由同 crash reporter（避开 Slint 选择器引入的 muda）。与应用共用的 Slint 组件和辅助函数（`Fluent` 配色、`LogView`、等宽字体与窗口居中）来自 [`nyanpasu-slint`](https://github.com/libnyanpasu/nyanpasu-slint)。
- `bench/gui-selection/crates/installer-core` 中经 benchmark 验证的提权、降权启动、等待进程退出与文件夹选择框代码迁入对应的包；bench 工具本身保持独立。

### 3.2 GUI 解耦：`InstallerClient` 门面

目标：换掉 Slint 只需重写 `nyanpasu-installer-slint` 一个包和组合根里的一行选择，不触及引擎。做法参照 clash-nyanpasu 的 `NyanpasuClient`：前端只面对一个提供领域操作的门面，状态由单一所有者串行持有。

```text
前端（Slint / 将来其他）            nyanpasu-installer-core
  渲染 Snapshot  ◄── Update ──────  Session 线程（唯一的状态所有者）
  用户操作 ──── InstallerClient ──►   ├── Wizard：当前页面、各页选择、可用操作
                 （领域方法）          ├── 提问：插件经 Prompter port 发问，等待回答
                                      └── Engine 工作线程：生命周期、文件事务、插件
```

- **会话状态归 core 所有**：当前页面（`Screen`）、各页选择（范围、目录、维护方式、快捷方式、是否删除数据、是否完成后启动）、进度、待回答的提问、结果。页面流转规则（有已有安装才显示维护页、`/P` 直接进入进度、同版本时“卸载”改变主按钮语义、降级受 `allowDowngrades` 约束等）是产品逻辑，放在 core 的 `Wizard` 里，用纯值单元测试；前端不重复这些判断。
- **门面是领域操作，不是消息总线**：`InstallerClient` 提供 `select_scope`、`set_install_dir`、`choose_maintenance`、`next`、`back`、`start`、`answer`、`set_language`、`finish` 等方法，以及 `subscribe() -> Receiver<Update>` 和 `snapshot()`。不暴露内部通道、引擎或 port。
- **快照是可直接渲染的视图模型**：每次状态变化发布一个带递增 revision 的完整 `Snapshot`；前端只需“收到就渲染”，可丢弃过期 revision。进度更新按时间合并（不超过约 60 次/秒，与 benchmark 一致）。
- **文案在前端本地化**：core 只发类型化的值——步骤种类（`StepKind::StopApps` 等）、进度细节（`Detail::Copying { file, index, total, done, len }`）、提问种类（`Prompt::ProcessesRunning { names }`）、失败种类加英文技术细节。前端负责翻译，因此 core 不依赖任何 i18n 设施。
- **无界面不是前端的特例**：`/S` 由组合根直接驱动 `Session` 直到完成；提问的默认答案（`/P`、`/S` 下结束进程等）由 core 的策略给出，前端永远看不到这些提问。
- **前端专属能力留在前端**：文件夹选择框、窗口、DPI、深色模式、翻译选择属于前端包；core 只接收选择结果（例如 `set_install_dir(path)`）。
- 引擎内部：`Plan`（纯数据：模式、范围、目录、旗标、已有安装）→ 生命周期按阶段调用插件链（§4）→ 内置步骤（文件事务、注册表、快捷方式、WebView2）→ ports（Fs / Registry / Processes / Shell / Elevation / Prompter）。所有基础设施在 port 之后，引擎和内置插件可以用假实现做单元测试（[testing.md](https://github.com/libnyanpasu/clash-nyanpasu/blob/2d988c696/docs/development/testing.md)）。

### 3.3 一个 exe 承担安装、更新、卸载

- 载荷存在时为 setup；安装时把**不带载荷的已签名 stub** 作为普通文件 `uninstall.exe` 写入安装目录，因此卸载器与安装器是同一份代码、同一签名。和 NSIS 从安装器自身写出卸载器一样，载荷里不另存一份：setup 的开头就是这个已签名的 stub，安装时截出这一段，恢复 setup 签名改写过的 PE 校验和与证书表目录项（Authenticode 哈希不覆盖这两处），再把载荷定位区复原为未回填状态，得到与签名时逐字节相同的文件；manifest 记录它的长度、SHA-256 与这两个原值（`uninstaller` 字段，格式版本 6），安装时校验哈希。
- `uninstall.exe` 运行时先把自己复制到 `%TEMP%` 并以原参数重新启动，再由临时副本删除安装目录（替代 NSIS 的 `_?=` 机制）；临时副本退出前用 `MoveFileEx(..., MOVEFILE_DELAY_UNTIL_REBOOT)` 或自删批处理清理自身（实施时二选一并测试）。

## 4. 生命周期与插件

### 4.1 阶段

| 阶段              | 时机                                     | 对应的 NSIS / Velopack 位置                                           | 可中止           |
| ----------------- | ---------------------------------------- | --------------------------------------------------------------------- | ---------------- |
| `Init`            | 参数解析、已有安装探测完成后，显示首页前 | `.onInit`                                                             | 是               |
| `BeforeInstall`   | 用户确认后、触碰任何文件前（安装与更新） | `NSIS_HOOK_PREINSTALL`；Velopack `obsolete`（对旧版）                 | 是               |
| `StopApp`         | 文件替换前                               | `StopCoreByService` + `CheckAllNyanpasuProcesses`                     | 是               |
| `AfterFiles`      | 文件就位后、事务提交前   | —                                                                     | 是（触发回滚）   |
| `AfterInstall`    | 注册表、快捷方式写入后                   | `NSIS_HOOK_POSTINSTALL`；Velopack `install` / `updated`               | 否（失败只记录） |
| `BeforeUninstall` | 卸载确认后、删文件前                     | `NSIS_HOOK_PREUNINSTALL`；Velopack `uninstall`                        | 是               |
| `AfterUninstall`  | 删文件与注册表之后                       | `NSIS_HOOK_POSTUNINSTALL`                                             | 否               |
| `Launch`          | 完成后启动应用前（`/R` 或完成页勾选）    | `.onInstSuccess` / `RunMainBinary`；Velopack `firstrun` / `restarted` | 否               |

规则：

- 插件按注册顺序串行执行；可中止阶段中第一个返回错误的插件终止流程，已执行的文件事务按 §5.2 回滚。
- `AfterInstall` 之后不再中止：此时新版已提交，失败只写日志并在完成页提示（与 Velopack `install` hook 失败只告警一致）。
- 插件拿到只读的 `&Plan` 与 `&mut Context`（ports、日志、进度、`Prompter`）；不能修改 `Plan`，避免插件之间通过隐藏状态耦合。

### 4.2 接口

集成 Hook 通过 `HookOptionSpec` 声明界面选项和 CLI 开关，`Choices.options` 保留升级时的现场状态，提权时按原计划续跑。新装默认勾选桌面和开始菜单，`/NS`、`/NO_DESKTOP_SHORTCUT`、`/NO_START_MENU_SHORTCUT` 可关闭。配置了 `cli-path` 的产品交互新装默认加入 PATH，静默新装默认关闭，`/NO_ADD_TO_PATH` 优先于 `/ADD_TO_PATH`。升级保留实际 PATH，`CliInPath` 只作旧偏好，显式关闭仅撤销本实例添加的项。配置了 `run-value` 才提供开机启动，默认关闭，可传 `/AUTOSTART` 或 `/NO_AUTOSTART`。

`HookJournal` 在产品和范围对应的注册表独立键中先写入逆操作和事务路径，再修改集成。恢复时依据同一文件提交标记判断是否逆序还原系统集成和文件。保活名单从 Restart Manager 和终止名单中排除，同卷移动到备份区，提交后无法清理的备份留待下次回收。


```rust
pub trait Hook {
    fn options(&self) -> &'static [HookOptionSpec];
    fn apply(&self, plan: &Plan, cx: &mut Context<'_>, journal: &mut HookJournal) -> Result<(), integration::Error>;
    fn name(&self) -> &'static str;
    fn on(&self, phase: Phase, plan: &Plan, cx: &mut Context<'_>) -> Result<(), PluginError>;
}
```

- `Phase` 是 `#[repr(u8)]` 枚举，`on` 内部 `match` 自己关心的阶段，其余返回 `Ok(())`。不用每阶段一个默认方法，避免新增阶段时静默无人处理；需要列举阶段时用 strum 派生。
- `PluginError` 每个插件用自己的 snafu 错误类型，按失败步骤命名变体，统一实现 `std::error::Error` 后装箱给引擎。
- 插件在编译期注册（stub 的组合根 `main.rs` 里一个 `Vec<Box<dyn Hook>>`）。不做动态库加载：安装器单文件且需签名，运行时加载外部 DLL 既增加攻击面也破坏单文件。

### 4.3 应用进程 hook（Velopack 式，仅协议）

第一版不实现，只在此固定协议，等应用侧有具体需求再同时实现应用入口与 `AppHook` 插件。为了让应用自己在安装 / 更新 / 卸载时执行逻辑而不必重编安装器，提供内置插件 `AppHook`，与 Velopack 的约定同形：

```text
"<安装目录>\Clash Nyanpasu.exe" --nyanpasu-installer-hook <after-install|before-update|after-update|before-uninstall> <版本>
```

- 是否启用、在哪些阶段启用由打包配置声明（届时在 §7.2 的配置中增加 `[hooks]`），默认关闭。超时：`after-install` 30 s、更新两者 15 s、`before-uninstall` 30 s；超时结束进程，非零退出只记录。工作目录为安装目录，以未提权身份运行（提权安装时经降权启动）。
- 应用需要在 `main` 最早处识别该参数并在完成后退出，**不得**进入单实例、窗口或核心启动。启用前应用侧必须先实现这一入口；本 spec 只定义协议。

### 4.4 内置插件（替代 NSIS 定制）

插件按下表顺序注册，所有产品名、进程名、注册表值、服务名与路径来自 §7.2。

| 插件 | 阶段 | 行为 |
| --- | --- | --- |
| `GracefulStop` | `StopApp`、`BeforeUninstall` | 对配置进程的所有顶层窗口（含隐藏窗口与 `HWND_MESSAGE` 子窗口）发送 `WM_QUERYENDSESSION`、`WM_ENDSESSION(TRUE, ENDSESSION_CLOSEAPP)`，总超时默认 10000 ms。等待退出，让应用自己还原代理；超时警告后进入原有停止路径。per-user 仅当前会话。 |
| `StopCoreViaService` | `StopApp`、`BeforeUninstall` | 服务程序存在时运行 `rpc stop-core`，失败只记录。 |
| `StopProcesses` | `StopApp`、`BeforeUninstall` | Restart Manager 关闭占用安装文件的进程，再按名单终止；交互询问，`/P`、`/S` 自动确认。 |
| `ResetSystemProxy` | `AfterUninstall`，非更新 | 在交互用户上下文读取 WinINet 默认 LAN 连接。PROXY_SERVER 的所有端点匹配配置才清除 PROXY；PAC 仅匹配显式 URL 前缀时清除。保留原有 AUTO_DETECT，不凭空增加。设 DIRECT 后发 SETTINGS_CHANGED、PROXY_SETTINGS_CHANGED、REFRESH；外部代理不动。 |
| `RemoveService`（`PrivilegedTeardown`） | `BeforeUninstall`，非更新 | 提交前核验服务独占性和路径并完成授权，提交后清理服务、HKLM 自启值与自有协议。服务先调用 `uninstall`，再通过 SCM 确保停止、删除（程序缺失时直接 SCM）；最后删除配置的数据目录。 |
| `RemoveIntegrations` | `AfterUninstall`，非更新 | 交互用户的 Run 与 StartupApproved\Run 两个值、自有 HKCU 协议。HKLM WOW6432Node Run 与原生 StartupApproved\Run32、HKLM\Software\Classes 协议已在前面的提权批次处理。协议仅当命令目标等于安装目录主程序才删除；不使用合并视图 HKCR。 |
| `RemoveAppData` | `AfterUninstall`，非更新且勾选删除数据 | 在用户上下文删除配置的 Known Folder 子目录与产品首选项。读取 AppDir 指针并记录自定义目录，只删除指针值；绝不递归删除任意指针目标。 |
| `WebView2` | `BeforeInstall`，非更新 | §6.3。 |
| `VcRuntime` | `BeforeInstall`，安装及更新 | §6.3.1。按载荷导入表检测最低版本；一个自提权任务批次安装，失败可继续。 |

**主动提权**：服务/HKLM 清理不再委托 PowerShell。stub 在读取载荷和卸载自复制前识别 `--nyanpasu-elevated-task <hex JSON>`，通过自身 `ShellExecuteExW(runas)` 执行 core 定义的类型化任务，等待退出，读取临时 JSON 的逐任务结果与退出码。没有特权工作时不弹 UAC；per-user 会话永不整体提权（M4）。UAC 拒绝则退出。提权子进程等待文件提交后才执行清理，失败时保留卸载入口、清单与卸载器以供重试。

会话已提权时，HKCU/代理/用户数据任务通过 `--nyanpasu-user-task` 与 Explorer 的非提权 token 执行并等待结果；UAC 关闭、Explorer 也已提权时原地执行。任务上下文由 OS token 判定，隐藏参数不代表已获权限。更新跳过所有持久状态清理；TUN 随核心停止消失，不改 UWP loopback exemptions。

## 5. 载荷、文件事务与卸载清单

### 5.1 stub 布局（Velopack `SetupBundle` 同形）

- stub 内有一段固定的 48 字节占位区：8 字节魔数 + 8 字节载荷偏移 + 8 字节长度 + 24 字节保留（版本号与标志）。占位区通过 `#[used] #[link_section]` 的静态数组保证存在，bundler 按魔数找到它并回填。
- 载荷追加在 stub 之后，**先追加并回填、后做 Authenticode 签名**。签名把证书表追加到文件末尾，不影响已回填的偏移；运行时按偏移读载荷，不依赖“文件尾部就是载荷”。
- 运行时内存映射自身读取载荷，不先解压到临时目录。

### 5.2 载荷与文件事务

- 载荷 = zstd 压缩的单一流：头部为 `InstallManifest`（postcard 编码，含产品元数据、文件列表、每个文件的长度与 SHA-256），其后为文件内容。zstd 级别 19、64 MiB 窗口、固定 4 线程编码：窗口仍覆盖相邻的相似内核，体积比 128 MiB 窗口只大 0.7%，解压内存减半（约 66 MiB），打包从 132 s 降到 83 s；xz 加 x86 过滤器还能再小约 9%，但要换解码器，未采用（benchmark `compression.md`）。
- 安装 / 更新采用逐文件事务：
  1. 解压并校验每个文件到安装目录内的 `.nyanpasu-staging\`（与目标同卷，保证 rename 原子）；
  2. 把将被覆盖或删除的旧文件移入 `.nyanpasu-backup\`；
  3. 把 staging 中的文件 rename 到位；
  4. 写新的卸载清单后删除 backup。
     任一步失败按 backup 恢复并清理 staging，安装目录回到原状。每次事务使用唯一的工作目录（`.nyanpasu-txn-<id>\`，内含 staging、backup 与日志）；启动时发现上次遗留的工作目录：日志表明已提交则尽力清除，否则按 backup 恢复后清除，因此进程中途被杀或备份文件仍被占用都不会阻塞之后的更新。比 NSIS 的就地覆盖多出“失败可回滚”，且不像 Velopack 那样要求 `current\` 子目录布局（应用依赖 `current_exe()` 的父目录，布局不能变）。
- 卸载清单 `install-manifest.json` 写在安装目录，记录本次安装的文件相对路径，以及卸载所需的全部产品信息（产品名、版本、identifier、manufacturer、主程序名、安装范围、`installer.toml` 的选项）。`uninstall.exe` 是不带载荷的 stub，只能从这份清单得知要卸载什么。更新时删除“旧清单有、新清单无”的文件；卸载只删清单内的文件与空目录，不 `RMDir /r` 安装目录，避免误删用户放进去的文件。从 NSIS 接管时没有旧清单，用当前 `externalBin` + `resources` + 主程序名构造一份“已知 NSIS 文件集”作为旧清单。

### 5.3 载荷内容

与当前 NSIS 相同：主程序、`externalBin` 全部 sidecar、`resources/` 目录、fixed 变体的 `WebView2/`；另加签名过的 `uninstall.exe`（由 setup 自身的开头生成，不占载荷）。文件集由 bundler 从 `tauri.conf.json` 读取（§7.1），不在第二处维护列表。

## 6. NSIS 功能对齐

### 6.1 安装界面与流程

| NSIS 功能                                                                                   | 新安装器                                 | 说明                                                                                                              |
| ------------------------------------------------------------------------------------------- | ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| 语言选择器（en / ja / ko / ru / zh-Hans / zh-Hant），选择记在 `HKCU\...\Installer Language` | 保留                                     | Slint `@tr()` + `slint-build` 打包翻译；默认按系统 UI 语言，欢迎页可切换；仍写同一注册表值，卸载器沿用            |
| 欢迎页 + 侧栏图                                                                             | 保留，重新设计                           | 沿用 NSIS 侧栏插画（转为 JPEG，不再使用 BMP）；`/P` 跳过                                                          |
| 许可证页（GPL-3.0）                                                                         | 保留                                     | 内容由 bundler 从 `licenseFile` 读入载荷                                                                          |
| 安装范围页（installMode `both`）                                                            | 保留                                     | 选 per-machine 时在进入安装前提权（§8.2）                                                                         |
| 已安装 / 维护页（同版本：重装或卸载；升级：默认原地更新；降级）                             | 保留，含 Nyanpasu 的“升级默认不卸载”定制 | `/UPDATE` 与 `/P` 不显示；降级遵循 `allowDowngrades`（当前未配置，Tauri 默认为 true），静默降级中止并在控制台输出 |
| 目录页                                                                                      | 保留                                     | 系统文件夹选择框；校验目录可写，不可写时提示切换到 per-machine                                                    |
| 开始菜单文件夹页                                                                            | 删除                                     | 当前 `startMenuFolder` 未配置，NSIS 里本来就跳过；快捷方式直接放 `$SMPROGRAMS`                                    |
| 安装进度页、完成后不自动关闭以便查看日志                                                    | 保留                                     | 日志区可展开、可复制；同时写 `%TEMP%\clash-nyanpasu-installer.log`                                                |
| 完成页：创建桌面快捷方式、运行应用                                                          | 保留                                     | 运行时以未提权身份启动                                                                                            |
| WiX/MSI 旧安装检测并先卸载                                                                  | 删除                                     | Windows 早已只发 NSIS，不考虑 MSI 安装                                                                            |

**欢迎页**：安装位置完整显示，不截断：按 WinUI 标注设置项的方式，小号标题“安装位置”下面是完整路径；路径太长时在 `\` 后换行（显示用的路径在每个分隔符后插入零宽空格），不会在文件夹名中间断开。直接点“安装”（快速安装）不会立即开始，先弹出确认安装位置的对话框，结构同 WinUI 的 `ContentDialog`：遮罩层，标题和完整路径在上，下面是命令区的主按钮（安装/升级等）、次按钮“更改位置”（进入自定义页；已有安装锁定位置时不显示）和关闭按钮“取消”；Enter 确认，Esc 取消。需要管理员权限的“为所有用户安装”旁显示 Windows 自己的 UAC 盾牌（`SIID_SHIELD`，与系统里需要提权的按钮相同），按窗口缩放取对应像素尺寸的图标，DPI 变化时重新取。

**分层**：按 Windows 11 自带应用与 WinUI Gallery 的做法分两层，颜色取自 WinUI 主题资源（`Common_themeresources_any.xaml`）。底层是窗口底色（`SolidBackgroundFillColorBase`，浅色 `#F3F3F3`、深色 `#202020`），页面标题和底部按钮栏直接画在底层上，标题不再用蓝色渐变横幅；页面内容画在半透明内容层上（`LayerFillColorDefault`，上下各一条 `CardStrokeColorDefault` 描边）。欢迎页左侧放 NSIS 侧栏插画（来自主仓 `backend/tauri/templates/nsis-sidebar.bmp`，按 3 倍缩放转成 750×1437 JPEG，约 123 KiB），在 640×480 的初始尺寸下完整显示、不裁切；按钮栏横跨整个窗口宽度。

**Mica 背景**：Windows 11 22H2（build 22621）及以上且未开高对比度时，窗口请求系统 Mica 背景（winit `with_system_backdrop(MainWindow)`）。这时底层改为透明，标题和按钮栏直接落在 Mica 上，内容层照常半透明叠在上面；对话框与报错条仍不透明。软件渲染保留 alpha，系统据此合成，不需要 GPU 渲染。更早的系统没有系统背景，透明窗口会直接透出后面的窗口，所以保持不透明底色。关闭“透明效果”、远程/无 vGPU 会话时系统自己画纯色背景（Sandbox 实测）。

**亚克力背景**：Windows 10 1803（build 17134）到 Windows 11 21H2（build 22000）没有系统 Mica，改用未公开的窗口合成属性（`SetWindowCompositionAttribute` 的 `ACCENT_ENABLE_ACRYLICBLURBEHIND`），底层透明，色调为底色的 80%（深色 `#202020`、浅色 `#F3F3F3`），文字对比度与纯色底一致。这个接口不读“透明效果”开关，所以关闭该开关时安装器自己不开亚克力；高对比度同样不开。亚克力实时模糊，比只采样一次壁纸的 Mica 耗电，因此用电池供电，或开着节电模式（Windows 11 24H2 起叫节能模式，`GetSystemPowerStatus` 用同一个标志报告）时改用纯色底。安装器订阅 `GUID_ACDC_POWER_SOURCE` 与 `GUID_POWER_SAVING_STATUS`（`PowerSettingRegisterNotification` 回调，不建隐藏窗口），插拔电源或切换节能时随时切换；先把亚克力设好再让底层变透明，避免窗口透出背后内容。Mica 不受电源影响：系统在节能模式下会自己改画纯色。已知限制：该接口在 Windows 10 1903 及以上和 Windows 11 22000 上拖动窗口时会卡顿（window-vibrancy 文档记载），本机（build 26300）只能强制走该路径验证效果，无法复现这两个版本的卡顿。

**详细信息**：进度页、完成页与失败页展开后显示同一个“详细信息”区：标题行右侧是两个 WinUI 次要按钮（无底色，悬停时 `SubtleFillColorSecondary`），“打开日志所在位置”用 `SHOpenFolderAndSelectItems` 在资源管理器中选中日志文件，“复制”复制失败标题、错误、日志路径与日志全文，成功后两秒内显示“已复制”。复制只在展开后出现，底部按钮栏只保留展开开关和主要操作；日志路径不再直接显示。日志放在卡片上（`CardBackgroundFillColorDefault`、`CardStrokeColorDefault`、4px 圆角），不用 std `TextEdit`：后者的输入框底色不透明，盖在 Mica 内容层上很突兀。日志和许可证页的正文都用 `Text`，不用只读的 `TextInput`/`TextEdit`：后两者每帧都重排全文，软件渲染下滚轮的平滑滚动在 160 Hz 屏上只有约 80 帧且步长不均；代价是文字不能选中，复制交给“复制”按钮。滚轮按 Notepad++（Scintilla）的方式处理：每满一格立即滚动系统设置的行数（`SPI_GETWHEELSCROLLLINES`，默认 3 行），不播放 Slint 的 180 ms 平滑动画；软件渲染每帧都要重画全部可见文字（约 5 ms），平滑动画每格要画几十帧，跳行每格只画一帧（benchmark 报告 §11.13）。复制按钮常显而非悬停才出现，键盘和触屏用户也能找到。

**完成动画**：安装完成页用应用 About 页的 logo 动画（`animated-logo.tsx`）代替对勾，曲线、时长和点击抖动都与原版相同：模糊淡入并从两倍大小落下（1 s，`cubic-bezier(0.2, 0.8, 0.2, 1)`），之后按 2.4 s 周期无限摇摆（旋转 ±2° 加缩放，每段 `cubic-bezier(0.45, 0.05, 0.55, 0.95)`）；点击、Enter 或空格触发抖动，连点越多越强，停 1 s 后复位并恢复摇摆。颜色同原版 `logo-colorized`，取应用默认主题色 #3e64a7 生成的 Material 配色（浅色 primary/surface，深色 on-primary/on-surface）。Slint 1.18.1 的软件渲染器不能旋转、不能模糊，而且每个动画帧都要在 CPU 上重绘整个窗口，所以 logo 交给 Windows.UI.Composition：用 resvg 光栅化一次放进合成表面，由 DWM 合成和播放动画，进程本身每帧不画任何东西（`src/logo.rs`，benchmark 报告 §11.10）。页面只留一个槽位，报告位置、接收点击和键盘焦点；窗口缩放、DPI 变化、深浅色切换时重摆或重画，展开详情时撤下，收起后重新入场，和原版组件重新挂载一样。合成不可用（Windows 10 1803 之前，或创建失败）时槽位显示静态 logo。合成层盖在 Slint 绘制的内容之上，完成页上没有弹窗，不受影响。卸载完成页仍显示对勾。

### 6.2 系统集成

| NSIS 行为                                                                                                                                                                                                                                                      | 新安装器                                                          |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------- |
| `SHCTX\Software\<manufacturer>\Clash Nyanpasu` 默认值 = 安装目录                                                                                                                                                                                               | 原样写入并读取，用于恢复上次目录                                  |
| Uninstall 键名 `Clash Nyanpasu`（产品名，非 identifier），`DisplayName/Icon/Version`、`Publisher`、`InstallLocation`、`UninstallString`、`NoModify/NoRepair`、`EstimatedSize`、`MultiUser.InstallMode`（`CurrentUser`/`AllUsers` 值名，per-machine 时写 HKLM） | 原样写入；另加 `QuietUninstallString`（`"...\uninstall.exe" /S`） |
| `MainBinaryName` 及旧主程序名迁移、快捷方式重定向                                                                                                                                                                                                              | 保留                                                              |
| 开始菜单 / 桌面快捷方式，设置 AUMID 为 identifier；卸载时校验目标后取消固定并删除                                                                                                                                                                              | 保留（`IShellLinkW` + `IPropertyStore`）                          |
| `/UPDATE` 不新建快捷方式、不卸载旧版、卸载时保留服务 / 自启 / 协议 / 数据                                                                                                                                                                                      | 保留                                                              |
| `/NS` 不建快捷方式                                                                                                                                                                                                                                             | 保留                                                              |
| 文件关联、安装期深链注册                                                                                                                                                                                                                                       | 不实现：当前配置为空，`clash` 协议由应用运行时注册                |

### 6.3 WebView2

- 检测 `EdgeUpdate\Clients\{F3017226-...}\pv`（HKLM WOW6432Node、HKLM、HKCU），存在则跳过；`/UPDATE` 不安装。
- 通用程序可用 `none` 禁用依赖。执行引导器前锁定文件并验证微软签名，独立超时 600 秒，支持取消，完成后复检。其余来源包括`embed`（载荷带 bootstrapper，完整安装器默认）、`download`（运行时下载 bootstrapper，updater 产物用，与 Tauri `v1Compatible` 重打 `nsis-updater/` 的做法一致）、`fixed`（打包时校验 `WebView2/msedgewebview2.exe` 的 PE 架构和路径，安装时不检测 Evergreen）。
- `minimumWebview2Version` 当前未配置，不实现。

### 6.3.1 Visual C++ v14 运行库（Card H）

- bundler 用 `object` 解析每个 **InstalledFile** PE（包括资源目录中的 DLL 与生成的卸载器），匹配不区分大小写的 `vcruntime140*.dll`、`msvcp140*.dll`、`concrt140.dll`、`vcomp140.dll` 导入。最低版本取所有匹配文件的 `14.<MinorLinkerVersion>.0.0` 最大值，架构取目标 triple；非 PE 不参与，损坏的 PE 拒绝打包。已发布 rc.2 的 x64 载荷导出最低 `14.51.0.0`。
- manifest 增加可选 `VcRuntimeRequirement { minimum: Version, architecture }` 与来源；四段版本按数字比较，接受 `major.minor[.build[.revision]]`。载荷/locator 格式为 **6**，旧布局拒绝；卸载 record JSON 为 **3**，兼容读取旧版 2，运行库不属于卸载文件。
- `[vc-runtime] minimum` 仅允许提高已检测的依赖下限，降低时报错；未检测到导入时不会凭空创建依赖。`skip = true` 显式禁用。没有依赖时不带 redist、不联网、不提权。
- 标准版和更新包按需下载（`--vc-redist download`）：缺失或过旧时才通过与 WebView2 共享的 WinINet 流式下载 port 获取，大多数机器已经装有运行库，安装包因此少带约 18.8 MB（本身已压缩、无法再压缩，见 benchmark `compression.md`）。默认 `auto` 在 `--webview2 fixed` 时内嵌 app-dir 下对应架构的运行库，也可显式传 `--vc-redist embed` 或 `--vc-redist embed=<vc_redist.<arch>.exe>`；内嵌文件是辅助条目 `VcRedist`，只在临时目录展开。bundler 不联网。
- 来源：[Microsoft Learn：Latest supported Visual C++ Redistributable downloads](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)。永久 v14 链接为 `https://aka.ms/vc14/vc_redist.x64.exe`、`https://aka.ms/vc14/vc_redist.arm64.exe`。2026-10-24 主机 `curl -I -L` 验证两个链接均经 `/vs/18/release/` 重定向到 `download.visualstudio.microsoft.com` 并返回 **200**；不把当前具体版本 URL 固化。Microsoft 要求 redistributable 版本不低于构建工具版本。
- 检测 HKLM **32 位视图** `SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\<x64|arm64>`：`Installed=1`，读取 DWORD `Major/Minor/Bld/Rbld`，缺失或非法值报告错误。移植 `nyanpasu-windows-dependencies/src/dependency.rs::visual_cpp_runtime` 的逻辑，避免该 crate 的 Windows 0.100 / WinRT 依赖进入静态 CRT stub；本工程沿用 Windows 0.62。
- 安装和 `/UPDATE` 都检测；足够新则记录版本并跳过。缺失/过旧时先验证 WinVerifyTrust Authenticode 信任及已验证签署证书的组织字段严格等于 **Microsoft Corporation**，然后通过自己的 `InstallVcRuntime` 提权任务运行 `/install /quiet /norestart`。未提权只请求一次自提权；已提权在进程内执行，不让 redist 自行触发第二次 UAC。提权端再次验证并保持只允许读共享的文件句柄直到子进程结束，防止验证后替换文件。
- 为离线 embed 验签使用缓存证书链、不联网获取吊销信息；仍校验文件签名、证书信任链及时间戳。无法建立信任时不执行，走同一失败策略。运行库安装可能耗时数分钟，不复用服务命令的 30 秒超时。
- `0`、`3010`、`1638` 是成功状态；`3010` 发出 `RebootRequired` 并记录到 snapshot/log，完成页显示六语言重启建议。尝试安装后重新检测并记录版本；成功退出但版本仍不满足也警告。
- 下载、签名、提权拒绝、异常退出等失败：交互模式询问“是否在没有 Visual C++ 运行库的情况下继续？部分内核和服务可能无法启动”；拒绝则中止。`/P`、`/S` 记录具体原因并继续（主程序本身不依赖此运行库）。进度使用 typed `Dependencies` 父步骤和 `DependencyState` 子步骤，页面流与策略留在 core；六语言翻译在 Slint。

### 6.3.2 依赖检查与终端式进度（Card J）

`Snapshot::dependencies: Vec<Dependency>` 是 `StepKind::Dependencies` 的子步骤，
每项包含 `DependencyKind`、`DependencyState` 和可选 `required` 最低版本。
种类通过 strum `EnumIter` 枚举；顺序与 BeforeInstall 插件一致。
父步骤仅在当前计划包含依赖时出现，并位于 StopApps 之前：VC++ 同时检查安装和更新；
Evergreen 在安装和更新前都会检查。更新时若缺少运行时，提示先用完整安装包修复。Fixed 与卸载均不增加 WebView2 子步骤。
检测、失败询问、静默继续和重启策略仍由 core 决定。
`Checking`、`Satisfied`（实际版本）、`Downloading`（原始字节与可选总量）、
`Verifying`、`Installing`、`Installed`（再次检测）、`Failed`、`Continued`
都通过 `Event::Dependency` 发布。失败后继续将子步骤置为 Continued，父步骤可正常完成；
中止则父步骤失败。WebView2 port 的检测结果改为可选版本，获取与执行分离。

两种依赖共用 `Download` port 和一个 WinINet 实现：Content-Length 可缺失，
按块检查取消，校验已知长度并刷新输出后发出显式 Downloaded。
Runtime/WebView ports 与可注入的 downloader 让插件测试完全使用假实现。

提取时 `Detail::Copying` 同时携带当前文件 done/len 与索引；
外层 Progress 的 done/total 仍是整体字节数。每个文件有 FileStarted，
只有长度、SHA-256 校验和输出刷新成功才产生 FileExtracted。
下载有 DownloadStarted/Downloaded。完成事件不能由最后一个进度 tick 推断。
Session 合并同一步骤的 Progress 和 Downloading（17 ms）；步骤首次 Running 立即应用并记录 StepStarted（前端使用步骤标签），WaitingForApp 保留为实时行；结构事件先刷新待处理进度，
再立即应用并发布，因此完成后不会复活旧的实时行。
`log_lines` 最多保留一条实时行，FileStarted/DownloadStarted 即为实时行，每次进度替换，成功时由完成行取代；
磁盘 `Log::append` 仅收起始、完成、依赖阶段和诊断事件，不收逐块 tick。
磁盘保留原始 typed 诊断格式；GUI 的日志、步骤和进度细节由同一快照本地化。

Slint 将依赖缩进显示为复用的无全局依赖 StepItem；下载子项显示简短百分比，
进度条下方与详细日志显示完整的字节进度。日志卡片在原本位于底部时跟随新增文本，
用户向上滚动后保持位置；保留只读选择与复制功能。
六语言共享纯 Rust 数字格式函数，不增加依赖：单位由总量决定（未知则由当前量决定），
小于 1024 用整数 B，之后依次 KiB/MiB/GiB、保留一位小数，两个量共用单位。
百分比向下取整，只有 done == total 才显示 100%。俄语使用 U+00A0 分组与逗号小数点，
其他五种语言使用逗号分组与点小数点；字节整数也分组。

### 6.4 命令行

| 参数                        | 语义                                                                     | 来源           |
| --------------------------- | ------------------------------------------------------------------------ | -------------- |
| `/S`                        | 静默，无窗口                                                             | NSIS           |
| `/P`                        | 被动：显示进度窗口但跳过所有页面，完成后自动关闭，非更新时建桌面快捷方式 | Tauri NSIS     |
| `/UPDATE`                   | 更新模式（§6.2）                                                         | Tauri NSIS     |
| `/R`                        | `/P` 或 `/S` 下完成后启动应用                                            | Tauri NSIS     |
| `/ARGS <...>`               | 启动应用时传递的参数                                                     | Tauri NSIS     |
| `/NS`                       | 不建快捷方式                                                             | Tauri NSIS     |
| `/D=<dir>`                  | 安装目录，必须是最后一个参数、不加引号                                   | NSIS           |
| `/CurrentUser`、`/AllUsers` | 范围                                                                     | NSIS MultiUser |

- 解析器按 NSIS `GetOptions` 的规则实现：大小写不敏感，选项值延伸到下一个“空格 + `/`”为止（引号内除外）。`/ARGS` 因此只截到下一个选项；Tauri 2 已对含 `/` 的参数加引号，Tauri 1 不转义，二者都要有用例覆盖，用例表从 `FileFunc.nsh` 的 `GetOptions` 行为推导并逐条对照。
- 未知参数忽略并记录（`installerArgs` 可能带任意内容）。

## 7. 打包 CLI

### 7.1 命令

```text
nyanpasu-bundler pack
  --from-tauri backend/tauri/tauri.conf.json [-c <override.json>]...
  --installer-config backend/tauri/installer.toml
  --target x86_64-pc-windows-msvc
  --app-dir backend/target/x86_64-pc-windows-msvc/release
  --stub <nyanpasu-installer.exe>
  --webview2 none|embed|download|fixed[=<dir>]
  [--vc-redist auto|download|embed[=<path-to-redist>]]
  --out <dir>
  [--sign-command "<template with {file} [{role}] or {list}>"]
  [--updater-zip]
```

- 读取 `productName`、`version`、`identifier`、`mainBinaryName`、`publisher`/manufacturer、`externalBin`（按 target triple 加后缀，与 tauri-bundler 规则相同）、`resources`、`licenseFile`、图标、`allowDowngrades`、`installMode`，覆盖文件按 JSON merge patch 合并（与 `tauri -c` 相同语义），因此 nightly / fixed-webview2 的覆盖文件继续可用。
- 步骤：校验输入 → 回填主程序中的 `__TAURI_BUNDLE_TYPE_VAR_*` 标记为 `NSS`（保持插件按 `windows-*-nsis` 查键的能力，与 tauri-bundler 一致；回填到复制出的文件，不改 `target/` 原件）→ 对 sidecar 与主程序执行签名命令（如配置）→ 复制 stub、改写 PE 资源（图标、`VERSIONINFO` 的产品名与版本），签名后作为卸载器，并清掉它的证书表目录项作为 setup 的开头（证书留在原处成为普通数据，签 setup 时签名工具不会把它当作已有签名）→ 压缩载荷 → 追加载荷并回填占位区 → 签名 setup.exe → 可选生成 `.nsis.zip`。
- 签名钩子 `--sign-command` 是不经 shell 的参数模板，分两轮调用：先是我们编译的安装文件（主程序、卸载器，以及 `installer.toml` 的 `[signing] files` 列出的其他文件），再是 setup。下载来的内核和资源不在清单里就不签；清单里的文件若已带 Authenticode 签名（供应商的，如 wintun.dll），打包报错而不是签名覆盖。签名器原地替换文件。两种写法：
  - 逐文件：模板含 `{file}`，可选 `{role}`（`app`、`sidecar`、`resource`、`uninstaller`、`setup`，同时放在环境变量 `NYANPASU_SIGN_ROLE`）。例：Azure Trusted Signing `'signtool.exe' sign /fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 /dlib Azure.CodeSigning.Dlib.dll /dmdf metadata.json '{file}'`。
  - 每轮一次：模板含 `{list}`，展开为一个 UTF-8 清单文件，每行 `角色<TAB>绝对路径`。适合一次请求签多个文件的服务，例如 SignPath 的脚本把清单里的文件打包提交、等待完成后写回；也可以按角色选不同的签名策略。
  - 若以后要让签名成为 CI 中独立的一步（如 SignPath 的 GitHub Action 异步签名），再把 `pack` 拆成在两轮之间停下的阶段命令；当前两种钩子都能同步完成。
- PE 资源改写用纯 Rust crate（候选 `editpe`，实施时先验证其能否在已有资源段上替换图标组与版本信息；不行则 stub 在编译期带通用资源，版本号只写进 manifest，并记录取舍）。
- 输出文件名沿用当前约定：`Clash Nyanpasu_<ver>_<x64|arm64>-setup.exe`，`download` 模式的产物放 `nsis-updater/` 子目录，`.nsis.zip` 内是该 exe。保持现有上传改名、`updater-platforms.ts` 与 `central-publication.ts` 无需改动；“nsis”字样成为历史名称，在脚本注释中说明。
- bundler 自身不调用网络。stub 是输入而不是 bundler 内嵌的二进制，所以修改安装器 UI 不需要重编 bundler，修改 bundler 也不需要重编 stub。

### 7.2 安装器配置

产品相关、但 `tauri.conf.json` 没有的安装器选项放 clash-nyanpasu 的 `backend/tauri/installer.toml`：

```toml
[processes]
preserve-running = ['nyanpasu-cli.exe']
names = ['Clash Nyanpasu.exe', 'clash-nyanpasu.exe', 'clash.exe', 'clash-rs.exe', 'clash-rs-alpha.exe', 'mihomo.exe', 'mihomo-alpha.exe', 'meow.exe', 'meow-alpha.exe']
graceful = ['Clash Nyanpasu.exe']
graceful-timeout-ms = 10000

[system-proxy]
servers = []
pac-url-prefixes = []

[service]
name = 'moe.elaina.nyanpasu-service'
path = '{ProgramData}/nyanpasu-service/data/nyanpasu-service.exe'
data-dir = '{ProgramData}/nyanpasu-service'

[app-data]
dirs = ['{AppData}/moe.elaina.clash.nyanpasu', '{LocalAppData}/moe.elaina.clash.nyanpasu', '{AppData}/Clash Nyanpasu', '{LocalAppData}/Clash Nyanpasu']
dir-pointer = { key = 'Software\Clash Nyanpasu', value = 'AppDir' }

[integrations]
cli-path = true
license-name = 'GNU GPL v3.0'
run-value = 'Clash Nyanpasu'
protocols = ['clash', 'clash-nyanpasu']

# 通常不配置：自动从 PE 导入表推导。仅在需要提高下限时启用。
# [vc-runtime]
# minimum = '14.51.36231.0'
# skip = true # 显式禁用（与 minimum 是独立选择）

# 只签我们自己编译的文件。主程序、卸载器和 setup 总是签名；其余安装文件只有列在这里才签，
# 其他的保留供应商原有的签名（如 wintun.dll）或保持未签名。内核与资源都是下载的，所以不配置。
# [signing]
# files = ['resources/our-tool.exe'] # 安装路径或 glob，每项必须匹配到文件
```

插件本身编译在 stub 里；配置只决定开关与参数，写进 manifest 供运行时读取。`{ProgramData}` 等占位符在运行时按 Known Folder 解析。产品专有的路径与进程名全部来自配置，因此 E2E 可以用不同身份的测试产品在开发机上运行，而不会触及真实安装、服务或进程。

### 7.3 速度

- 应用编译不变（`tauri build --no-bundle`）。stub 与 bundler 在本仓库的 release workflow 中编译（benchmark 中 Slint PoC 全量 71 s、增量 35 s，fat LTO 链接占大部分），clash-nyanpasu 的 CI 只下载预编译产物，不编译 Slint。
- 打包本身只有压缩与写文件；目标是在 CI 机器上单个变体 < 30 s（实施后实测记录）。
- 与现在相比省去 `tauri bundle` 为 `v1Compatible` 额外重跑一遍 makensis 的时间。

### 7.4 updater 签名

`.sig` 必须与 Tauri 完全一致（minisign 签名框整体 base64，可信注释含 `timestamp`、`file`、`version`），否则 `updater-platforms.ts` 的版本校验与插件验签都会失败。继续调用现有的 `tauri signer sign --app-version`（`sign-nightly-updater.ts` 已这样做），由 clash-nyanpasu 的Node.js 任务 `pnpm run ops release sign-windows-updater` 对 `-setup.exe` 与 `.nsis.zip` 签名；bundler 不重新实现 minisign，也不接触 updater 私钥。

## 8. 与 Tauri 升级机制的兼容

### 8.1 三种调用方

| 调用方                                                | 下载            | 运行方式                                                                                     | 新安装器必须做到                                                                |
| ----------------------------------------------------- | --------------- | -------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| 已发布的 Tauri 2 应用（当前 v1Compatible 清单）       | `.nsis.zip`     | 解压，`ShellExecute open` 运行 `<...>-setup.exe /P /UPDATE /R /ARGS ...`，应用随即 `exit(0)` | zip 内放 setup.exe；接受这组参数；从现有 NSIS 安装原地接管                      |
| 将来的 Tauri 2 应用（`createUpdaterArtifacts: true`） | 裸 `-setup.exe` | 写成临时 `<app>-<ver>-installer.exe` 后运行，参数同上                                        | 同上；清单生成器改为收录 `nsis-updater/*-setup.exe`（即现在的 `*-updater.exe`） |
| 更早的 Tauri 1 应用                                   | `.nsis.zip`     | `/P /R /NS /UPDATE /ARGS <不转义>`                                                           | 接受 `/NS` 与不转义参数                                                         |

切换到 v2 产物只需改 `tauri.conf.json` 的 `createUpdaterArtifacts` 与 `updater-platforms.ts` 的匹配规则；安装器不区分自己是怎么被下载的。v2 切换前必须保留 `.nsis.zip`，直到不再支持仍在用 v1Compatible 清单的旧版本——这是发布策略决定，不由本 spec 规定时间。

### 8.2 提权

- stub 清单声明 `asInvoker`，同时禁用 Windows 对文件名含 setup / installer 的自动提权启发式（插件写出的临时文件名正含 `installer`）。
- 范围决定权限：读 Uninstall 键所在根（HKCU / HKLM）判断已有安装范围；per-machine 或目标目录不可写时，以 `runas` 重新启动自身并传递相同参数，原进程等待其退出并转发退出码（benchmark U2 已验证 17/17）。per-user 更新全程不弹 UAC——当前 NSIS `both` 模式用 `MULTIUSER_EXECUTIONLEVEL Highest`，管理员用户每次更新都会弹 UAC，这是行为改进。
- 启动应用一律以未提权身份（benchmark U3 50/50）。
- 插件的 `ShellExecute open` 不会提权；已运行旧版的应用此时已经退出，提权提示由新安装器自身发出，不影响交接。

### 8.3 交接时序

插件已在 `ShellExecute` 前调用 `on_before_exit`（应用的 `shutdown_before_exit_blocking`）并立即 `exit(0)`。安装器的 `StopApp` 阶段仍需等待：先等待主程序进程退出（有上限，超时后走 `StopProcesses` 的询问 / 结束逻辑），再替换文件。等待在引擎线程进行，界面保持响应（benchmark：旧版退出到新版启动约 40 ms）。

### 8.4 从 NSIS 安装接管

- 识别：Uninstall 键存在且 `UninstallString` 指向 NSIS `uninstall.exe`（无 `install-manifest.json`）。
- 更新模式（含 `/UPDATE`）不调用旧 `uninstall.exe`（与 Tauri NSIS 一致），直接按 §5.2 覆盖，用“已知 NSIS 文件集”清理旧文件，覆盖 `uninstall.exe` 为新卸载器，重写注册表。
- 非更新模式下选择“先卸载”时，旧版若是 NSIS 安装，运行旧 `uninstall.exe /UPDATE _?=<dir>`（与当前 NSIS 相同，只删文件、保留集成）后继续；旧版若是本安装器，直接走内部卸载流程。
- 接管后的首次卸载由新卸载器完成，因此新卸载器必须覆盖 NSIS 卸载的全部行为（§6.2、§4.4）。

## 9. 发布与 CI

本仓库：

1. release workflow 按 tag 编译 `nyanpasu-installer`（x86_64、aarch64）与 `nyanpasu-bundler`（x86_64），上传 release 附件并附 SHA-256 清单。

clash-nyanpasu（沿用 enable-loopback 的做法）：

1. 以 submodule `backend/nyanpasu-installer` 指向本仓库，gitlink 即版本 pin；`pnpm run prepare:check` 按该 submodule 的版本下载对应 release 附件并校验 SHA-256，不在主仓编译。
2. `deps-build-windows-nsis.yaml`：保留 `tauri build --no-bundle`；用 `pnpm run ops release bundle-windows`（包装 `nyanpasu-bundler pack`，读取 channel、arch、变体）替代 `tauri bundle --bundles nsis`；fixed 变体同样调用一次。
3. 新增 `pnpm run ops release sign-windows-updater`，替代 `tauri bundle` 内置签名与 nightly 的单独重签。
4. 上传与清单脚本不变（§7.1 保持文件名）。
5. 迁移期双轨：nightly 先切换，stable / beta 继续 NSIS；artifact 名不变，因此回退只需恢复 workflow 步骤。stable 切换后删除 `templates/installer.nsi`、`nsis-sidebar.bmp` 与 `tauri.conf.json` 中的 `nsis` 配置。

## 10. 验证

| 层                                                              | 内容                                                                                                                                                                                                                                         |
| --------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 单元                                                            | 参数解析（`GetOptions` 用例表，含 Tauri 1/2 两种 `/ARGS`）；载荷读写与损坏检测；文件事务在每一步注入失败后的回滚；卸载清单差集；生命周期在各阶段中止时的行为；内置插件用假 port                                                              |
| bundler                                                         | 回填占位区后可读出载荷；先回填后签名仍可读出；覆盖文件合并结果与 `tauri -c` 一致；sidecar 后缀规则；bundle type 标记回填；输出文件名与 `updater-platforms.ts` 的匹配测试                                                                     |
| Windows Sandbox E2E（复用 `bench/gui-selection` 的 `wsb` 驱动） | 全新 per-user / per-machine 安装；从 NSIS 安装的 rc.2 原地更新（两种范围）；用真实 Tauri 2 插件参数与 Tauri 1 参数触发更新；服务运行中更新与卸载；勾选 / 不勾选删除数据的卸载；降级被拒；`/S` 静默；无 WebView2 时 embed / download 两种安装 |
| 端到端                                                          | nightly 双轨期内从上一 nightly 经应用内 updater 升级到新安装器构建，再升级一次（新 → 新）                                                                                                                                                    |

未覆盖：Windows 10 实机（benchmark 也没有）、U4（提权窗口中的文件夹选择框与输入法），在 E2E 清单中列为手测项。

## 11. 已裁定（2026-10-23）

1. **updater 签名**：调用 `tauri signer sign`（更简单，已有先例），见 §7.4。
2. **WiX/MSI**：不考虑，删除相关逻辑。
3. **应用进程 hook**：只写协议（§4.3），第一版不实现。
4. **产物文件名**：保持不变，含 “nsis” 字样的名称暂不改。
5. **界面**：先出视觉稿，确认后再实现。
6. **仓库**：独立仓库 `libnyanpasu/nyanpasu-installer`。组织为 GitHub Free 计划，没有 internal 可见性，先建为 private。

## 12. 参考

- Velopack hooks 与 Setup 布局：[`bins/src/windows/util.rs#L19-L62`](https://github.com/velopack/velopack/blob/59d55caa25676210b16a7bd858ad75104c5d7531/src/bins/src/windows/util.rs#L19-L62)，[`lib-rust/src/app.rs#L72-L226`](https://github.com/velopack/velopack/blob/59d55caa25676210b16a7bd858ad75104c5d7531/src/lib-rust/src/app.rs#L72-L226)，[`SetupBundle.cs#L8-L80`](https://github.com/velopack/velopack/blob/59d55caa25676210b16a7bd858ad75104c5d7531/src/vpk/Velopack.Packaging.Windows/SetupBundle.cs#L8-L80)，[`commands/apply_windows_impl.rs#L58-L200`](https://github.com/velopack/velopack/blob/59d55caa25676210b16a7bd858ad75104c5d7531/src/bins/src/windows/commands/apply_windows_impl.rs#L58-L200)
- Tauri 2 updater 安装：[`plugins/updater/src/updater.rs#L1009-L1201`](https://github.com/tauri-apps/plugins-workspace/blob/c75459d8996b8e7097d556de4e9948bd730f6e9c/plugins/updater/src/updater.rs#L1009-L1201)，平台键 [`#L743-L773`](https://github.com/tauri-apps/plugins-workspace/blob/c75459d8996b8e7097d556de4e9948bd730f6e9c/plugins/updater/src/updater.rs#L743-L773)
- tauri-bundler：[`nsis/installer.nsi`](https://github.com/tauri-apps/tauri/blob/c464ef928c35d7eedd64bcd5df16b62b3393b7fa/crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi)，[`updater_bundle.rs#L121-L196`](https://github.com/tauri-apps/tauri/blob/c464ef928c35d7eedd64bcd5df16b62b3393b7fa/crates/tauri-bundler/src/bundle/updater_bundle.rs#L121-L196)，bundle type 标记 [`bundle.rs#L40-L98`](https://github.com/tauri-apps/tauri/blob/c464ef928c35d7eedd64bcd5df16b62b3393b7fa/crates/tauri-bundler/src/bundle.rs#L40-L98)，签名格式 [`updater_signature.rs#L131-L190`](https://github.com/tauri-apps/tauri/blob/c464ef928c35d7eedd64bcd5df16b62b3393b7fa/crates/tauri-cli/src/helpers/updater_signature.rs#L131-L190)
- Tauri 1 updater：[`core/tauri/src/updater/core.rs#L907-L1096`](https://github.com/tauri-apps/tauri/blob/0a9a39b662ef73e8771c99e8ae12cdfd00ec5a49/core/tauri/src/updater/core.rs#L907-L1096)
