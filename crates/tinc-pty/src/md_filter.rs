//! 远端 SSH / 容器窗格行内快捷指令输出旁路过滤器（OSC 7502 定界 → 本机 `acp-tty md-render --tty`）。
//!
//! - 常规终端流量下零开销、零分配直通；
//! - 当 PTY 字节流中出现真实 `\x1b]7502;md=start\x07` 时按需拉起同目录或 `$PATH` 中的
//!   `acp-tty md-render --tty`，将后续字节流喂入其 stdin，并由后台读线程异步回收渲染结果；
//! - 遇到 `\x1b]7502;md=end\x07`、进入替代屏幕 `\x1b[?1049h` 或会话结束时自动收尾并回收子进程；
//! - 写回 `winc_pty::Terminal` 前将裸 `\n` 规范化为 `\r\n`，保证表格与行首对齐第 0 列。

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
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
/// 单个过滤子进程待写入 stdin 的字节上限；超过后不再阻塞等待，转为按序原样补发。
const MAX_FILTER_PENDING_INPUT: usize = 4 << 20;
/// 过滤子进程收尾期间最多排队等待的后续原始输出；超限则放弃该次渲染并原样补发，避免快速输出造成无界内存。
const MAX_CLOSING_PENDING_BYTES: usize = 4 << 20;
/// 后台启动 md-render 期间最多暂存的后续过滤输入；超限则放弃本次过滤并原样补发。
const MAX_STARTING_PENDING_BYTES: usize = 4 << 20;
/// 后台启动 md-render 的最长等待时间；超时则降级为原样透传，避免输出被无限期搁置。
const MD_RENDER_SPAWN_TIMEOUT: Duration = Duration::from_millis(500);

/// 将过滤子进程 stdin 写端设为非阻塞，避免慢/挂起的 `md-render` 阻塞整个 daemon poll 线程。
#[allow(unsafe_code)]
fn set_stdin_nonblocking(stdin: &ChildStdin) -> bool {
    let fd = stdin.as_raw_fd();
    // SAFETY: `fd` 为有效打开的管道写端；`F_GETFL`/`F_SETFL` 只读改文件状态标志。
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
    }
}

struct ActiveFilter {
    child: Child,
    stdin: Option<ChildStdin>,
    /// 尚未写入子进程 stdin 的过滤输入（非阻塞写到 `WouldBlock` 时留在队列中等待后续 tick）。
    pending_input: VecDeque<u8>,
    /// stdin 最终不可用/积压超限而未能送出的原始字节；待子进程输出排空后按原顺序原样补发。
    fallback: Vec<u8>,
    rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    last_was_cr: bool,
    finish_at: Option<Instant>,
    reader_closed: bool,
    kill_sent: bool,
}

impl ActiveFilter {
    /// 在调用线程中同步解析并启动 md-render 子进程（生产路径应经后台 helper 线程调用）。
    fn spawn_blocking() -> Option<Self> {
        let exe = resolve_acp_tty_binary()?;
        let mut child = Command::new(exe)
            .args(["md-render", "--tty"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        if !set_stdin_nonblocking(&stdin) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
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
            pending_input: VecDeque::new(),
            fallback: Vec::new(),
            rx,
            reader: Some(reader),
            last_was_cr: false,
            finish_at: None,
            reader_closed: false,
            kill_sent: false,
        })
    }

    /// 把过滤输入排入非阻塞待写队列；永远不阻塞等待子进程消费。
    ///
    /// 返回 `false` 表示 stdin 已不可用或积压超限：未送出的旧字节与本次字节会按顺序移入
    /// `fallback`，调用方应开始收尾，待子进程输出排空后再原样补发，避免输出乱序或丢失。
    fn write_raw(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        if self.stdin.is_none() || self.pending_input.len() + bytes.len() > MAX_FILTER_PENDING_INPUT
        {
            let queued: Vec<u8> = self.pending_input.drain(..).collect();
            self.fallback.extend_from_slice(&queued);
            self.fallback.extend_from_slice(bytes);
            self.stdin = None;
            return false;
        }
        self.pending_input.extend(bytes.iter().copied());
        self.flush_input()
    }

    /// 非阻塞地把 `pending_input` 尽量写入子进程 stdin；遇 `WouldBlock` 留待后续 tick。
    /// 写入最终失败时把未写出的字节转入 `fallback` 并返回 false。
    fn flush_input(&mut self) -> bool {
        if self.pending_input.is_empty() {
            return self.stdin.is_some();
        }
        let Some(mut stdin) = self.stdin.take() else {
            let remaining: Vec<u8> = self.pending_input.drain(..).collect();
            self.fallback.extend_from_slice(&remaining);
            return false;
        };
        let mut failed = false;
        while !self.pending_input.is_empty() {
            let (front, _) = self.pending_input.as_slices();
            if front.is_empty() {
                break;
            }
            match stdin.write(front) {
                Ok(0) => {
                    failed = true;
                    break;
                }
                Ok(n) => {
                    self.pending_input.drain(..n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            let remaining: Vec<u8> = self.pending_input.drain(..).collect();
            self.fallback.extend_from_slice(&remaining);
            false
        } else {
            self.stdin = Some(stdin);
            true
        }
    }

    fn emit_fallback(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        if !self.fallback.is_empty() {
            let fallback = std::mem::take(&mut self.fallback);
            sink(&fallback);
        }
    }

    /// 排空渲染输出并推进非阻塞 stdin 写入；返回 false 表示 stdin 已不可用，应转入 closing。
    fn drain(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) -> bool {
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => emit_crlf(&chunk, &mut self.last_was_cr, sink),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.reader_closed = true;
                    break;
                }
            }
        }
        self.flush_input()
    }

    fn kill_if_running(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// 开始非阻塞收尾：关闭 stdin 并记录 deadline，后续由 `poll_finish` 推进。
    fn begin_finish(&mut self) {
        if self.finish_at.is_none() {
            self.finish_at = Some(Instant::now() + Duration::from_millis(600));
            // 仍有排队未写出的过滤输入时先保留 stdin，后续 tick 继续非阻塞回写，写完再 FIN。
            if self.pending_input.is_empty() {
                self.stdin = None;
            }
        }
    }

    /// 推进一帧非阻塞收尾；返回 true 表示子进程已回收、reader 已结束，可从队列移除。
    fn poll_finish(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) -> bool {
        self.drain(sink);
        if self.finish_at.is_some() && self.pending_input.is_empty() && self.stdin.is_some() {
            // 收尾输入已全部交给子进程，发送 FIN 让 md-render flush 尾部输出。
            self.stdin = None;
        }
        if self.reader_closed
            && let Some(reader) = self.reader.take()
        {
            let _ = reader.join();
        }
        if matches!(self.child.try_wait(), Ok(Some(_))) && self.reader_closed {
            self.emit_fallback(sink);
            return true;
        }
        if let Some(deadline) = self.finish_at
            && Instant::now() >= deadline
        {
            if !self.kill_sent {
                // 超时仍未送出的过滤输入按序转入 fallback；子进程/reader 收尾后再补发。
                let remaining: Vec<u8> = self.pending_input.drain(..).collect();
                self.fallback.extend_from_slice(&remaining);
                self.stdin = None;
                let _ = self.child.kill();
                self.kill_sent = true;
                // 已发 SIGKILL；下一帧再 try_wait 回收，不在 poll 线程里等待。
                self.finish_at = Some(Instant::now() + Duration::from_millis(600));
            } else {
                // SIGKILL 后仍被孙进程占住 stdout：放弃等待 reader，避免永久占用 poll 线程。
                let _ = self.child.wait();
                self.reader.take();
                self.emit_fallback(sink);
                return true;
            }
        }
        false
    }
}

impl Drop for ActiveFilter {
    fn drop(&mut self) {
        self.stdin = None;
        self.kill_if_running();
    }
}

/// 后台启动 md-render 的中间态：helper 线程完成后经 `rx` 交付（`None` 表示启动失败）。
struct StartingFilter {
    rx: Receiver<Option<ActiveFilter>>,
    /// 启动期间已到达的过滤输入；子进程就绪后按原顺序回放，超时/失败则原样补发。
    pending_input: VecDeque<u8>,
    deadline: Instant,
}

impl StartingFilter {
    fn new(rx: Receiver<Option<ActiveFilter>>) -> Self {
        Self {
            rx,
            pending_input: VecDeque::new(),
            deadline: Instant::now() + MD_RENDER_SPAWN_TIMEOUT,
        }
    }
}

/// 用独立 helper 线程执行 `resolve_acp_tty_binary` 与 `Command::spawn`，避免阻塞单线程 poll 循环。
fn spawn_filter_thread() -> Option<Receiver<Option<ActiveFilter>>> {
    let (tx, rx) = mpsc::channel::<Option<ActiveFilter>>();
    thread::Builder::new()
        .name("tinc-pty-md-spawn".to_owned())
        .spawn(move || {
            let filter = ActiveFilter::spawn_blocking();
            // 接收端已超时/丢弃时 send 返回 Err 并附带 filter，drop 时由 ActiveFilter::drop 回收子进程。
            let _ = tx.send(filter);
        })
        .ok()?;
    Some(rx)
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
///
/// 成功解析到的路径缓存在 `OnceLock` 中，避免每个 OSC 7502 块都扫一遍 `$PATH`；
/// 缓存路径失效（被卸载/挪走）时会重新解析，不缓存未找到结果。
pub fn resolve_acp_tty_binary() -> Option<PathBuf> {
    static ACP_TTY_BINARY: OnceLock<PathBuf> = OnceLock::new();
    if let Some(cached) = ACP_TTY_BINARY.get()
        && is_executable_file(cached)
    {
        return Some(cached.clone());
    }
    let resolved = resolve_acp_tty_binary_uncached()?;
    let _ = ACP_TTY_BINARY.set(resolved.clone());
    Some(resolved)
}

fn resolve_acp_tty_binary_uncached() -> Option<PathBuf> {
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
    if let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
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
#[cfg(test)]
type TestSpawn = Box<dyn Fn() -> Option<Receiver<Option<ActiveFilter>>> + Send>;

#[derive(Default)]
pub struct MdFilter {
    active: Option<ActiveFilter>,
    pending: Vec<u8>,
    closing: Vec<ActiveFilter>,
    /// 后台启动 md-render 的中间态（构造子进程期间继续有界缓存后续输入）。
    starting: Option<StartingFilter>,
    /// 上游 PTY 已调用 `finish()`（到达 EOF）：待 `starting`/`closing` 落定后必须继续闭合 stdin 并回收子进程，避免永久挂起。
    eof_reached: bool,
    #[cfg(test)]
    test_spawn: Option<TestSpawn>,
}

impl MdFilter {
    /// 当前是否正处于远端 Markdown 过滤态。
    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.is_some() || !self.closing.is_empty() || self.starting.is_some()
    }

    /// 非阻塞回收 `acp-tty md-render` 已产出的渲染字节并喂给 `sink`。
    pub fn drain_output(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        self.poll_starting(sink);
        let active_alive = self.active.as_mut().is_none_or(|active| active.drain(sink));
        if !active_alive && let Some(mut active) = self.active.take() {
            active.begin_finish();
            self.closing.push(active);
        }
        let mut i = 0;
        while i < self.closing.len() {
            if self.closing[i].poll_finish(sink) {
                self.closing.swap_remove(i);
            } else {
                i += 1;
            }
        }
        if self.starting.is_none()
            && self.closing.is_empty()
            && self.active.is_none()
            && !self.pending.is_empty()
        {
            let deferred = std::mem::take(&mut self.pending);
            self.feed(&deferred, sink);
            if self.eof_reached {
                self.finish(sink);
            }
        }
    }

    /// 创建异步启动：生产路径用 helper 线程；测试可注入同步返回的假启动结果。
    fn spawn_filter_async(&self) -> Option<Receiver<Option<ActiveFilter>>> {
        #[cfg(test)]
        if let Some(spawn) = &self.test_spawn {
            return spawn();
        }
        spawn_filter_thread()
    }

    /// 启动期间把新输入追加到有界暂存队列；超限时丢弃本次过滤，按原顺序补发旧暂存与新字节。
    fn queue_while_starting(&mut self, bytes: &[u8], sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        let Some(starting) = self.starting.as_mut() else {
            sink(bytes);
            return;
        };
        if starting.pending_input.len().saturating_add(bytes.len()) <= MAX_STARTING_PENDING_BYTES {
            starting.pending_input.extend(bytes.iter().copied());
        } else {
            let starting = self.starting.take().expect("starting checked above");
            let pending: Vec<u8> = starting.pending_input.into_iter().collect();
            if !pending.is_empty() {
                sink(&pending);
            }
            if !bytes.is_empty() {
                sink(bytes);
            }
        }
    }

    /// 轮询后台启动结果：成功则接管子进程并回放已缓存输入；失败/超时则按原顺序原样补发。
    fn poll_starting(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        let Some(starting) = self.starting.as_ref() else {
            return;
        };
        let result: Result<Option<ActiveFilter>, ()> = match starting.rx.try_recv() {
            Ok(filter) => Ok(filter),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                if Instant::now() >= starting.deadline {
                    Ok(None)
                } else {
                    Err(())
                }
            }
        };
        let Ok(filter) = result else {
            return;
        };
        let starting = self.starting.take().expect("starting checked above");
        match filter {
            Some(filter) => {
                self.active = Some(filter);
                let buffered: Vec<u8> = starting.pending_input.into_iter().collect();
                if !buffered.is_empty() {
                    self.feed(&buffered, sink);
                }
            }
            None => {
                let pending: Vec<u8> = starting.pending_input.into_iter().collect();
                if !pending.is_empty() {
                    sink(&pending);
                }
            }
        }
        if self.eof_reached {
            self.finish(sink);
        }
    }

    /// 收尾排队超限时的有序兜底：先排出各 filter 已产出的渲染结果与未送出的原始字节，
    /// 再把 `pending` 与当前新字节原样透传；随后丢弃 `closing` 子进程（Drop 会回收）。
    fn abort_closing_and_flush_pending(
        &mut self,
        sink: &mut (impl FnMut(&[u8]) + ?Sized),
        extra: &[u8],
    ) {
        if let Some(mut active) = self.active.take() {
            let _ = active.drain(sink);
            let mut raw: Vec<u8> = active.pending_input.drain(..).collect();
            raw.extend_from_slice(&active.fallback);
            if !raw.is_empty() {
                sink(&raw);
            }
        }
        for mut filter in std::mem::take(&mut self.closing) {
            let _ = filter.drain(sink);
            let mut raw: Vec<u8> = filter.pending_input.drain(..).collect();
            raw.extend_from_slice(&filter.fallback);
            if !raw.is_empty() {
                sink(&raw);
            }
        }
        let pending = std::mem::take(&mut self.pending);
        if !pending.is_empty() {
            sink(&pending);
        }
        if !extra.is_empty() {
            sink(extra);
        }
    }

    /// 过滤收尾期间把新输出暂存到有界队列；超过上限时按原顺序降级为原样透传。
    fn queue_while_closing(&mut self, bytes: &[u8], sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        if self.pending.len().saturating_add(bytes.len()) <= MAX_CLOSING_PENDING_BYTES {
            self.pending.extend_from_slice(bytes);
        } else {
            self.abort_closing_and_flush_pending(sink, bytes);
        }
    }

    /// 向当前活跃子进程排入收尾片段并结束过滤态；写不进去的字节由 `fallback` 在输出排空后原样补发。
    fn finish_active_with(&mut self, before: &[u8]) {
        if let Some(mut active) = self.active.take() {
            active.write_raw(before);
            active.begin_finish();
            self.closing.push(active);
        }
    }

    /// 会话退出时刷完未输出缓冲并开始非阻塞收尾（由 `drain_output` 逐帧推进）。
    pub fn finish(&mut self, sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        self.eof_reached = true;
        // 后台启动尚未落定：记录 `eof_reached`，待 helper 完成或超时由 `poll_starting` 接管后立即收尾。
        if self.starting.is_some() {
            return;
        }
        if self.active.is_some() {
            let tail = std::mem::take(&mut self.pending);
            self.finish_active_with(&tail);
        } else if self.closing.is_empty() {
            let tail = std::mem::take(&mut self.pending);
            if !tail.is_empty() {
                sink(&tail);
            }
        }
    }

    /// 处理一段来自 PTY 的原始输出字节。
    pub fn feed(&mut self, bytes: &[u8], sink: &mut (impl FnMut(&[u8]) + ?Sized)) {
        // 后台启动 md-render 尚未完成：先有界暂存，待 helper 就绪后按原顺序回放。
        if self.starting.is_some() {
            self.queue_while_starting(bytes, sink);
            return;
        }
        // 上一段 filter 仍在收尾：先排队，等它结束后按原顺序继续解释。
        if !self.closing.is_empty() {
            self.queue_while_closing(bytes, sink);
            return;
        }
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
            if self.starting.is_some() {
                self.queue_while_starting(rest, sink);
                break;
            }
            if !self.closing.is_empty() {
                self.queue_while_closing(rest, sink);
                break;
            }
            let active_alive = self.active.as_mut().is_none_or(|active| active.drain(sink));
            if !active_alive {
                if let Some(mut active) = self.active.take() {
                    active.begin_finish();
                    self.closing.push(active);
                }
                // 本次尚未解释的字节留给 closing 结束后的 `pending` 顺序处理。
                self.queue_while_closing(rest, sink);
                break;
            }
            if let Some(active) = self.active.as_mut() {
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
                    self.finish_active_with(&rest[..cp]);
                    if restart {
                        // 留出 START_MARKER 在 closing 结束后重新解析。
                        pos += cp;
                    } else {
                        pos += cp + END_MARKER.len();
                    }
                } else if let Some(bp) = bail_pos {
                    // 远端切入替代屏幕或返回 Shell 提示符：立即结束过滤态并原样透传后续序列。
                    self.finish_active_with(&rest[..bp]);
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
                        let filter_ok = active.write_raw(chunk) && active.drain(sink);
                        if !filter_ok && let Some(mut a) = self.active.take() {
                            a.begin_finish();
                            self.closing.push(a);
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
                if let Some(rx) = self.spawn_filter_async() {
                    self.starting = Some(StartingFilter::new(rx));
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

    /// 用 `/bin/cat` 充当确定性的假 `md-render`：原样回显 stdin，供异步接管/顺序测试使用。
    fn spawn_cat_filter() -> ActiveFilter {
        use std::process::{Command, Stdio};

        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn fake md-render cat");
        let stdin = child.stdin.take().unwrap();
        assert!(set_stdin_nonblocking(&stdin));
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader = thread::spawn(move || {
            let mut buf = [0u8; 256];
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
        ActiveFilter {
            child,
            stdin: Some(stdin),
            pending_input: VecDeque::new(),
            fallback: Vec::new(),
            rx,
            reader: Some(reader),
            last_was_cr: false,
            finish_at: None,
            reader_closed: false,
            kill_sent: false,
        }
    }

    fn test_spawner() -> (MdFilter, mpsc::Sender<Option<ActiveFilter>>) {
        use std::sync::{Arc, Mutex};

        let (tx, rx) = mpsc::channel::<Option<ActiveFilter>>();
        let slot = Arc::new(Mutex::new(Some(rx)));
        let filter = MdFilter {
            test_spawn: Some(Box::new(move || slot.lock().unwrap().take())),
            ..MdFilter::default()
        };
        (filter, tx)
    }

    #[test]
    fn emit_crlf_normalizes_bare_lf_without_doubling_existing_crlf() {
        let mut out = Vec::new();
        let mut last_cr = false;
        emit_crlf(b"a\nb\r\nc\r", &mut last_cr, &mut |b| {
            out.extend_from_slice(b)
        });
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
        assert_eq!(
            find_subslice(b"ab\x1b]7502;md=start\x07cd", START_MARKER),
            Some(2)
        );
        assert_eq!(
            find_subslice(b"\x1b\x1b]7502;md=start\x07", START_MARKER),
            Some(1)
        );

        let mut filter = MdFilter::default();
        let mut out = Vec::new();
        filter.feed(b"\x1b[32mok\x1b[0m\n", &mut |b| out.extend_from_slice(b));
        filter.feed(b"tail\x1b]75", &mut |b| out.extend_from_slice(b));
        filter.feed(b"00;title\x07!", &mut |b| out.extend_from_slice(b));
        filter.finish(&mut |b| out.extend_from_slice(b));
        assert_eq!(out, b"\x1b[32mok\x1b[0m\ntail\x1b]7500;title\x07!");
    }

    #[test]
    fn finish_is_nonblocking_and_closing_filter_is_polled_later() {
        use std::io::Read as _;
        use std::process::{Command, Stdio};

        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        assert!(set_stdin_nonblocking(&stdin));
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader = thread::spawn(move || {
            let mut buf = [0u8; 256];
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
        let mut filter = MdFilter {
            active: Some(ActiveFilter {
                child,
                stdin: Some(stdin),
                pending_input: VecDeque::new(),
                fallback: Vec::new(),
                rx,
                reader: Some(reader),
                last_was_cr: false,
                finish_at: None,
                reader_closed: false,
                kill_sent: false,
            }),
            pending: Vec::new(),
            closing: Vec::new(),
            starting: None,
            eof_reached: false,
            test_spawn: None,
        };

        let started = Instant::now();
        let mut out = Vec::new();
        filter.finish(&mut |bytes| out.extend_from_slice(bytes));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert!(filter.is_active(), "closing child still needs ticks");

        // 收尾期间的新输出必须先排队；若直接透传会在旧 filter 的收尾输出之前到达。
        filter.feed(b"after\n", &mut |bytes| out.extend_from_slice(bytes));
        assert!(
            out.is_empty(),
            "closing filter must drain before deferred output"
        );

        // 立即到期：后续由 drain_output 逐帧推进 kill/reap，不能放在 finish 里等待。
        for active in &mut filter.closing {
            active.finish_at = Some(Instant::now());
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while filter.is_active() && Instant::now() < deadline {
            filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !filter.is_active(),
            "closing filter should be reaped within ticks"
        );
        assert_eq!(out, b"after\n");
    }

    #[test]
    fn stalled_filter_stdin_never_blocks_and_falls_back_in_order() {
        use std::process::{Command, Stdio};

        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        assert!(set_stdin_nonblocking(&stdin));
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader = thread::spawn(move || {
            let mut buf = [0u8; 256];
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
        let mut filter = MdFilter {
            active: Some(ActiveFilter {
                child,
                stdin: Some(stdin),
                pending_input: VecDeque::new(),
                fallback: Vec::new(),
                rx,
                reader: Some(reader),
                last_was_cr: false,
                finish_at: None,
                reader_closed: false,
                kill_sent: false,
            }),
            pending: Vec::new(),
            closing: Vec::new(),
            starting: None,
            eof_reached: false,
            test_spawn: None,
        };

        // 子进程完全不读 stdin：连续喂入超过管道缓冲与排队上限的字节也必须立即返回。
        let chunk = vec![b'x'; 1 << 20];
        let mut out = Vec::new();
        let started = Instant::now();
        for _ in 0..5 {
            filter.feed(&chunk, &mut |bytes| out.extend_from_slice(bytes));
        }
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "nonblocking feed must not wait for stalled md-render child"
        );
        assert!(
            out.is_empty(),
            "failed filter bytes must wait for child output to drain"
        );
        assert!(
            filter.is_active(),
            "overflowed filter must enter nonblocking closing"
        );
        let fallback_len = filter.closing[0].fallback.len();
        assert!(
            fallback_len > 0,
            "unsent input must be retained for ordered raw fallback"
        );

        // 立即到期，验证超时 kill/reap 后 fallback 原样补发且只补发一次。
        for active in &mut filter.closing {
            active.finish_at = Some(Instant::now());
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while filter.is_active() && Instant::now() < deadline {
            filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !filter.is_active(),
            "stalled closing filter should be killed and reaped"
        );
        assert_eq!(out.len(), fallback_len);
        assert!(out.iter().all(|&b| b == b'x'));
    }

    #[test]
    fn closing_pending_is_bounded_and_falls_back_in_order() {
        use std::process::{Command, Stdio};

        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        assert!(set_stdin_nonblocking(&stdin));
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader = thread::spawn(move || {
            let mut buf = [0u8; 256];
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
        let mut filter = MdFilter {
            active: None,
            pending: Vec::new(),
            closing: vec![ActiveFilter {
                child,
                stdin: Some(stdin),
                pending_input: VecDeque::new(),
                fallback: Vec::new(),
                rx,
                reader: Some(reader),
                last_was_cr: false,
                finish_at: None,
                reader_closed: false,
                kill_sent: false,
            }],
            starting: None,
            eof_reached: false,
            test_spawn: None,
        };

        let cap = MAX_CLOSING_PENDING_BYTES;
        let mut out = Vec::new();
        let first = vec![b'a'; cap / 2];
        filter.feed(&first, &mut |bytes| out.extend_from_slice(bytes));
        assert_eq!(filter.pending.len(), cap / 2);
        assert!(
            out.is_empty(),
            "bytes queued while closing must wait for tail output"
        );
        assert!(filter.is_active());

        // 超过收尾排队上限：不能继续无界扩展 pending；按原顺序放弃本次过滤并原样补发。
        let second = vec![b'b'; cap];
        filter.feed(&second, &mut |bytes| out.extend_from_slice(bytes));
        assert!(
            !filter.is_active(),
            "overflow must abort closing filter promptly"
        );
        assert!(filter.pending.is_empty());
        assert_eq!(out.len(), first.len() + second.len());
        assert!(out[..first.len()].iter().all(|&b| b == b'a'));
        assert!(out[first.len()..].iter().all(|&b| b == b'b'));

        // 降级结束后恢复正常直通（末尾字节不丢）。
        let mut tail = Vec::new();
        filter.feed(b"tail", &mut |bytes| tail.extend_from_slice(bytes));
        assert_eq!(tail, b"tail");
    }

    #[test]
    fn async_spawn_adopts_late_filter_in_order() {
        let (mut filter, tx) = test_spawner();
        let mut out = Vec::new();
        let mut first = START_MARKER.to_vec();
        first.extend_from_slice(b"hello ");
        filter.feed(&first, &mut |bytes| out.extend_from_slice(bytes));
        filter.feed(b"world", &mut |bytes| out.extend_from_slice(bytes));
        assert!(filter.is_active(), "async spawn should hold filter active");
        assert!(out.is_empty(), "input must wait for the child to start");

        // helper 尚未交付子进程：drain 必须非阻塞且保留缓存。
        filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
        assert!(out.is_empty());
        assert!(filter.starting.is_some());

        tx.send(Some(spawn_cat_filter()))
            .expect("deliver fake md-render filter");
        let deadline = Instant::now() + Duration::from_secs(2);
        while out != b"hello world" && Instant::now() < deadline {
            filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            out, b"hello world",
            "buffered input must replay in order to the adopted child"
        );

        filter.feed(END_MARKER, &mut |bytes| out.extend_from_slice(bytes));
        let deadline = Instant::now() + Duration::from_secs(2);
        while filter.is_active() && Instant::now() < deadline {
            filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!filter.is_active(), "END must close and reap the child");
        assert_eq!(out, b"hello world");
        filter.feed(b"tail", &mut |bytes| out.extend_from_slice(bytes));
        assert_eq!(out, b"hello worldtail");
    }

    #[test]
    fn async_spawn_failure_and_timeout_fall_back_in_order() {
        let (mut filter, tx) = test_spawner();
        let mut out = Vec::new();
        let mut first = START_MARKER.to_vec();
        first.extend_from_slice(b"FAILED");
        filter.feed(&first, &mut |bytes| out.extend_from_slice(bytes));
        filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
        assert!(filter.is_active());
        assert!(out.is_empty());
        tx.send(None).expect("deliver spawn failure");
        filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
        assert!(!filter.is_active(), "failed spawn must fall back promptly");
        assert_eq!(out, b"FAILED");
        filter.feed(b"tail", &mut |bytes| out.extend_from_slice(bytes));
        assert_eq!(out, b"FAILEDtail");

        // 启动 helper 迟迟不返回：超时后同样按序原样补发。
        let (mut filter, _tx) = test_spawner();
        let mut out = Vec::new();
        let mut first = START_MARKER.to_vec();
        first.extend_from_slice(b"SLOW");
        filter.feed(&first, &mut |bytes| out.extend_from_slice(bytes));
        assert!(out.is_empty());
        filter.starting.as_mut().unwrap().deadline = Instant::now() - Duration::from_millis(1);
        filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
        assert!(!filter.is_active(), "timed out spawn must fall back");
        assert_eq!(out, b"SLOW");
        filter.feed(b"after", &mut |bytes| out.extend_from_slice(bytes));
        assert_eq!(out, b"SLOWafter");
    }

    #[test]
    fn async_start_pending_is_bounded() {
        let (mut filter, _tx) = test_spawner();
        let mut out = Vec::new();
        let cap = MAX_STARTING_PENDING_BYTES;
        let mut first = START_MARKER.to_vec();
        let marker_len = first.len();
        first.resize(marker_len + cap, b'a');
        filter.feed(&first, &mut |bytes| out.extend_from_slice(bytes));
        assert!(filter.is_active());
        assert!(out.is_empty());
        assert_eq!(filter.starting.as_ref().unwrap().pending_input.len(), cap);

        // 再超一个字节即触发有序原样补发，不会无界扩展启动暂存。
        filter.feed(b"b", &mut |bytes| out.extend_from_slice(bytes));
        assert!(!filter.is_active());
        assert_eq!(out.len(), cap + 1);
        assert!(out[..cap].iter().all(|&b| b == b'a'));
        assert_eq!(out[cap], b'b');
    }

    #[test]
    fn finish_during_async_start_closes_late_filter_and_exits_cleanly() {
        let (mut filter, tx) = test_spawner();
        let mut out = Vec::new();
        let mut first = START_MARKER.to_vec();
        first.extend_from_slice(b"short-lived output");
        filter.feed(&first, &mut |bytes| out.extend_from_slice(bytes));
        assert!(filter.starting.is_some());

        // 子进程尚未就绪时 PTY 先退出（无 END_MARKER）：finish 必须记录 EOF 并在接管后立即关闭 stdin。
        filter.finish(&mut |bytes| out.extend_from_slice(bytes));
        assert!(filter.is_active());

        tx.send(Some(spawn_cat_filter()))
            .expect("deliver late md-render filter");
        let deadline = Instant::now() + Duration::from_secs(2);
        while filter.is_active() && Instant::now() < deadline {
            filter.drain_output(&mut |bytes| out.extend_from_slice(bytes));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !filter.is_active(),
            "late filter must close stdin and exit after prior finish()"
        );
        assert_eq!(out, b"short-lived output");
    }
}
