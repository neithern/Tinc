//! 系统剪贴板文本封装；从 `app.rs` 拆出以保持主实现文件精简。

/// 轻量系统剪贴板文本句柄（macOS 直连 `NSPasteboard`，避免引入 `arboard` 与重复 `objc2-app-kit`）。
pub(crate) struct Clipboard;

impl Clipboard {
    pub(crate) fn new() -> Result<Self, ()> {
        #[cfg(target_os = "macos")]
        {
            Ok(Self)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(())
        }
    }

    pub(crate) fn get_text(&mut self) -> Result<String, ()> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::clipboard_text().ok_or(())
        }
        #[cfg(not(target_os = "macos"))]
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
        #[cfg(not(target_os = "macos"))]
        {
            let _ = text;
            Err(())
        }
    }
}
