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
                WindowControl::Menu,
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

    /// 遍历左侧或右侧窗口按钮并过滤掉 `WindowControl::Menu`（独立设置窗口零分配复用）。
    pub(crate) fn iter_without_menu(
        list: &[WindowControl],
    ) -> impl Iterator<Item = WindowControl> + '_ {
        list.iter().copied().filter(|&c| c != WindowControl::Menu)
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
    parse_gtk_ini_value(text, "gtk-decoration-layout").and_then(parse_gtk_button_layout)
}

/// 从 GTK `settings.ini` 文本中提取 `gtk-font-name` 字体家族名。
pub(crate) fn parse_gtk_settings_ini_font(text: &str) -> Option<String> {
    parse_gtk_ini_value(text, "gtk-font-name").and_then(parse_gtk_font_family)
}

fn parse_gtk_ini_value<'a>(text: &'a str, target_key: &str) -> Option<&'a str> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[')
        {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case(target_key)
        {
            return Some(val.trim());
        }
    }
    None
}

/// GTK/GNOME 系统默认界面与终端等宽字体家族名（由 XDG 桌面门户或 GTK `settings.ini` 读取）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SystemFonts {
    /// 界面默认字体家族名（`org.gnome.desktop.interface` 的 `font-name` 或 `gtk-font-name`）。
    pub ui: Option<String>,
    /// 终端默认等宽字体家族名（`org.gnome.desktop.interface` 的 `monospace-font-name`）。
    pub mono: Option<String>,
}

/// 从 GTK/Pango 字体描述符中提取字体家族名（例如 `"Adwaita Sans 11"` → `"Adwaita Sans"`、
/// `"Noto Sans CJK SC Regular 10"` → `"Noto Sans CJK SC"`、`"DejaVu Sans Mono, 10"` → `"DejaVu Sans Mono"`）。
pub(crate) fn parse_gtk_font_family(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = trimmed.split_whitespace().collect();
    if let Some(last) = parts.last() {
        let num = last
            .trim_end_matches("px")
            .trim_end_matches("pt")
            .trim_end_matches(',');
        if !num.is_empty() && num.parse::<f32>().is_ok() {
            parts.pop();
        }
    }
    while parts.len() > 1 {
        let last = parts.last().unwrap().trim_end_matches(',');
        let is_style = matches!(
            last.to_ascii_lowercase().as_str(),
            "regular"
                | "normal"
                | "roman"
                | "book"
                | "thin"
                | "hairline"
                | "ultralight"
                | "ultra-light"
                | "extralight"
                | "extra-light"
                | "light"
                | "semilight"
                | "semi-light"
                | "medium"
                | "semibold"
                | "semi-bold"
                | "demibold"
                | "demi-bold"
                | "bold"
                | "extrabold"
                | "extra-bold"
                | "ultrabold"
                | "ultra-bold"
                | "heavy"
                | "black"
                | "italic"
                | "oblique"
                | "condensed"
                | "semicondensed"
                | "semi-condensed"
                | "ultracondensed"
                | "ultra-condensed"
                | "extracondensed"
                | "extra-condensed"
                | "expanded"
                | "semiexpanded"
                | "semi-expanded"
                | "ultraexpanded"
                | "ultra-expanded"
                | "extraexpanded"
                | "extra-expanded"
        );
        if is_style {
            parts.pop();
        } else {
            break;
        }
    }
    let family = parts.join(" ").trim_end_matches(',').trim().to_owned();
    (!family.is_empty()).then_some(family)
}

#[cfg(not(target_os = "macos"))]
static SYSTEM_FONTS: std::sync::Mutex<SystemFonts> = std::sync::Mutex::new(SystemFonts {
    ui: None,
    mono: None,
});

/// 返回最近一次从 GTK/GNOME 门户或 `settings.ini` 读到的系统默认字体家族名（不阻塞）。
#[cfg(not(target_os = "macos"))]
pub(crate) fn current_system_fonts() -> SystemFonts {
    SYSTEM_FONTS
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
fn update_system_fonts(mutator: impl FnOnce(&mut SystemFonts)) -> Option<SystemFonts> {
    let mut guard = SYSTEM_FONTS.lock().ok()?;
    let prev = guard.clone();
    mutator(&mut guard);
    (*guard != prev).then(|| guard.clone())
}

#[cfg(not(target_os = "macos"))]
fn read_gtk_ini_fallback() -> (Option<WindowControls>, Option<String>) {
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
    let mut controls = None;
    let mut ui_font = None;
    for path in ini_paths {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if controls.is_none() {
                controls = parse_gtk_settings_ini(&text);
            }
            if ui_font.is_none() {
                ui_font = parse_gtk_settings_ini_font(&text);
            }
            if controls.is_some() && ui_font.is_some() {
                break;
            }
        }
    }
    (controls, ui_font)
}

#[cfg(not(target_os = "macos"))]
static SYSTEM_THEME: std::sync::Mutex<Option<Option<winit::window::Theme>>> =
    std::sync::Mutex::new(None);
#[cfg(not(target_os = "macos"))]
static SYSTEM_THEME_READY: std::sync::Condvar = std::sync::Condvar::new();

/// 返回最近一次从 XDG 桌面门户读到的系统深浅色外观（对齐 Winc `color_scheme::current`：
/// 首次读取最多等待 100ms 避免首窗闪色，之后零阻塞立即返回缓存值）。
#[cfg(not(target_os = "macos"))]
pub(crate) fn current_system_theme() -> Option<winit::window::Theme> {
    let guard = SYSTEM_THEME.lock().ok()?;
    let (mut guard, _) = SYSTEM_THEME_READY
        .wait_timeout_while(guard, std::time::Duration::from_millis(100), |v| v.is_none())
        .ok()?;
    *guard.get_or_insert(None)
}

#[cfg(not(target_os = "macos"))]
fn publish_system_theme(theme: Option<winit::window::Theme>) {
    if let Ok(mut guard) = SYSTEM_THEME.lock() {
        *guard = Some(theme);
    }
    SYSTEM_THEME_READY.notify_all();
}

#[cfg(all(unix, not(target_os = "macos")))]
fn extract_portal_theme(value: &zbus::zvariant::Value<'_>) -> Option<winit::window::Theme> {
    match value {
        zbus::zvariant::Value::Value(inner) => extract_portal_theme(inner),
        zbus::zvariant::Value::U32(1) => Some(winit::window::Theme::Dark),
        zbus::zvariant::Value::U32(_) => Some(winit::window::Theme::Light),
        _ => None,
    }
}

/// 后台经 XDG 桌面门户（`org.freedesktop.portal.Settings`，对齐 `vendor/winc/.../gnome/portal.rs`
/// 与 `color_scheme.rs`）读取并持续监听 GNOME/GTK 的窗口按钮排布、系统界面/等宽字体与系统深浅色；
/// 门户不可用时回退 `gtk-4.0`/`gtk-3.0` 的 `settings.ini`。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn watch_desktop_settings(
    on_controls: impl Fn(WindowControls) + Send + 'static,
    on_fonts: impl Fn(SystemFonts) + Send + 'static,
    on_theme: impl Fn(winit::window::Theme) + Send + 'static,
) {
    const WM_NS: &str = "org.gnome.desktop.wm.preferences";
    const BUTTON_LAYOUT_KEY: &str = "button-layout";
    const INTERFACE_NS: &str = "org.gnome.desktop.interface";
    const UI_FONT_KEY: &str = "font-name";
    const MONO_FONT_KEY: &str = "monospace-font-name";
    const APPEARANCE_NS: &str = "org.freedesktop.appearance";
    const COLOR_SCHEME_KEY: &str = "color-scheme";

    fn extract_str<'a>(value: &'a zbus::zvariant::Value<'a>) -> Option<&'a str> {
        match value {
            zbus::zvariant::Value::Value(inner) => extract_str(inner),
            zbus::zvariant::Value::Str(text) => Some(text.as_str()),
            _ => None,
        }
    }

    fn read_str(settings: &zbus::blocking::Proxy<'_>, ns: &str, key: &str) -> Option<String> {
        let val: zbus::zvariant::OwnedValue = settings.call("Read", &(ns, key)).ok()?;
        extract_str(&val).map(str::to_owned)
    }

    fn read_theme(settings: &zbus::blocking::Proxy<'_>) -> Option<winit::window::Theme> {
        let val: zbus::zvariant::OwnedValue =
            settings.call("Read", &(APPEARANCE_NS, COLOR_SCHEME_KEY)).ok()?;
        extract_portal_theme(&val)
    }

    std::thread::spawn(move || {
        let (ini_controls, ini_ui_font) = read_gtk_ini_fallback();

        let portal_conn = zbus::blocking::Connection::session().ok().and_then(|conn| {
            let settings = zbus::blocking::Proxy::new(
                &conn,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
            )
            .ok()?;
            let changes = settings.receive_signal("SettingChanged").ok()?;
            Some((settings, changes))
        });

        let Some((settings, changes)) = portal_conn else {
            publish_system_theme(None);
            if let Some(controls) = ini_controls {
                on_controls(controls);
            }
            if let Some(ui) = ini_ui_font
                && let Some(updated) = update_system_fonts(|f| f.ui = Some(ui))
            {
                on_fonts(updated);
            }
            return;
        };

        let controls = read_str(&settings, WM_NS, BUTTON_LAYOUT_KEY)
            .as_deref()
            .and_then(parse_gtk_button_layout)
            .or(ini_controls);
        if let Some(controls) = controls {
            on_controls(controls);
        }

        let ui = read_str(&settings, INTERFACE_NS, UI_FONT_KEY)
            .as_deref()
            .and_then(parse_gtk_font_family)
            .or(ini_ui_font);
        let mono = read_str(&settings, INTERFACE_NS, MONO_FONT_KEY)
            .as_deref()
            .and_then(parse_gtk_font_family);
        if (ui.is_some() || mono.is_some())
            && let Some(updated) = update_system_fonts(|f| {
                if ui.is_some() {
                    f.ui = ui;
                }
                if mono.is_some() {
                    f.mono = mono;
                }
            })
        {
            on_fonts(updated);
        }

        let initial_theme = read_theme(&settings);
        publish_system_theme(initial_theme);
        if let Some(theme) = initial_theme {
            on_theme(theme);
        }

        for message in changes {
            let body = message.body();
            let Ok((ns, key, value)) =
                body.deserialize::<(&str, &str, zbus::zvariant::Value<'_>)>()
            else {
                continue;
            };
            match (ns, key) {
                (WM_NS, BUTTON_LAYOUT_KEY) => {
                    if let Some(text) = extract_str(&value)
                        && let Some(layout) = parse_gtk_button_layout(text)
                    {
                        on_controls(layout);
                    }
                }
                (INTERFACE_NS, UI_FONT_KEY) => {
                    if let Some(text) = extract_str(&value)
                        && let Some(family) = parse_gtk_font_family(text)
                        && let Some(updated) = update_system_fonts(|f| f.ui = Some(family))
                    {
                        on_fonts(updated);
                    }
                }
                (INTERFACE_NS, MONO_FONT_KEY) => {
                    if let Some(text) = extract_str(&value)
                        && let Some(family) = parse_gtk_font_family(text)
                        && let Some(updated) = update_system_fonts(|f| f.mono = Some(family))
                    {
                        on_fonts(updated);
                    }
                }
                (APPEARANCE_NS, COLOR_SCHEME_KEY) => {
                    if let Some(theme) = extract_portal_theme(&value) {
                        publish_system_theme(Some(theme));
                        on_theme(theme);
                    }
                }
                _ => {}
            }
        }
    });
}

#[cfg(all(not(unix), not(target_os = "macos")))]
pub(crate) fn watch_desktop_settings(
    _on_controls: impl Fn(WindowControls) + Send + 'static,
    _on_fonts: impl Fn(SystemFonts) + Send + 'static,
    _on_theme: impl Fn(winit::window::Theme) + Send + 'static,
) {
}

/// 桌面门户模态对话框的父窗口导出守卫（对齐 `vendor/winc/.../portal.rs::ParentWindow`）。
///
/// 在对话框打开期间保持 Wayland `zxdg_exported_v2` 句柄存活，对话框关闭后在主线程释放以撤销导出。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) struct ParentWindow {
    _wayland: Option<crate::wayland::ExportedToplevel>,
}

#[cfg(all(unix, not(target_os = "macos")))]
impl ParentWindow {
    /// 准备门户规范格式的 `parent_window` 标识（`wayland:<handle>` 或 `x11:<xid>`）及配套守卫。
    pub(crate) fn prepare(window: Option<&winit::window::Window>) -> (String, Self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(window) = window else {
            return (String::new(), Self { _wayland: None });
        };
        if let Some(exported) = crate::wayland::export_toplevel(window) {
            let handle = format!("wayland:{}", exported.handle());
            return (
                handle,
                Self {
                    _wayland: Some(exported),
                },
            );
        }
        let handle = window
            .window_handle()
            .ok()
            .and_then(|raw| match raw.as_raw() {
                RawWindowHandle::Xlib(h) if h.window != 0 => Some(format!("x11:{:x}", h.window)),
                RawWindowHandle::Xcb(h) => Some(format!("x11:{:x}", h.window.get())),
                _ => None,
            })
            .unwrap_or_default();
        (handle, Self { _wayland: None })
    }
}

/// 后台通过 XDG 桌面门户 `org.freedesktop.portal.FileChooser`（对齐 `vendor/winc/.../portal.rs`）
/// 弹出系统原生目录选择器，用户确认后把选中的本地路径交给 `done`。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn pick_folder_portal(
    title: String,
    parent_window: String,
    initial_dir: Option<std::path::PathBuf>,
    done: impl FnOnce(Option<std::path::PathBuf>) + Send + 'static,
) {
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStringExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    fn decode_file_uri(uri: &str) -> Option<std::path::PathBuf> {
        let rest = uri.strip_prefix("file://")?;
        let rest = &rest[rest.find('/')?..];
        let mut bytes = Vec::with_capacity(rest.len());
        let mut iter = rest.bytes();
        while let Some(b) = iter.next() {
            if b == b'%' {
                let hex = [iter.next()?, iter.next()?];
                let hex = std::str::from_utf8(&hex).ok()?;
                bytes.push(u8::from_str_radix(hex, 16).ok()?);
            } else {
                bytes.push(b);
            }
        }
        Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }

    std::thread::spawn(move || {
        let chosen = (|| -> Option<std::path::PathBuf> {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let conn = Connection::session().ok()?;
            let token = format!("tinc{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let sender = conn
                .unique_name()
                .map(|n| n.trim_start_matches(':').replace('.', "_"))
                .unwrap_or_default();
            let req_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
            let request = Proxy::new(
                &conn,
                "org.freedesktop.portal.Desktop",
                req_path.as_str(),
                "org.freedesktop.portal.Request",
            )
            .ok()?;
            let mut responses = request.receive_signal("Response").ok()?;

            let chooser = Proxy::new(
                &conn,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.FileChooser",
            )
            .ok()?;
            if chooser.get_property::<u32>("version").ok()? < 3 {
                return None;
            }
            let dir_bytes = initial_dir.map(|d| {
                let mut b = d.as_os_str().as_encoded_bytes().to_vec();
                b.push(0);
                b
            });
            let mut options: HashMap<&str, Value<'_>> = HashMap::new();
            options.insert("handle_token", Value::from(token.as_str()));
            options.insert("modal", Value::from(true));
            options.insert("directory", Value::from(true));
            if let Some(bytes) = &dir_bytes {
                options.insert("current_folder", Value::from(bytes.as_slice()));
            }
            let _: OwnedObjectPath = chooser
                .call("OpenFile", &(parent_window.as_str(), title.as_str(), options))
                .ok()?;

            let message = responses.next()?;
            let (response, results): (u32, HashMap<String, OwnedValue>) =
                message.body().deserialize().ok()?;
            if response != 0 {
                return None;
            }
            let uris = results
                .get("uris")
                .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
                .unwrap_or_default();
            uris.first().and_then(|u| decode_file_uri(u))
        })();
        done(chosen);
    });
}

/// 将 8-bit RGBA 像素编码为 PNG 字节流（供剪贴板截图粘贴与桌面图标写入共用）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() < (width as usize).checked_mul(height as usize)?.checked_mul(4)? {
        return None;
    }
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(buf)
}

#[cfg(all(unix, not(target_os = "macos")))]
const LINUX_SOUND_DIRS: &[&str] = &[
    "/usr/share/sounds/freedesktop/stereo",
    "/usr/share/sounds/gnome/default/alerts",
];
#[cfg(all(unix, not(target_os = "macos")))]
const LINUX_SOUND_EXTS: &[&str] = &["oga", "ogg", "wav"];

/// 返回 Linux 系统内置提示音名称列表（扫描 freedesktop/gnome 系统音效目录，按名称排序缓存）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn system_sound_names() -> &'static [String] {
    static SOUNDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    SOUNDS.get_or_init(|| {
        let mut names = Vec::new();
        for dir in LINUX_SOUND_DIRS {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(str::to_ascii_lowercase);
                if !ext.as_deref().is_some_and(|e| LINUX_SOUND_EXTS.contains(&e)) {
                    continue;
                }
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                    && !stem.is_empty()
                {
                    names.push(stem.to_owned());
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        names
    })
}

/// 异步播放 Linux 桌面提示音（优先 `canberra-gtk-play -i <id>`，回退 `pw-play` / `paplay` 播放 freedesktop 音效文件）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn play_notification_sound(sound_name: &str) {
    let trimmed = sound_name.trim();
    // 兼容 macOS 默认值 `"Glass"` 或空值，统一映射为 freedesktop 标准事件 `"bell"`。
    let event_id = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Glass") {
        "bell".to_owned()
    } else {
        trimmed.to_owned()
    };
    let _ = crate::worker::run_blocking(move || {
        use std::process::{Command, Stdio};

        let ok = Command::new("canberra-gtk-play")
            .args(["-i", &event_id])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return;
        }
        let mut file_path = None;
        'search: for dir in LINUX_SOUND_DIRS {
            for ext in LINUX_SOUND_EXTS {
                let candidate = std::path::Path::new(dir).join(format!("{event_id}.{ext}"));
                if candidate.is_file() {
                    file_path = Some(candidate);
                    break 'search;
                }
            }
        }
        let Some(path) = file_path else {
            return;
        };
        for player in ["pw-play", "paplay"] {
            if Command::new(player)
                .arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
            {
                return;
            }
        }
    });
}

/// 经 D-Bus `org.freedesktop.Notifications` 发送 Linux 桌面通知（异步不阻塞主线程）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn post_notification(title: &str, subtitle: &str, body: &str) {
    let summary = if subtitle.is_empty() {
        title.to_owned()
    } else if title.is_empty() {
        subtitle.to_owned()
    } else {
        format!("{title} — {subtitle}")
    };
    let body = body.to_owned();
    let _ = crate::worker::run_blocking(move || {
        use std::collections::HashMap;
        use zbus::blocking::{Connection, Proxy};
        use zbus::zvariant::Value;

        let Ok(conn) = Connection::session() else {
            return;
        };
        let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        ) else {
            return;
        };
        let actions: Vec<&str> = Vec::new();
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        hints.insert("desktop-entry", Value::from("tinc"));
        let _: Result<u32, _> = proxy.call(
            "Notify",
            &(
                "Tinc",
                0u32,
                "tinc",
                summary.as_str(),
                body.as_str(),
                actions,
                hints,
                -1i32,
            ),
        );
    });
}

/// X11 上通过 `XQueryPointer` 查询鼠标当前在窗口内的逻辑像素坐标（对齐 `vendor/winc/.../x11.rs`）。
///
/// 从文件管理器拖放文件进入窗口时，X11 拖动源会抓走指针导致窗口收不到 `CursorMoved`，
/// 松手触发 `DroppedFile` 时调用此函数即可精准定位目标分屏窗格。
#[cfg(all(unix, not(target_os = "macos")))]
#[allow(unsafe_code)]
pub(crate) fn x11_mouse_location(window: &winit::window::Window) -> Option<(f32, f32)> {
    use std::os::raw::{c_int, c_uint, c_ulong};
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    use x11_dl::xlib::Xlib;

    let (Ok(display), Ok(handle)) = (window.display_handle(), window.window_handle()) else {
        return None;
    };
    let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return None;
    };
    let display = display.display?.as_ptr().cast();
    let xlib = Xlib::open().ok()?;
    let (mut root, mut child): (c_ulong, c_ulong) = (0, 0);
    let (mut root_x, mut root_y, mut x, mut y): (c_int, c_int, c_int, c_int) = (0, 0, 0, 0);
    let mut mask: c_uint = 0;
    // SAFETY: `display` 与 `handle.window` 属于存活的 winit X11 窗口并在主线程调用，输出参数为栈变量。
    let same_screen = unsafe {
        (xlib.XQueryPointer)(
            display,
            handle.window,
            &mut root,
            &mut child,
            &mut root_x,
            &mut root_y,
            &mut x,
            &mut y,
            &mut mask,
        )
    };
    if same_screen == 0 {
        return None;
    }
    let scale = window.scale_factor() as f32;
    Some((x as f32 / scale, y as f32 / scale))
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

    #[test]
    fn parse_gtk_font_family_strips_size_and_style_tokens() {
        assert_eq!(
            parse_gtk_font_family("'Adwaita Sans 11'").as_deref(),
            Some("Adwaita Sans")
        );
        assert_eq!(
            parse_gtk_font_family("Adwaita Mono 11").as_deref(),
            Some("Adwaita Mono")
        );
        assert_eq!(
            parse_gtk_font_family("Noto Sans CJK SC Regular 10.5").as_deref(),
            Some("Noto Sans CJK SC")
        );
        assert_eq!(
            parse_gtk_font_family("JetBrains Mono Medium Italic 10pt").as_deref(),
            Some("JetBrains Mono")
        );
        assert_eq!(
            parse_gtk_font_family("DejaVu Sans Mono, 10").as_deref(),
            Some("DejaVu Sans Mono")
        );
        assert_eq!(
            parse_gtk_settings_ini_font("[Settings]\ngtk-font-name=Cantarell 11\n").as_deref(),
            Some("Cantarell")
        );
    }
}
