//! `tinc pty-daemon` 单线程 `poll()` 守护进程服务端实现。
//!
//! 负责脱离 GUI 进程组常驻后台、托管本地 Unix PTY 与 `winc_pty::Terminal` 状态机，
//! 接受多 GUI 窗口通过 Unix Domain Socket 附加/分离、转发 `winc_pty::protocol` 帧与控制帧，
//! 并在全部会话与客户端空闲超时后自动退出清理 socket 与指针文件。

#![allow(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

#[cfg(unix)]
use winc_pty::Terminal;
#[cfg(unix)]
use winc_pty::protocol::{
    Block, Cursor, Decoder as PtyDecoder, Event, Frame, FromHelper, IDLE_BUFFER, Line, MAGIC,
    Message as PtyMessage, ProgramStatus, Size, StartFailure, Theme, ToHelper, VERSION,
};

#[cfg(unix)]
use super::protocol::{
    CtrlRequest, CtrlResponse, FrameDecoder, PROTOCOL_VERSION, RawFrame, SessionInfo,
    active_pointer_path, daemon_socket_path, decode_ctrl_request, decode_pty_message,
    encode_ctrl_response, encode_pty_message,
};

#[cfg(unix)]
const READ_CHUNK: usize = 64 << 10;
#[cfg(unix)]
const READ_BUDGET: usize = 1 << 20;
#[cfg(unix)]
const BACKGROUND_BUDGET: usize = 8 << 10;
#[cfg(unix)]
const MAX_PENDING_INPUT: usize = 16 << 20;
#[cfg(unix)]
const MAX_RECORD_BYTES: usize = 1024 * 1024;
#[cfg(unix)]
const HISTORY_CHUNK: usize = 8 << 20;
#[cfg(unix)]
const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(200);
#[cfg(unix)]
const HANGUP_GRACE: Duration = Duration::from_millis(500);
/// 曾有客户端接入后，只要不再存在任何存活会话或活跃客户端即立即退出（零空载滞留）。
const DEFAULT_IDLE_EXIT: Duration = Duration::ZERO;
/// 守护进程刚启动、首个客户端尚未连入时的启动宽限期。
#[cfg(unix)]
const STARTUP_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_sig: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::SeqCst);
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// 可选自定义 socket 路径（指定时跳过写入全局 `active-v1.path`，用于测试隔离）。
    pub socket_path: Option<PathBuf>,
    /// 是否保持前台运行（不调用 `setsid`、不重定向 stdio）。
    pub foreground: bool,
    /// 无会话且无客户端连接时的自动退出超时。
    pub idle_timeout: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            socket_path: None,
            foreground: false,
            idle_timeout: DEFAULT_IDLE_EXIT,
        }
    }
}

fn parse_args(args: &[String]) -> Result<ServerConfig, String> {
    let mut cfg = ServerConfig::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--daemon" | "daemon" => {
                i += 1;
            }
            "--foreground" => {
                cfg.foreground = true;
                i += 1;
            }
            "--socket" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--socket requires a path".to_owned())?;
                cfg.socket_path = Some(PathBuf::from(val));
                i += 2;
            }
            "--idle-timeout" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "--idle-timeout requires seconds".to_owned())?;
                let secs: u64 = val
                    .parse()
                    .map_err(|_| format!("invalid --idle-timeout value: {val}"))?;
                cfg.idle_timeout = Duration::from_secs(secs);
                i += 2;
            }
            other => return Err(format!("unknown pty-daemon option: {other}")),
        }
    }
    Ok(cfg)
}

/// `tinc pty-daemon` 隐藏子命令入口。
pub fn run(args: &[String]) -> ExitCode {
    let cfg = match parse_args(args) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("tinc pty-daemon: {err}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(unix)]
    {
        SIGNAL_STOP.store(false, Ordering::SeqCst);
        // SAFETY: `on_signal` 仅执行原子写，忽略 `SIGPIPE` 避免写断开的 socket 杀死守护进程。
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        }
        if !cfg.foreground {
            daemonize();
        }
        match run_server(cfg, None) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("tinc pty-daemon: {err}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = cfg;
        eprintln!("tinc pty-daemon is only supported on Unix platforms");
        ExitCode::FAILURE
    }
}

#[cfg(unix)]
fn daemonize() {
    // SAFETY: 脱离当前控制终端与 GUI 进程组；重定向标准流到 `/dev/null` 防止阻塞或持有管道。
    unsafe {
        let _ = libc::setsid();
        let devnull = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        if devnull >= 0 {
            let _ = libc::dup2(devnull, libc::STDIN_FILENO);
            let _ = libc::dup2(devnull, libc::STDOUT_FILENO);
            let _ = libc::dup2(devnull, libc::STDERR_FILENO);
            if devnull > libc::STDERR_FILENO {
                libc::close(devnull);
            }
        }
    }
}

#[cfg(unix)]
enum ClientStream {
    Unix(UnixStream),
    Stdio,
}

#[cfg(unix)]
struct ClientConn {
    stream: ClientStream,
    decoder: FrameDecoder,
    pty_decoder: PtyDecoder,
    outbox: Vec<u8>,
    out_offset: usize,
    closed: bool,
}

#[cfg(unix)]
impl ClientConn {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream: ClientStream::Unix(stream),
            decoder: FrameDecoder::default(),
            pty_decoder: PtyDecoder::default(),
            outbox: Vec::new(),
            out_offset: 0,
            closed: false,
        }
    }

    fn new_stdio() -> Self {
        Self {
            stream: ClientStream::Stdio,
            decoder: FrameDecoder::default(),
            pty_decoder: PtyDecoder::default(),
            outbox: Vec::new(),
            out_offset: 0,
            closed: false,
        }
    }

    fn is_stdio(&self) -> bool {
        matches!(self.stream, ClientStream::Stdio)
    }

    fn read_fd(&self) -> RawFd {
        match &self.stream {
            ClientStream::Unix(s) => s.as_raw_fd(),
            ClientStream::Stdio => libc::STDIN_FILENO,
        }
    }

    fn has_pending_write(&self) -> bool {
        self.out_offset < self.outbox.len()
    }

    fn queue_pty(&mut self, msg: &FromHelper) {
        if self.closed {
            return;
        }
        if self.is_stdio() {
            msg.encode(&mut self.outbox);
        } else {
            let _ = encode_pty_message(msg, &mut self.outbox);
        }
    }

    fn queue_ctrl(&mut self, resp: &CtrlResponse) {
        if self.closed || self.is_stdio() {
            return;
        }
        let _ = encode_ctrl_response(resp, &mut self.outbox);
    }

    fn flush_writes(&mut self) {
        while self.out_offset < self.outbox.len() && !self.closed {
            let slice = &self.outbox[self.out_offset..];
            let res = match &mut self.stream {
                ClientStream::Unix(s) => s.write(slice),
                ClientStream::Stdio => {
                    // SAFETY: `STDOUT_FILENO` 为标准输出管道，`slice` 为有效可读切片。
                    let n = unsafe {
                        libc::write(libc::STDOUT_FILENO, slice.as_ptr().cast(), slice.len())
                    };
                    if n >= 0 {
                        Ok(n as usize)
                    } else {
                        Err(io::Error::last_os_error())
                    }
                }
            };
            match res {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => self.out_offset += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
        }
        if self.out_offset == self.outbox.len() {
            self.outbox.clear();
            self.out_offset = 0;
            if self.outbox.capacity() > IDLE_BUFFER {
                self.outbox.shrink_to(IDLE_BUFFER);
            }
        } else if self.out_offset > self.outbox.len() / 2 {
            self.outbox.drain(..self.out_offset);
            self.out_offset = 0;
        }
    }
}

#[cfg(unix)]
struct Session {
    session_id: String,
    term: Terminal,
    master: Option<OwnedFd>,
    child_pid: Option<libc::pid_t>,
    attached: Option<(u64, u16)>,
    credit: bool,
    eof: bool,
    input: VecDeque<u8>,
    title: String,
    cwd: String,
    last_status: Option<ProgramStatus>,
    last_blocks: Vec<Block>,
    last_history: (u64, u64),
    last_cleared: u64,
    cols: u16,
    rows: u16,
    closing: Option<Instant>,
    exited_code: Option<i32>,
    record_path: Option<PathBuf>,
    record_save: bool,
    record_buf: VecDeque<u8>,
    last_process: Option<(libc::pid_t, String)>,
    md_filter: crate::md_filter::MdFilter,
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

#[cfg(unix)]
impl Session {
    fn write_input_nonblocking(&mut self) {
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

    fn read_output_budget(&mut self, buf: &mut [u8], budget: usize) {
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

    fn foreground_process(&self) -> Option<(libc::pid_t, String)> {
        let master = self.master.as_ref()?;
        // SAFETY: `tcgetpgrp` 只查询，`master` 为有效 PTY 主端描述符。
        let pgid = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
        if pgid <= 0 {
            return None;
        }
        process_short_name(pgid).map(|name| (pgid, name))
    }

    #[cfg(test)]
    fn append_record(&mut self, bytes: &[u8]) {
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

    fn drain_md_filter(&mut self) {
        if self.md_filter.is_active() {
            self.with_md_filter(|filter, sink| filter.drain_output(sink));
        }
    }

    fn finish_md_filter(&mut self) {
        self.with_md_filter(|filter, sink| filter.finish(sink));
    }

    fn flush_record(&self) {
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

    fn clear_record(&mut self, remove_file: bool) {
        self.record_save = false;
        self.record_buf.clear();
        if remove_file && let Some(path) = self.record_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    fn initiate_kill(&mut self) {
        if self.closing.is_some() {
            return;
        }
        self.record_save = false;
        self.record_buf.clear();
        self.attached = None;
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

    fn force_kill(&mut self) {
        if let Some(pid) = self.child_pid {
            // SAFETY: 宽限期满后向该会话进程组发送 SIGKILL 彻底清理。
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
        }
    }

    fn build_full_snapshot_frame(&self) -> Frame {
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

#[cfg(unix)]
struct DaemonServer {
    pid: u32,
    next_client_id: u64,
    next_session_seq: u64,
    clients: BTreeMap<u64, ClientConn>,
    sessions: BTreeMap<String, Session>,
    theme: Option<Theme>,
    buf: Vec<u8>,
    idle_since: Option<Instant>,
    idle_timeout: Duration,
    had_client: bool,
    last_process_poll: Option<Instant>,
}

#[cfg(unix)]
impl DaemonServer {
    fn new(idle_timeout: Duration) -> Self {
        Self {
            pid: std::process::id(),
            next_client_id: 1,
            next_session_seq: 1,
            clients: BTreeMap::new(),
            sessions: BTreeMap::new(),
            theme: None,
            buf: vec![0u8; READ_CHUNK],
            idle_since: None,
            idle_timeout,
            had_client: false,
            last_process_poll: None,
        }
    }

    fn find_session_by_tab(&self, client_id: u64, tab: u16) -> Option<String> {
        self.sessions
            .values()
            .find(|s| s.closing.is_none() && s.attached == Some((client_id, tab)))
            .map(|s| s.session_id.clone())
    }

    fn accept_clients(&mut self, listener: &UnixListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_ok() {
                        let cid = self.next_client_id;
                        self.next_client_id += 1;
                        self.had_client = true;
                        self.clients.insert(cid, ClientConn::new(stream));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    fn read_client(&mut self, client_id: u64) {
        let mut frames = Vec::new();
        let mut raw_pty_msgs = Vec::new();
        if let Some(client) = self.clients.get_mut(&client_id) {
            loop {
                let res = match &mut client.stream {
                    ClientStream::Unix(s) => s.read(&mut self.buf),
                    ClientStream::Stdio => {
                        // SAFETY: `STDIN_FILENO` 为标准输入管道，`self.buf` 为有效可写切片。
                        let n = unsafe {
                            libc::read(
                                libc::STDIN_FILENO,
                                self.buf.as_mut_ptr().cast(),
                                self.buf.len(),
                            )
                        };
                        if n >= 0 {
                            Ok(n as usize)
                        } else {
                            Err(io::Error::last_os_error())
                        }
                    }
                };
                match res {
                    Ok(0) => {
                        client.closed = true;
                        break;
                    }
                    Ok(n) => {
                        if client.is_stdio() {
                            client.pty_decoder.push(&self.buf[..n]);
                            loop {
                                match client.pty_decoder.next_message::<ToHelper>() {
                                    Ok(Some(msg)) => raw_pty_msgs.push(msg),
                                    Ok(None) => break,
                                    Err(_) => {
                                        client.closed = true;
                                        break;
                                    }
                                }
                            }
                        } else {
                            client.decoder.push(&self.buf[..n]);
                            loop {
                                match client.decoder.next_frame() {
                                    Ok(Some(f)) => frames.push(f),
                                    Ok(None) => break,
                                    Err(_) => {
                                        client.closed = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if client.closed {
                            break;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        client.closed = true;
                        break;
                    }
                }
            }
        }
        for msg in raw_pty_msgs {
            self.handle_pty_message(client_id, msg);
        }
        for frame in frames {
            match frame {
                RawFrame::Pty(payload) => match decode_pty_message::<ToHelper>(&payload) {
                    Ok(msg) => self.handle_pty_message(client_id, msg),
                    Err(_) => {
                        if let Some(c) = self.clients.get_mut(&client_id) {
                            c.closed = true;
                        }
                        break;
                    }
                },
                RawFrame::Ctrl(payload) => match decode_ctrl_request(&payload) {
                    Ok(req) => self.handle_ctrl_request(client_id, req),
                    Err(_) => {
                        if let Some(c) = self.clients.get_mut(&client_id) {
                            c.closed = true;
                        }
                        break;
                    }
                },
            }
        }
    }

    fn handle_ctrl_request(&mut self, client_id: u64, req: CtrlRequest) {
        match req {
            CtrlRequest::Hello { protocol_ver } => {
                if protocol_ver != PROTOCOL_VERSION {
                    if let Some(c) = self.clients.get_mut(&client_id) {
                        c.queue_ctrl(&CtrlResponse::Ack {
                            ok: false,
                            reason: Some(format!(
                                "protocol mismatch: expected {PROTOCOL_VERSION}, got {protocol_ver}"
                            )),
                        });
                    }
                    return;
                }
                let session_count = self
                    .sessions
                    .values()
                    .filter(|s| s.closing.is_none())
                    .count();
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::HelloAck {
                        pid: self.pid,
                        session_count,
                    });
                    c.queue_pty(&FromHelper::Hello {
                        magic: MAGIC,
                        version: VERSION,
                        build: winc_version::VERSION.to_owned(),
                    });
                }
            }
            CtrlRequest::ListSessions => {
                let list: Vec<SessionInfo> = self
                    .sessions
                    .values()
                    .filter(|s| s.closing.is_none())
                    .map(|s| SessionInfo {
                        session_id: s.session_id.clone(),
                        pid: s.child_pid.map_or(0, |p| p as u32),
                        attached: s.attached.is_some(),
                        title: s.title.clone(),
                        cwd: s.cwd.clone(),
                        cols: s.cols,
                        rows: s.rows,
                    })
                    .collect();
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::SessionList(list));
                }
            }
            CtrlRequest::Attach {
                session_id,
                tab,
                cols,
                rows,
                pixel_w,
                pixel_h,
            } => {
                // 先解绑该客户端同一 tab 上原先关联的其他会话。
                if let Some(prev_sid) = self.find_session_by_tab(client_id, tab)
                    && prev_sid != session_id
                    && let Some(prev) = self.sessions.get_mut(&prev_sid)
                {
                    prev.attached = None;
                }
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    if let Some(c) = self.clients.get_mut(&client_id) {
                        c.queue_ctrl(&CtrlResponse::AttachResult {
                            session_id,
                            ok: false,
                            reason: Some("session not found".to_owned()),
                        });
                    }
                    return;
                };
                if sess.closing.is_some() {
                    if let Some(c) = self.clients.get_mut(&client_id) {
                        c.queue_ctrl(&CtrlResponse::AttachResult {
                            session_id,
                            ok: false,
                            reason: Some("session is closing".to_owned()),
                        });
                    }
                    return;
                }
                sess.attached = Some((client_id, tab));
                sess.credit = true;
                if cols > 0 && rows > 0 && (cols != sess.cols || rows != sess.rows) {
                    let size = Size {
                        cols,
                        rows,
                        width: pixel_w,
                        height: pixel_h,
                    };
                    sess.cols = cols;
                    sess.rows = rows;
                    sess.term.resize(size);
                    sess.set_pty_size(size);
                }
                // 先消费掉未发出的增量帧，再统一构造全屏快照下发。
                let _ = sess.term.take_frame();
                let snapshot = sess.build_full_snapshot_frame();
                let title = sess.title.clone();
                let cwd = sess.cwd.clone();
                let status = sess.last_status.clone();
                let blocks = sess.last_blocks.clone();
                let exited = sess.exited_code;
                let proc_now = sess.foreground_process();
                if proc_now.is_some() {
                    sess.last_process.clone_from(&proc_now);
                }
                let proc_name = proc_now.map(|(_, name)| name);
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::AttachResult {
                        session_id,
                        ok: true,
                        reason: None,
                    });
                    c.queue_pty(&FromHelper::Frame {
                        tab,
                        frame: snapshot,
                    });
                    if let Some(name) = proc_name {
                        c.queue_pty(&FromHelper::Process { tab, name });
                    }
                    if !title.is_empty() {
                        c.queue_pty(&FromHelper::Event {
                            tab,
                            event: Event::Title(title),
                        });
                    }
                    if !cwd.is_empty() {
                        c.queue_pty(&FromHelper::Event {
                            tab,
                            event: Event::Cwd(cwd.into_bytes()),
                        });
                    }
                    if let Some(st) = status {
                        c.queue_pty(&FromHelper::Event {
                            tab,
                            event: Event::Status(Some(st)),
                        });
                    }
                    if !blocks.is_empty() {
                        c.queue_pty(&FromHelper::Blocks {
                            tab,
                            blocks,
                            early: false,
                        });
                    }
                    if let Some(code) = exited {
                        c.queue_pty(&FromHelper::Exited { tab, code });
                    }
                }
            }
            CtrlRequest::Detach { session_id } => {
                let found = if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.attached = None;
                    true
                } else {
                    false
                };
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::Ack {
                        ok: found,
                        reason: (!found).then(|| "session not found".to_owned()),
                    });
                }
            }
            CtrlRequest::Kill { session_id } => {
                let found = if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.initiate_kill();
                    true
                } else {
                    false
                };
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::Ack {
                        ok: found,
                        reason: (!found).then(|| "session not found".to_owned()),
                    });
                }
            }
            CtrlRequest::PruneDetached => {
                for sess in self.sessions.values_mut() {
                    if sess.attached.is_none() && sess.closing.is_none() {
                        sess.initiate_kill();
                    }
                }
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::Ack {
                        ok: true,
                        reason: None,
                    });
                }
            }
        }
    }

    fn handle_pty_message(&mut self, client_id: u64, msg: ToHelper) {
        match msg {
            ToHelper::Spawn {
                tab,
                program,
                mut args,
                mut login,
                cwd,
                mut env,
                scrollback,
                size,
                integration,
                banner,
                replay,
                record,
            } => {
                if self.find_session_by_tab(client_id, tab).is_some() {
                    if let Some(c) = self.clients.get_mut(&client_id) {
                        c.queue_pty(&FromHelper::Failed {
                            tab,
                            reason: StartFailure::Refused,
                            program: String::new(),
                            error: format!("terminal {tab} already exists"),
                        });
                    }
                    return;
                }
                let prog_bytes = program
                    .filter(|p| !p.is_empty())
                    .or_else(|| std::env::var_os("SHELL").filter(|s| !s.is_empty()).map(|s| s.as_bytes().to_vec()))
                    .or_else(user_login_shell)
                    .unwrap_or_else(|| b"/bin/sh".to_vec());
                let Some(resolved) = resolve_executable(&prog_bytes, &env) else {
                    if let Some(c) = self.clients.get_mut(&client_id) {
                        c.queue_pty(&FromHelper::Failed {
                            tab,
                            reason: StartFailure::NotFound,
                            program: String::from_utf8_lossy(&prog_bytes).into_owned(),
                            error: String::new(),
                        });
                    }
                    return;
                };
                // 复用上游 `winc_pty::scripts` 注入 zsh/bash/fish Shell 集成（OSC 133/7 与 nonce 校验）。
                let nonce = integration.as_deref().and_then(|dir| {
                    inject_shell_integration(
                        dir,
                        resolved.as_os_str().as_bytes(),
                        &mut args,
                        &mut login,
                        &mut env,
                    )
                });
                match spawn_unix_pty(&resolved, &prog_bytes, &args, login, &cwd, &env, size) {
                    Ok((master, child_pid, effective_cwd)) => {
                        let sid = format!("s-{}-{}", self.pid, self.next_session_seq);
                        self.next_session_seq += 1;
                        let mut term = Terminal::new(
                            usize::from(size.cols.max(1)),
                            usize::from(size.rows.max(1)),
                            scrollback as usize,
                        );
                        if let Some(n) = nonce {
                            term.set_nonce(n);
                        }
                        term.resize(size);
                        term.set_theme(self.theme);
                        if !replay.is_empty() {
                            term.feed(&replay);
                        }
                        if !banner.is_empty() {
                            term.feed(&banner);
                        }
                        let cwd_str = effective_cwd;
                        let record_path = record
                            .filter(|r| !r.is_empty())
                            .map(|r| PathBuf::from(std::ffi::OsStr::from_bytes(&r)));
                        let record_save = record_path.is_some();
                        self.sessions.insert(
                            sid.clone(),
                            Session {
                                session_id: sid.clone(),
                                term,
                                master: Some(master),
                                child_pid: Some(child_pid),
                                attached: Some((client_id, tab)),
                                credit: true,
                                eof: false,
                                input: VecDeque::new(),
                                title: String::new(),
                                cwd: cwd_str,
                                last_status: None,
                                last_blocks: Vec::new(),
                                last_history: (0, 0),
                                last_cleared: 0,
                                cols: size.cols,
                                rows: size.rows,
                                closing: None,
                                exited_code: None,
                                record_path,
                                record_save,
                                record_buf: VecDeque::new(),
                                last_process: None,
                                md_filter: crate::md_filter::MdFilter::default(),
                            },
                        );
                        if let Some(c) = self.clients.get_mut(&client_id) {
                            c.queue_ctrl(&CtrlResponse::SessionCreated {
                                tab,
                                session_id: sid,
                            });
                        }
                    }
                    Err(err) => {
                        if let Some(c) = self.clients.get_mut(&client_id) {
                            c.queue_pty(&FromHelper::Failed {
                                tab,
                                reason: StartFailure::Refused,
                                program: String::from_utf8_lossy(&prog_bytes).into_owned(),
                                error: err,
                            });
                        }
                    }
                }
            }
            ToHelper::Input { tab, bytes, .. } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                    && sess.master.is_some()
                    && !sess.eof
                    && sess.input.len() + bytes.len() <= MAX_PENDING_INPUT
                {
                    sess.input.extend(bytes);
                    sess.write_input_nonblocking();
                }
            }
            ToHelper::Resize { tab, size } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                {
                    sess.cols = size.cols;
                    sess.rows = size.rows;
                    sess.term.resize(size);
                    sess.set_pty_size(size);
                }
            }
            ToHelper::Credit { tab } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                {
                    sess.credit = true;
                }
            }
            ToHelper::History {
                tab,
                id: request,
                start,
                end,
            } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get(&sid)
                {
                    let (first, lines) = sess.term.history(start, end);
                    self.send_history_chunks(client_id, tab, request, first, lines);
                }
            }
            ToHelper::Output {
                tab,
                id: request,
                start,
                end,
            } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get(&sid)
                {
                    let (first, lines) = sess.term.lines_between(start, end);
                    self.send_history_chunks(client_id, tab, request, first, lines);
                }
            }
            ToHelper::Clear { tab } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                {
                    sess.term.clear();
                }
            }
            ToHelper::Record { tab, save } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                {
                    if save {
                        sess.record_save = true;
                        sess.flush_record();
                    } else {
                        sess.clear_record(true);
                    }
                }
            }
            ToHelper::Close { tab } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                {
                    sess.initiate_kill();
                }
            }
            ToHelper::Stop { tab } => {
                if let Some(sid) = self.find_session_by_tab(client_id, tab)
                    && let Some(sess) = self.sessions.get_mut(&sid)
                    && let Some(pid) = sess.child_pid
                {
                    // SAFETY: 向会话进程组发送 SIGHUP。
                    unsafe {
                        let _ = libc::kill(-pid, libc::SIGHUP);
                    }
                }
            }
            ToHelper::Theme(theme) => {
                self.theme = Some(theme);
                for sess in self.sessions.values_mut() {
                    sess.term.set_theme(Some(theme));
                }
            }
        }
    }

    fn send_history_chunks(
        &mut self,
        client_id: u64,
        tab: u16,
        request: u32,
        mut start: u64,
        lines: Vec<Line>,
    ) {
        let Some(client) = self.clients.get_mut(&client_id) else {
            return;
        };
        if lines.is_empty() {
            client.queue_pty(&FromHelper::History {
                tab,
                id: request,
                start,
                lines: Vec::new(),
                more: false,
            });
            return;
        }
        let mut chunk = Vec::new();
        let mut bytes = 0usize;
        for line in lines {
            let len = line.encoded_len();
            if !chunk.is_empty() && bytes + len > HISTORY_CHUNK {
                let count = chunk.len() as u64;
                client.queue_pty(&FromHelper::History {
                    tab,
                    id: request,
                    start,
                    lines: std::mem::take(&mut chunk),
                    more: true,
                });
                start += count;
                bytes = 0;
            }
            bytes += len;
            chunk.push(line);
        }
        client.queue_pty(&FromHelper::History {
            tab,
            id: request,
            start,
            lines: chunk,
            more: false,
        });
    }

    fn reap_children(&mut self) {
        let mut notifications: Vec<(u64, u16, i32)> = Vec::new();
        for sess in self.sessions.values_mut() {
            let Some(pid) = sess.child_pid else {
                continue;
            };
            let mut status: libc::c_int = 0;
            // SAFETY: 按会话自身的 `pid` 非阻塞回收子进程，避免误回收同进程内其他实例的子进程。
            let ret = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            let code = if ret == pid {
                if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else if libc::WIFSIGNALED(status) {
                    128 + libc::WTERMSIG(status)
                } else {
                    1
                }
            } else if ret < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) {
                0
            } else {
                continue;
            };
            sess.read_output_budget(&mut self.buf, READ_BUDGET);
            sess.finish_md_filter();
            sess.term.process_exited();
            sess.child_pid = None;
            sess.master = None;
            sess.eof = true;
            sess.exited_code = Some(code);
            if sess.closing.is_none()
                && let Some((cid, tab)) = sess.attached
            {
                notifications.push((cid, tab, code));
            }
        }
        for (cid, tab, code) in notifications {
            if let Some(c) = self.clients.get_mut(&cid) {
                c.queue_pty(&FromHelper::Exited { tab, code });
            }
        }
    }

    fn settle_closing(&mut self) {
        let now = Instant::now();
        let mut to_remove = Vec::new();
        for (sid, sess) in &mut self.sessions {
            if let Some(deadline) = sess.closing {
                if sess.child_pid.is_none() {
                    to_remove.push(sid.clone());
                } else if now >= deadline {
                    sess.force_kill();
                    // 再给一个宽限轮次让 waitpid 回收，避免僵尸进程。
                    sess.closing = Some(now + Duration::from_millis(200));
                }
            } else if sess.exited_code.is_some() && sess.attached.is_none() {
                // 已退出且无人附加的空壳会话直接回收，避免阻止守护进程 60s 空闲自退。
                to_remove.push(sid.clone());
            }
        }
        for sid in to_remove {
            self.sessions.remove(&sid);
        }
    }

    fn dispatch_session_outputs(&mut self) {
        let mut outgoing: Vec<(u64, FromHelper)> = Vec::new();
        for sess in self.sessions.values_mut() {
            sess.drain_md_filter();
            // 先处理终端自动回复（如 DA1/CPR 查询）写回 PTY。
            let responses = sess.term.take_responses();
            if !responses.is_empty()
                && sess.master.is_some()
                && sess.input.len() + responses.len() <= MAX_PENDING_INPUT
            {
                sess.input.extend(responses);
                sess.write_input_nonblocking();
            }

            // 同步事件元数据（即使 Detached 也持续更新 title / cwd / status）。
            let events = sess.term.take_events();
            for ev in &events {
                match ev {
                    Event::Title(t) => sess.title.clone_from(t),
                    Event::Cwd(c) => sess.cwd = String::from_utf8_lossy(c).into_owned(),
                    Event::Status(st) => sess.last_status.clone_from(st),
                    _ => {}
                }
            }
            let blocks = sess.term.take_blocks();
            if let Some(b) = &blocks {
                sess.last_blocks.clone_from(b);
            }
            let frame = if sess.attached.is_some() && sess.credit && !sess.term.syncing() {
                sess.term.take_frame()
            } else {
                // Detached 时保持终端状态最新，但丢弃中间帧 delta（附加时会下发全屏快照）。
                if sess.attached.is_none()
                    && let Some(f) = sess.term.take_frame()
                {
                    sess.last_history = f.history;
                    sess.last_cleared = f.cleared;
                }
                None
            };

            let Some((cid, tab)) = sess.attached else {
                continue;
            };
            for event in events {
                outgoing.push((cid, FromHelper::Event { tab, event }));
            }
            if let Some(blocks) = blocks {
                let early = sess.term.renumbered();
                outgoing.push((cid, FromHelper::Blocks { tab, blocks, early }));
            }
            if let Some(frame) = frame {
                sess.last_history = frame.history;
                sess.last_cleared = frame.cleared;
                sess.credit = false;
                outgoing.push((cid, FromHelper::Frame { tab, frame }));
            }
        }
        for (cid, msg) in outgoing {
            if let Some(c) = self.clients.get_mut(&cid) {
                c.queue_pty(&msg);
            }
        }
    }

    fn poll_foreground_processes(&mut self) {
        let now = Instant::now();
        if self
            .last_process_poll
            .is_some_and(|at| now < at + PROCESS_POLL_INTERVAL)
        {
            return;
        }
        self.last_process_poll = Some(now);
        let mut updates: Vec<(u64, u16, String)> = Vec::new();
        for sess in self.sessions.values_mut() {
            if sess.closing.is_some() || sess.master.is_none() {
                continue;
            }
            let Some(found) = sess.foreground_process() else {
                continue;
            };
            if sess.last_process.as_ref() != Some(&found) {
                let name = found.1.clone();
                sess.last_process = Some(found);
                if let Some((cid, tab)) = sess.attached {
                    updates.push((cid, tab, name));
                }
            }
        }
        for (cid, tab, name) in updates {
            if let Some(c) = self.clients.get_mut(&cid) {
                c.queue_pty(&FromHelper::Process { tab, name });
            }
        }
    }

    fn append_session_poll_fds(
        &self,
        poll_fds: &mut Vec<libc::pollfd>,
        session_order: &mut Vec<String>,
    ) {
        for (sid, sess) in &self.sessions {
            let Some(master) = &sess.master else {
                continue;
            };
            let mut ev = 0;
            if !sess.eof {
                ev |= libc::POLLIN;
            }
            if !sess.input.is_empty() {
                ev |= libc::POLLOUT;
            }
            if ev != 0 {
                poll_fds.push(libc::pollfd {
                    fd: master.as_raw_fd(),
                    events: ev,
                    revents: 0,
                });
                session_order.push(sid.clone());
            }
        }
    }

    fn dispatch_session_poll_events(&mut self, pfds: &[libc::pollfd], session_order: &[String]) {
        for (pfd, sid) in pfds.iter().zip(session_order) {
            if let Some(sess) = self.sessions.get_mut(sid) {
                if pfd.revents & libc::POLLOUT != 0 {
                    sess.write_input_nonblocking();
                }
                if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    let budget = if sess.attached.is_some() && sess.credit {
                        READ_BUDGET
                    } else {
                        BACKGROUND_BUDGET
                    };
                    sess.read_output_budget(&mut self.buf, budget);
                }
            }
        }
    }

    fn poll_timeout_ms(&self) -> libc::c_int {
        if self.sessions.values().any(|s| s.md_filter.is_active()) {
            16
        } else {
            50
        }
    }

    fn tick_after_poll(&mut self) {
        self.reap_children();
        self.settle_closing();
        self.poll_foreground_processes();
        self.dispatch_session_outputs();
        self.flush_all_clients();
    }

    fn drop_closed_clients(&mut self) {
        let closed: Vec<u64> = self
            .clients
            .iter()
            .filter_map(|(&cid, c)| c.closed.then_some(cid))
            .collect();
        for cid in closed {
            self.clients.remove(&cid);
            // 客户端断开仅解除附加，绝不杀掉任何受管终端进程！
            for sess in self.sessions.values_mut() {
                if sess.attached.is_some_and(|(c, _)| c == cid) {
                    sess.attached = None;
                }
            }
        }
    }

    fn flush_all_clients(&mut self) {
        for client in self.clients.values_mut() {
            if client.has_pending_write() {
                client.flush_writes();
            }
        }
    }

    fn shutdown_all(&mut self) {
        for sess in self.sessions.values() {
            sess.flush_record();
        }
        for sess in self.sessions.values_mut() {
            sess.initiate_kill();
        }
        let deadline = Instant::now() + HANGUP_GRACE + Duration::from_millis(200);
        loop {
            self.reap_children();
            self.settle_closing();
            if self.sessions.is_empty() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(unix)]
fn run_server(cfg: ServerConfig, external_stop: Option<Arc<AtomicBool>>) -> Result<(), String> {
    let custom_socket = cfg.socket_path.is_some();
    let sock_path = if let Some(path) = cfg.socket_path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create socket parent dir failed: {e}"))?;
        }
        path
    } else {
        let Some(dir) = crate::secure_private_temp_dir("tinc-pty") else {
            return Err("failed to create secure private pty-daemon dir".to_owned());
        };
        let _ = dir;
        daemon_socket_path(std::process::id())
    };

    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)
        .map_err(|e| format!("bind {} failed: {e}", sock_path.display()))?;
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set listener nonblocking failed: {e}"))?;

    if !custom_socket {
        let ptr = active_pointer_path();
        crate::write_atomic(&ptr, &sock_path.to_string_lossy(), true)
            .map_err(|e| format!("write active pointer failed: {e}"))?;
    }

    let mut server = DaemonServer::new(cfg.idle_timeout);
    let mut poll_fds: Vec<libc::pollfd> = Vec::new();
    let mut client_order: Vec<u64> = Vec::new();
    let mut session_order: Vec<String> = Vec::new();

    loop {
        if SIGNAL_STOP.load(Ordering::SeqCst)
            || external_stop
                .as_ref()
                .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            break;
        }

        poll_fds.clear();
        client_order.clear();
        session_order.clear();

        poll_fds.push(libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        for (&cid, client) in &server.clients {
            let mut ev = libc::POLLIN;
            if client.has_pending_write() {
                ev |= libc::POLLOUT;
            }
            poll_fds.push(libc::pollfd {
                fd: client.read_fd(),
                events: ev,
                revents: 0,
            });
            client_order.push(cid);
        }
        server.append_session_poll_fds(&mut poll_fds, &mut session_order);

        let timeout_ms = server.poll_timeout_ms();
        // SAFETY: `poll_fds` 指向有效连续 `pollfd` 数组，长度与 `nfds` 一致。
        let ret = unsafe {
            libc::poll(
                poll_fds.as_mut_ptr(),
                poll_fds.len() as libc::nfds_t,
                timeout_ms,
            )
        };
        if ret < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll failed: {err}"));
        }

        if poll_fds[0].revents & libc::POLLIN != 0 {
            server.accept_clients(&listener);
        }

        let client_end = 1 + client_order.len();
        for (pfd, cid) in poll_fds[1..client_end].iter().zip(&client_order) {
            if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                server.read_client(*cid);
            }
            if pfd.revents & libc::POLLOUT != 0
                && let Some(c) = server.clients.get_mut(cid)
            {
                c.flush_writes();
            }
        }

        server.dispatch_session_poll_events(&poll_fds[client_end..], &session_order);
        server.tick_after_poll();
        server.drop_closed_clients();

        if server.sessions.is_empty() && server.clients.is_empty() {
            let limit = if server.had_client {
                server.idle_timeout
            } else {
                server.idle_timeout.max(STARTUP_WAIT_TIMEOUT)
            };
            let since = *server.idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= limit {
                break;
            }
        } else {
            server.idle_since = None;
        }
    }

    server.shutdown_all();
    drop(listener);
    let _ = std::fs::remove_file(&sock_path);
    if !custom_socket {
        let ptr = active_pointer_path();
        if let Ok(saved) = std::fs::read_to_string(&ptr)
            && Path::new(saved.trim()) == sock_path
        {
            let _ = std::fs::remove_file(ptr);
        }
    }
    Ok(())
}

/// `tinc-pty` 直连 stdio 管道模式入口（兼容 `winc_pty::client::Client` 二进制协议，stdin EOF 时清理所有会话并退出）。
pub fn run_stdio_pipe() -> Result<(), String> {
    #[cfg(unix)]
    {
        // SAFETY: 忽略 `SIGPIPE` 防止父进程退出时写管道触发异常信号，将 stdin/stdout 置为非阻塞。
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            for fd in [libc::STDIN_FILENO, libc::STDOUT_FILENO] {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
            }
        }
        let mut server = DaemonServer::new(DEFAULT_IDLE_EXIT);
        let cid = 1u64;
        let mut conn = ClientConn::new_stdio();
        conn.queue_pty(&FromHelper::Hello {
            magic: MAGIC,
            version: VERSION,
            build: winc_version::VERSION.to_owned(),
        });
        conn.flush_writes();
        server.clients.insert(cid, conn);

        let mut poll_fds: Vec<libc::pollfd> = Vec::new();
        let mut session_order: Vec<String> = Vec::new();

        while let Some(client) = server.clients.get(&cid) {
            if client.closed {
                break;
            }
            poll_fds.clear();
            session_order.clear();

            poll_fds.push(libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            });
            let watch_stdout = client.has_pending_write();
            if watch_stdout {
                poll_fds.push(libc::pollfd {
                    fd: libc::STDOUT_FILENO,
                    events: libc::POLLOUT,
                    revents: 0,
                });
            }
            let session_start = poll_fds.len();
            server.append_session_poll_fds(&mut poll_fds, &mut session_order);

            // SAFETY: `poll_fds` 指向有效连续 `pollfd` 数组。
            let ret = unsafe {
                libc::poll(
                    poll_fds.as_mut_ptr(),
                    poll_fds.len() as libc::nfds_t,
                    server.poll_timeout_ms(),
                )
            };
            if ret < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("poll failed: {err}"));
            }

            if poll_fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                server.read_client(cid);
            }
            if watch_stdout
                && poll_fds[1].revents & (libc::POLLOUT | libc::POLLHUP | libc::POLLERR) != 0
                && let Some(c) = server.clients.get_mut(&cid)
            {
                c.flush_writes();
            }

            server.dispatch_session_poll_events(&poll_fds[session_start..], &session_order);
            server.tick_after_poll();
        }

        server.shutdown_all();
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err("tinc-pty stdio pipe mode is only supported on Unix platforms".to_owned())
    }
}

#[cfg(target_os = "macos")]
fn process_short_name(pid: libc::pid_t) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` 为有效栈上缓冲区，长度通过 `buf.len()` 如实传入。
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn process_short_name(pid: libc::pid_t) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let trimmed = name.trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// 复用 `winc_pty::scripts` 为 zsh/bash/fish 注入 Shell 集成（OSC 133 命令块、OSC 7 CWD 与 `WINC_NONCE`）。
#[cfg(unix)]
fn inject_shell_integration(
    dir: &[u8],
    program: &[u8],
    args: &mut Vec<Vec<u8>>,
    login: &mut bool,
    env: &mut Vec<(Vec<u8>, Vec<u8>)>,
) -> Option<String> {
    if !args.is_empty() || dir.is_empty() {
        return None;
    }
    let dir_path = Path::new(std::ffi::OsStr::from_bytes(dir));
    let name = program.rsplit(|&b| b == b'/').next().unwrap_or(program);
    let scripts = match name {
        b"zsh" => winc_pty::scripts::ZSH,
        b"bash" => winc_pty::scripts::BASH,
        b"fish" => winc_pty::scripts::FISH,
        _ => return None,
    };
    write_integration_scripts(dir_path, scripts).ok()?;
    write_integration_scripts(dir_path, winc_pty::scripts::PYTHON).ok()?;

    let mut raw = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut raw))
        .ok()?;
    let mut nonce = String::with_capacity(32);
    for b in raw {
        use std::fmt::Write as _;
        let _ = write!(nonce, "{b:02x}");
    }

    set_env_var(env, b"WINC_NONCE", nonce.as_bytes().to_vec());
    let join_bytes = |rel: &str| dir_path.join(rel).as_os_str().as_bytes().to_vec();
    match name {
        b"zsh" => {
            if let Some(old) = take_env_var(env, b"ZDOTDIR") {
                set_env_var(env, b"WINC_ZDOTDIR", old);
            }
            set_env_var(env, b"ZDOTDIR", join_bytes("zsh"));
        }
        b"bash" => {
            if *login {
                *login = false;
                set_env_var(env, b"WINC_BASH_LOGIN", b"1".to_vec());
            }
            args.extend([b"--rcfile".to_vec(), join_bytes("bash/winc.bash")]);
        }
        _ => {
            let mut dirs = join_bytes("fish");
            dirs.push(b':');
            match take_env_var(env, b"XDG_DATA_DIRS") {
                Some(old) => {
                    dirs.extend_from_slice(&old);
                    set_env_var(env, b"WINC_XDG_DATA_DIRS", old);
                }
                None => dirs.extend_from_slice(b"/usr/local/share:/usr/share"),
            }
            set_env_var(env, b"XDG_DATA_DIRS", dirs);
        }
    }
    Some(nonce)
}

#[cfg(unix)]
fn write_integration_scripts(dir: &Path, scripts: &[(&str, &str)]) -> io::Result<()> {
    for &(rel, body) in scripts {
        let target = dir.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::read(&target).ok().as_deref() != Some(body.as_bytes()) {
            std::fs::write(&target, body.as_bytes())?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_env_var(env: &mut Vec<(Vec<u8>, Vec<u8>)>, key: &[u8], val: Vec<u8>) {
    if let Some((_, existing)) = env.iter_mut().find(|(k, _)| k.as_slice() == key) {
        *existing = val;
    } else {
        env.push((key.to_vec(), val));
    }
}

#[cfg(unix)]
fn take_env_var(env: &mut Vec<(Vec<u8>, Vec<u8>)>, key: &[u8]) -> Option<Vec<u8>> {
    let idx = env.iter().position(|(k, _)| k.as_slice() == key)?;
    Some(env.remove(idx).1)
}

#[cfg(unix)]
fn resolve_executable(program: &[u8], extra_env: &[(Vec<u8>, Vec<u8>)]) -> Option<PathBuf> {
    let prog_str = std::str::from_utf8(program).ok()?;
    let path = Path::new(prog_str);
    if prog_str.contains('/') {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_val = extra_env
        .iter()
        .find(|(k, _)| k.as_slice() == b"PATH")
        .and_then(|(_, v)| std::str::from_utf8(v).ok().map(str::to_owned))
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_owned());
    for dir in std::env::split_paths(&path_val) {
        let cand = dir.join(prog_str);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

#[cfg(unix)]
fn current_user_passwd_bytes(field: fn(&libc::passwd) -> *const libc::c_char) -> Option<Vec<u8>> {
    // SAFETY: `getpwuid` 在单线程辅助进程中调用，判空后立即复制字节。
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() {
            return None;
        }
        let ptr = field(&*pw);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::ffi::CStr::from_ptr(ptr).to_bytes();
        (!bytes.is_empty()).then(|| bytes.to_vec())
    }
}

#[cfg(unix)]
fn valid_dir_cstring(bytes: &[u8]) -> Option<CString> {
    if bytes.is_empty() || !Path::new(std::ffi::OsStr::from_bytes(bytes)).is_dir() {
        return None;
    }
    CString::new(bytes).ok()
}

#[cfg(unix)]
fn user_login_shell() -> Option<Vec<u8>> {
    current_user_passwd_bytes(|pw| pw.pw_shell)
}

#[cfg(unix)]
fn resolve_spawn_cwd(cwd: &[u8], env_map: &BTreeMap<Vec<u8>, Vec<u8>>) -> Option<CString> {
    valid_dir_cstring(cwd)
        .or_else(|| {
            env_map
                .get(b"HOME".as_slice())
                .and_then(|home| valid_dir_cstring(home))
        })
        .or_else(|| current_user_passwd_bytes(|pw| pw.pw_dir).and_then(|d| valid_dir_cstring(&d)))
}

#[cfg(unix)]
fn spawn_unix_pty(
    resolved_program: &Path,
    raw_program: &[u8],
    args: &[Vec<u8>],
    login: bool,
    cwd: &[u8],
    extra_env: &[(Vec<u8>, Vec<u8>)],
    size: Size,
) -> Result<(OwnedFd, libc::pid_t, String), String> {
    let mut master_fd: RawFd = -1;
    let mut slave_fd: RawFd = -1;
    let mut ws = libc::winsize {
        ws_row: size.rows.max(1),
        ws_col: size.cols.max(1),
        ws_xpixel: size.width,
        ws_ypixel: size.height,
    };
    // SAFETY: `openpty` 写入有效栈变量 `master_fd`/`slave_fd`，`ws` 为有效 `winsize`。
    if unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut ws,
        )
    } != 0
    {
        return Err(format!("openpty failed: {}", io::Error::last_os_error()));
    }
    // SAFETY: `openpty` 返回的两个 fd 归本函数独占。
    let master = unsafe { OwnedFd::from_raw_fd(master_fd) };
    // SAFETY: 同上，包装 `slave_fd` 保证错误路径不泄漏。
    let slave = unsafe { OwnedFd::from_raw_fd(slave_fd) };

    // SAFETY: 为 `master` 设置 `O_NONBLOCK` 和 `FD_CLOEXEC`。
    unsafe {
        let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
    }

    // 在 fork 之前构建所有 CString，避免子进程内堆分配。
    let prog_c = CString::new(resolved_program.as_os_str().as_bytes())
        .map_err(|_| "program path contains interior NUL".to_owned())?;
    let base_name = raw_program
        .rsplit(|&b| b == b'/')
        .next()
        .unwrap_or(raw_program);
    let argv0_bytes = if login {
        [b"-".as_slice(), base_name].concat()
    } else {
        raw_program.to_vec()
    };
    let mut argv_c: Vec<CString> = Vec::with_capacity(args.len() + 1);
    argv_c.push(
        CString::new(argv0_bytes).map_err(|_| "argv0 contains interior NUL".to_owned())?,
    );
    for a in args {
        argv_c.push(CString::new(a.as_slice()).map_err(|_| "arg contains interior NUL".to_owned())?);
    }
    let mut argv_ptrs: Vec<*const libc::c_char> = argv_c.iter().map(|s| s.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());

    let mut env_map: BTreeMap<Vec<u8>, Vec<u8>> = std::env::vars_os()
        .map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec()))
        .collect();
    env_map
        .entry(b"TERM".to_vec())
        .or_insert_with(|| b"xterm-256color".to_vec());
    env_map
        .entry(b"COLORTERM".to_vec())
        .or_insert_with(|| b"truecolor".to_vec());
    for (k, v) in extra_env {
        env_map.insert(k.clone(), v.clone());
    }
    let cwd_c = resolve_spawn_cwd(cwd, &env_map);
    let mut env_c: Vec<CString> = Vec::with_capacity(env_map.len());
    for (k, v) in env_map {
        let mut kv = Vec::with_capacity(k.len() + 1 + v.len());
        kv.extend_from_slice(&k);
        kv.push(b'=');
        kv.extend_from_slice(&v);
        if let Ok(cs) = CString::new(kv) {
            env_c.push(cs);
        }
    }
    let mut env_ptrs: Vec<*const libc::c_char> = env_c.iter().map(|s| s.as_ptr()).collect();
    env_ptrs.push(std::ptr::null());

    // SAFETY: 所有指针已在 fork 前分配完备；子进程仅执行 async-signal-safe 系统调用并立即 `execve` 或 `_exit`。
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(format!("fork failed: {}", io::Error::last_os_error()));
    }
    if pid == 0 {
        // SAFETY: 子进程内建立新会话并绑定控制终端、重定向 stdio、关闭多余 fd 后 `execve`。
        unsafe {
            let sfd = slave.as_raw_fd();
            libc::close(master.as_raw_fd());
            libc::setsid();
            #[allow(clippy::useless_conversion)]
            let _ = libc::ioctl(sfd, libc::TIOCSCTTY.into(), 0);
            libc::dup2(sfd, libc::STDIN_FILENO);
            libc::dup2(sfd, libc::STDOUT_FILENO);
            libc::dup2(sfd, libc::STDERR_FILENO);
            if sfd > libc::STDERR_FILENO {
                libc::close(sfd);
            }
            for fd in 3..256 {
                libc::close(fd);
            }
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            if let Some(dir) = &cwd_c {
                let _ = libc::chdir(dir.as_ptr());
            }
            libc::execve(prog_c.as_ptr(), argv_ptrs.as_ptr(), env_ptrs.as_ptr());
            libc::_exit(127);
        }
    }
    drop(slave);
    let effective_cwd = cwd_c
        .as_ref()
        .map(|cs| String::from_utf8_lossy(cs.as_bytes()).into_owned())
        .unwrap_or_else(|| String::from_utf8_lossy(cwd).into_owned());
    Ok((master, pid, effective_cwd))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::client::DaemonClient;
    use winc_pty::client::Poll;

    fn wait_for_frame_containing(client: &DaemonClient, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut screen_lines: BTreeMap<u16, String> = BTreeMap::new();
        while Instant::now() < deadline {
            match client.poll() {
                Poll::Message(FromHelper::Frame { tab, frame }) => {
                    if frame.full {
                        screen_lines.clear();
                    }
                    for (row, line) in frame.lines {
                        screen_lines.insert(row, line.text);
                    }
                    let _ = client.send(&ToHelper::Credit { tab });
                    if screen_lines.values().any(|l| l.contains(needle)) {
                        return true;
                    }
                }
                Poll::Message(_) => {}
                Poll::Empty => std::thread::sleep(Duration::from_millis(10)),
                Poll::Closed => return false,
            }
        }
        false
    }

    #[test]
    fn pty_daemon_persists_session_across_detach_reattach_and_kill() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tinc-pty-daemon-e2e-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let sock = tmp_dir.join("test-daemon.sock");

        let stop = Arc::new(AtomicBool::new(false));
        let srv_stop = Arc::clone(&stop);
        let srv_sock = sock.clone();
        let srv_handle = std::thread::spawn(move || {
            let cfg = ServerConfig {
                socket_path: Some(srv_sock),
                foreground: true,
                idle_timeout: Duration::from_secs(30),
            };
            run_server(cfg, Some(srv_stop)).expect("daemon server ok");
        });

        // 等待服务端绑定完成
        let start = Instant::now();
        let c1 = loop {
            if let Ok(c) = DaemonClient::connect_socket(&sock) {
                break c;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "daemon failed to bind");
            std::thread::sleep(Duration::from_millis(15));
        };

        // 1. 握手 + 新建会话
        let (pid, count) = c1.hello(Duration::from_secs(2)).expect("hello");
        assert!(pid > 0);
        assert_eq!(count, 0);

        let size = Size {
            cols: 80,
            rows: 24,
            width: 720,
            height: 432,
        };
        c1.send(&ToHelper::Spawn {
            tab: 1,
            program: Some(b"/bin/sh".to_vec()),
            args: Vec::new(),
            login: false,
            cwd: tmp_dir.as_os_str().as_bytes().to_vec(),
            env: Vec::new(),
            scrollback: 1000,
            size,
            integration: None,
            banner: Vec::new(),
            replay: Vec::new(),
            record: None,
        })
        .expect("spawn");

        let session_id = {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(CtrlResponse::SessionCreated { tab, session_id }) = c1.poll_ctrl() {
                    assert_eq!(tab, 1);
                    break session_id;
                }
                assert!(Instant::now() < deadline, "timed out waiting SessionCreated");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        // 2. 执行命令并验证输出出现在屏幕帧中
        c1.send(&ToHelper::Input {
            tab: 1,
            bytes: b"echo TINC_PERSIST_OK\n".to_vec(),
            rest: 0,
        })
        .expect("input");
        assert!(
            wait_for_frame_containing(&c1, "TINC_PERSIST_OK", Duration::from_secs(3)),
            "initial output should arrive"
        );

        // 3. Detach 并断开客户端 1
        c1.detach(&session_id, Duration::from_secs(2))
            .expect("detach");
        drop(c1);
        std::thread::sleep(Duration::from_millis(50));

        // 4. 新客户端重连，确认会话存活且 attached == false
        let c2 = DaemonClient::connect_socket(&sock).expect("connect c2");
        let (_, count2) = c2.hello(Duration::from_secs(2)).expect("hello c2");
        assert_eq!(count2, 1);
        let sessions = c2.list_sessions(Duration::from_secs(2)).expect("list");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, session_id);
        assert!(!sessions[0].attached);

        // 5. Attach 到原会话，验证全屏快照保留原输出且 shell 仍可交互
        c2.attach(&session_id, 2, size, Duration::from_secs(2))
            .expect("attach");
        assert!(
            wait_for_frame_containing(&c2, "TINC_PERSIST_OK", Duration::from_secs(3)),
            "reattached snapshot must preserve TINC_PERSIST_OK"
        );
        c2.send(&ToHelper::Input {
            tab: 2,
            bytes: b"echo AFTER_REATTACH_OK\n".to_vec(),
            rest: 0,
        })
        .expect("input after reattach");
        assert!(
            wait_for_frame_containing(&c2, "AFTER_REATTACH_OK", Duration::from_secs(3)),
            "reattached shell must remain interactive"
        );

        // 6. Kill 会话并验证清空
        c2.kill(&session_id, Duration::from_secs(2)).expect("kill");
        let kill_deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let list = c2.list_sessions(Duration::from_secs(2)).expect("list");
            if list.is_empty() {
                break;
            }
            assert!(Instant::now() < kill_deadline, "session did not terminate");
            std::thread::sleep(Duration::from_millis(25));
        }

        drop(c2);
        stop.store(true, Ordering::SeqCst);
        srv_handle.join().expect("server join");
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn settle_closing_reaps_exited_detached_husks_only() {
        let mut srv = DaemonServer::new(Duration::from_secs(60));
        let make_session = |sid: &str, attached: Option<(u64, u16)>, exited_code: Option<i32>| Session {
            session_id: sid.to_owned(),
            term: Terminal::new(80, 24, 100),
            master: None,
            child_pid: None,
            attached,
            credit: true,
            eof: exited_code.is_some(),
            input: VecDeque::new(),
            title: String::new(),
            cwd: String::new(),
            last_status: None,
            last_blocks: Vec::new(),
            last_history: (0, 0),
            last_cleared: 0,
            cols: 80,
            rows: 24,
            closing: None,
            exited_code,
            record_path: None,
            record_save: false,
            record_buf: VecDeque::new(),
            last_process: None,
            md_filter: crate::md_filter::MdFilter::default(),
        };
        srv.sessions
            .insert("exited-detached".to_owned(), make_session("exited-detached", None, Some(0)));
        srv.sessions.insert(
            "exited-attached".to_owned(),
            make_session("exited-attached", Some((1, 1)), Some(1)),
        );
        srv.sessions
            .insert("alive-detached".to_owned(), make_session("alive-detached", None, None));

        srv.settle_closing();

        assert!(!srv.sessions.contains_key("exited-detached"));
        assert!(srv.sessions.contains_key("exited-attached"));
        assert!(srv.sessions.contains_key("alive-detached"));
    }

    #[test]
    fn daemon_exits_immediately_after_last_session_killed_and_client_dropped() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tinc-pty-auto-exit-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let sock = tmp_dir.join("test-auto-exit.sock");

        let srv_sock = sock.clone();
        let srv_handle = std::thread::spawn(move || {
            let cfg = ServerConfig {
                socket_path: Some(srv_sock),
                foreground: true,
                ..ServerConfig::default()
            };
            run_server(cfg, None).expect("daemon server ok");
        });

        let start = Instant::now();
        let client = loop {
            if let Ok(c) = DaemonClient::connect_socket(&sock) {
                break c;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "daemon failed to bind");
            std::thread::sleep(Duration::from_millis(15));
        };
        let _ = client.hello(Duration::from_secs(2)).expect("hello");
        client
            .send(&ToHelper::Spawn {
                tab: 1,
                program: Some(b"/bin/sh".to_vec()),
                args: Vec::new(),
                login: false,
                cwd: tmp_dir.as_os_str().as_bytes().to_vec(),
                env: Vec::new(),
                scrollback: 100,
                size: Size {
                    cols: 80,
                    rows: 24,
                    width: 0,
                    height: 0,
                },
                integration: None,
                banner: Vec::new(),
                replay: Vec::new(),
                record: None,
            })
            .expect("spawn");

        let sid = loop {
            if let Some(CtrlResponse::SessionCreated { session_id, .. }) = client.poll_ctrl() {
                break session_id;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "missing SessionCreated");
            std::thread::sleep(Duration::from_millis(10));
        };

        client.kill(&sid, Duration::from_secs(2)).expect("kill");
        drop(client);

        let wait_start = Instant::now();
        srv_handle.join().expect("daemon should exit immediately");
        assert!(
            wait_start.elapsed() < Duration::from_secs(3),
            "daemon should exit immediately once empty and disconnected"
        );
        assert!(!sock.exists(), "daemon socket should be removed on exit");
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn resolve_spawn_cwd_falls_back_to_home_when_empty_or_missing() {
        let tmp = std::env::temp_dir();
        let mut env_map = BTreeMap::new();
        env_map.insert(b"HOME".to_vec(), tmp.as_os_str().as_bytes().to_vec());

        // 空 cwd 时回退到 $HOME。
        let resolved_empty = resolve_spawn_cwd(b"", &env_map).expect("fallback to HOME");
        assert_eq!(resolved_empty.as_bytes(), tmp.as_os_str().as_bytes());

        // 不存在的目录也回退到 $HOME。
        let resolved_missing =
            resolve_spawn_cwd(b"/nonexistent/tinc-dir-xyz", &env_map).expect("fallback to HOME");
        assert_eq!(resolved_missing.as_bytes(), tmp.as_os_str().as_bytes());

        // 合法目录按原样保留。
        let resolved_valid = resolve_spawn_cwd(b"/", &env_map).expect("explicit valid dir");
        assert_eq!(resolved_valid.as_bytes(), b"/");
    }

    #[test]
    fn record_ring_buffer_trims_to_latest_1mib_and_flushes_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "tinc-pty-record-ring-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("nested/output.bin");

        let mut sess = Session {
            session_id: "rec-1".to_owned(),
            term: Terminal::new(80, 24, 100),
            master: None,
            child_pid: None,
            attached: Some((1, 1)),
            credit: true,
            eof: false,
            input: VecDeque::new(),
            title: String::new(),
            cwd: String::new(),
            last_status: None,
            last_blocks: Vec::new(),
            last_history: (0, 0),
            last_cleared: 0,
            cols: 80,
            rows: 24,
            closing: None,
            exited_code: None,
            record_path: Some(target.clone()),
            record_save: true,
            record_buf: VecDeque::new(),
            last_process: None,
            md_filter: crate::md_filter::MdFilter::default(),
        };

        let head = vec![b'A'; 600 * 1024];
        let tail = vec![b'B'; 600 * 1024];
        sess.append_record(&head);
        sess.append_record(&tail);
        assert_eq!(sess.record_buf.len(), MAX_RECORD_BYTES);

        sess.flush_record();
        let disk = std::fs::read(&target).expect("recorded file should exist");
        assert_eq!(disk.len(), MAX_RECORD_BYTES);
        let expected_a = MAX_RECORD_BYTES - tail.len();
        assert!(disk[..expected_a].iter().all(|&b| b == b'A'));
        assert!(disk[expected_a..].iter().all(|&b| b == b'B'));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_save_false_clears_buffer_and_removes_existing_file() {
        let dir = std::env::temp_dir().join(format!(
            "tinc-pty-record-clear-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("pane.out");
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::write(&target, b"stale output").expect("seed file");

        let mut srv = DaemonServer::new(Duration::from_secs(60));
        let mut sess = Session {
            session_id: "rec-2".to_owned(),
            term: Terminal::new(80, 24, 100),
            master: None,
            child_pid: None,
            attached: Some((1, 9)),
            credit: true,
            eof: false,
            input: VecDeque::new(),
            title: String::new(),
            cwd: String::new(),
            last_status: None,
            last_blocks: Vec::new(),
            last_history: (0, 0),
            last_cleared: 0,
            cols: 80,
            rows: 24,
            closing: None,
            exited_code: None,
            record_path: Some(target.clone()),
            record_save: true,
            record_buf: VecDeque::new(),
            last_process: None,
            md_filter: crate::md_filter::MdFilter::default(),
        };
        sess.append_record(b"fresh bytes");
        srv.sessions.insert("rec-2".to_owned(), sess);

        srv.handle_pty_message(1, ToHelper::Record { tab: 9, save: false });

        let s = srv.sessions.get("rec-2").expect("session remains");
        assert!(!s.record_save);
        assert!(s.record_buf.is_empty());
        assert!(!target.exists(), "existing record file must be deleted");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pty_daemon_reports_foreground_process_changes() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "tinc-pty-daemon-proc-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let sock = tmp_dir.join("proc-daemon.sock");

        let stop = Arc::new(AtomicBool::new(false));
        let srv_stop = Arc::clone(&stop);
        let srv_sock = sock.clone();
        let srv_handle = std::thread::spawn(move || {
            let cfg = ServerConfig {
                socket_path: Some(srv_sock),
                foreground: true,
                idle_timeout: Duration::from_secs(30),
            };
            run_server(cfg, Some(srv_stop)).expect("daemon server ok");
        });

        let start = Instant::now();
        let client = loop {
            if let Ok(c) = DaemonClient::connect_socket(&sock) {
                break c;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "daemon failed to bind");
            std::thread::sleep(Duration::from_millis(15));
        };

        let _ = client.hello(Duration::from_secs(2)).expect("hello");
        let size = Size {
            cols: 80,
            rows: 24,
            width: 720,
            height: 432,
        };
        client
            .send(&ToHelper::Spawn {
                tab: 1,
                program: Some(b"/bin/sh".to_vec()),
                args: Vec::new(),
                login: false,
                cwd: tmp_dir.as_os_str().as_bytes().to_vec(),
                env: Vec::new(),
                scrollback: 200,
                size,
                integration: None,
                banner: Vec::new(),
                replay: Vec::new(),
                record: None,
            })
            .expect("spawn");

        let mut saw_initial = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match client.poll() {
                Poll::Message(FromHelper::Process { tab: 1, name }) if !name.is_empty() => {
                    saw_initial = true;
                    break;
                }
                Poll::Message(_) => {}
                Poll::Empty => std::thread::sleep(Duration::from_millis(20)),
                Poll::Closed => panic!("daemon closed early"),
            }
        }
        assert!(saw_initial, "must emit initial foreground process name");

        let _ = client.send(&ToHelper::Input {
            tab: 1,
            bytes: b"sleep 1.2\r".to_vec(),
            rest: 0,
        });
        let mut saw_sleep = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match client.poll() {
                Poll::Message(FromHelper::Process { tab: 1, name }) if name.contains("sleep") => {
                    saw_sleep = true;
                    break;
                }
                Poll::Message(_) => {}
                Poll::Empty => std::thread::sleep(Duration::from_millis(25)),
                Poll::Closed => panic!("daemon closed early"),
            }
        }
        assert!(saw_sleep, "must report running foreground command (sleep)");

        stop.store(true, Ordering::SeqCst);
        drop(client);
        let _ = srv_handle.join();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
