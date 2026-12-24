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

/// 后台线程专用：通过 `wl-paste` / `xclip` 读取系统剪贴板中的 PNG 原始字节流（带超时与子进程清理）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn read_cli_image_png_with_timeout(timeout: std::time::Duration) -> Option<Vec<u8>> {
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
    const MAX_PNG_BYTES: usize = 50 << 20;

    let run_cmd = |program: &str, args: &[&str]| -> Option<Vec<u8>> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let fd = stdout.as_raw_fd();
        let deadline = Instant::now() + timeout;
        let bytes = crate::wayland_dnd::read_fd_with_timeout(&mut stdout, fd, MAX_PNG_BYTES, timeout);
        drop(stdout);

        let Some(bytes) = bytes else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };

        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        }?;

        if status.success() && bytes.starts_with(PNG_MAGIC) {
            Some(bytes)
        } else {
            None
        }
    };

    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        && let Some(bytes) = run_cmd("wl-paste", &["--no-newline", "--type", "image/png"])
    {
        return Some(bytes);
    }
    run_cmd("xclip", &["-selection", "clipboard", "-t", "image/png", "-o"])
}
