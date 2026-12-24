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

    /// 读取系统剪贴板中的图片并编码为 PNG（Linux 复用持久 `arboard::Clipboard` 连接）。
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn get_image_png(&mut self) -> Option<Vec<u8>> {
        let img = self.inner.get_image().ok()?;
        let w = u32::try_from(img.width).ok()?;
        let h = u32::try_from(img.height).ok()?;
        crate::linux_chrome::encode_rgba_png(&img.bytes, w, h)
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
