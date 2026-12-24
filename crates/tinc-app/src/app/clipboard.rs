//! 系统剪贴板文本封装；从 `app.rs` 拆出以保持主实现文件精简。

/// 轻量系统剪贴板文本句柄：
/// - macOS 直连 `NSPasteboard`（避免重复引入 `objc2-app-kit`）；
/// - Linux 使用 `arboard`（开启 `wayland-data-control`，对齐 Winc，无协议时自动退回 X11）。
pub(crate) struct Clipboard {
    #[cfg(all(unix, not(target_os = "macos")))]
    inner: arboard::Clipboard,
}

impl Clipboard {
    pub(crate) fn new() -> Result<Self, ()> {
        #[cfg(target_os = "macos")]
        {
            Ok(Self {})
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            arboard::Clipboard::new()
                .map(|inner| Self { inner })
                .map_err(|_| ())
        }
        #[cfg(not(unix))]
        {
            Err(())
        }
    }

    pub(crate) fn get_text(&mut self) -> Result<String, ()> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::clipboard_text().ok_or(())
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.inner.get_text().map_err(|_| ())
        }
        #[cfg(not(unix))]
        {
            Err(())
        }
    }

    pub(crate) fn set_text(&mut self, text: impl AsRef<str>) -> Result<(), ()> {
        #[cfg(target_os = "macos")]
        {
            if crate::macos::set_clipboard_text(text.as_ref()) {
                Ok(())
            } else {
                Err(())
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.inner.set_text(text.as_ref().to_owned()).map_err(|_| ())
        }
        #[cfg(not(unix))]
        {
            let _ = text;
            Err(())
        }
    }

    /// 读取系统剪贴板中的 PNG 截图原始字节流（零解码/零重编码：Wayland 优先直读 `wl_data_device`
    /// Selection，回退 `wl-paste` / `xclip`）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn get_image_png(&mut self) -> Option<Vec<u8>> {
        use std::process::{Command, Stdio};

        if let Some(bytes) = crate::wayland_dnd::read_clipboard_png() {
            return Some(bytes);
        }

        const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
        let read_cmd = |program: &str, args: &[&str]| -> Option<Vec<u8>> {
            let out = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if out.status.success() && out.stdout.starts_with(PNG_MAGIC) {
                Some(out.stdout)
            } else {
                None
            }
        };

        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            && let Some(bytes) = read_cmd("wl-paste", &["--no-newline", "--type", "image/png"])
        {
            return Some(bytes);
        }
        read_cmd("xclip", &["-selection", "clipboard", "-t", "image/png", "-o"])
    }

    /// 读取系统剪贴板中的本地文件列表（Linux 经 `arboard` `text/uri-list` 解析）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn get_file_list(&mut self) -> Vec<std::path::PathBuf> {
        self.inner.get().file_list().unwrap_or_default()
    }

    /// 读取 Linux Primary Selection 文本（鼠标中键粘贴）。
    #[cfg(target_os = "linux")]
    pub(crate) fn get_primary_text(&mut self) -> Result<String, ()> {
        use arboard::{GetExtLinux, LinuxClipboardKind};
        self.inner
            .get()
            .clipboard(LinuxClipboardKind::Primary)
            .text()
            .map_err(|_| ())
    }

    /// 写入 Linux Primary Selection 文本（终端划词选中自动同步）。
    #[cfg(target_os = "linux")]
    pub(crate) fn set_primary_text(&mut self, text: impl AsRef<str>) -> Result<(), ()> {
        use arboard::{LinuxClipboardKind, SetExtLinux};
        self.inner
            .set()
            .clipboard(LinuxClipboardKind::Primary)
            .text(text.as_ref().to_owned())
            .map_err(|_| ())
    }
}
