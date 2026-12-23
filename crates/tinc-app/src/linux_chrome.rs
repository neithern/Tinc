//! 非 macOS（Linux / Windows）自绘无边框窗口控制按钮、GTK `button-layout` 解析与边缘缩放判定。
//!
//! 去掉系统原生 GTK/Adwaita 边框后，通过本模块：
//! - 读取桌面 GTK/GNOME 窗口按钮排布（`gtk-decoration-layout` / `org.gnome.desktop.wm.preferences button-layout`），
//!   支持 `menu`/`appmenu`、`minimize`、`maximize`、`close` 在顶栏左右两端的自由排布；
//! - 提供 4px 窗口边缘与 8px 顶角拖拽缩放方向判定及对应鼠标指针图标。

#![cfg_attr(target_os = "macos", allow(dead_code))]

#[cfg(not(target_os = "macos"))]
use winit::window::{CursorIcon, ResizeDirection};

/// 顶栏两端由应用自绘的窗口控制按钮。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowControl {
    /// 窗口/应用菜单按钮（对应 GTK `menu` / `appmenu`）。
    Menu,
    /// 最小化按钮（对应 GTK `minimize`）。
    Minimize,
    /// 最大化 / 还原按钮（对应 GTK `maximize`）。
    Maximize,
    /// 关闭窗口按钮（对应 GTK `close`）。
    Close,
}

/// 顶栏左右两端的窗口按钮排布（从左到右）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowControls {
    /// 顶栏左端按钮列表（冒号左侧）。
    pub left: Vec<WindowControl>,
    /// 顶栏右端按钮列表（冒号右侧）。
    pub right: Vec<WindowControl>,
}

impl Default for WindowControls {
    fn default() -> Self {
        Self {
            left: Vec::new(),
            right: vec![
                WindowControl::Minimize,
                WindowControl::Maximize,
                WindowControl::Close,
            ],
        }
    }
}

impl WindowControls {
    /// 计算指定数量窗口按钮占用的水平宽度（逻辑像素）。
    pub(crate) fn group_width(count: usize) -> f32 {
        match count {
            0 => 0.0,
            n => {
                n as f32 * crate::theme::BUTTON
                    + (n - 1) as f32 * crate::theme::TAB_GAP
            }
        }
    }
}

/// 解析 GTK / GNOME `button-layout` 字符串（例如 `'appmenu:close'`、`close,minimize,maximize:menu`）。
///
/// 冒号前放在左端、冒号后放在右端；同名按钮只保留首次出现的位置；
/// 若不含冒号或两端均无有效按钮则返回 `None`。
pub(crate) fn parse_gtk_button_layout(raw: &str) -> Option<WindowControls> {
    let trimmed = raw
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
    let (left_raw, right_raw) = trimmed.split_once(':')?;
    let mut layout = WindowControls {
        left: Vec::new(),
        right: Vec::new(),
    };
    let mut seen = Vec::new();
    for (part, target) in [(left_raw, &mut layout.left), (right_raw, &mut layout.right)] {
        for token in part.split(',') {
            let control = match token.trim() {
                "menu" | "appmenu" => WindowControl::Menu,
                "minimize" => WindowControl::Minimize,
                "maximize" => WindowControl::Maximize,
                "close" => WindowControl::Close,
                _ => continue,
            };
            if !seen.contains(&control) {
                seen.push(control);
                target.push(control);
            }
        }
    }
    if seen.is_empty() {
        return None;
    }
    Some(layout)
}

/// 从 GTK `settings.ini` 文本中提取 `gtk-decoration-layout` 排布。
pub(crate) fn parse_gtk_settings_ini(text: &str) -> Option<WindowControls> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[')
        {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("gtk-decoration-layout")
            && let Some(parsed) = parse_gtk_button_layout(val)
        {
            return Some(parsed);
        }
    }
    None
}

/// 后台读取当前 Linux 桌面的 GTK/GNOME 窗口按钮排布：
/// 优先检查 `gtk-4.0` / `gtk-3.0` 的 `settings.ini`，再查询 `gsettings`，失败回退默认右置三键。
#[cfg(not(target_os = "macos"))]
pub(crate) fn detect_gtk_button_layout() -> WindowControls {
    let mut ini_paths = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        let base = std::path::PathBuf::from(xdg);
        ini_paths.push(base.join("gtk-4.0").join("settings.ini"));
        ini_paths.push(base.join("gtk-3.0").join("settings.ini"));
    }
    if let Some(home) = crate::paths::cached_home() {
        let base = std::path::PathBuf::from(home).join(".config");
        ini_paths.push(base.join("gtk-4.0").join("settings.ini"));
        ini_paths.push(base.join("gtk-3.0").join("settings.ini"));
    }
    for path in ini_paths {
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some(layout) = parse_gtk_settings_ini(&text)
        {
            return layout;
        }
    }
    if let Ok(output) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.wm.preferences", "button-layout"])
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(layout) = parse_gtk_button_layout(&stdout) {
            return layout;
        }
    }
    WindowControls::default()
}

/// 无边框窗口四边与四角拖拽缩放热区判定（单位：逻辑像素）。
#[cfg(not(target_os = "macos"))]
pub(crate) fn resize_direction(
    width: f32,
    height: f32,
    border: f32,
    x: f32,
    y: f32,
) -> Option<ResizeDirection> {
    if border <= 0.0 || width <= border * 2.0 || height <= border * 2.0 {
        return None;
    }
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return None;
    }
    let corner = border * 2.0;
    let left = x < border;
    let right = x > width - border;
    let top = y < border;
    let bottom = y > height - border;
    if !(left || right || top || bottom) {
        return None;
    }
    let near_left = x < corner;
    let near_right = x > width - corner;
    let near_top = y < corner;
    let near_bottom = y > height - corner;
    Some(match (near_left, near_right, near_top, near_bottom) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (_, true, true, _) => ResizeDirection::NorthEast,
        (true, _, _, true) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        _ if top => ResizeDirection::North,
        _ if bottom => ResizeDirection::South,
        _ if left => ResizeDirection::West,
        _ => ResizeDirection::East,
    })
}

/// 缩放方向对应的鼠标指针图标。
#[cfg(not(target_os = "macos"))]
pub(crate) fn resize_cursor(direction: ResizeDirection) -> CursorIcon {
    match direction {
        ResizeDirection::North => CursorIcon::NResize,
        ResizeDirection::South => CursorIcon::SResize,
        ResizeDirection::East => CursorIcon::EResize,
        ResizeDirection::West => CursorIcon::WResize,
        ResizeDirection::NorthEast => CursorIcon::NeResize,
        ResizeDirection::NorthWest => CursorIcon::NwResize,
        ResizeDirection::SouthEast => CursorIcon::SeResize,
        ResizeDirection::SouthWest => CursorIcon::SwResize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_gtk_button_layout_handles_gnome_defaults_and_dedupes() {
        let fedora_default = parse_gtk_button_layout("'appmenu:close'").unwrap();
        assert_eq!(fedora_default.left, vec![WindowControl::Menu]);
        assert_eq!(fedora_default.right, vec![WindowControl::Close]);

        let mac_like = parse_gtk_button_layout("close,minimize,maximize:menu,close").unwrap();
        assert_eq!(
            mac_like.left,
            vec![
                WindowControl::Close,
                WindowControl::Minimize,
                WindowControl::Maximize
            ]
        );
        assert_eq!(mac_like.right, vec![WindowControl::Menu]);

        assert!(parse_gtk_button_layout("invalid-no-colon").is_none());
        assert!(parse_gtk_button_layout("icon:spacer").is_none());
    }

    #[test]
    fn parse_gtk_settings_ini_extracts_decoration_layout() {
        let ini = "[Settings]\n# comment\ngtk-application-prefer-dark-theme=1\ngtk-decoration-layout=menu:minimize,maximize,close\n";
        let layout = parse_gtk_settings_ini(ini).unwrap();
        assert_eq!(layout.left, vec![WindowControl::Menu]);
        assert_eq!(
            layout.right,
            vec![
                WindowControl::Minimize,
                WindowControl::Maximize,
                WindowControl::Close
            ]
        );
    }
}
