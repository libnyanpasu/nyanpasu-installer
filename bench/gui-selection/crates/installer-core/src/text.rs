//! UI strings shared by every PoC so all of them render the same CJK and Latin text.

pub const WINDOW_TITLE: &str = "Clash Nyanpasu 安装程序";
pub const BANNER: &str = "Clash Nyanpasu";
pub const WELCOME_TITLE: &str = "安装 Clash Nyanpasu";
pub const VERSION: &str = "版本 2.0.0-poc";
pub const WELCOME_BODY: &str = "此向导将在您的计算机上安装 Clash Nyanpasu。\n\
This wizard installs Clash Nyanpasu on your computer.";
pub const NEXT: &str = "下一步";
pub const BACK: &str = "上一步";
pub const INSTALL: &str = "安装";
pub const CANCEL: &str = "取消";
pub const FINISH: &str = "完成";
pub const BROWSE: &str = "浏览…";
pub const INSTALL_DIR: &str = "安装位置";
pub const SCOPE: &str = "安装范围";
pub const SCOPE_CURRENT_USER: &str = "仅当前用户";
pub const SCOPE_ALL_USERS: &str = "所有用户（需要管理员权限）";
pub const DESKTOP_SHORTCUT: &str = "创建桌面快捷方式";
pub const AUTOSTART: &str = "开机自动启动";
pub const PROGRESS_TITLE: &str = "正在安装…";
pub const UPDATE_TITLE: &str = "正在更新 Clash Nyanpasu…";
pub const WAITING_FOR_APP: &str = "等待 Clash Nyanpasu 退出…";
pub const FINISH_TITLE: &str = "安装完成";
pub const FINISH_BODY: &str = "Clash Nyanpasu 已成功安装。";
pub const LAUNCH: &str = "启动 Clash Nyanpasu";
pub const CANCELLED: &str = "安装已取消。";
pub const FAILED: &str = "安装失败：";

pub fn progress_label(done: u64, total: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    format!("{:.1} / {:.1} MiB", done as f64 / MIB, total as f64 / MIB)
}
