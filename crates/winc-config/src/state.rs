//! Tinc 实际使用的最小 `state` 类型与路径辅助子集。

use std::path::{Path, PathBuf};

/// 主题徽标色槽位数量（供 `winc-theme` 使用）。
pub const BADGE_COLORS: usize = 10;

/// 上次关闭设置窗口时停留的分类页与滚动位置。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsView {
    /// 分类页稳定键名。
    pub page: String,
    /// 右侧内容区滚动位置（逻辑像素）。
    pub scroll: f32,
    /// 左侧分类栏滚动位置（逻辑像素）。
    pub nav_scroll: f32,
}

/// 窗口大小、位置、最大化与全屏状态。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WindowFrame {
    /// 窗口外框左上角（物理像素）。
    pub position: Option<(f64, f64)>,
    /// 内容区宽度（逻辑像素）。
    pub width: f64,
    /// 内容区高度（逻辑像素）。
    pub height: f64,
    /// 显示器缩放比例。
    pub scale: f64,
    /// 是否最大化。
    pub maximized: bool,
    /// 是否全屏。
    pub fullscreen: bool,
}

/// 返回保存终端最近输出的目录：状态文件 `state` 旁的 `terminals/`。
pub fn terminal_outputs_dir(state: &Path) -> Option<PathBuf> {
    Some(state.parent()?.join("terminals"))
}

/// 返回用户目录中存放状态文件的目录（不含便携版）。
pub(crate) fn user_state_dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        crate::files::user_config_dir()
    } else if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(home)
            .map(|dir| dir.join("winc"))
    } else {
        crate::files::xdg_dir("XDG_STATE_HOME")
            .or_else(|| home().map(|home| home.join(".local").join("state")))
            .map(|dir| dir.join("winc"))
    }
}
