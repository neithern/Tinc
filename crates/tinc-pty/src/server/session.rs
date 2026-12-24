//! 单个受管 PTY 会话状态（终端状态机、非阻塞 I/O、崩溃录制、Markdown 过滤与全屏快照）。

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use winc_pty::Terminal;
use winc_pty::protocol::{Block, Cursor, Frame, ProgramStatus, Size, StatusState};

use super::spawn::process_short_name;

pub(super) const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub(super) const HANGUP_GRACE: Duration = Duration::from_millis(500);

pub(super) struct Session {
    pub(super) session_id: String,
    pub(super) term: Terminal,
    pub(super) master: Option<OwnedFd>,
    pub(super) child_pid: Option<libc::pid_t>,
    pub(super) attached: Option<(u64, u16)>,
    pub(super) credit: bool,
    pub(super) eof: bool,
    pub(super) input: VecDeque<u8>,
    /// 当前粘贴批的接纳决定与尚未到达的预留额度；发送端用 `rest` 表示本批还有多少字节未到。
    pub(super) pasting: Option<PasteBatch>,
    pub(super) title: String,
    pub(super) cwd: String,
    pub(super) last_status: Option<ProgramStatus>,
    pub(super) last_blocks: Vec<Block>,
    pub(super) last_history: (u64, u64),
    pub(super) last_cleared: u64,
    pub(super) cols: u16,
    pub(super) rows: u16,
    pub(super) closing: Option<Instant>,
    pub(super) exited_code: Option<i32>,
    pub(super) record_path: Option<PathBuf>,
    pub(super) record_save: bool,
    pub(super) record_buf: VecDeque<u8>,
    pub(super) last_process: Option<(libc::pid_t, String)>,
    pub(super) md_filter: crate::md_filter::MdFilter,
}

fn append_record_buf(record_buf: &mut VecDeque<u8>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if bytes.len() >= MAX_RECORD_BYTES {
        record_buf.clear();
        record_buf.extend(&bytes[bytes.len() - MAX_RECORD_BYTES..]);
        return;
    }
    let overflow = (record_buf.len() + bytes.len()).saturating_sub(MAX_RECORD_BYTES);
    if overflow > 0 {
        record_buf.drain(..overflow);
    }
    record_buf.extend(bytes);
}

/// 整批输入一起收下或一起拒绝；`rest` 是同一批后面还剩的字节数。
///
/// 只丢弃中间几段会让粘贴出现缺口，缺少结尾的 bracketed-paste 也没有办法收尾。
///
/// 首批按 `pending + len + rest <= MAX_PENDING_INPUT` 预留容量；后续分块只消耗预留额度，
/// 不再信任客户端新给的 `rest`（超出预留的块会被拒绝），因此恶意/错误的 `rest` 无法绕过上限。
/// 整批结束后恢复 `None`；所有权变化/连接断开/会话终止时由调用方显式重置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PasteBatch {
    pub(super) admitted: bool,
    pub(super) remaining: u64,
}

pub(super) fn admit(
    pasting: &mut Option<PasteBatch>,
    pending: usize,
    len: usize,
    rest: u64,
) -> bool {
    let (keep, remaining) = match *pasting {
        Some(batch) => (
            batch.admitted
                && len as u64 <= batch.remaining
                && (pending as u64).saturating_add(len as u64) <= super::MAX_PENDING_INPUT as u64,
            batch.remaining.saturating_sub(len as u64),
        ),
        None => (
            (pending as u64)
                .saturating_add(len as u64)
                .saturating_add(rest)
                <= super::MAX_PENDING_INPUT as u64,
            rest,
        ),
    };
    *pasting = (rest > 0).then_some(PasteBatch {
        admitted: keep,
        remaining,
    });
    keep
}

impl Session {
    /// 使用当前队列长度调用 [`admit`] 的便捷入口。
    pub(super) fn admit_input(&mut self, len: usize, rest: u64) -> bool {
        admit(&mut self.pasting, self.input.len(), len, rest)
    }

    /// 已接纳且尚未到达的整批输入预留额度，用于在追加终端自动回复时不挤占粘贴容量。
    pub(super) fn paste_reserved(&self) -> usize {
        match self.pasting {
            Some(batch) if batch.admitted => usize::try_from(batch.remaining).unwrap_or(usize::MAX),
            _ => 0,
        }
    }

    pub(super) fn write_input_nonblocking(&mut self) {
        let Some(master) = &self.master else {
            self.input.clear();
            return;
        };
        while !self.input.is_empty() {
            let (front, _) = self.input.as_slices();
            if front.is_empty() {
                break;
            }
            // SAFETY: `master` 持有有效非阻塞 PTY 主端描述符，`front` 为有效可读切片。
            let n = unsafe { libc::write(master.as_raw_fd(), front.as_ptr().cast(), front.len()) };
            if n > 0 {
                self.input.drain(..n as usize);
            } else if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                self.input.clear();
                break;
            } else {
                break;
            }
        }
    }

    pub(super) fn read_output_budget(&mut self, buf: &mut [u8], budget: usize) {
        let Some(fd) = self.master.as_ref().map(AsRawFd::as_raw_fd) else {
            self.eof = true;
            return;
        };
        let mut remaining = budget;
        while remaining > 0 {
            let want = remaining.min(buf.len());
            // SAFETY: `fd` 为本会话持有的有效非阻塞 PTY 主端描述符，`buf[..want]` 为有效可写切片。
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), want) };
            if n > 0 {
                let n = n as usize;
                self.with_md_filter(|filter, sink| filter.feed(&buf[..n], sink));
                remaining = remaining.saturating_sub(n);
            } else if n == 0 {
                self.eof = true;
                break;
            } else {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                // macOS/Linux 上从端关闭时 read 可能返回 EIO，视为 EOF。
                self.eof = true;
                break;
            }
        }
    }

    pub(super) fn resize(&mut self, size: Size) {
        // 协议尺寸来自客户端 u16，直接交给 Terminal 会按 rows×cols 分配；钳制到安全范围。
        let size = Size {
            cols: size.cols.clamp(1, super::MAX_TERMINAL_COLS),
            rows: size.rows.clamp(1, super::MAX_TERMINAL_ROWS),
            width: size.width,
            height: size.height,
        };
        self.cols = size.cols;
        self.rows = size.rows;
        self.term.resize(size);
        self.set_pty_size(size);
    }

    fn set_pty_size(&self, size: Size) {
        let Some(master) = &self.master else {
            return;
        };
        let ws = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.width,
            ws_ypixel: size.height,
        };
        // SAFETY: `master` 为有效 PTY 主端 fd，`&ws` 为有效 `winsize` 栈结构体。
        unsafe {
            let _ = libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &ws);
        }
    }

    pub(super) fn foreground_process(&self) -> Option<(libc::pid_t, String)> {
        let master = self.master.as_ref()?;
        // SAFETY: `tcgetpgrp` 只查询，`master` 为有效 PTY 主端描述符。
        let pgid = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
        if pgid <= 0 {
            return None;
        }
        process_short_name(pgid).map(|name| (pgid, name))
    }

    /// 判定会话当前是否正在运行活跃任务（与 GUI 侧 `TermTab::busy` / Agent 状态对齐）：
    /// 已退出、正在关闭或停留在空闲登录 Shell 提示符时返回 `false`。
    pub(super) fn is_busy(&self) -> bool {
        const SHELLS: &[&str] = &[
            "zsh", "bash", "fish", "sh", "dash", "ksh", "tcsh", "csh", "nu",
        ];
        if self.closing.is_some()
            || self.exited_code.is_some()
            || self.eof
            || self.master.is_none()
        {
            return false;
        }
        if self
            .last_status
            .as_ref()
            .is_some_and(|st| matches!(st.state, StatusState::Working | StatusState::Blocked))
        {
            return true;
        }
        if self
            .last_blocks
            .last()
            .is_some_and(|b| b.output.is_some() && b.end.is_none())
        {
            return true;
        }
        if let Some(master) = &self.master {
            // SAFETY: `tcgetpgrp` 只读查询，`master` 为有效 PTY 主端描述符。
            let pgid = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
            if pgid > 0 {
                if Some(pgid) != self.child_pid {
                    return true;
                }
                if let Some(name) = process_short_name(pgid) {
                    let trimmed = name.trim_start_matches('-');
                    if !trimmed.is_empty() && !SHELLS.contains(&trimmed) {
                        return true;
                    }
                }
            }
        }
        false
    }

    #[cfg(test)]
    pub(super) fn append_record(&mut self, bytes: &[u8]) {
        if self.record_path.is_some() && self.record_save {
            append_record_buf(&mut self.record_buf, bytes);
        }
    }

    fn with_md_filter(
        &mut self,
        op: impl FnOnce(&mut crate::md_filter::MdFilter, &mut dyn FnMut(&[u8])),
    ) {
        let term = &mut self.term;
        let record_active = self.record_path.is_some() && self.record_save;
        let record_buf = &mut self.record_buf;
        let mut sink = |chunk: &[u8]| {
            term.feed(chunk);
            if record_active {
                append_record_buf(record_buf, chunk);
            }
        };
        op(&mut self.md_filter, &mut sink);
    }

    pub(super) fn drain_md_filter(&mut self) {
        if self.md_filter.is_active() {
            self.with_md_filter(|filter, sink| filter.drain_output(sink));
            // 会话已 EOF 时，排队在 closing 之后的新一段没有后续字节来触发收尾；
            // 逐帧补一次 finish，把可能重新生成的 active filter 转入非阻塞 closing。
            if self.eof && self.md_filter.is_active() {
                self.with_md_filter(|filter, sink| filter.finish(sink));
            }
        }
    }

    pub(super) fn finish_md_filter(&mut self) {
        self.with_md_filter(|filter, sink| filter.finish(sink));
    }

    pub(super) fn flush_record(&self) {
        if !self.record_save {
            return;
        }
        let Some(path) = &self.record_path else {
            return;
        };
        if self.record_buf.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        let (a, b) = self.record_buf.as_slices();
        let mut bytes = Vec::with_capacity(a.len() + b.len());
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        let _ = crate::write_atomic_bytes(path, &bytes, true);
    }

    pub(super) fn clear_record(&mut self, remove_file: bool) {
        self.record_save = false;
        self.record_buf.clear();
        if remove_file && let Some(path) = self.record_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    pub(super) fn initiate_kill(&mut self) {
        if self.closing.is_some() {
            return;
        }
        self.record_save = false;
        self.record_buf.clear();
        self.attached = None;
        self.pasting = None;
        self.input.clear();
        if let Some(pid) = self.child_pid {
            // SAFETY: `pid` 是由 `setsid()` 创建的会话首进程，`-pid` 向其整个进程组发送 SIGHUP/SIGTERM。
            unsafe {
                let _ = libc::kill(-pid, libc::SIGHUP);
                let _ = libc::kill(-pid, libc::SIGTERM);
            }
            self.closing = Some(Instant::now() + HANGUP_GRACE);
        } else {
            self.closing = Some(Instant::now());
        }
    }

    pub(super) fn force_kill(&mut self) {
        if let Some(pid) = self.child_pid {
            // SAFETY: 宽限期满后向该会话进程组发送 SIGKILL 彻底清理。
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
        }
    }

    pub(super) fn build_full_snapshot_frame(&self) -> Frame {
        let rows = self.term.rows();
        let cols = self.term.cols();
        let mut lines = Vec::with_capacity(rows);
        for r in 0..rows {
            lines.push((r as u16, self.term.line(r)));
        }
        let (crow, ccol) = self.term.cursor();
        Frame {
            cols: cols as u16,
            rows: rows as u16,
            full: true,
            scroll: 0,
            lines,
            cursor: Cursor {
                row: crow as u16,
                col: ccol as u16,
                shape: None,
                blink: None,
                visible: true,
            },
            modes: self.term.modes(),
            keyboard: 0,
            history: self.last_history,
            cleared: self.last_cleared,
        }
    }
}
