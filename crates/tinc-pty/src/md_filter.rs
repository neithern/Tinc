//! 远端 SSH / 容器窗格行内快捷指令输出旁路过滤器（OSC 7502 定界 → 本机 `acp-tty md-render --tty`）。
//!
//! - 常规终端流量下零开销、零分配直通；
//! - 当 PTY 字节流中出现真实 `\x1b]7502;md=start\x07` 时按需拉起同目录或 `$PATH` 中的
//!   `acp-tty md-render --tty`，将后续字节流喂入其 stdin，并由后台读线程异步回收渲染结果；
//! - 遇到 `\x1b]7502;md=end\x07`、进入替代屏幕 `\x1b[?1049h` 或会话结束时自动收尾并回收子进程；
//! - 写回 `winc_pty::Terminal` 前将裸 `\n` 规范化为 `\r\n`，保证表格与行首对齐第 0 列。

use std::borrow::Cow;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 远端命令输出进入本机 `acp-tty md-render` 过滤的起始定界符。
pub const START_MARKER: &[u8] = b"\x1b]7502;md=start\x07";
/// 远端命令输出结束本机 `acp-tty md-render` 过滤的终止定界符。
pub const END_MARKER: &[u8] = b"\x1b]7502;md=end\x07";
/// 进入替代屏幕序列（安全兜底：远端若切入全屏 TUI 则立即退出过滤态）。
const ALT_SCREEN_ENTER: &[u8] = b"\x1b[?1049h";
/// 远端 Shell 返回提示符或结束命令块（安全兜底：若 `Ctrl-C` 中断导致 `md=end` 未执行，自动退出过滤态）。
const OSC133_PROMPT: &[u8] = b"\x1b]133;A";
const OSC133_DONE: &[u8] = b"\x1b]133;D";

struct ActiveFilter {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    last_was_cr: bool,
}

impl ActiveFilter {
    fn spawn() -> Option<Self> {
        let exe = resolve_acp_tty_binary()?;
        let mut child = Command::new(exe)
            .args(["md-render", "--tty"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let mut stdout = child.stdout.take()?;
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader = thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Some(Self {
            child,
            stdin: Some(stdin),
            rx,
            reader: Some(reader),
            last_was_cr: false,
        })
    }

    fn write_raw(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return false;
        };
        if stdin.write_all(bytes).is_err() {
            self.stdin = None;
            return false;
        }
        let _ = stdin.flush();
        true
    }

    fn drain(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        while let Ok(chunk) = self.rx.try_recv() {
            emit_crlf(&chunk, &mut self.last_was_cr, sink);
        }
    }

    fn kill_if_running(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn finish(mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_millis(600);
        loop {
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => emit_crlf(&chunk, &mut self.last_was_cr, sink),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
        }
        self.kill_if_running();
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ActiveFilter {
    fn drop(&mut self) {
        self.stdin = None;
        self.kill_if_running();
    }
}

/// 将裸 `\n` 规范化为 `\r\n`（兼容 `winc_pty::Terminal::feed` 终端光标归零约定）。
fn emit_crlf(bytes: &[u8], last_was_cr: &mut bool, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
    if !bytes.contains(&b'\n') {
        if let Some(&last) = bytes.last() {
            *last_was_cr = last == b'\r';
        }
        sink(bytes);
        return;
    }
    let mut out = Vec::with_capacity(bytes.len() + 16);
    for &b in bytes {
        if b == b'\n' && !*last_was_cr {
            out.push(b'\r');
        }
        out.push(b);
        *last_was_cr = b == b'\r';
    }
    sink(&out);
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 查找与当前可执行文件同目录（穿透符号链接）或位于 `$PATH` / 常见安装目录中的 `acp-tty`。
///
/// 供 `tinc-pty` 旁路过滤与 `tinc-app` 启动/探测统一复用。
pub fn resolve_acp_tty_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let real = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(dir) = real.parent() {
            let sibling = dir.join("acp-tty");
            if is_executable_file(&sibling) {
                return Some(sibling);
            }
        }
    }
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let cand = dir.join("acp-tty");
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let cand = Path::new(dir).join("acp-tty");
        if is_executable_file(&cand) {
            return Some(cand);
        }
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from) {
        for rel in [".local/bin", ".cargo/bin"] {
            let cand = home.join(rel).join("acp-tty");
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

/// 在 `haystack` 中查找 `needle` 首次出现位置（按首字节跳扫，避免对无 `0x1b` 的区段逐字节比较）。
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    if haystack.len() < needle.len() {
        return None;
    }
    let last_start = haystack.len() - needle.len();
    let mut i = 0usize;
    while i <= last_start {
        let rel = haystack[i..=last_start].iter().position(|&b| b == first)?;
        let pos = i + rel;
        if &haystack[pos + 1..pos + needle.len()] == rest {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}

/// 计算 `buf` 末尾与任意目标标记前缀匹配的最长后缀长度（用于跨 `read` 分片保留不完整标记）。
fn trailing_marker_prefix_len(buf: &[u8], markers: &[&[u8]]) -> usize {
    let mut keep = 0usize;
    for &marker in markers {
        let max_len = (marker.len().saturating_sub(1)).min(buf.len());
        for len in (1..=max_len).rev() {
            if buf.ends_with(&marker[..len]) {
                keep = keep.max(len);
                break;
            }
        }
    }
    keep
}

/// 每会话一个的轻量 OSC 7502 Markdown 旁路过滤器。
#[derive(Default)]
pub struct MdFilter {
    active: Option<ActiveFilter>,
    pending: Vec<u8>,
}

impl MdFilter {
    /// 当前是否正处于远端 Markdown 过滤态。
    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 非阻塞回收 `acp-tty md-render` 已产出的渲染字节并喂给 `sink`。
    pub fn drain_output(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        if let Some(active) = self.active.as_mut() {
            active.drain(sink);
        }
    }

    /// 向当前活跃子进程写入收尾片段并结束过滤态；若子进程管道已断则回退原样透传 `before`。
    fn finish_active_with(&mut self, before: &[u8], sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        if let Some(mut active) = self.active.take() {
            let ok = active.write_raw(before);
            active.finish(sink);
            if !ok && !before.is_empty() {
                sink(before);
            }
        }
    }

    /// 会话退出时刷完未输出缓冲并回收子进程。
    pub fn finish(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        let tail = std::mem::take(&mut self.pending);
        if self.active.is_some() {
            self.finish_active_with(&tail, sink);
        } else if !tail.is_empty() {
            sink(&tail);
        }
    }

    /// 处理一段来自 PTY 的原始输出字节。
    pub fn feed(&mut self, bytes: &[u8], sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        // 零开销快路径：空闲且无 ESC 时直接透传。
        if self.active.is_none() && self.pending.is_empty() && !bytes.contains(&0x1b) {
            sink(bytes);
            return;
        }

        // `pending` 为空时直接借用原切片（彩色 ANSI 刷屏也零堆拷贝），仅跨包拼接时才分配。
        let work: Cow<'_, [u8]> = if self.pending.is_empty() {
            Cow::Borrowed(bytes)
        } else {
            let mut combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(bytes);
            Cow::Owned(combined)
        };

        let mut pos = 0usize;
        while pos < work.len() {
            let rest = &work[pos..];
            if let Some(active) = self.active.as_mut() {
                active.drain(sink);
                let end_pos = find_subslice(rest, END_MARKER);
                let start_pos = find_subslice(rest, START_MARKER);
                let bail_pos = [ALT_SCREEN_ENTER, OSC133_PROMPT, OSC133_DONE]
                    .into_iter()
                    .filter_map(|m| find_subslice(rest, m))
                    .min();

                // 选出最先出现的控制边界（优先消费自身 `END_MARKER` / 嵌套 `START_MARKER`，否则遇兜底边界退出并透传）。
                let earliest_consume = match (end_pos, start_pos) {
                    (Some(e), Some(s)) if s < e => Some((s, true)),
                    (Some(e), _) => Some((e, false)),
                    (None, Some(s)) => Some((s, true)),
                    (None, None) => None,
                };
                if let Some((cp, restart)) = earliest_consume
                    && bail_pos.is_none_or(|bp| cp <= bp)
                {
                    self.finish_active_with(&rest[..cp], sink);
                    if restart {
                        pos += cp + START_MARKER.len();
                        if let Some(child) = ActiveFilter::spawn() {
                            self.active = Some(child);
                        }
                    } else {
                        pos += cp + END_MARKER.len();
                    }
                } else if let Some(bp) = bail_pos {
                    // 远端切入替代屏幕或返回 Shell 提示符：立即结束过滤态并原样透传后续序列。
                    self.finish_active_with(&rest[..bp], sink);
                    pos += bp;
                } else {
                    let keep = trailing_marker_prefix_len(
                        rest,
                        &[
                            END_MARKER,
                            START_MARKER,
                            ALT_SCREEN_ENTER,
                            OSC133_PROMPT,
                            OSC133_DONE,
                        ],
                    );
                    let flush_len = rest.len() - keep;
                    if flush_len > 0 {
                        let chunk = &rest[..flush_len];
                        if !active.write_raw(chunk) {
                            if let Some(a) = self.active.take() {
                                a.finish(sink);
                            }
                            sink(chunk);
                        } else {
                            active.drain(sink);
                        }
                    }
                    if keep > 0 {
                        self.pending.extend_from_slice(&rest[flush_len..]);
                    }
                    break;
                }
            } else if let Some(sp) = find_subslice(rest, START_MARKER) {
                if sp > 0 {
                    sink(&rest[..sp]);
                }
                pos += sp + START_MARKER.len();
                if let Some(child) = ActiveFilter::spawn() {
                    self.active = Some(child);
                }
            } else {
                let keep = trailing_marker_prefix_len(rest, &[START_MARKER]);
                let flush_len = rest.len() - keep;
                if flush_len > 0 {
                    sink(&rest[..flush_len]);
                }
                if keep > 0 {
                    self.pending.extend_from_slice(&rest[flush_len..]);
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_crlf_normalizes_bare_lf_without_doubling_existing_crlf() {
        let mut out = Vec::new();
        let mut last_cr = false;
        emit_crlf(b"a\nb\r\nc\r", &mut last_cr, &mut |b| out.extend_from_slice(b));
        emit_crlf(b"\nd\n", &mut last_cr, &mut |b| out.extend_from_slice(b));
        assert_eq!(out, b"a\r\nb\r\nc\r\nd\r\n");
    }

    #[test]
    fn trailing_marker_prefix_detects_split_osc7502_markers() {
        assert_eq!(
            trailing_marker_prefix_len(b"hello\x1b]7502;md=", &[START_MARKER]),
            10
        );
        assert_eq!(
            trailing_marker_prefix_len(b"hello world", &[START_MARKER]),
            0
        );
        assert_eq!(
            trailing_marker_prefix_len(b"ok\x1b[?104", &[END_MARKER, ALT_SCREEN_ENTER]),
            6
        );
        assert_eq!(
            trailing_marker_prefix_len(b"done\x1b]133;", &[OSC133_PROMPT, OSC133_DONE]),
            6
        );
    }

    #[test]
    fn find_subslice_and_idle_ansi_passthrough_preserve_bytes() {
        assert_eq!(find_subslice(b"\x1b[31merr\x1b[0m", START_MARKER), None);
        assert_eq!(find_subslice(b"ab\x1b]7502;md=start\x07cd", START_MARKER), Some(2));
        assert_eq!(find_subslice(b"\x1b\x1b]7502;md=start\x07", START_MARKER), Some(1));

        let mut filter = MdFilter::default();
        let mut out = Vec::new();
        filter.feed(b"\x1b[32mok\x1b[0m\n", &mut |b| out.extend_from_slice(b));
        filter.feed(b"tail\x1b]75", &mut |b| out.extend_from_slice(b));
        filter.feed(b"00;title\x07!", &mut |b| out.extend_from_slice(b));
        filter.finish(&mut |b| out.extend_from_slice(b));
        assert_eq!(out, b"\x1b[32mok\x1b[0m\ntail\x1b]7500;title\x07!");
    }
}
