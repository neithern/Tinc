//! 崩溃历史请求与 PTY 尾部辅助；从 `helper.rs` 拆出以保持单文件精简。

use super::*;

pub(crate) fn pty_msg_meta(msg: &FromHelper) -> Option<(u16, bool)> {
    match msg {
        FromHelper::Frame { tab, .. } => Some((*tab, true)),
        FromHelper::History { tab, .. }
        | FromHelper::Event { tab, .. }
        | FromHelper::Blocks { tab, .. }
        | FromHelper::Process { tab, .. }
        | FromHelper::Exited { tab, .. }
        | FromHelper::Disconnected { tab, .. }
        | FromHelper::Failed { tab, .. } => Some((*tab, false)),
        FromHelper::Hello { .. } | FromHelper::Remote { .. } => None,
    }
}

pub(crate) fn helper_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TINC_PTY") {
        return Some(path.into());
    }
    let exe = std::env::current_exe().ok()?;
    let real = std::fs::canonicalize(&exe).unwrap_or(exe);
    let path = real
        .parent()?
        .join(format!("tinc-pty{}", std::env::consts::EXE_SUFFIX));
    path.exists().then_some(path)
}

pub(crate) fn integration_dir(config: &Config) -> Option<Vec<u8>> {
    if config.terminal_shell_integration == Some(false) {
        return None;
    }
    let path = crate::paths::shell_dir()?;
    Some(os_bytes(path.as_os_str()))
}

pub(crate) fn local_env(
    config: &Config,
    window_key: u32,
    pane_id: u16,
    terminal_dark: bool,
) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut env: Vec<(Vec<u8>, Vec<u8>)> = std::env::vars_os()
        .filter(|(k, _)| {
            !matches!(
                k.to_str(),
                Some(
                    "TERM_PROGRAM"
                        | "TINC_WINDOW"
                        | "TINC_PANE"
                        | "TINC_SOCKET"
                        | "TINC_LANG"
                        | "COLORFGBG"
                )
            )
        })
        .map(|(k, v)| (os_bytes(&k), os_bytes(&v)))
        .collect();
    if config.terminal_prompt == Some(false) {
        env.push((b"WINC_PROMPT".to_vec(), b"0".to_vec()));
    }
    env.push((b"TERM_PROGRAM".to_vec(), b"tinc".to_vec()));
    env.push((b"TINC_WINDOW".to_vec(), window_key.to_string().into_bytes()));
    env.push((b"TINC_PANE".to_vec(), pane_id.to_string().into_bytes()));
    env.push((
        b"TINC_LANG".to_vec(),
        crate::i18n::tr("zh-CN", "en-US").as_bytes().to_vec(),
    ));
    // 传统 rxvt/iTerm2 约定：深色底 `15;0`、浅色底 `0;15`，供不发 OSC 11 / Mode 2031 的 CLI 启动时读取。
    env.push((
        b"COLORFGBG".to_vec(),
        if terminal_dark {
            b"15;0".to_vec()
        } else {
            b"0;15".to_vec()
        },
    ));
    if let Some(sock) = crate::ipc::current_socket_path() {
        env.push((b"TINC_SOCKET".to_vec(), os_bytes(sock.as_os_str())));
    }
    #[cfg(target_os = "macos")]
    {
        // 剔除 macOS 独有的 `LC_CTYPE=UTF-8`（以及空的区域变量）：macOS `ssh` 默认
        // `SendEnv LANG LC_*` 会将其透传至远端 Linux，导致远端 `setlocale` 失败并退回
        // `C` locale，引起 SSH 终端输入 CJK 后光标移动/退格错位。
        env.retain(|(k, v)| {
            !(k.as_slice() == b"LC_CTYPE" && v.as_slice() == b"UTF-8")
                && !(matches!(k.as_slice(), b"LANG" | b"LC_ALL" | b"LC_CTYPE") && v.is_empty())
        });
        // 从图形界面启动（或清除 `LC_CTYPE=UTF-8`）后若无有效区域设置，补跨平台通用的
        // UTF-8 `LANG`，防止子 Shell 兜底回退 macOS 专用的 `LC_CTYPE=UTF-8`。
        if !env
            .iter()
            .any(|(k, _)| matches!(k.as_slice(), b"LANG" | b"LC_ALL" | b"LC_CTYPE"))
        {
            let locale: &[u8] = if std::path::Path::new("/usr/share/locale/C.UTF-8").is_dir() {
                b"C.UTF-8"
            } else {
                b"en_US.UTF-8"
            };
            env.push((b"LANG".to_vec(), locale.to_vec()));
        }
    }
    env
}

#[cfg(unix)]
pub(crate) fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
pub(crate) fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    s.to_string_lossy().into_owned().into_bytes()
}

pub(crate) fn rgb_bytes(c: Color) -> [u8; 3] {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [b(c.r), b(c.g), b(c.b)]
}

pub(crate) fn pty_theme(p: &Palette) -> PtyTheme {
    let mut palette = [[0; 3]; 16];
    for (slot, &color) in palette.iter_mut().zip(&p.ansi) {
        *slot = rgb_bytes(color);
    }
    PtyTheme {
        fg: rgb_bytes(p.terminal_fg),
        bg: rgb_bytes(p.terminal_bg),
        cursor: rgb_bytes(p.terminal_cursor),
        palette,
    }
}

impl TincApp {
    /// 构造新建本地窗格的基础环境变量（与当前终端色板的 OSC 11 / Mode 2031 明暗判定同源）。
    pub(in crate::app) fn pane_local_env(&self, pane_id: u16) -> Vec<(Vec<u8>, Vec<u8>)> {
        let dark = pty_theme(&self.theme_state.terminal_palette).is_dark();
        local_env(&self.config, self.window_host.window_key, pane_id, dark)
    }

    pub(in crate::app) fn request_history(&mut self, tab_id: u16, (mut from, end): (u64, u64), kind: ReqKind) {
        if !self.has_any_transport() {
            return;
        }
        while from < end {
            let to = end.min(from + REQUEST_LINES);
            self.runtime_caches.request_state.next_request = self.runtime_caches.request_state.next_request.wrapping_add(1);
            let req_id = self.runtime_caches.request_state.next_request;
            self.runtime_caches.request_state.requests.insert(req_id, (tab_id, kind));
            self.send_to_pane_transport(
                tab_id,
                &ToHelper::History {
                    tab: tab_id,
                    id: req_id,
                    start: from,
                    end: to,
                },
            );
            from = to;
        }
    }

    pub(in crate::app) fn fetch_missing_history(&mut self) {
        if let Some(id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
            self.fetch_missing_history_for(id);
        }
    }

    pub(in crate::app) fn fetch_missing_history_for(&mut self, tab_id: u16) {
        let has_transport = self.has_any_transport();
        let Some(range) = self
            .pane_by_id_mut(tab_id)
            .and_then(|tab| take_missing_history_range(tab, has_transport))
        else {
            return;
        };
        self.request_history(tab_id, range, ReqKind::View);
    }

    pub(in crate::app) fn send_visible_credits(&mut self) {
        let mut due_ids = Vec::new();
        if let Some(tab) = self.tabs_state.tabs.get_mut(self.tabs_state.active) {
            if std::mem::take(&mut tab.credit_due) {
                due_ids.push(tab.id);
            }
            if let Some(split) = &mut tab.split {
                for other in &mut split.others {
                    if std::mem::take(&mut other.credit_due) {
                        due_ids.push(other.id);
                    }
                }
            }
        }
        for id in due_ids {
            self.send_to_pane_transport(id, &ToHelper::Credit { tab: id });
        }
    }

    /// 为通过 IPC / Bridge 活跃读写中的窗格续租 5 秒后台额度，并在存在挂起 `credit_due` 时立即放行。
    pub(in crate::app) fn arm_ipc_credit_lease(&mut self, pane_id: u16) {
        self.arm_ipc_credit_lease_for(pane_id, Duration::from_secs(5));
    }

    /// 为通过 IPC / Bridge 活跃读写或等待中的窗格续租指定时长后台额度（仅延长不缩短），
    /// 并在传输已连接且存在挂起 `credit_due` 时立即放行。
    pub(in crate::app) fn arm_ipc_credit_lease_for(&mut self, pane_id: u16, duration: Duration) {
        let has_transport = self.has_any_transport();
        let until = Instant::now() + duration;
        let credit_due = {
            let Some(pane) = self.pane_by_id_mut(pane_id) else {
                return;
            };
            let next = pane.ipc_credit_until.map_or(until, |prev| prev.max(until));
            pane.ipc_credit_until = Some(next);
            if has_transport && pane.ended.is_none() {
                std::mem::take(&mut pane.credit_due)
            } else {
                false
            }
        };
        if credit_due {
            self.send_to_pane_transport(pane_id, &ToHelper::Credit { tab: pane_id });
        }
    }

    pub(in crate::app) fn send_bytes_to_pane(&mut self, pane_id: u16, bytes: Vec<u8>) {
        if bytes.is_empty() || !self.has_any_transport() {
            return;
        }
        self.record_agent_pane_input(pane_id, &bytes);
        let credit_due = {
            let Some(pane) = self.pane_by_id_mut(pane_id) else {
                return;
            };
            if pane.ended.is_some() {
                return;
            }
            pane.typed = true;
            pane.scroll = 0;
            pane.scroll_frac = 0.0;
            pane.jump = None;
            std::mem::take(&mut pane.credit_due)
        };
        self.note_manual_pane_input(pane_id);
        self.tabs_state
            .agent_panel
            .inline_agent
            .mark_prompt_user_typed(pane_id);
        let mut rest = bytes.len() as u64;
        for chunk in bytes.chunks(INPUT_CHUNK) {
            rest -= chunk.len() as u64;
            self.send_to_pane_transport(
                pane_id,
                &ToHelper::Input {
                    tab: pane_id,
                    bytes: chunk.to_vec(),
                    rest,
                },
            );
        }
        if credit_due {
            self.send_to_pane_transport(pane_id, &ToHelper::Credit { tab: pane_id });
        }
    }

    pub(in crate::app) fn send_input(&mut self, bytes: Vec<u8>) {
        self.reset_blink();
        if bytes.is_empty() {
            return;
        }
        if self.active_tab_broadcast().is_some() {
            let pane_ids: Vec<u16> = self
                .tabs_state.tabs
                .get(self.tabs_state.active)
                .map(|t| t.split_order().into_iter().map(|p| p.id).collect())
                .unwrap_or_default();
            for id in pane_ids {
                self.send_bytes_to_pane(id, bytes.clone());
            }
        } else if let Some(active_id) = self.tabs_state.tabs.get(self.tabs_state.active).map(|t| t.id) {
            self.send_bytes_to_pane(active_id, bytes);
        } else {
            return;
        }
        self.request_redraw_with(perf::RedrawCause::Input);
    }

    /// 按指定窗格自身的括号粘贴模式编码并发送粘贴文本（窗格已退出或不存在时忽略）。
    pub(in crate::app) fn paste_text_to_pane(&mut self, pane_id: u16, text: &str) {
        let Some(modes) = self
            .pane_by_id(pane_id)
            .filter(|p| p.ended.is_none())
            .map(|p| p.modes)
        else {
            return;
        };
        let mut bytes = Vec::new();
        input::paste(text, modes, &mut bytes);
        if !bytes.is_empty() {
            self.reset_blink();
            self.send_bytes_to_pane(pane_id, bytes);
            self.request_redraw_with(perf::RedrawCause::Input);
        }
    }

    /// 按各目标窗格各自的括号粘贴模式编码并发送粘贴文本（开启广播输入时同步发送到本标签所有窗格）。
    pub(in crate::app) fn paste_text_to_active(&mut self, text: &str) {
        self.reset_blink();
        let targets: Vec<(u16, Modes)> = if self.active_tab_broadcast().is_some() {
            self.tabs_state.tabs
                .get(self.tabs_state.active)
                .map(|t| t.split_order().into_iter().map(|p| (p.id, p.modes)).collect())
                .unwrap_or_default()
        } else {
            self.tabs_state.tabs
                .get(self.tabs_state.active)
                .map(|t| vec![(t.id, t.modes)])
                .unwrap_or_default()
        };
        if targets.is_empty() {
            return;
        }
        let mut sent = false;
        for (pane_id, modes) in targets {
            let mut bytes = Vec::new();
            input::paste(text, modes, &mut bytes);
            if !bytes.is_empty() {
                self.send_bytes_to_pane(pane_id, bytes);
                sent = true;
            }
        }
        if sent {
            self.request_redraw_with(perf::RedrawCause::Input);
        }
    }
}

/// 计算下一次缺失历史请求区间；仅在存在活跃传输时才记录 `requested`。
/// 无传输时提前置位会让恢复后的 `fetch_missing_history_for` 因 `requested == range` 永久跳过该区间。
fn take_missing_history_range(
    tab: &mut crate::app::terminal::TermTab,
    has_transport: bool,
) -> Option<(u64, u64)> {
    if !has_transport {
        return None;
    }
    let range = tab.missing()?;
    if tab.requested == Some(range) {
        return None;
    }
    tab.requested = Some(range);
    Some(range)
}

#[cfg(test)]
mod missing_history_tests {
    use super::*;
    use crate::app::terminal::TermTab;
    use winc_pty::protocol::Size;

    #[test]
    fn missing_history_requested_only_when_transport_present() {
        let size = Size {
            cols: 80,
            rows: 5,
            width: 640,
            height: 160,
        };
        let mut tab = TermTab::new(1, size);
        tab.history = (0, 12);
        let expected = tab.missing().expect("fresh tab should report missing history");

        // 无传输：不记录 requested，传输恢复后还能再次请求该区间。
        assert_eq!(take_missing_history_range(&mut tab, false), None);
        assert!(tab.requested.is_none());

        // 有传输：记录 requested 并返回缺失区间；重复调用不重复请求。
        assert_eq!(take_missing_history_range(&mut tab, true), Some(expected));
        assert_eq!(tab.requested, Some(expected));
        assert_eq!(take_missing_history_range(&mut tab, true), None);
    }
}
