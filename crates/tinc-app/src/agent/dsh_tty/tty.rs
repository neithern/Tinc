//! `tinc dsh-tty` 原始终端模式（termios）、Unix 信号处理、CSI/UTF-8 增量解码与输入事件循环。

#![allow(unsafe_code)]

use std::io::{self, BufRead};
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicI32};

#[cfg(unix)]
use super::acp::AcpBridge;
use super::ui::TerminalUI;

#[cfg(unix)]
const PASTE_START: &[u8] = b"\x1b[200~";
#[cfg(unix)]
const PASTE_END: &[u8] = b"\x1b[201~";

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

/// 判断输入行是否为本地退出命令（`quit` / `exit` / `/quit` / `/exit`，忽略首尾空白与大小写）。
fn is_local_exit_command(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.eq_ignore_ascii_case("quit")
        || trimmed.eq_ignore_ascii_case("exit")
        || trimmed.eq_ignore_ascii_case("/quit")
        || trimmed.eq_ignore_ascii_case("/exit")
}

pub(super) fn char_display_width(ch: char) -> usize {
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    winc_pty::width::cells(s).map(|(_, w)| w).sum::<usize>().max(1)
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
        let _ = stdout.write_all(b"\x1b[?2004l");
        let _ = stdout.flush();
        // SAFETY: 恢复进入原始模式前由 `tcgetattr` 保存的合法 `termios`。
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSADRAIN, &raw const self.old);
        }
    }
}

#[cfg(unix)]
struct TtyEditor {
    raw_buf: Vec<u8>,
    in_paste: bool,
    paste_buf: Vec<u8>,
    line_chars: Vec<char>,
    utf8_pending: Vec<u8>,
}

#[cfg(unix)]
impl TtyEditor {
    fn new() -> Self {
        Self {
            raw_buf: Vec::new(),
            in_paste: false,
            paste_buf: Vec::new(),
            line_chars: Vec::new(),
            utf8_pending: Vec::new(),
        }
    }

    fn flush_utf8(&mut self) {
        if !self.utf8_pending.is_empty() {
            let tail = String::from_utf8_lossy(&self.utf8_pending);
            self.line_chars.extend(tail.chars());
            self.utf8_pending.clear();
        }
    }

    /// 处理已读取的字节流；返回 `true` 表示用户触发 EOF 退出循环。
    fn process_pending(
        &mut self,
        stdin_ready: bool,
        ui: &Arc<TerminalUI>,
        bridge: &Arc<AcpBridge>,
        session_id: &str,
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
                    self.line_chars.extend(text.chars());
                    let safe = text.replace('\x1b', "^[").replace('\n', "\n  ");
                    ui.write_stdout(&safe);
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
                        self.raw_buf.drain(..end_idx);
                        continue;
                    }
                    None if !stdin_ready => {
                        self.raw_buf.drain(..1);
                        continue;
                    }
                    None => break,
                }
            }

            let b = self.raw_buf[0];
            match b {
                0x03 => {
                    self.raw_buf.drain(..1);
                    self.line_chars.clear();
                    self.utf8_pending.clear();
                    if ui.has_pending_permission() {
                        ui.write_stdout("^C\n");
                        ui.cancel_pending_permission();
                    } else if ui.busy.load(Ordering::SeqCst) {
                        ui.write_stdout("^C\n");
                        let _ = bridge.notify("session/cancel", |w| {
                            w.field_str("sessionId", session_id);
                        });
                    } else {
                        ui.write_stdout("^C\n");
                        ui.emit_prompt();
                    }
                }
                0x04 => {
                    self.raw_buf.drain(..1);
                    if self.line_chars.is_empty()
                        && !ui.busy.load(Ordering::SeqCst)
                        && !ui.has_pending_permission()
                    {
                        ui.write_stdout("\n");
                        return true;
                    }
                }
                0x0D | 0x0A => {
                    self.raw_buf.drain(..1);
                    if b == 0x0D && self.raw_buf.first() == Some(&b'\n') {
                        self.raw_buf.drain(..1);
                    }
                    self.flush_utf8();
                    let text: String = self.line_chars.drain(..).collect();
                    if ui.has_pending_permission() {
                        ui.write_stdout("\n");
                        ui.resolve_permission_input(&text);
                    } else if !ui.busy.load(Ordering::SeqCst) && is_local_exit_command(&text) {
                        ui.write_stdout("\n");
                        return true;
                    } else if !text.trim().is_empty() {
                        ui.write_stdout("\n");
                        ui.submit(&text);
                    } else if !ui.busy.load(Ordering::SeqCst) {
                        ui.write_stdout("\n");
                        ui.emit_prompt();
                    } else {
                        ui.write_stdout("\n");
                    }
                }
                0x7F | 0x08 => {
                    self.raw_buf.drain(..1);
                    self.utf8_pending.clear();
                    if let Some(ch) = self.line_chars.pop()
                        && ch != '\n'
                    {
                        let w = char_display_width(ch);
                        let mut erase = String::with_capacity(w * 3);
                        for _ in 0..w {
                            erase.push_str("\x08 \x08");
                        }
                        ui.write_stdout(&erase);
                    }
                }
                0x15 => {
                    self.raw_buf.drain(..1);
                    self.utf8_pending.clear();
                    if ui.has_pending_permission() {
                        let cols: usize = self
                            .line_chars
                            .drain(..)
                            .filter(|&ch| ch != '\n')
                            .map(char_display_width)
                            .sum();
                        if cols > 0 {
                            let mut erase = String::with_capacity(cols * 3);
                            for _ in 0..cols {
                                erase.push_str("\x08 \x08");
                            }
                            ui.write_stdout(&erase);
                        }
                    } else {
                        self.line_chars.clear();
                        ui.write_stdout("\r\x1b[K> ");
                    }
                }
                0x09 => {
                    self.raw_buf.drain(..1);
                    self.line_chars.push(' ');
                    ui.write_stdout(" ");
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
                        self.line_chars.extend(decoded.chars());
                        ui.write_stdout(&decoded);
                    }
                }
            }
        }
        false
    }
}

#[cfg(unix)]
pub(super) fn run_tty_loop(ui: &Arc<TerminalUI>, bridge: &Arc<AcpBridge>, session_id: &str) {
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

        if editor.process_pending(stdin_ready, ui, bridge, session_id) {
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
        if let Ok(text) = line {
            if is_local_exit_command(&text) {
                break;
            }
            if !text.trim().is_empty() {
                ui.submit(&text);
            }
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

    #[test]
    fn char_display_width_handles_ascii_and_cjk() {
        assert_eq!(char_display_width('a'), 1);
        assert_eq!(char_display_width('中'), 2);
    }

    #[test]
    fn local_exit_command_matches_exact_quit_and_exit_variants() {
        assert!(is_local_exit_command("quit"));
        assert!(is_local_exit_command("  EXIT "));
        assert!(is_local_exit_command("/quit"));
        assert!(is_local_exit_command("/Exit"));
        assert!(!is_local_exit_command(""));
        assert!(!is_local_exit_command("quit now"));
        assert!(!is_local_exit_command("please exit"));
    }
}
