//! `acp-tty` 原始终端模式（termios）、Unix 信号处理、CSI/UTF-8 增量解码与极简底部输入循环。

#![allow(unsafe_code)]

use std::io;
#[cfg(not(unix))]
use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicI32};

#[cfg(unix)]
use winc_json::Json;

#[cfg(unix)]
use super::acp::AcpBridge;
#[cfg(unix)]
use super::i18n::{tr, tr_fmt};
#[cfg(unix)]
use super::osc::{hairline_rule, terminal_cols, truncate_display_width};
#[cfg(unix)]
use super::slash::{
    ActivePicker, SessionContext, SlashEntry, SlashOutcome, filter_slash_commands,
    handle_slash_command, scrolling_window,
};
use super::ui::TerminalUI;

#[cfg(unix)]
const PASTE_START: &[u8] = b"\x1b[200~";
#[cfg(unix)]
const PASTE_END: &[u8] = b"\x1b[201~";
#[cfg(unix)]
const HISTORY_LIMIT: usize = 100;

#[cfg(unix)]
static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
static SIGNAL_WAKE_FD: AtomicI32 = AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn on_term_signal(_sig: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::SeqCst);
    let fd = SIGNAL_WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        let b: u8 = b's';
        // SAFETY: `libc::write` 为 async-signal-safe，单字节栈指针有效，非阻塞 fd 不会死锁。
        unsafe {
            let _ = libc::write(fd, (&raw const b).cast(), 1);
        }
    }
}

#[cfg(unix)]
pub(super) fn install_signal_handlers(wake_fd: libc::c_int) {
    SIGNAL_STOP.store(false, Ordering::SeqCst);
    SIGNAL_WAKE_FD.store(wake_fd, Ordering::SeqCst);
    // 原始模式下 ISIG 关闭，Ctrl-C 仍以 0x03 字节进入输入循环；这里捕获的 SIGINT 只是外部
    // `kill -INT` / 熟终端阶段的信号，使交互 TTY 也能走正常收尾（恢复 termios、回收子进程）。
    // SAFETY: `on_term_signal` 仅执行原子写与 async-signal-safe 的 `libc::write`。
    unsafe {
        libc::signal(libc::SIGTERM, on_term_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_term_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_term_signal as *const () as libc::sighandler_t);
    }
}

#[cfg(unix)]
pub(super) fn clear_signal_wake_fd() {
    SIGNAL_WAKE_FD.store(-1, Ordering::SeqCst);
}

#[cfg(unix)]
pub(super) fn signal_stop_requested() -> bool {
    SIGNAL_STOP.load(Ordering::SeqCst)
}

/// 若 `raw_buf[idx..]` 是完整的 CSI/SS3 序列，返回结束下标；未完整返回 `None`。
pub(super) fn consume_csi(raw_buf: &[u8], idx: usize) -> Option<usize> {
    let nxt = *raw_buf.get(idx + 1)?;
    if nxt == b'[' {
        let mut j = idx + 2;
        while j < raw_buf.len() {
            let b = raw_buf[j];
            if (0x40..=0x7E).contains(&b) || !(0x20..=0x3F).contains(&b) {
                return Some(j + 1);
            }
            j += 1;
        }
        return None;
    }
    if nxt == b'O' {
        return (idx + 2 < raw_buf.len()).then_some(idx + 3);
    }
    Some(idx + 2)
}

/// 识别常见光标/编辑转义序列（方向键、Home/End、Delete、Option/Ctrl 词跳转）。
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Delete,
    WordLeft,
    WordRight,
    Newline,
    Other,
}

#[cfg(unix)]
fn classify_esc_seq(seq: &[u8]) -> EscKey {
    match seq {
        b"\x1b[D" | b"\x1bOD" => EscKey::Left,
        b"\x1b[C" | b"\x1bOC" => EscKey::Right,
        b"\x1b[A" | b"\x1bOA" => EscKey::Up,
        b"\x1b[B" | b"\x1bOB" => EscKey::Down,
        b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" | b"\x1b[7~" => EscKey::Home,
        b"\x1b[F" | b"\x1bOF" | b"\x1b[4~" | b"\x1b[8~" => EscKey::End,
        b"\x1b[3~" => EscKey::Delete,
        b"\x1b[1;3D" | b"\x1b[1;5D" | b"\x1bb" | b"\x1bB" => EscKey::WordLeft,
        b"\x1b[1;3C" | b"\x1b[1;5C" | b"\x1bf" | b"\x1bF" => EscKey::WordRight,
        b"\x1b\r"
        | b"\x1b\n"
        | b"\x1b[13;2u"
        | b"\x1b[27;2;13~"
        | b"\x1b[13;3u"
        | b"\x1b[27;3;13~" => EscKey::Newline,
        _ => EscKey::Other,
    }
}

/// 解码尽可能多的完整 UTF-8 前缀，将尾部截断的多字节序列留在 `utf8_buf` 中等待下一批字节。
#[cfg(unix)]
fn decode_utf8_incremental(utf8_buf: &mut Vec<u8>, out: &mut String) {
    loop {
        match std::str::from_utf8(utf8_buf) {
            Ok(valid) => {
                out.push_str(valid);
                utf8_buf.clear();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&utf8_buf[..valid_len]) {
                        out.push_str(valid);
                    }
                    utf8_buf.drain(..valid_len);
                }
                if let Some(invalid_len) = err.error_len() {
                    out.push('\u{FFFD}');
                    utf8_buf.drain(..invalid_len);
                } else {
                    break;
                }
            }
        }
    }
}

pub(super) fn char_display_width(ch: char) -> usize {
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    winc_pty::width::cells(s).map(|(_, w)| w).sum::<usize>().max(1)
}

#[cfg(unix)]
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-'
}

#[cfg(unix)]
struct RawTermGuard {
    fd: libc::c_int,
    old: libc::termios,
    raw: libc::termios,
}

/// 执行 `!cmd` 期间在父进程捕获并忽略 `SIGINT`（POSIX `execve` 会自动为子进程重置为 `SIG_DFL`，
/// 从而 `Ctrl-C` 只终止本地子命令而不会误杀 `acp-tty` 自身）。
#[cfg(unix)]
extern "C" fn on_noop_sigint(_sig: libc::c_int) {}

#[cfg(unix)]
impl RawTermGuard {
    fn enter(fd: libc::c_int) -> Result<Self, String> {
        // SAFETY: `termios` 为 C POD 结构体，零初始化后立即由 `tcgetattr` 填充。
        let mut old: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: `fd` 为标准输入 TTY，`&raw mut old` 指向有效栈内存。
        if unsafe { libc::tcgetattr(fd, &raw mut old) } != 0 {
            return Err("tcgetattr failed".to_owned());
        }
        let mut raw = old;
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: `raw` 基于 `tcgetattr` 结果修改，传递给 `tcsetattr` 合法。
        if unsafe { libc::tcsetattr(fd, libc::TCSADRAIN, &raw const raw) } != 0 {
            return Err("tcsetattr failed".to_owned());
        }
        Ok(Self { fd, old, raw })
    }

    /// 临时恢复标准熟终端模式执行本地子命令（支持正常换行、颜色与 `Ctrl-C` 仅中断子命令），结束后切回原始模式。
    fn with_cooked(&self, f: impl FnOnce()) {
        {
            let mut stdout = io::stdout().lock();
            let _ = stdout.write_all(b"\x1b[?25h\x1b[?2004l");
            let _ = stdout.flush();
        }
        // SAFETY: 恢复合法 `termios` 并临时注册空 `SIGINT` 处理器保护父进程（子进程 `execve` 自动恢复 `SIG_DFL`）。
        let prev_sigint = unsafe {
            libc::tcsetattr(self.fd, libc::TCSADRAIN, &raw const self.old);
            libc::signal(libc::SIGINT, on_noop_sigint as *const () as libc::sighandler_t)
        };
        f();
        // SAFETY: 恢复原 `SIGINT` 处理器并切回原始模式 `termios`。
        unsafe {
            libc::signal(libc::SIGINT, prev_sigint);
            libc::tcsetattr(self.fd, libc::TCSADRAIN, &raw const self.raw);
        }
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(b"\x1b[?2004h");
        let _ = stdout.flush();
    }
}

#[cfg(unix)]
impl Drop for RawTermGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(b"\x1b[?25h\x1b[?2004l");
        let _ = stdout.flush();
        // SAFETY: 恢复进入原始模式前由 `tcgetattr` 保存的合法 `termios`。
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSADRAIN, &raw const self.old);
        }
    }
}

/// 零依赖极简 TTY 底部输入区：支持光标编辑、历史翻阅、底部微状态栏、实时 `/` 命令浮层与单键权限审批。
#[cfg(unix)]
struct TtyEditor {
    raw_buf: Vec<u8>,
    in_paste: bool,
    paste_buf: Vec<u8>,
    line_chars: Vec<char>,
    cursor: usize,
    utf8_pending: Vec<u8>,
    history: Vec<String>,
    history_idx: Option<usize>,
    draft: String,
    slash_selected: usize,
    slash_dismissed: bool,
    busy_draft_pending: bool,
    picker: Option<ActivePicker>,
}

#[cfg(unix)]
const MAX_SLASH_MENU_ROWS: usize = 10;

#[cfg(unix)]
impl TtyEditor {
    fn new() -> Self {
        Self {
            raw_buf: Vec::new(),
            in_paste: false,
            paste_buf: Vec::new(),
            line_chars: Vec::new(),
            cursor: 0,
            utf8_pending: Vec::new(),
            history: Vec::new(),
            history_idx: None,
            draft: String::new(),
            slash_selected: 0,
            slash_dismissed: false,
            busy_draft_pending: false,
            picker: None,
        }
    }

    fn flush_utf8(&mut self) {
        if !self.utf8_pending.is_empty() {
            let tail = String::from_utf8_lossy(&self.utf8_pending).into_owned();
            self.utf8_pending.clear();
            self.insert_chars(&tail);
        }
    }

    fn clear_line_state(&mut self) {
        self.line_chars.clear();
        self.cursor = 0;
        self.utf8_pending.clear();
        self.history_idx = None;
        self.draft.clear();
        self.slash_selected = 0;
        self.slash_dismissed = false;
        self.busy_draft_pending = false;
    }

    fn sync_busy_draft(&mut self, ui: &Arc<TerminalUI>) {
        let text = self.line_text();
        self.busy_draft_pending = !text.is_empty();
        ui.set_busy_draft(&text);
    }

    fn is_single_line(&self) -> bool {
        !self.line_chars.contains(&'\n')
    }

    fn line_text(&self) -> String {
        self.line_chars.iter().collect()
    }

    fn active_slash_matches(&self, ui: &TerminalUI) -> Vec<SlashEntry> {
        if self.slash_dismissed || !self.is_single_line() {
            return Vec::new();
        }
        if self.line_chars.first() != Some(&'/') {
            return Vec::new();
        }
        let remote = ui.remote_commands();
        filter_slash_commands(&self.line_text(), &remote)
    }

    fn insert_chars(&mut self, text: &str) {
        self.slash_dismissed = false;
        self.slash_selected = 0;
        if self.cursor == self.line_chars.len() {
            self.line_chars.extend(text.chars());
            self.cursor = self.line_chars.len();
        } else {
            let added: Vec<char> = text.chars().collect();
            let n = added.len();
            self.line_chars.splice(self.cursor..self.cursor, added);
            self.cursor += n;
        }
    }

    fn push_history(&mut self, entry: &str) {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.history.last().is_some_and(|last| last == trimmed) {
            return;
        }
        if self.history.len() >= HISTORY_LIMIT {
            self.history.remove(0);
        }
        self.history.push(trimmed.to_owned());
    }

    /// 重绘单行输入区、可选 `/` 斜杠浮层与底部微状态栏，并将光标精确归位。
    fn redraw_composer(&mut self, ui: &Arc<TerminalUI>) {
        use std::fmt::Write as _;

        let line_cols: usize = self
            .line_chars
            .iter()
            .map(|&ch| char_display_width(ch))
            .sum();
        let cursor_cols: usize = self.line_chars[..self.cursor]
            .iter()
            .map(|&ch| char_display_width(ch))
            .sum();
        let cols = terminal_cols();

        let mut out = String::with_capacity(self.line_chars.len() * 2 + 256);
        out.push_str("\r\x1b[J\x1b[1;36m❯\x1b[0m ");
        if self.line_chars.is_empty() {
            let ph =
                truncate_display_width(TerminalUI::input_placeholder(), cols.saturating_sub(3));
            let _ = write!(out, "\x1b[2m{ph}\x1b[0m");
        } else {
            for &ch in &self.line_chars {
                out.push(ch);
            }
        }

        // 仅在输入行未自动折行时绘制下方细分隔线、可选浮层与微状态栏，并按列宽截断每一行避免折行错位。
        if 2 + line_cols < cols {
            let matches = self.active_slash_matches(ui);
            let mut down_lines = 1usize;
            let row_budget = cols.saturating_sub(1);
            let _ = write!(out, "\n{}", hairline_rule(cols, true));
            if !matches.is_empty() {
                if self.slash_selected >= matches.len() {
                    self.slash_selected = 0;
                }
                let (start, end) =
                    scrolling_window(self.slash_selected, matches.len(), MAX_SLASH_MENU_ROWS);
                for (idx, item) in matches.iter().enumerate().take(end).skip(start) {
                    down_lines += 1;
                    let cmd_fit = truncate_display_width(&item.cmd, 18);
                    let cmd_col = format!("{cmd_fit:<18}");
                    let desc_fit =
                        truncate_display_width(&item.desc, row_budget.saturating_sub(23));
                    if idx == self.slash_selected {
                        let _ = write!(
                            out,
                            "\n  \x1b[1;36m▸ {cmd_col}\x1b[0m \x1b[1m{desc_fit}\x1b[0m"
                        );
                    } else {
                        let _ = write!(
                            out,
                            "\n    \x1b[36m{cmd_col}\x1b[0m \x1b[2m{desc_fit}\x1b[0m"
                        );
                    }
                }
            }

            down_lines += 1;
            out.push('\n');
            if !matches.is_empty() {
                out.push_str(&TerminalUI::format_status_footer(
                    "\x1b[36m",
                    tr("● 命令", "● Commands"),
                    tr(
                        " · ↑↓ 选择 · Tab/Enter 确认 · Esc 关闭",
                        " · ↑↓ select · Tab/Enter confirm · Esc close",
                    ),
                    cols,
                ));
            } else {
                out.push_str(&ui.format_ready_footer(cols));
            }

            let target_col = 2 + cursor_cols;
            let _ = write!(out, "\x1b[{down_lines}A\r\x1b[{target_col}C");
        } else {
            let tail_cols = line_cols.saturating_sub(cursor_cols);
            if tail_cols > 0 {
                let _ = write!(out, "\x1b[{tail_cols}D");
            }
        }

        ui.write_stdout(&out);
    }

    fn cancel_picker(&mut self, ui: &Arc<TerminalUI>) {
        self.picker = None;
        ui.write_stdout("\r\x1b[J\x1b[?25h");
        ui.emit_prompt();
    }

    fn prefill_composer(&mut self, ui: &Arc<TerminalUI>, text: &str) {
        self.line_chars = text.chars().collect();
        self.cursor = self.line_chars.len();
        self.slash_dismissed = true;
        self.redraw_composer(ui);
    }

    fn handle_picker_byte(
        &mut self,
        b: u8,
        ui: &Arc<TerminalUI>,
        bridge: &Arc<AcpBridge>,
        session_id: &str,
        config_opts: &mut Vec<Json>,
    ) {
        self.raw_buf.drain(..1);
        if b == 0x0D && self.raw_buf.first() == Some(&b'\n') {
            self.raw_buf.drain(..1);
        }
        match b {
            0x0D | 0x0A => {
                if let Some(picker) = self.picker.take()
                    && let Some(prefill) = picker.confirm(ui, bridge, session_id, config_opts)
                {
                    self.prefill_composer(ui, &prefill);
                }
            }
            0x03 | b'q' | b'Q' => self.cancel_picker(ui),
            0x10 | b'k' | b'K' => {
                if let Some(p) = self.picker.as_mut() {
                    p.move_up();
                    p.redraw(ui);
                }
            }
            0x0E | b'j' | b'J' => {
                if let Some(p) = self.picker.as_mut() {
                    p.move_down();
                    p.redraw(ui);
                }
            }
            b'g' | b'G' => {
                if let Some(p) = self.picker.as_mut() {
                    let target = if b == b'g' {
                        0
                    } else {
                        p.options.len().saturating_sub(1)
                    };
                    if p.selected != target {
                        p.selected = target;
                        p.redraw(ui);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_permission_byte(&mut self, b: u8, ui: &Arc<TerminalUI>) {
        self.raw_buf.drain(..1);
        match b {
            b'y' | b'Y' => {
                self.clear_line_state();
                ui.resolve_permission_input("y");
            }
            b'a' | b'A' => {
                self.clear_line_state();
                ui.resolve_permission_input("a");
            }
            b'n' | b'N' | 0x0D | 0x0A => {
                if b == 0x0D && self.raw_buf.first() == Some(&b'\n') {
                    self.raw_buf.drain(..1);
                }
                self.clear_line_state();
                ui.resolve_permission_input("n");
            }
            0x03 => {
                self.clear_line_state();
                ui.write_stdout("^C\n");
                ui.cancel_pending_permission();
            }
            _ => {}
        }
    }

    /// 在当前输入末尾插入换行（供 `Shift+Enter`、`Option+Enter` 与行尾 `\` 续行共用）。
    fn insert_newline(&mut self, ui: &Arc<TerminalUI>) {
        let was_single = self.is_single_line();
        self.cursor = self.line_chars.len();
        self.line_chars.push('\n');
        self.cursor = self.line_chars.len();
        self.slash_dismissed = true;
        if was_single {
            ui.write_stdout("\x1b[J\n  ");
        } else {
            ui.write_stdout("\n  ");
        }
    }

    /// 若光标前紧邻 `@path` 片段，执行当前目录轻量路径补全；返回 `true` 表示已处理 `Tab`。
    fn try_complete_at_path(&mut self, ui: &Arc<TerminalUI>, cwd: &std::path::Path) -> bool {
        if !self.is_single_line() {
            return false;
        }
        let mut start = self.cursor;
        while start > 0 && !self.line_chars[start - 1].is_whitespace() {
            start -= 1;
        }
        if start >= self.cursor || self.line_chars[start] != '@' {
            return false;
        }
        let prefix: String = self.line_chars[start + 1..self.cursor].iter().collect();
        let matches = collect_path_matches(cwd, &prefix);
        if matches.is_empty() {
            return true;
        }
        let replacement = if matches.len() == 1 {
            let suffix = if matches[0].ends_with('/') { "" } else { " " };
            Some(format!("@{}{suffix}", matches[0]))
        } else {
            let lcp = longest_common_prefix(&matches);
            (lcp.len() > prefix.len()).then(|| format!("@{lcp}"))
        };
        if let Some(rep) = replacement {
            let rep_chars: Vec<char> = rep.chars().collect();
            let rep_len = rep_chars.len();
            self.line_chars.splice(start..self.cursor, rep_chars);
            self.cursor = start + rep_len;
            self.redraw_composer(ui);
            return true;
        }
        // 多候选且无法继续公共前缀补全时，在提示符上方轻量列出前 12 项。
        let shown: Vec<&str> = matches.iter().take(12).map(String::as_str).collect();
        let extra = if matches.len() > shown.len() {
            format!("  …(+{})", matches.len() - shown.len())
        } else {
            String::new()
        };
        ui.write_stdout(&format!(
            "\r\x1b[J\x1b[2m@{prefix} → {}{extra}\x1b[0m\n",
            shown.join("  ")
        ));
        ui.emit_prompt();
        self.redraw_composer(ui);
        true
    }

    fn move_left(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor > 0 && self.is_single_line() {
            self.cursor -= 1;
            self.redraw_composer(ui);
        }
    }

    fn move_right(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor < self.line_chars.len() && self.is_single_line() {
            self.cursor += 1;
            self.redraw_composer(ui);
        }
    }

    fn move_home(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor > 0 && self.is_single_line() {
            self.cursor = 0;
            self.redraw_composer(ui);
        }
    }

    fn move_end(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor < self.line_chars.len() && self.is_single_line() {
            self.cursor = self.line_chars.len();
            self.redraw_composer(ui);
        }
    }

    fn word_left_pos(&self) -> usize {
        let mut pos = self.cursor;
        while pos > 0 && !is_word_char(self.line_chars[pos - 1]) {
            pos -= 1;
        }
        while pos > 0 && is_word_char(self.line_chars[pos - 1]) {
            pos -= 1;
        }
        pos
    }

    fn word_right_pos(&self) -> usize {
        let mut pos = self.cursor;
        let len = self.line_chars.len();
        while pos < len && !is_word_char(self.line_chars[pos]) {
            pos += 1;
        }
        while pos < len && is_word_char(self.line_chars[pos]) {
            pos += 1;
        }
        pos
    }

    fn move_word_left(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor > 0 && self.is_single_line() {
            self.cursor = self.word_left_pos();
            self.redraw_composer(ui);
        }
    }

    fn move_word_right(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor < self.line_chars.len() && self.is_single_line() {
            self.cursor = self.word_right_pos();
            self.redraw_composer(ui);
        }
    }

    fn delete_prev_word(&mut self, ui: &Arc<TerminalUI>) {
        let busy = ui.busy.load(Ordering::SeqCst);
        if self.cursor == 0 || (!busy && !self.is_single_line()) {
            return;
        }
        let target = self.word_left_pos();
        self.line_chars.drain(target..self.cursor);
        self.cursor = target;
        self.slash_dismissed = false;
        if busy {
            self.sync_busy_draft(ui);
        } else {
            self.redraw_composer(ui);
        }
    }

    fn kill_to_end(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor < self.line_chars.len() && self.is_single_line() {
            self.line_chars.truncate(self.cursor);
            self.slash_dismissed = false;
            self.redraw_composer(ui);
        }
    }

    fn delete_at_cursor(&mut self, ui: &Arc<TerminalUI>) {
        if self.cursor < self.line_chars.len() && self.is_single_line() {
            self.line_chars.remove(self.cursor);
            self.slash_dismissed = false;
            self.redraw_composer(ui);
        }
    }

    fn history_prev(&mut self, ui: &Arc<TerminalUI>) {
        let matches = self.active_slash_matches(ui);
        if !matches.is_empty() {
            self.slash_selected = (self.slash_selected + matches.len() - 1) % matches.len();
            self.redraw_composer(ui);
            return;
        }
        if self.history.is_empty() || !self.is_single_line() {
            return;
        }
        let next_idx = match self.history_idx {
            None => {
                self.draft = self.line_chars.iter().collect();
                self.history.len() - 1
            }
            Some(0) => return,
            Some(i) => i - 1,
        };
        self.history_idx = Some(next_idx);
        self.line_chars = self.history[next_idx].chars().collect();
        self.cursor = self.line_chars.len();
        self.slash_dismissed = true;
        self.redraw_composer(ui);
    }

    fn history_next(&mut self, ui: &Arc<TerminalUI>) {
        let matches = self.active_slash_matches(ui);
        if !matches.is_empty() {
            self.slash_selected = (self.slash_selected + 1) % matches.len();
            self.redraw_composer(ui);
            return;
        }
        if !self.is_single_line() {
            return;
        }
        let Some(idx) = self.history_idx else {
            return;
        };
        if idx + 1 < self.history.len() {
            let next_idx = idx + 1;
            self.history_idx = Some(next_idx);
            self.line_chars = self.history[next_idx].chars().collect();
        } else {
            self.history_idx = None;
            self.line_chars = std::mem::take(&mut self.draft).chars().collect();
        }
        self.cursor = self.line_chars.len();
        self.slash_dismissed = true;
        self.redraw_composer(ui);
    }

    /// 处理已读取的字节流；返回 `true` 表示用户触发退出循环。
    fn process_pending(
        &mut self,
        stdin_ready: bool,
        guard: &RawTermGuard,
        ui: &Arc<TerminalUI>,
        bridge: &Arc<AcpBridge>,
        ctx: &SessionContext,
        config_opts: &mut Vec<Json>,
    ) -> bool {
        while !self.raw_buf.is_empty() && !ui.stop.load(Ordering::SeqCst) {
            if self.in_paste {
                if let Some(end_idx) = self
                    .raw_buf
                    .windows(PASTE_END.len())
                    .position(|w| w == PASTE_END)
                {
                    self.paste_buf.extend_from_slice(&self.raw_buf[..end_idx]);
                    self.raw_buf.drain(..end_idx + PASTE_END.len());
                    self.in_paste = false;
                    let text = String::from_utf8_lossy(&self.paste_buf)
                        .replace("\r\n", "\n")
                        .replace('\r', "\n");
                    self.paste_buf.clear();
                    if self.picker.is_some() {
                        continue;
                    }
                    if text.contains('\n') && self.cursor < self.line_chars.len() {
                        self.cursor = self.line_chars.len();
                    }
                    self.insert_chars(&text);
                    let busy = ui.busy.load(Ordering::SeqCst);
                    let in_perm = ui.has_pending_permission();
                    if busy && !in_perm {
                        self.sync_busy_draft(ui);
                    } else if text.contains('\n') || in_perm {
                        let safe = text.replace('\x1b', "^[").replace('\n', "\n  ");
                        if in_perm {
                            ui.write_stdout(&safe);
                        } else {
                            ui.write_stdout(&format!("\x1b[J{safe}"));
                        }
                    } else {
                        self.redraw_composer(ui);
                    }
                    continue;
                }
                let keep = PASTE_END.len() - 1;
                if self.raw_buf.len() > keep {
                    let take = self.raw_buf.len() - keep;
                    self.paste_buf.extend_from_slice(&self.raw_buf[..take]);
                    self.raw_buf.drain(..take);
                }
                break;
            }

            if self.raw_buf[0] == 0x1B {
                if self.raw_buf.starts_with(PASTE_START) {
                    self.raw_buf.drain(..PASTE_START.len());
                    self.in_paste = true;
                    self.paste_buf.clear();
                    continue;
                }
                if self.raw_buf.len() < PASTE_START.len()
                    && PASTE_START.starts_with(&self.raw_buf)
                    && stdin_ready
                {
                    break;
                }
                match consume_csi(&self.raw_buf, 0) {
                    Some(end_idx) => {
                        let key = classify_esc_seq(&self.raw_buf[..end_idx]);
                        self.raw_buf.drain(..end_idx);
                        if let Some(p) = self.picker.as_mut() {
                            let prev = p.selected;
                            match key {
                                EscKey::Up => p.move_up(),
                                EscKey::Down => p.move_down(),
                                EscKey::Home => p.selected = 0,
                                EscKey::End => p.selected = p.options.len().saturating_sub(1),
                                _ => {}
                            }
                            if p.selected != prev {
                                p.redraw(ui);
                            }
                        } else if !ui.has_pending_permission() && !ui.busy.load(Ordering::SeqCst) {
                            match key {
                                EscKey::Left => self.move_left(ui),
                                EscKey::Right => self.move_right(ui),
                                EscKey::Up => self.history_prev(ui),
                                EscKey::Down => self.history_next(ui),
                                EscKey::Home => self.move_home(ui),
                                EscKey::End => self.move_end(ui),
                                EscKey::Delete => self.delete_at_cursor(ui),
                                EscKey::WordLeft => self.move_word_left(ui),
                                EscKey::WordRight => self.move_word_right(ui),
                                EscKey::Newline => self.insert_newline(ui),
                                EscKey::Other => {}
                            }
                        }
                        continue;
                    }
                    None if !stdin_ready => {
                        // 仅当缓冲区恰为单个 `0x1B` 时视为独立 Esc；若为超时的残缺 CSI 序列则整段丢弃，避免漏出 `[` 等字符。
                        let is_bare_esc = self.raw_buf.len() == 1;
                        self.raw_buf.clear();
                        if is_bare_esc {
                            if self.picker.is_some() {
                                self.cancel_picker(ui);
                            } else if ui.has_pending_permission() {
                                self.clear_line_state();
                                ui.resolve_permission_input("n");
                            } else if !ui.busy.load(Ordering::SeqCst)
                                && !self.active_slash_matches(ui).is_empty()
                            {
                                self.slash_dismissed = true;
                                self.redraw_composer(ui);
                            }
                        }
                        continue;
                    }
                    None => break,
                }
            }

            let b = self.raw_buf[0];
            if self.picker.is_some() {
                let sid = ui.current_session_id();
                self.handle_picker_byte(b, ui, bridge, &sid, config_opts);
                continue;
            }
            if ui.has_pending_permission() {
                self.handle_permission_byte(b, ui);
                continue;
            }

            match b {
                0x01 => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        self.move_home(ui);
                    }
                }
                0x03 => {
                    self.raw_buf.drain(..1);
                    let was_single = self.is_single_line();
                    self.clear_line_state();
                    if ui.busy.load(Ordering::SeqCst) {
                        ui.set_busy_draft("");
                        let sid = ui.current_session_id();
                        let dropped = ui.queue.clear_pending();
                        if dropped > 0 {
                            ui.print_line(&tr_fmt!(
                                "\x1b[2m^C（已清空 {dropped} 条排队消息）\x1b[0m",
                                "\x1b[2m^C (cleared {dropped} queued)\x1b[0m"
                            ));
                        } else {
                            ui.write_stdout("^C\n");
                        }
                        let _ = bridge.notify("session/cancel", |w| {
                            w.field_str("sessionId", &sid);
                        });
                    } else if was_single {
                        ui.write_stdout("\r\x1b[J\x1b[1;36m❯\x1b[0m ^C\n");
                        ui.emit_prompt();
                    } else {
                        ui.write_stdout("^C\n");
                        ui.emit_prompt();
                    }
                }
                0x04 => {
                    self.raw_buf.drain(..1);
                    if self.line_chars.is_empty() && !ui.busy.load(Ordering::SeqCst) {
                        ui.write_stdout("\r\x1b[J\n");
                        return true;
                    }
                }
                0x05 => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        self.move_end(ui);
                    }
                }
                0x0B => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        self.kill_to_end(ui);
                    }
                }
                0x0C => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        ui.write_stdout("\x1b[2J\x1b[H");
                        ui.emit_prompt();
                        if self.is_single_line() && !self.line_chars.is_empty() {
                            self.redraw_composer(ui);
                        }
                    }
                }
                0x0E => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        self.history_next(ui);
                    }
                }
                0x10 => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        self.history_prev(ui);
                    }
                }
                0x17 => {
                    self.raw_buf.drain(..1);
                    self.delete_prev_word(ui);
                }
                0x09 => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        let matches = self.active_slash_matches(ui);
                        if let Some(item) = matches.get(self.slash_selected) {
                            self.line_chars = item.insert.chars().collect();
                            self.cursor = self.line_chars.len();
                            self.slash_dismissed = true;
                            self.redraw_composer(ui);
                            continue;
                        }
                        if self.try_complete_at_path(ui, &ctx.cwd) {
                            continue;
                        }
                    }
                    self.insert_chars(" ");
                    if ui.busy.load(Ordering::SeqCst) {
                        self.sync_busy_draft(ui);
                    } else if !self.is_single_line() {
                        ui.write_stdout(" ");
                    } else {
                        self.redraw_composer(ui);
                    }
                }
                0x0D | 0x0A => {
                    self.raw_buf.drain(..1);
                    if b == 0x0D && self.raw_buf.first() == Some(&b'\n') {
                        self.raw_buf.drain(..1);
                    }
                    self.flush_utf8();

                    // 行尾 `\` + Enter 续行换行（不发送给模型）。
                    if !ui.busy.load(Ordering::SeqCst)
                        && self.cursor == self.line_chars.len()
                        && self.line_chars.last() == Some(&'\\')
                    {
                        self.line_chars.pop();
                        self.cursor = self.line_chars.len();
                        if self.is_single_line() {
                            self.redraw_composer(ui);
                        } else {
                            ui.write_stdout("\x08 \x08");
                        }
                        self.insert_newline(ui);
                        continue;
                    }

                    if !ui.busy.load(Ordering::SeqCst) {
                        let matches = self.active_slash_matches(ui);
                        if let Some(item) = matches.get(self.slash_selected) {
                            let cur = self.line_text();
                            let exact_cmd = item.insert.trim();
                            if !cur.eq_ignore_ascii_case(exact_cmd) {
                                self.line_chars = exact_cmd.chars().collect();
                                self.cursor = self.line_chars.len();
                            }
                        }
                    }

                    let text: String = self.line_chars.drain(..).collect();
                    self.cursor = 0;
                    self.history_idx = None;
                    self.draft.clear();
                    self.slash_selected = 0;
                    self.slash_dismissed = false;

                    if !ui.busy.load(Ordering::SeqCst) {
                        let trimmed = text.trim();
                        if let Some(shell_cmd) = trimmed.strip_prefix('!') {
                            let shell_cmd = shell_cmd.trim();
                            if shell_cmd.is_empty() {
                                self.redraw_composer(ui);
                            } else {
                                self.push_history(&text);
                                if text.contains('\n') {
                                    ui.write_stdout("\n");
                                } else {
                                    ui.write_stdout(&format!(
                                        "\r\x1b[J\x1b[1;33m!\x1b[0m {shell_cmd}\n"
                                    ));
                                }
                                let mut exit_code = 0i32;
                                guard.with_cooked(|| {
                                    match std::process::Command::new("sh")
                                        .args(["-c", shell_cmd])
                                        .current_dir(&ctx.cwd)
                                        .status()
                                    {
                                        Ok(st) => {
                                            use std::os::unix::process::ExitStatusExt;
                                            exit_code = st
                                                .code()
                                                .or_else(|| st.signal().map(|s| 128 + s))
                                                .unwrap_or(1);
                                        }
                                        Err(err) => {
                                            eprintln!("!cmd error: {err}");
                                            exit_code = 127;
                                        }
                                    }
                                });
                                if exit_code != 0 {
                                    ui.print_line(&tr_fmt!(
                                        "\x1b[31m[退出码 {exit_code}]\x1b[0m",
                                        "\x1b[31m[exit {exit_code}]\x1b[0m"
                                    ));
                                }
                                ui.emit_prompt();
                            }
                            continue;
                        }
                        match handle_slash_command(&text, ui, bridge, ctx, config_opts) {
                            SlashOutcome::Exit => return true,
                            SlashOutcome::Handled => self.push_history(&text),
                            SlashOutcome::OpenPicker(picker) => {
                                self.push_history(&text);
                                picker.redraw(ui);
                                self.picker = Some(picker);
                            }
                            SlashOutcome::Prefill(prefill) => {
                                self.push_history(&text);
                                self.prefill_composer(ui, &prefill);
                            }
                            SlashOutcome::NotHandled => {
                                if !trimmed.is_empty() {
                                    self.push_history(&text);
                                    if text.contains('\n') {
                                        ui.write_stdout("\n");
                                    } else {
                                        ui.write_stdout(&format!(
                                            "\r\x1b[J\x1b[1;36m❯\x1b[0m {text}\n"
                                        ));
                                    }
                                    ui.submit(&text);
                                } else {
                                    self.redraw_composer(ui);
                                }
                            }
                        }
                    } else if !text.trim().is_empty() {
                        self.push_history(&text);
                        ui.enqueue_followup(&text);
                    }
                }
                0x7F | 0x08 => {
                    self.raw_buf.drain(..1);
                    self.utf8_pending.clear();
                    if self.cursor > 0 {
                        let busy = ui.busy.load(Ordering::SeqCst);
                        let ch = self.line_chars[self.cursor - 1];
                        if ch != '\n' || busy {
                            self.cursor -= 1;
                            self.line_chars.remove(self.cursor);
                            self.slash_dismissed = false;
                            if busy {
                                self.sync_busy_draft(ui);
                            } else if !self.is_single_line() {
                                let w = char_display_width(ch);
                                let mut erase = String::with_capacity(w * 3);
                                for _ in 0..w {
                                    erase.push_str("\x08 \x08");
                                }
                                ui.write_stdout(&erase);
                            } else {
                                self.redraw_composer(ui);
                            }
                        }
                    }
                }
                0x15 => {
                    self.raw_buf.drain(..1);
                    self.utf8_pending.clear();
                    if ui.busy.load(Ordering::SeqCst) {
                        self.clear_line_state();
                        ui.set_busy_draft("");
                    } else if self.is_single_line() {
                        self.line_chars.drain(..self.cursor);
                        self.cursor = 0;
                        self.slash_dismissed = false;
                        self.redraw_composer(ui);
                    } else {
                        self.clear_line_state();
                        ui.write_stdout("\n");
                        ui.emit_prompt();
                    }
                }
                0x00..=0x1F => {
                    self.raw_buf.drain(..1);
                }
                _ => {
                    let mut i = 0;
                    while i < self.raw_buf.len()
                        && self.raw_buf[i] >= 0x20
                        && self.raw_buf[i] != 0x7F
                    {
                        i += 1;
                    }
                    self.utf8_pending.extend_from_slice(&self.raw_buf[..i]);
                    self.raw_buf.drain(..i);
                    let mut decoded = String::new();
                    decode_utf8_incremental(&mut self.utf8_pending, &mut decoded);
                    if !decoded.is_empty() {
                        self.insert_chars(&decoded);
                        if ui.busy.load(Ordering::SeqCst) {
                            self.sync_busy_draft(ui);
                        } else if !self.is_single_line() {
                            ui.write_stdout(&decoded);
                        } else {
                            self.redraw_composer(ui);
                        }
                    }
                }
            }
        }
        false
    }
}

#[cfg(unix)]
fn is_ignored_dir(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules" | ".DS_Store")
}

#[cfg(unix)]
fn collect_path_matches(cwd: &std::path::Path, prefix: &str) -> Vec<String> {
    let (dir_part, name_part) = match prefix.rfind('/') {
        Some(idx) => (&prefix[..=idx], &prefix[idx + 1..]),
        None => ("", prefix),
    };
    let show_hidden = name_part.starts_with('.');
    let search_dir = if dir_part.is_empty() {
        cwd.to_path_buf()
    } else {
        cwd.join(dir_part)
    };
    let mut matches = Vec::new();
    let Ok(entries) = std::fs::read_dir(&search_dir) else {
        return matches;
    };
    for entry in entries.flatten().take(256) {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if is_ignored_dir(name_str) || (!show_hidden && name_str.starts_with('.')) {
            continue;
        }
        if name_str.starts_with(name_part) {
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            let mut rel = String::with_capacity(dir_part.len() + name_str.len() + 1);
            rel.push_str(dir_part);
            rel.push_str(name_str);
            if is_dir {
                rel.push('/');
            }
            matches.push(rel);
        }
    }
    matches.sort();
    matches
}

#[cfg(unix)]
fn longest_common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut end = first.len();
    for s in &items[1..] {
        end = first
            .char_indices()
            .zip(s.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map(|((i, c), _)| i + c.len_utf8())
            .unwrap_or(0)
            .min(end);
        if end == 0 {
            break;
        }
    }
    first[..end].to_owned()
}

#[cfg(unix)]
pub(super) fn run_tty_loop(
    ui: &Arc<TerminalUI>,
    bridge: &Arc<AcpBridge>,
    ctx: &SessionContext,
    config_opts: &mut Vec<Json>,
) {
    let fd = libc::STDIN_FILENO;
    let Ok(guard) = RawTermGuard::enter(fd) else {
        run_pipe_loop(ui);
        return;
    };
    ui.write_stdout("\x1b[?2004h");

    let mut editor = TtyEditor::new();
    while !ui.stop.load(Ordering::SeqCst) {
        let has_esc_pending =
            !editor.raw_buf.is_empty() && !editor.in_paste && editor.raw_buf[0] == 0x1B;
        // SAFETY: `fd_set` 为 C POD 位图结构体，零初始化后通过 `FD_ZERO`/`FD_SET` 设置。
        let mut rfds: libc::fd_set = unsafe { std::mem::zeroed() };
        // SAFETY: `fd` 与 `ui.wake_r` 均为有效非负文件描述符。
        unsafe {
            libc::FD_ZERO(&raw mut rfds);
            libc::FD_SET(fd, &raw mut rfds);
            libc::FD_SET(ui.wake_r, &raw mut rfds);
        }
        let max_fd = fd.max(ui.wake_r) + 1;
        let mut tv = libc::timeval {
            tv_sec: 0,
            tv_usec: 30_000,
        };
        let tv_ptr = if has_esc_pending {
            &raw mut tv
        } else {
            std::ptr::null_mut()
        };
        // SAFETY: `rfds` 与可选 `tv_ptr` 均指向当前栈帧有效内存，仅监控两个有效读端 fd。
        let ready = unsafe {
            libc::select(
                max_fd,
                &raw mut rfds,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                tv_ptr,
            )
        };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        // SAFETY: `ui.wake_r` 为有效 fd，`rfds` 已由 `select` 填充。
        let wake_ready = unsafe { libc::FD_ISSET(ui.wake_r, &raw const rfds) };
        if wake_ready {
            ui.drain_wake();
            if signal_stop_requested() {
                ui.stop.store(true, Ordering::SeqCst);
            }
            if ui.stop.load(Ordering::SeqCst) {
                break;
            }
            if editor.busy_draft_pending
                && !ui.busy.load(Ordering::SeqCst)
                && !ui.has_pending_permission()
                && editor.picker.is_none()
            {
                editor.busy_draft_pending = false;
                if !editor.line_chars.is_empty() {
                    if editor.is_single_line() {
                        editor.redraw_composer(ui);
                    } else {
                        let display = editor.line_text().replace('\n', "\n  ");
                        ui.write_stdout(&format!("\r\x1b[J\x1b[1;36m❯\x1b[0m {display}"));
                    }
                }
            }
        }
        // SAFETY: `fd` 为有效标准输入描述符，`rfds` 已由 `select` 填充。
        let stdin_ready = unsafe { libc::FD_ISSET(fd, &raw const rfds) };
        if stdin_ready {
            let mut chunk = [0u8; 4096];
            // SAFETY: `chunk` 为 4096 字节有效可写栈缓冲区，长度与之匹配。
            let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
            if n <= 0 {
                break;
            }
            editor.raw_buf.extend_from_slice(&chunk[..n as usize]);
        } else if editor.raw_buf.is_empty() {
            continue;
        }

        if editor.process_pending(stdin_ready, &guard, ui, bridge, ctx, config_opts) {
            return;
        }
    }
}

pub(super) fn run_pipe_loop(ui: &Arc<TerminalUI>) {
    // 非交互 stdio 流模式同样需要响应 SIGTERM/SIGHUP：旧实现阻塞在 stdin.lines()，
    // 信号处理只置位标志、主循环却读不到下一行，导致进程和 ACP 子进程长期悬挂。
    #[cfg(unix)]
    {

        let mut buffer = Vec::new();
        loop {
            let mut fds = [
                libc::pollfd {
                    fd: libc::STDIN_FILENO,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: ui.wake_r,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: `fds` 为有效连续 pollfd 栈数组，长度与 nfds 一致。
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            if ready < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if fds[1].revents != 0 {
                ui.drain_wake();
                if signal_stop_requested() {
                    ui.stop.store(true, Ordering::SeqCst);
                }
                if ui.stop.load(Ordering::SeqCst) {
                    break;
                }
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
                continue;
            }
            let mut chunk = [0u8; 4096];
            // SAFETY: `chunk` 为有效可写栈缓冲区，长度与 read 的长度参数一致。
            let n = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
            if n <= 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..n as usize]);
            while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
                let end = if pos > 0 && buffer[pos - 1] == b'\r' { pos - 1 } else { pos };
                let line = &buffer[..end];
                if let Ok(text) = std::str::from_utf8(line)
                    && !text.trim().is_empty()
                {
                    ui.submit(text);
                }
                buffer.drain(..=pos);
                if ui.stop.load(Ordering::SeqCst) {
                    break;
                }
            }
            if ui.stop.load(Ordering::SeqCst) {
                break;
            }
        }
        // EOF 时最后一行可能没有换行；与 `BufRead::lines()` 保持一致。
        if !ui.stop.load(Ordering::SeqCst) {
            let end = buffer
                .iter()
                .rposition(|&b| b != b'\r' && b != b'\n')
                .map_or(0, |i| i + 1);
            let last = &buffer[..end];
            if let Ok(text) = std::str::from_utf8(last)
                && !text.trim().is_empty()
            {
                ui.submit(text);
            }
        }
        ui.queue.push(None);
    }
    #[cfg(not(unix))]
    {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            if ui.stop.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(text) = line
                && !text.trim().is_empty()
            {
                ui.submit(&text);
            }
        }
        ui.queue.push(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consume_csi_handles_complete_incomplete_and_ss3() {
        assert_eq!(consume_csi(b"\x1b[A", 0), Some(3));
        assert_eq!(consume_csi(b"\x1b[1;5C", 0), Some(6));
        assert_eq!(consume_csi(b"\x1b[1;5", 0), None);
        assert_eq!(consume_csi(b"\x1bOP", 0), Some(3));
        assert_eq!(consume_csi(b"\x1bO", 0), None);
        assert_eq!(consume_csi(b"\x1bx", 0), Some(2));
    }

    #[cfg(unix)]
    #[test]
    fn classify_esc_seq_recognizes_arrows_home_end_delete_and_word_jumps() {
        assert_eq!(classify_esc_seq(b"\x1b[D"), EscKey::Left);
        assert_eq!(classify_esc_seq(b"\x1bOC"), EscKey::Right);
        assert_eq!(classify_esc_seq(b"\x1b[A"), EscKey::Up);
        assert_eq!(classify_esc_seq(b"\x1b[B"), EscKey::Down);
        assert_eq!(classify_esc_seq(b"\x1b[H"), EscKey::Home);
        assert_eq!(classify_esc_seq(b"\x1b[F"), EscKey::End);
        assert_eq!(classify_esc_seq(b"\x1b[3~"), EscKey::Delete);
        assert_eq!(classify_esc_seq(b"\x1b[1;3D"), EscKey::WordLeft);
        assert_eq!(classify_esc_seq(b"\x1bf"), EscKey::WordRight);
        assert_eq!(classify_esc_seq(b"\x1b\r"), EscKey::Newline);
        assert_eq!(classify_esc_seq(b"\x1b[13;2u"), EscKey::Newline);
        assert_eq!(classify_esc_seq(b"\x1b[27;2;13~"), EscKey::Newline);
    }

    #[cfg(unix)]
    #[test]
    fn at_path_completion_matches_files_dirs_and_skips_ignored() {
        let dir = std::env::temp_dir().join(format!("acp-tty-at-complete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).expect("mkdir src");
        std::fs::create_dir_all(dir.join("target")).expect("mkdir target");
        std::fs::create_dir_all(dir.join(".git")).expect("mkdir .git");
        std::fs::write(dir.join("src/main.rs"), b"").expect("write main");
        std::fs::write(dir.join("src/mod.rs"), b"").expect("write mod");

        let root_matches = collect_path_matches(&dir, "");
        assert_eq!(root_matches, vec!["src/"]);
        let src_matches = collect_path_matches(&dir, "src/m");
        assert_eq!(src_matches, vec!["src/main.rs", "src/mod.rs"]);
        assert_eq!(longest_common_prefix(&src_matches), "src/m");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn tty_editor_supports_mid_line_insert_word_jump_and_history_draft() {
        let mut ed = TtyEditor::new();
        ed.insert_chars("hello world");
        assert_eq!(ed.cursor, 11);
        ed.cursor = ed.word_left_pos();
        assert_eq!(ed.cursor, 6);
        ed.insert_chars("rust ");
        let text: String = ed.line_chars.iter().collect();
        assert_eq!(text, "hello rust world");
        assert_eq!(ed.cursor, 11);

        ed.push_history("first cmd");
        ed.push_history("first cmd");
        ed.push_history("second cmd");
        assert_eq!(ed.history, vec!["first cmd", "second cmd"]);
    }

    #[test]
    fn char_display_width_handles_ascii_and_cjk() {
        assert_eq!(char_display_width('a'), 1);
        assert_eq!(char_display_width('❯'), 1);
        assert_eq!(char_display_width('中'), 2);
    }

    #[cfg(unix)]
    #[test]
    fn signal_handlers_trap_external_sigint_and_wake_the_loop() {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` 是有效的两元素栈数组，`pipe` 写入两个有效 fd。
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        install_signal_handlers(fds[1]);
        // SAFETY: `raise` 向当前线程发送 SIGINT，由刚安装的处理器接管。
        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
        assert!(signal_stop_requested());
        let mut buf = [0u8; 1];
        // SAFETY: `fds[0]` 是有效管道读端，`buf` 为有效单字节缓冲。
        let n = unsafe { libc::read(fds[0], buf.as_mut_ptr().cast(), buf.len()) };
        assert_eq!(n, 1);
        assert_eq!(buf[0], b's');
        clear_signal_wake_fd();
        SIGNAL_STOP.store(false, Ordering::SeqCst);
        // SAFETY: 恢复测试进程默认信号处置并关闭管道 fd。
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
    }
}
