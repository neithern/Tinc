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
            #[cfg(all(target_os = "linux", not(test)))]
            if crate::wayland::copy_text(text.as_ref()) {
                return Ok(());
            }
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

impl super::TincApp {
    pub(super) fn paste_clipboard(&mut self) {
        use super::{ConfirmAction, input};

        let Some((pane, modes, ended)) = self
            .tabs_state
            .tabs
            .get(self.tabs_state.active)
            .map(|t| (t.id, t.modes, t.ended.is_some()))
        else {
            return;
        };
        if self.window_host.flags.crashed || ended {
            return;
        }
        let Some(cb) = self.clipboard_mut() else {
            return;
        };
        // 剪贴板里没有文字时（比如刚截的图）仍然走粘贴编码：开了括号粘贴的程序会收到空括号
        // 粘贴，借此知道用户按了粘贴并自己读系统剪贴板（如 Claude Code、Codex）；未开括号粘贴
        // 时编码为空，不会往终端写任何字节。
        let text = cb.get_text().unwrap_or_default();
        if self.paste_files_or_image(pane, text.is_empty()) {
            return;
        }
        let needs_confirm = if self.active_tab_broadcast().is_some() {
            self.tabs_state
                .tabs
                .get(self.tabs_state.active)
                .is_some_and(|t| t.panes().any(|p| input::paste_needs_confirm(&text, p.modes)))
        } else {
            input::paste_needs_confirm(&text, modes)
        };
        if needs_confirm {
            let lines = text.lines().count().max(2);
            // 换行可能直接执行命令：标记 destructive 让默认焦点落在「取消」，防止回车/空格误确认粘贴。
            self.open_confirm(
                crate::i18n::tr("确认粘贴多行内容？", "Paste multi-line content?").to_owned(),
                crate::i18n::tr_fmt!("剪贴板内容包含 {lines} 行，直接粘贴到终端可能会立即执行其中的命令。", "Clipboard contains {lines} lines. Pasting directly into the terminal may immediately execute commands."),
                crate::i18n::tr("粘贴", "Paste").to_owned(),
                true,
                ConfirmAction::Paste { pane, text },
            );
            return;
        }
        self.paste_text_to_active(&text);
    }

    pub(super) fn copy_selection(&mut self, clear: bool) {
        use super::ReqKind;

        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        let tab_id = tab.id;
        match self.selected_text_for(tab, false) {
            Ok(Some(text)) => {
                if let Some(cb) = self.clipboard_mut() {
                    let _ = cb.set_text(text);
                }
                if clear {
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        tab.selection = None;
                        tab.clear_after_copy = false;
                    }
                    self.request_redraw();
                }
            }
            Ok(None) => {
                if clear {
                    if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                        tab.selection = None;
                        tab.clear_after_copy = false;
                    }
                    self.request_redraw();
                }
            }
            Err(range) => {
                if clear && let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
                    tab.clear_after_copy = true;
                }
                self.request_history(tab_id, range, ReqKind::Copy);
            }
        }
    }

    /// 将当前终端选区同步写入 Linux Primary Selection（供鼠标中键粘贴）。
    #[cfg(target_os = "linux")]
    pub(super) fn sync_primary_selection(&mut self) {
        let Some(tab) = self.tabs_state.tabs.get(self.tabs_state.active) else {
            return;
        };
        if let Ok(Some(text)) = self.selected_text_for(tab, false)
            && !text.is_empty()
            && let Some(cb) = self.clipboard_mut()
        {
            let _ = cb.set_primary_text(text);
        }
    }

    /// 从 Linux Primary Selection 粘贴文本到当前终端（鼠标中键）。
    #[cfg(target_os = "linux")]
    pub(super) fn paste_primary_selection(&mut self) {
        if self.settings.open || self.window_host.confirm.is_some() {
            return;
        }
        let text = self
            .clipboard_mut()
            .and_then(|cb| cb.get_primary_text().ok())
            .unwrap_or_default();
        if !text.is_empty() {
            self.paste_text_to_active(&text);
        }
    }
}
