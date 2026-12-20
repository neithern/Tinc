//! `tinc dsh-tty` 原始终端模式（termios）、Unix 信号处理、CSI/UTF-8 增量解码与极简底部输入循环。

#![allow(unsafe_code)]

use std::io::{self, BufRead};
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicI32};

#[cfg(unix)]
use winc_config::Json;

#[cfg(unix)]
use super::acp::AcpBridge;
#[cfg(unix)]
use super::osc::{hairline_rule, terminal_cols, truncate_display_width};
#[cfg(unix)]
use super::slash::{
    ActivePicker, SlashItem, SlashOutcome, filter_slash_commands, handle_slash_command,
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
pub(super) fn install_signal_handlers(wake_fd: libc::c_int, trap_sigint: bool) {
    SIGNAL_STOP.store(false, Ordering::SeqCst);
    SIGNAL_WAKE_FD.store(wake_fd, Ordering::SeqCst);
    // SAFETY: `on_term_signal` 仅执行原子写与 async-signal-safe 的 `libc::write`。
    unsafe {
        libc::signal(libc::SIGTERM, on_term_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_term_signal as *const () as libc::sighandler_t);
        if trap_sigint {
            libc::signal(libc::SIGINT, on_term_signal as *const () as libc::sighandler_t);
        }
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
}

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
        Ok(Self { fd, old })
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
    picker: Option<ActivePicker>,
}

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
    }

    fn is_single_line(&self) -> bool {
        !self.line_chars.contains(&'\n')
    }

    fn line_text(&self) -> String {
        self.line_chars.iter().collect()
    }

    fn active_slash_matches(&self) -> Vec<&'static SlashItem> {
        if self.slash_dismissed || !self.is_single_line() {
            return Vec::new();
        }
        if self.line_chars.first() != Some(&'/') {
            return Vec::new();
        }
        filter_slash_commands(&self.line_text())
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
            let ph = truncate_display_width(TerminalUI::INPUT_PLACEHOLDER, cols.saturating_sub(3));
            let _ = write!(out, "\x1b[2m{ph}\x1b[0m");
        } else {
            for &ch in &self.line_chars {
                out.push(ch);
            }
        }

        // 仅在输入行未自动折行时绘制下方细分隔线、可选浮层与微状态栏，并按列宽截断每一行避免折行错位。
        if 2 + line_cols < cols {
            let matches = self.active_slash_matches();
            let mut down_lines = 1usize;
            let row_budget = cols.saturating_sub(1);
            let _ = write!(out, "\n{}", hairline_rule(cols, true));
            if !matches.is_empty() {
                if self.slash_selected >= matches.len() {
                    self.slash_selected = 0;
                }
                for (idx, item) in matches.iter().enumerate() {
                    down_lines += 1;
                    let cmd_col = format!("{:<18}", item.cmd);
                    let desc_fit = truncate_display_width(item.desc, row_budget.saturating_sub(23));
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
                    "● Commands",
                    10,
                    " · ↑↓ 选择 · Tab/Enter 确认 · Esc 关闭",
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
                if let Some(picker) = self.picker.take() {
                    picker.confirm(ui, bridge, session_id, config_opts);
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
                ui.write_stdout("\x1b[32m✓ allowed\x1b[0m\n");
                ui.resolve_permission_input("y");
            }
            b'n' | b'N' | 0x0D | 0x0A => {
                if b == 0x0D && self.raw_buf.first() == Some(&b'\n') {
                    self.raw_buf.drain(..1);
                }
                self.clear_line_state();
                ui.write_stdout("\x1b[31m✗ rejected\x1b[0m\n");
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
        if self.cursor == 0 || !self.is_single_line() {
            return;
        }
        let target = self.word_left_pos();
        self.line_chars.drain(target..self.cursor);
        self.cursor = target;
        self.slash_dismissed = false;
        self.redraw_composer(ui);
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
        let matches = self.active_slash_matches();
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
        let matches = self.active_slash_matches();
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
        ui: &Arc<TerminalUI>,
        bridge: &Arc<AcpBridge>,
        session_id: &str,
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
                    let busy_or_perm =
                        ui.has_pending_permission() || ui.busy.load(Ordering::SeqCst);
                    if text.contains('\n') || busy_or_perm {
                        let safe = text.replace('\x1b', "^[").replace('\n', "\n  ");
                        if busy_or_perm {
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
                                ui.write_stdout("\x1b[31m✗ rejected\x1b[0m\n");
                                ui.resolve_permission_input("n");
                            } else if !ui.busy.load(Ordering::SeqCst)
                                && !self.active_slash_matches().is_empty()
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
                self.handle_picker_byte(b, ui, bridge, session_id, config_opts);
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
                    self.clear_line_state();
                    if ui.busy.load(Ordering::SeqCst) {
                        ui.write_stdout("^C\n");
                        let _ = bridge.notify("session/cancel", |w| {
                            w.field_str("sessionId", session_id);
                        });
                    } else {
                        ui.write_stdout("\r\x1b[J\x1b[1;36m❯\x1b[0m ^C\n");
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
                    if !ui.busy.load(Ordering::SeqCst) {
                        self.delete_prev_word(ui);
                    }
                }
                0x09 => {
                    self.raw_buf.drain(..1);
                    if !ui.busy.load(Ordering::SeqCst) {
                        let matches = self.active_slash_matches();
                        if let Some(item) = matches.get(self.slash_selected).copied() {
                            self.line_chars = item.insert.chars().collect();
                            self.cursor = self.line_chars.len();
                            self.slash_dismissed = true;
                            self.redraw_composer(ui);
                            continue;
                        }
                    }
                    self.insert_chars(" ");
                    if ui.busy.load(Ordering::SeqCst) || !self.is_single_line() {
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

                    if !ui.busy.load(Ordering::SeqCst) {
                        let matches = self.active_slash_matches();
                        if let Some(item) = matches.get(self.slash_selected).copied() {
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
                        match handle_slash_command(&text, ui, bridge, session_id, config_opts) {
                            SlashOutcome::Exit => return true,
                            SlashOutcome::Handled => self.push_history(&text),
                            SlashOutcome::OpenPicker(picker) => {
                                self.push_history(&text);
                                picker.redraw(ui);
                                self.picker = Some(picker);
                            }
                            SlashOutcome::NotHandled => {
                                if !text.trim().is_empty() {
                                    self.push_history(&text);
                                    ui.write_stdout(&format!(
                                        "\r\x1b[J\x1b[1;36m❯\x1b[0m {text}\n"
                                    ));
                                    ui.submit(&text);
                                } else {
                                    self.redraw_composer(ui);
                                }
                            }
                        }
                    } else if !text.trim().is_empty() {
                        self.push_history(&text);
                        ui.write_stdout("\n");
                        ui.submit(&text);
                    } else {
                        ui.write_stdout("\n");
                    }
                }
                0x7F | 0x08 => {
                    self.raw_buf.drain(..1);
                    self.utf8_pending.clear();
                    if !ui.busy.load(Ordering::SeqCst) && self.cursor > 0 {
                        let ch = self.line_chars[self.cursor - 1];
                        if ch != '\n' {
                            self.cursor -= 1;
                            self.line_chars.remove(self.cursor);
                            self.slash_dismissed = false;
                            if !self.is_single_line() {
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
                    if !ui.busy.load(Ordering::SeqCst) && self.is_single_line() {
                        self.line_chars.drain(..self.cursor);
                        self.cursor = 0;
                        self.slash_dismissed = false;
                        self.redraw_composer(ui);
                    } else if !ui.busy.load(Ordering::SeqCst) {
                        self.clear_line_state();
                        self.redraw_composer(ui);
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
                    if !decoded.is_empty() && !ui.busy.load(Ordering::SeqCst) {
                        self.insert_chars(&decoded);
                        if !self.is_single_line() {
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
pub(super) fn run_tty_loop(
    ui: &Arc<TerminalUI>,
    bridge: &Arc<AcpBridge>,
    session_id: &str,
    config_opts: &mut Vec<Json>,
) {
    let fd = libc::STDIN_FILENO;
    let Ok(_guard) = RawTermGuard::enter(fd) else {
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

        if editor.process_pending(stdin_ready, ui, bridge, session_id, config_opts) {
            return;
        }
    }
}

pub(super) fn run_pipe_loop(ui: &Arc<TerminalUI>) {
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
}
