//! `tinc pty-daemon` 非阻塞客户端（供 `PtyTransport::Daemon` 与设置页状态探测使用）。
//!
//! 通过内部互斥锁提供与 `winc_pty::client::Client` 一致的 `&self` 收发接口，
//! 在 `poll()` / `poll_ctrl()` 期间将外层 `FRAME_PTY` 与 `FRAME_CTRL` 分别路由到独立队列，
//! 确保交错到达的控制响应与终端帧互不丢失。

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use winc_pty::client::Poll;
use winc_pty::protocol::{FromHelper, Size, ToHelper};

use super::protocol::{
    AttachError, AttachRole, CtrlRequest, CtrlResponse, FrameDecoder, PROTOCOL_VERSION, RawFrame,
    SessionInfo, active_pointer_path, decode_ctrl_response, decode_pty_message,
    encode_ctrl_request, encode_pty_message,
};

#[cfg(unix)]
use std::net::Shutdown;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// `DaemonClient::attach()` 的结构化失败类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonAttachError {
    /// 目标会话不存在。
    SessionNotFound,
    /// 目标会话正在关闭。
    SessionClosing,
    /// 目标会话已附加到另一个客户端。
    AlreadyAttached,
    /// 发送请求或等待响应时的传输错误（超时、连接关闭等）。
    Transport(String),
    /// daemon 返回了非 `AttachResult` 响应。
    Unexpected(String),
}

impl From<AttachError> for DaemonAttachError {
    fn from(error: AttachError) -> Self {
        match error {
            AttachError::SessionNotFound => Self::SessionNotFound,
            AttachError::SessionClosing => Self::SessionClosing,
            AttachError::AlreadyAttached => Self::AlreadyAttached,
        }
    }
}

impl std::fmt::Display for DaemonAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionNotFound => f.write_str("session not found"),
            Self::SessionClosing => f.write_str("session is closing"),
            Self::AlreadyAttached => f.write_str("session is already attached to another client"),
            Self::Transport(e) | Self::Unexpected(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for DaemonAttachError {}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

static NEXT_CTRL_REQUEST_ID: AtomicU32 = AtomicU32::new(1);

/// 生成下一个 ACK 请求关联 ID；跨连接唯一，避免超时后的旧 ACK 被下一次同形等待误消费。
pub fn next_ctrl_request_id() -> u32 {
    let id = NEXT_CTRL_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        NEXT_CTRL_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
    } else {
        id
    }
}

fn ack_request_id(req: &CtrlRequest) -> Option<u32> {
    match req {
        CtrlRequest::Hello { request_id, .. }
        | CtrlRequest::Attach { request_id, .. }
        | CtrlRequest::Detach { request_id, .. }
        | CtrlRequest::Kill { request_id, .. }
        | CtrlRequest::PruneDetached { request_id }
        | CtrlRequest::ReleaseClient { request_id, .. }
        | CtrlRequest::ReconcileDetached { request_id, .. } => Some(*request_id),
        CtrlRequest::ListSessions => None,
    }
}

/// 读取当前活跃 `tinc pty-daemon` 指针文件并返回非空 socket 路径。
pub fn read_active_socket_path() -> Option<PathBuf> {
    let saved = std::fs::read_to_string(active_pointer_path()).ok()?;
    let trimmed = saved.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// 跨进程/跨线程的 `connect_or_spawn` 文件锁守卫，防止冷启动预热与主线程并发拉起双守护进程。
#[cfg(unix)]
struct SpawnLockGuard {
    _file: std::fs::File,
}

#[cfg(unix)]
impl SpawnLockGuard {
    fn acquire() -> Option<Self> {
        let dir = crate::secure_private_temp_dir("tinc-pty")?;
        let lock_path = dir.join(format!("spawn-v{PROTOCOL_VERSION}.lock"));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .ok()?;
        // SAFETY: `file` 为有效已打开文件描述符，阻塞获取独占建议锁；Drop 关闭 fd 时自动释放。
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        (rc == 0).then_some(Self { _file: file })
    }
}

struct DaemonInbox {
    pty_inbox: VecDeque<FromHelper>,
    ctrl_inbox: VecDeque<CtrlResponse>,
    closed: bool,
}

/// 单客户端收件箱的消息条数上限：app 长期不消费时主动关闭连接，避免无界内存增长。
const MAX_CLIENT_INBOX_MESSAGES: usize = 16 * 1024;

struct DaemonWriter {
    #[cfg(unix)]
    stream: UnixStream,
    closed: bool,
}

#[cfg(unix)]
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

impl DaemonWriter {
    #[cfg(unix)]
    fn write_all_nonblocking(&mut self, mut buf: &[u8]) -> Result<(), String> {
        if self.closed {
            return Err("pty-daemon connection closed".to_owned());
        }
        let deadline = Instant::now() + WRITE_TIMEOUT;
        let fd = self.stream.as_raw_fd();
        while !buf.is_empty() {
            match self.stream.write(buf) {
                Ok(0) => {
                    self.closed = true;
                    return Err("pty-daemon socket closed".to_owned());
                }
                Ok(n) => buf = &buf[n..],
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                        self.closed = true;
                        return Err("pty-daemon write timed out".to_owned());
                    };
                    let timeout_ms = rem.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
                    let mut pfd = libc::pollfd {
                        fd,
                        events: libc::POLLOUT,
                        revents: 0,
                    };
                    // SAFETY: `pfd` 为单个有效栈上 `pollfd` 结构体。
                    let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                    if ready > 0 {
                        continue;
                    }
                    if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                    {
                        continue;
                    }
                    self.closed = true;
                    return Err(if ready == 0 {
                        "pty-daemon write timed out".to_owned()
                    } else {
                        format!(
                            "pty-daemon write poll failed: {}",
                            io::Error::last_os_error()
                        )
                    });
                }
                Err(err) => {
                    self.closed = true;
                    return Err(format!("pty-daemon write failed: {err}"));
                }
            }
        }
        Ok(())
    }
}

/// 后台事件驱动读线程：在非阻塞 socket 上通过 `poll(POLLIN)` 零 CPU 休眠等待，收到帧后推入共享收件箱并触发 `Condvar` + `wake`。
#[cfg(unix)]
fn reader_loop(
    mut stream: UnixStream,
    shared: Arc<(Mutex<DaemonInbox>, Condvar)>,
    wake: Option<WakeFn>,
) {
    let mut decoder = FrameDecoder::default();
    let mut chunk = [0u8; 8192];
    let fd = stream.as_raw_fd();
    loop {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` 为单个有效栈上 `pollfd` 结构体。
        let ready = unsafe { libc::poll(&mut pfd, 1, -1) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        let mut got_any = false;
        let mut eof_or_err = false;
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => {
                    eof_or_err = true;
                    break;
                }
                Ok(n) => {
                    decoder.push(&chunk[..n]);
                    let mut inbox = lock(&shared.0);
                    loop {
                        match decoder.next_frame() {
                            Ok(Some(RawFrame::Pty(payload))) => {
                                match decode_pty_message::<FromHelper>(&payload) {
                                    Ok(msg) => {
                                        inbox.pty_inbox.push_back(msg);
                                        got_any = true;
                                        if inbox.pty_inbox.len() + inbox.ctrl_inbox.len()
                                            > MAX_CLIENT_INBOX_MESSAGES
                                        {
                                            eof_or_err = true;
                                        }
                                    }
                                    Err(_) => {
                                        eof_or_err = true;
                                        break;
                                    }
                                }
                            }
                            Ok(Some(RawFrame::Ctrl(payload))) => {
                                match decode_ctrl_response(&payload) {
                                    Ok(resp) => {
                                        inbox.ctrl_inbox.push_back(resp);
                                        got_any = true;
                                        if inbox.pty_inbox.len() + inbox.ctrl_inbox.len()
                                            > MAX_CLIENT_INBOX_MESSAGES
                                        {
                                            eof_or_err = true;
                                        }
                                    }
                                    Err(_) => {
                                        eof_or_err = true;
                                        break;
                                    }
                                }
                            }
                            Ok(None) => break,
                            Err(_) => {
                                eof_or_err = true;
                                break;
                            }
                        }
                    }
                    if eof_or_err {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    eof_or_err = true;
                    break;
                }
            }
        }
        if eof_or_err {
            lock(&shared.0).closed = true;
        }
        if got_any || eof_or_err {
            shared.1.notify_all();
            if let Some(w) = &wake {
                w();
            }
        }
        if eof_or_err {
            return;
        }
    }
    lock(&shared.0).closed = true;
    shared.1.notify_all();
    if let Some(w) = &wake {
        w();
    }
}

/// 连接到本地 `tinc pty-daemon` 的客户端句柄（在 `PtyTransport::Daemon` 中以 `Box` 装箱存储）。
pub struct DaemonClient {
    socket_path: PathBuf,
    writer: Mutex<DaemonWriter>,
    shared: Arc<(Mutex<DaemonInbox>, Condvar)>,
}

impl Drop for DaemonClient {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // 仅优雅半关闭写端（发送 FIN），确保守护进程先完整读完内核缓冲中尚未消费的
            // `Kill` / `Close` 控制帧，避免 `Shutdown::Both` 诱发对端 `ECONNRESET` 丢帧。
            let _ = lock(&self.writer).stream.shutdown(Shutdown::Write);
        }
    }
}

impl DaemonClient {
    /// 在握手失败或探测异常时主动双向关闭连接，避免对端僵死导致 `reader_loop` 永久阻塞泄漏线程与 fd。
    fn abort_connection(&self) {
        #[cfg(unix)]
        {
            let _ = lock(&self.writer).stream.shutdown(Shutdown::Both);
        }
    }

    /// 连接到指定 Unix Domain Socket 路径（无 GUI 唤醒回调，用于探活与测试）。
    pub fn connect_socket(path: &Path) -> Result<Self, String> {
        Self::connect_socket_with_wake(path, None)
    }

    /// 连接到指定 Unix Domain Socket 路径，并启动后台读线程在收到终端帧/控制响应时触发 `wake`。
    pub fn connect_socket_with_wake(path: &Path, wake: Option<WakeFn>) -> Result<Self, String> {
        #[cfg(unix)]
        {
            let stream = UnixStream::connect(path)
                .map_err(|e| format!("failed to connect pty-daemon {}: {e}", path.display()))?;
            stream
                .set_nonblocking(true)
                .map_err(|e| format!("failed to set nonblocking on pty-daemon socket: {e}"))?;
            let read_stream = stream
                .try_clone()
                .map_err(|e| format!("failed to clone pty-daemon socket: {e}"))?;
            let shared = Arc::new((
                Mutex::new(DaemonInbox {
                    pty_inbox: VecDeque::new(),
                    ctrl_inbox: VecDeque::new(),
                    closed: false,
                }),
                Condvar::new(),
            ));
            let shared_bg = Arc::clone(&shared);
            let _ = std::thread::Builder::new()
                .name("tinc-pty-daemon-rx".to_owned())
                .spawn(move || reader_loop(read_stream, shared_bg, wake));
            Ok(Self {
                socket_path: path.to_path_buf(),
                writer: Mutex::new(DaemonWriter {
                    stream,
                    closed: false,
                }),
                shared,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (path, wake);
            Err("pty-daemon is only supported on Unix platforms".to_owned())
        }
    }

    /// 优先连接当前活跃的 `tinc-pty --daemon`；若尚未启动或已退出则自动拉起并等待就绪。
    pub fn connect_or_spawn(helper_bin: &Path) -> Result<Self, String> {
        Self::connect_or_spawn_with_wake(helper_bin, None)
    }

    /// 带 GUI 唤醒回调的连接或自动拉起（默认 `AttachRole::Desktop`）。
    pub fn connect_or_spawn_with_wake(
        helper_bin: &Path,
        wake: Option<WakeFn>,
    ) -> Result<Self, String> {
        Self::connect_or_spawn_with_wake_and_role(helper_bin, wake, AttachRole::Desktop)
    }

    /// 带唤醒回调与显式客户端默认角色的连接或自动拉起（如 `tinc-web` 传 `AttachRole::Secondary`）。
    pub fn connect_or_spawn_with_wake_and_role(
        helper_bin: &Path,
        wake: Option<WakeFn>,
        default_role: AttachRole,
    ) -> Result<Self, String> {
        const EXISTING_HELLO_TIMEOUT: Duration = Duration::from_millis(250);
        const SPAWNED_HELLO_TIMEOUT: Duration = Duration::from_millis(400);

        let try_existing = |sock: &Path, wake: &Option<WakeFn>| -> Option<Self> {
            let client = Self::connect_socket_with_wake(sock, wake.clone()).ok()?;
            if client
                .hello_with_role(default_role, EXISTING_HELLO_TIMEOUT)
                .is_ok()
            {
                Some(client)
            } else {
                client.abort_connection();
                None
            }
        };

        let first_sock = read_active_socket_path();
        if let Some(sock) = first_sock.as_deref()
            && let Some(client) = try_existing(sock, &wake)
        {
            return Ok(client);
        }
        #[cfg(unix)]
        let _spawn_lock = SpawnLockGuard::acquire();
        // 持锁后二次检查：仅当指针文件已变化（前一个并发调用刚完成拉起）时才再探测，
        // 避免对同一个僵死 socket 重复等待 250ms。
        let locked_sock = read_active_socket_path();
        if locked_sock != first_sock
            && let Some(sock) = locked_sock.as_deref()
            && let Some(client) = try_existing(sock, &wake)
        {
            return Ok(client);
        }
        let stale_sock = locked_sock;
        let mut child = std::process::Command::new(helper_bin)
            .arg("--daemon")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("failed to spawn {} --daemon: {e}", helper_bin.display()))?;

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Some(sock) = read_active_socket_path()
                && stale_sock.as_ref() != Some(&sock)
                && let Ok(client) = Self::connect_socket_with_wake(&sock, wake.clone())
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let hello_timeout = remaining
                    .min(SPAWNED_HELLO_TIMEOUT)
                    .max(Duration::from_millis(50));
                if client
                    .hello_with_role(default_role, hello_timeout)
                    .is_ok()
                {
                    return Ok(client);
                }
                client.abort_connection();
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("tinc pty-daemon exited early with status {status}"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("timed out waiting for tinc pty-daemon socket".to_owned())
    }

    /// 快速探测当前活跃的 `tinc pty-daemon` 是否存活，返回 `(daemon_pid, session_count)`。
    #[allow(dead_code)]
    pub fn probe_active() -> Option<(u32, usize)> {
        let sock = read_active_socket_path()?;
        let client = Self::connect_socket(&sock).ok()?;
        match client.hello(Duration::from_millis(300)) {
            Ok(info) => Some(info),
            Err(_) => {
                client.abort_connection();
                None
            }
        }
    }

    /// 探测当前活跃的 `tinc pty-daemon` 详情（PID、总会话数、未附加后台会话数）。
    pub fn probe_active_info() -> Option<DaemonProbeInfo> {
        let sock = read_active_socket_path()?;
        let client = Self::connect_socket(&sock).ok()?;
        let Ok((pid, session_count)) = client.hello(Duration::from_millis(300)) else {
            client.abort_connection();
            return None;
        };
        let (total_sessions, detached_sessions) =
            match client.list_sessions(Duration::from_millis(300)) {
                Ok(list) => {
                    let detached = list.iter().filter(|s| !s.attached).count();
                    (list.len(), detached)
                }
                Err(_) => {
                    client.abort_connection();
                    (session_count, 0)
                }
            };
        Some(DaemonProbeInfo {
            pid,
            total_sessions,
            detached_sessions,
        })
    }

    /// 向守护进程发送透传的 `winc_pty::protocol::ToHelper` 消息。
    pub fn send(&self, msg: &ToHelper) -> Result<(), String> {
        let mut wire = Vec::new();
        encode_pty_message(msg, &mut wire).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            lock(&self.writer).write_all_nonblocking(&wire)
        }
        #[cfg(not(unix))]
        {
            let _ = wire;
            Err("pty-daemon is only supported on Unix platforms".to_owned())
        }
    }

    /// 非阻塞轮询下一条 `FromHelper` 消息（同时缓存交错到达的控制帧，不丢失）。
    pub fn poll(&self) -> Poll {
        let mut inbox = lock(&self.shared.0);
        if let Some(msg) = inbox.pty_inbox.pop_front() {
            Poll::Message(msg)
        } else if inbox.closed {
            Poll::Closed
        } else {
            Poll::Empty
        }
    }

    /// 向守护进程发送一条 Tinc 会话控制请求。
    pub fn send_ctrl(&self, req: &CtrlRequest) -> Result<(), String> {
        let mut wire = Vec::new();
        encode_ctrl_request(req, &mut wire).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            lock(&self.writer).write_all_nonblocking(&wire)
        }
        #[cfg(not(unix))]
        {
            let _ = wire;
            Err("pty-daemon is only supported on Unix platforms".to_owned())
        }
    }

    /// 非阻塞轮询下一条控制响应（同时缓存交错到达的 PTY 消息，不丢失）。
    pub fn poll_ctrl(&self) -> Option<CtrlResponse> {
        lock(&self.shared.0).ctrl_inbox.pop_front()
    }

    /// 基于内部 `Condvar` 等待下一条控制通知（如 `SessionCreated`）到达或超时，避免主线程 `sleep` 轮询。
    pub fn wait_for_ctrl_activity(&self, timeout: Duration) {
        let inbox = lock(&self.shared.0);
        if !inbox.ctrl_inbox.is_empty() || inbox.closed {
            return;
        }
        let _ = self
            .shared
            .1
            .wait_timeout(inbox, timeout)
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// 发送控制请求并按谓词精确匹配等待响应：不匹配的异步通知（如 `SessionCreated`）原样留在 `ctrl_inbox` 中，
    /// 交错到达的 `FRAME_PTY` 消息也保留在 `pty_inbox` 中不丢失。
    pub fn send_ctrl_and_wait_matching(
        &self,
        req: &CtrlRequest,
        matches: impl Fn(&CtrlResponse) -> bool,
        timeout: Duration,
    ) -> Result<CtrlResponse, String> {
        self.send_ctrl(req)?;
        let deadline = Instant::now() + timeout;
        let ack_id = ack_request_id(req);
        let mut inbox = lock(&self.shared.0);
        loop {
            if let Some(idx) = inbox.ctrl_inbox.iter().position(|resp| {
                matches(resp)
                    && match (ack_id, resp) {
                        (Some(expected), CtrlResponse::Ack { request_id, .. }) => {
                            *request_id == expected
                        }
                        _ => true,
                    }
            }) && let Some(resp) = inbox.ctrl_inbox.remove(idx)
            {
                return Ok(resp);
            }
            if inbox.closed {
                return Err(
                    "pty-daemon connection closed while waiting for control response".to_owned(),
                );
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err("timed out waiting for pty-daemon control response".to_owned());
            };
            let (guard, _) = self
                .shared
                .1
                .wait_timeout(inbox, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            inbox = guard;
        }
    }

    /// 执行协议握手（默认 `AttachRole::Desktop`），返回 `(daemon_pid, session_count)`。
    #[allow(dead_code)]
    pub fn hello(&self, timeout: Duration) -> Result<(u32, usize), String> {
        self.hello_with_role(AttachRole::Desktop, timeout)
    }

    /// 执行协议握手并声明本客户端的默认角色（供 `Spawn` 继承）。
    #[allow(dead_code)]
    pub fn hello_with_role(
        &self,
        default_role: AttachRole,
        timeout: Duration,
    ) -> Result<(u32, usize), String> {
        let request_id = next_ctrl_request_id();
        match self.send_ctrl_and_wait_matching(
            &CtrlRequest::Hello {
                protocol_ver: PROTOCOL_VERSION,
                request_id,
                default_role,
            },
            |r| match r {
                CtrlResponse::HelloAck {
                    request_id: rid, ..
                } => *rid == request_id,
                CtrlResponse::Ack {
                    request_id: rid,
                    ok: false,
                    ..
                } => *rid == request_id,
                _ => false,
            },
            timeout,
        )? {
            CtrlResponse::HelloAck {
                pid, session_count, ..
            } => Ok((pid, session_count)),
            CtrlResponse::Ack {
                ok: false, reason, ..
            } => Err(reason.unwrap_or_else(|| "pty-daemon handshake rejected".to_owned())),
            other => Err(format!("unexpected hello response: {other:?}")),
        }
    }

    /// 查询守护进程当前托管的全部会话。
    #[allow(dead_code)]
    pub fn list_sessions(&self, timeout: Duration) -> Result<Vec<SessionInfo>, String> {
        match self.send_ctrl_and_wait_matching(
            &CtrlRequest::ListSessions,
            |r| matches!(r, CtrlResponse::SessionList(_)),
            timeout,
        )? {
            CtrlResponse::SessionList(list) => Ok(list),
            other => Err(format!("unexpected list_sessions response: {other:?}")),
        }
    }

    /// 将指定会话以默认 [`AttachRole::Desktop`] 角色附加到当前窗口的 `tab` 并同步终端尺寸。
    #[allow(dead_code)]
    pub fn attach(
        &self,
        session_id: &str,
        tab: u16,
        size: Size,
        timeout: Duration,
    ) -> Result<(), DaemonAttachError> {
        self.attach_with_role(session_id, tab, size, AttachRole::Desktop, timeout)
    }

    /// 将指定会话以显式 [`AttachRole`] 角色附加到当前客户端的 `tab`（支持多客户端并发订阅）。
    #[allow(dead_code)]
    pub fn attach_with_role(
        &self,
        session_id: &str,
        tab: u16,
        size: Size,
        role: AttachRole,
        timeout: Duration,
    ) -> Result<(), DaemonAttachError> {
        let request_id = next_ctrl_request_id();
        match self
            .send_ctrl_and_wait_matching(
                &CtrlRequest::Attach {
                    request_id,
                    session_id: session_id.to_owned(),
                    tab,
                    cols: size.cols,
                    rows: size.rows,
                    pixel_w: size.width,
                    pixel_h: size.height,
                    role,
                },
                |r| {
                    matches!(r, CtrlResponse::AttachResult { request_id: rid, session_id: sid, .. }
                        if *rid == request_id && sid == session_id)
                },
                timeout,
            )
            .map_err(DaemonAttachError::Transport)?
        {
            CtrlResponse::AttachResult {
                result: Ok(()), ..
            } => Ok(()),
            CtrlResponse::AttachResult {
                result: Err(error),
                ..
            } => Err(error.into()),
            other => Err(DaemonAttachError::Unexpected(format!(
                "unexpected attach response: {other:?}"
            ))),
        }
    }

    fn send_ctrl_expect_ack(
        &self,
        req: &CtrlRequest,
        request_id: u32,
        op: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        match self.send_ctrl_and_wait_matching(
            req,
            |r| matches!(r, CtrlResponse::Ack { request_id: rid, .. } if *rid == request_id),
            timeout,
        )? {
            CtrlResponse::Ack { ok: true, .. } => Ok(()),
            CtrlResponse::Ack {
                ok: false, reason, ..
            } => Err(reason.unwrap_or_else(|| format!("{op} failed"))),
            other => Err(format!("unexpected {op} response: {other:?}")),
        }
    }

    /// 分离指定会话（保留后台终端进程存活）。
    #[allow(dead_code)]
    pub fn detach(&self, session_id: &str, timeout: Duration) -> Result<(), String> {
        let request_id = next_ctrl_request_id();
        self.send_ctrl_expect_ack(
            &CtrlRequest::Detach {
                session_id: session_id.to_owned(),
                request_id,
            },
            request_id,
            "detach",
            timeout,
        )
    }

    /// 彻底终止指定会话及其终端进程。
    #[allow(dead_code)]
    pub fn kill(&self, session_id: &str, timeout: Duration) -> Result<(), String> {
        let request_id = next_ctrl_request_id();
        self.send_ctrl_expect_ack(
            &CtrlRequest::Kill {
                session_id: session_id.to_owned(),
                request_id,
            },
            request_id,
            "kill",
            timeout,
        )
    }

    /// 清理所有未附加的后台会话。
    #[allow(dead_code)]
    pub fn prune_detached(&self, timeout: Duration) -> Result<(), String> {
        let request_id = next_ctrl_request_id();
        self.send_ctrl_expect_ack(
            &CtrlRequest::PruneDetached { request_id },
            request_id,
            "prune_detached",
            timeout,
        )
    }

    /// 窗口关闭或退出时单帧移交当前客户端持有的全部会话：保留 `keep_sessions` 后台保活，其余立即终止。
    pub fn release_client(
        &self,
        keep_sessions: Vec<String>,
        timeout: Duration,
    ) -> Result<(), String> {
        let request_id = next_ctrl_request_id();
        self.send_ctrl_expect_ack(
            &CtrlRequest::ReleaseClient {
                request_id,
                keep_sessions,
            },
            request_id,
            "release_client",
            timeout,
        )
    }

    /// 启动对账：仅对未附加会话生效，保留 `keep_sessions` 并回收未认领的空闲/已退出会话。
    pub fn reconcile_detached(
        &self,
        keep_sessions: Vec<String>,
        kill_busy_unclaimed: bool,
        timeout: Duration,
    ) -> Result<(), String> {
        let request_id = next_ctrl_request_id();
        self.send_ctrl_expect_ack(
            &CtrlRequest::ReconcileDetached {
                request_id,
                keep_sessions,
                kill_busy_unclaimed,
            },
            request_id,
            "reconcile_detached",
            timeout,
        )
    }

    /// 返回当前连接的 Unix Domain Socket 路径。
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

/// 守护进程轻量探活摘要（用于设置页状态行展示，仅在后台线程采集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonProbeInfo {
    pub pid: u32,
    pub total_sessions: usize,
    pub detached_sessions: usize,
}

/// 清理当前活跃 `tinc pty-daemon` 中所有未附加的后台会话，并返回最新探活摘要。
pub fn prune_active_detached() -> Result<Option<DaemonProbeInfo>, String> {
    let sock = read_active_socket_path().ok_or_else(|| "pty-daemon is not running".to_owned())?;
    let client = DaemonClient::connect_socket(&sock)?;
    client.prune_detached(Duration::from_millis(500))?;
    Ok(DaemonClient::probe_active_info())
}

/// 若当前存在存活的 `tinc pty-daemon`，与其对账并回收不在 `keep_sessions` 中的孤儿空闲/已退出会话
/// （不会拉起新的守护进程）。
pub fn reconcile_active_detached(keep_sessions: Vec<String>, kill_busy_unclaimed: bool) {
    let Some(sock) = read_active_socket_path() else {
        return;
    };
    let Ok(client) = DaemonClient::connect_socket(&sock) else {
        return;
    };
    if client.hello(Duration::from_millis(250)).is_err() {
        client.abort_connection();
        return;
    }
    if client
        .reconcile_detached(
            keep_sessions,
            kill_busy_unclaimed,
            Duration::from_millis(400),
        )
        .is_err()
    {
        client.abort_connection();
    }
}

/// 扫描 `$TMPDIR/tinc-pty-<uid>/` 中所有协议版本的 `daemon-v*-*.sock` / `.lock` 与指针文件，
/// 基于内核 `flock`（历史遗留无锁文件回退 `connect`）安全清理已死守护进程残留。
pub fn cleanup_stale_sockets() {
    #[cfg(unix)]
    {
        // 与 `connect_or_spawn_with_wake` 串行化，避免在冷启动拉起新 daemon 窗口期交叉。
        let _spawn_lock = SpawnLockGuard::acquire();
        let dir = super::protocol::daemon_runtime_dir();
        let _ = crate::sweep_dead_socket_dir(&dir, "daemon-v", None);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use winc_pty::protocol::{MAGIC, VERSION};

    use super::super::protocol::{
        decode_ctrl_request, decode_pty_message, encode_ctrl_response, encode_pty_message,
    };

    #[test]
    fn daemon_client_interleaves_pty_and_ctrl_frames_without_loss() {
        let sock = std::env::temp_dir().join(format!(
            "tinc-pty-daemon-client-test-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).expect("bind test uds");

        let server_thread = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            let mut dec = FrameDecoder::default();
            let mut buf = [0u8; 4096];
            let mut got_ctrl = false;
            let mut got_pty = false;
            while !(got_ctrl && got_pty) {
                let n = peer.read(&mut buf).expect("read");
                assert!(n > 0);
                dec.push(&buf[..n]);
                while let Some(frame) = dec.next_frame().expect("frame") {
                    match frame {
                        RawFrame::Ctrl(p) => {
                            assert_eq!(
                                decode_ctrl_request(&p).unwrap(),
                                CtrlRequest::Hello {
                                    protocol_ver: PROTOCOL_VERSION,
                                    request_id: 77,
                                    default_role: AttachRole::Desktop,
                                }
                            );
                            got_ctrl = true;
                        }
                        RawFrame::Pty(p) => {
                            assert_eq!(
                                decode_pty_message::<ToHelper>(&p).unwrap(),
                                ToHelper::Clear { tab: 5 }
                            );
                            got_pty = true;
                        }
                    }
                }
            }
            let mut reply = Vec::new();
            encode_ctrl_response(
                &CtrlResponse::HelloAck {
                    request_id: 77,
                    pid: 99,
                    session_count: 1,
                },
                &mut reply,
            )
            .unwrap();
            encode_pty_message(
                &FromHelper::Hello {
                    magic: MAGIC,
                    version: VERSION,
                    build: "daemon-test".to_owned(),
                },
                &mut reply,
            )
            .unwrap();
            peer.write_all(&reply).expect("write reply");
        });

        let client = DaemonClient::connect_socket(&sock).expect("connect");
        assert_eq!(client.socket_path(), sock.as_path());
        client
            .send_ctrl(&CtrlRequest::Hello {
                protocol_ver: PROTOCOL_VERSION,
                request_id: 77,
                default_role: AttachRole::Desktop,
            })
            .expect("send_ctrl");
        client.send(&ToHelper::Clear { tab: 5 }).expect("send");

        server_thread.join().expect("server");

        // 先 poll PTY，再 poll_ctrl：交错到达的控制响应不会被丢弃。
        let mut got_hello = None;
        for _ in 0..50 {
            if let Poll::Message(msg) = client.poll() {
                got_hello = Some(msg);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(got_hello, Some(FromHelper::Hello { .. })));
        assert_eq!(
            client.poll_ctrl(),
            Some(CtrlResponse::HelloAck {
                request_id: 77,
                pid: 99,
                session_count: 1
            })
        );

        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn send_ctrl_and_wait_matching_preserves_unmatched_session_created() {
        let sock =
            std::env::temp_dir().join(format!("tinc-pty-client-match-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).expect("bind test socket");

        let server_thread = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            let mut dec = FrameDecoder::default();
            let mut buf = [0u8; 4096];
            loop {
                let n = peer.read(&mut buf).expect("read");
                if n == 0 {
                    break;
                }
                dec.push(&buf[..n]);
                if let Ok(Some(RawFrame::Ctrl(payload))) = dec.next_frame()
                    && let Ok(CtrlRequest::Attach {
                        request_id,
                        session_id,
                        ..
                    }) = decode_ctrl_request(&payload)
                {
                    let mut reply = Vec::new();
                    encode_ctrl_response(
                        &CtrlResponse::AttachResult {
                            request_id,
                            session_id,
                            result: Ok(()),
                        },
                        &mut reply,
                    )
                    .unwrap();
                    peer.write_all(&reply).expect("write attach reply");
                    break;
                }
            }
        });

        let client = DaemonClient::connect_socket(&sock).expect("connect");
        // 预先向 ctrl_inbox 塞入一条异步 SessionCreated，验证 attach 不会将其串帧消费。
        lock(&client.shared.0)
            .ctrl_inbox
            .push_back(CtrlResponse::SessionCreated {
                tab: 7,
                session_id: "s-async-7".to_owned(),
            });

        client
            .attach(
                "s-target-1",
                1,
                Size {
                    cols: 80,
                    rows: 24,
                    width: 0,
                    height: 0,
                },
                Duration::from_secs(2),
            )
            .expect("attach should match AttachResult");

        assert_eq!(
            client.poll_ctrl(),
            Some(CtrlResponse::SessionCreated {
                tab: 7,
                session_id: "s-async-7".to_owned(),
            })
        );

        server_thread.join().expect("server");
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn detach_ignores_stale_ack_with_wrong_request_id() {
        let sock = std::env::temp_dir().join(format!(
            "tinc-pty-client-ack-id-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).expect("bind test socket");
        let server_thread = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            let mut dec = FrameDecoder::default();
            let mut buf = [0u8; 4096];
            loop {
                let n = peer.read(&mut buf).expect("read");
                assert!(n > 0);
                dec.push(&buf[..n]);
                if let Ok(Some(RawFrame::Ctrl(payload))) = dec.next_frame()
                    && let Ok(CtrlRequest::Detach { request_id, .. }) =
                        decode_ctrl_request(&payload)
                {
                    let wrong_id = request_id.wrapping_add(1);
                    let mut reply = Vec::new();
                    encode_ctrl_response(
                        &CtrlResponse::Ack {
                            request_id: wrong_id,
                            ok: true,
                            reason: None,
                        },
                        &mut reply,
                    )
                    .unwrap();
                    encode_ctrl_response(
                        &CtrlResponse::Ack {
                            request_id,
                            ok: false,
                            reason: Some("correct request id".to_owned()),
                        },
                        &mut reply,
                    )
                    .unwrap();
                    peer.write_all(&reply)
                        .expect("write corrupted then correct ack");
                    break;
                }
            }
        });
        let client = DaemonClient::connect_socket(&sock).expect("connect");
        // 先到的 Ack 携带旧/错误 request_id：即使 ok=true 也不能被本次 detach 接受。
        let err = client
            .detach("s-target-1", Duration::from_secs(2))
            .unwrap_err();
        assert!(
            err.contains("correct request id"),
            "unexpected error: {err}"
        );
        server_thread.join().expect("server");
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn hello_and_attach_ignore_stale_responses_with_wrong_request_id() {
        let sock = std::env::temp_dir().join(format!(
            "tinc-pty-client-stale-hello-attach-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).expect("bind test socket");
        let server_thread = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            let mut dec = FrameDecoder::default();
            let mut buf = [0u8; 4096];
            let (mut saw_hello, mut saw_attach) = (false, false);
            while !(saw_hello && saw_attach) {
                let n = peer.read(&mut buf).expect("read");
                assert!(n > 0);
                dec.push(&buf[..n]);
                while let Some(frame) = dec.next_frame().expect("frame") {
                    let RawFrame::Ctrl(payload) = frame else {
                        continue;
                    };
                    match decode_ctrl_request(&payload).unwrap() {
                        CtrlRequest::Hello { request_id, .. } => {
                            saw_hello = true;
                            let stale = request_id.wrapping_add(1);
                            let mut reply = Vec::new();
                            encode_ctrl_response(
                                &CtrlResponse::HelloAck {
                                    request_id: stale,
                                    pid: 1,
                                    session_count: 0,
                                },
                                &mut reply,
                            )
                            .unwrap();
                            encode_ctrl_response(
                                &CtrlResponse::Ack {
                                    request_id: stale,
                                    ok: false,
                                    reason: Some("stale hello ack".to_owned()),
                                },
                                &mut reply,
                            )
                            .unwrap();
                            encode_ctrl_response(
                                &CtrlResponse::HelloAck {
                                    request_id,
                                    pid: 777,
                                    session_count: 3,
                                },
                                &mut reply,
                            )
                            .unwrap();
                            peer.write_all(&reply).expect("write hello replies");
                        }
                        CtrlRequest::Attach {
                            request_id,
                            session_id,
                            ..
                        } => {
                            saw_attach = true;
                            let stale = request_id.wrapping_add(1);
                            let mut reply = Vec::new();
                            encode_ctrl_response(
                                &CtrlResponse::AttachResult {
                                    request_id: stale,
                                    session_id: session_id.clone(),
                                    result: Err(AttachError::AlreadyAttached),
                                },
                                &mut reply,
                            )
                            .unwrap();
                            encode_ctrl_response(
                                &CtrlResponse::AttachResult {
                                    request_id,
                                    session_id,
                                    result: Ok(()),
                                },
                                &mut reply,
                            )
                            .unwrap();
                            peer.write_all(&reply).expect("write attach replies");
                        }
                        _ => {}
                    }
                }
            }
        });

        let client = DaemonClient::connect_socket(&sock).expect("connect");
        let (pid, session_count) = client
            .hello(Duration::from_secs(2))
            .expect("hello must ignore stale Ack/HelloAck with another request id");
        assert_eq!((pid, session_count), (777, 3));
        client
            .attach(
                "s-target-1",
                1,
                Size {
                    cols: 80,
                    rows: 24,
                    width: 0,
                    height: 0,
                },
                Duration::from_secs(2),
            )
            .expect("attach must ignore stale AttachResult with another request id");

        // 错误 request_id 的旧响应不能被消费，仍按到达顺序留在 ctrl_inbox 中。
        let stale: Vec<CtrlResponse> = std::iter::from_fn(|| client.poll_ctrl()).collect();
        assert_eq!(
            stale.len(),
            3,
            "stale responses should remain queued: {stale:?}"
        );
        assert!(matches!(stale[0], CtrlResponse::HelloAck { .. }));
        assert!(matches!(stale[1], CtrlResponse::Ack { ok: false, .. }));
        assert!(matches!(
            stale[2],
            CtrlResponse::AttachResult { result: Err(_), .. }
        ));

        server_thread.join().expect("server");
        let _ = std::fs::remove_file(&sock);
    }
}
