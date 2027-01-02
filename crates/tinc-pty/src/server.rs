//! `tinc pty-daemon` 单线程 `poll()` 守护进程服务端实现。
//!
//! 负责脱离 GUI 进程组常驻后台、托管本地 Unix PTY 与 `winc_pty::Terminal` 状态机，
//! 接受多 GUI 窗口通过 Unix Domain Socket 附加/分离、转发 `winc_pty::protocol` 帧与控制帧，
//! 并在全部会话与客户端空闲超时后自动退出清理 socket 与指针文件。

#![allow(unsafe_code)]

#[cfg(unix)]
mod conn;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod spawn;
#[cfg(all(test, unix))]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[cfg(unix)]
use std::collections::{BTreeMap, VecDeque};
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::time::Instant;

#[cfg(unix)]
use winc_pty::Terminal;
#[cfg(unix)]
use winc_pty::protocol::{
    Event, FromHelper, Line, MAGIC, Size, StartFailure, Theme, ToHelper, VERSION,
};

#[cfg(unix)]
use self::conn::ClientConn;
#[cfg(unix)]
use self::session::{HANGUP_GRACE, Session, Subscriber};
#[cfg(unix)]
use self::spawn::{inject_shell_integration, resolve_executable, spawn_unix_pty, user_login_shell};
#[cfg(unix)]
use super::protocol::{
    AttachError, AttachRole, CtrlRequest, CtrlResponse, PROTOCOL_VERSION, RawFrame, SessionInfo,
    active_pointer_path, daemon_socket_path, decode_ctrl_request, decode_pty_message,
};

#[cfg(unix)]
const READ_CHUNK: usize = 64 << 10;
#[cfg(unix)]
const READ_BUDGET: usize = 1 << 20;
#[cfg(unix)]
const BACKGROUND_BUDGET: usize = 8 << 10;
#[cfg(unix)]
const MAX_PENDING_INPUT: usize = 16 << 20;
/// 单个终端允许的最大列数/行数（防御畸形客户端用 `u16::MAX` 尺寸触发巨量终端分配）。
#[cfg(unix)]
const MAX_TERMINAL_COLS: u16 = 1000;
#[cfg(unix)]
const MAX_TERMINAL_ROWS: u16 = 400;

#[cfg(unix)]
fn feed_initial_output(term: &mut Terminal, replay: &[u8], banner: &[u8]) {
    if !replay.is_empty() {
        term.feed(replay);
        // 历史查询的应答不能写给新进程。只在回放边界丢弃，保留后续实时查询的应答。
        let _ = term.take_responses();
    }
    if !banner.is_empty() {
        term.feed(banner);
    }
}

/// 新建会话的初始尺寸钳制到安全范围（至少 1x1）；合法终端尺寸保持不变。
#[cfg(unix)]
fn clamp_terminal_size(size: Size) -> Size {
    Size {
        cols: size.cols.clamp(1, MAX_TERMINAL_COLS),
        rows: size.rows.clamp(1, MAX_TERMINAL_ROWS),
        width: size.width,
        height: size.height,
    }
}
/// 单次 `read_client` 最多处理的入站字节数；聊天型客户端分多轮消费，避免饿死其他会话。
const CLIENT_READ_BUDGET: usize = 256 << 10;
#[cfg(unix)]
const HISTORY_CHUNK: usize = 8 << 20;
#[cfg(unix)]
const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// listener.accept 持续失败（如 EMFILE/ENFILE）时的退避间隔，避免 poll 反复立即唤醒忙等。
#[cfg(unix)]
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);

/// 非强制性的 accept 错误（WouldBlock/Interrupted）不需要退避；其余错误短暂暂停监听。
#[cfg(unix)]
fn accept_backoff_delay(err: &io::Error) -> Option<Duration> {
    match err.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => None,
        _ => Some(ACCEPT_ERROR_BACKOFF),
    }
}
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
    /// 可选自定义 socket 路径（指定时跳过写入全局 `active-v<version>.path`，用于测试隔离）。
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
    /// 已退出但 `md_filter` 过滤输出尚未排空的会话：`Exited` 延后到过滤尾帧之后再下发。
    pending_exits: Vec<(u64, u16, i32)>,
    /// accept 持续失败后的退避截止时间；期间不监听 listener，避免空转占用 CPU。
    accept_backoff_until: Option<Instant>,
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
            pending_exits: Vec::new(),
            accept_backoff_until: None,
        }
    }

    fn queue_client_ctrl(&mut self, client_id: u64, resp: &CtrlResponse) {
        if let Some(c) = self.clients.get_mut(&client_id) {
            c.queue_ctrl(resp);
        }
    }

    fn queue_client_pty(&mut self, client_id: u64, msg: &FromHelper) {
        if let Some(c) = self.clients.get_mut(&client_id) {
            c.queue_pty(msg);
        }
    }

    fn queue_session_ack(&mut self, client_id: u64, found: bool, request_id: u32) {
        self.queue_client_ctrl(
            client_id,
            &CtrlResponse::Ack {
                request_id,
                ok: found,
                reason: (!found).then(|| "session not found".to_owned()),
            },
        );
    }

    fn find_session_by_tab(&self, client_id: u64, tab: u16) -> Option<String> {
        self.sessions
            .values()
            .find(|s| s.closing.is_none() && s.has_subscriber_tab(client_id, tab))
            .map(|s| s.session_id.clone())
    }

    fn session_for_tab(&self, client_id: u64, tab: u16) -> Option<&Session> {
        let sid = self.find_session_by_tab(client_id, tab)?;
        self.sessions.get(&sid)
    }

    fn session_for_tab_mut(&mut self, client_id: u64, tab: u16) -> Option<&mut Session> {
        let sid = self.find_session_by_tab(client_id, tab)?;
        self.sessions.get_mut(&sid)
    }

    fn accept_clients(&mut self, listener: &UnixListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    self.accept_backoff_until = None;
                    if stream.set_nonblocking(true).is_ok() {
                        let cid = self.next_client_id;
                        self.next_client_id += 1;
                        self.clients.insert(cid, ClientConn::new(stream));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    self.accept_backoff_until =
                        accept_backoff_delay(&err).map(|delay| Instant::now() + delay);
                    break;
                }
            }
        }
    }

    fn read_client(&mut self, client_id: u64) {
        let mut frames = Vec::new();
        let mut raw_pty_msgs = Vec::new();
        if let Some(client) = self.clients.get_mut(&client_id) {
            let mut read_bytes = 0usize;
            loop {
                match client.read_into(&mut self.buf) {
                    Ok(0) => {
                        client.closed = true;
                        break;
                    }
                    Ok(n) => {
                        read_bytes += n;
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
                        if client.closed || read_bytes >= CLIENT_READ_BUDGET {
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
            CtrlRequest::Hello {
                protocol_ver,
                request_id,
                default_role,
            } => {
                if protocol_ver != PROTOCOL_VERSION {
                    self.queue_client_ctrl(
                        client_id,
                        &CtrlResponse::Ack {
                            request_id,
                            ok: false,
                            reason: Some(format!(
                                "protocol mismatch: expected {PROTOCOL_VERSION}, got {protocol_ver}"
                            )),
                        },
                    );
                    return;
                }
                self.had_client = true;
                let session_count = self
                    .sessions
                    .values()
                    .filter(|s| s.closing.is_none())
                    .count();
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.default_role = default_role;
                    c.queue_ctrl(&CtrlResponse::HelloAck {
                        request_id,
                        pid: self.pid,
                        session_count,
                    });
                    c.queue_pty(&hello_pty_message());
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
                        attached: s.is_attached(),
                        title: s.title.clone(),
                        cwd: s.cwd.clone(),
                        cols: s.cols,
                        rows: s.rows,
                    })
                    .collect();
                self.queue_client_ctrl(client_id, &CtrlResponse::SessionList(list));
            }
            CtrlRequest::Attach {
                request_id,
                session_id,
                tab,
                cols,
                rows,
                pixel_w,
                pixel_h,
                role,
            } => {
                if let Some(sess) = self.sessions.get(&session_id) {
                    if sess.closing.is_some() {
                        self.queue_client_ctrl(
                            client_id,
                            &CtrlResponse::AttachResult {
                                request_id,
                                session_id,
                                result: Err(AttachError::SessionClosing),
                            },
                        );
                        return;
                    }
                } else {
                    self.queue_client_ctrl(
                        client_id,
                        &CtrlResponse::AttachResult {
                            request_id,
                            session_id,
                            result: Err(AttachError::SessionNotFound),
                        },
                    );
                    return;
                }
                // 先解绑该客户端同一 tab 上原先关联的其他会话。
                if let Some(prev_sid) = self.find_session_by_tab(client_id, tab)
                    && prev_sid != session_id
                    && let Some(prev) = self.sessions.get_mut(&prev_sid)
                {
                    prev.detach_client(client_id);
                }
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                let was_detached = !sess.is_attached();
                // 登记/更新本客户端订阅记录；全屏快照是初始帧不消耗 Credit，后续增量帧需回发 Credit。
                sess.attach_subscriber(client_id, tab, role);
                if cols > 0
                    && rows > 0
                    && (cols != sess.cols || rows != sess.rows)
                    && sess.can_resize(client_id)
                {
                    sess.resize(Size {
                        cols,
                        rows,
                        width: pixel_w,
                        height: pixel_h,
                    });
                }
                // 仅在由完全未附加转为首个订阅者时清空未消费增量帧，避免中途第二客户端加入时吞掉既有订阅者的脏行。
                if was_detached {
                    let _ = sess.term.take_frame();
                }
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
                let proc_name = proc_now
                    .map(|(_, name, elevated)| crate::protocol::encode_process_name(&name, elevated));
                if let Some(c) = self.clients.get_mut(&client_id) {
                    c.queue_ctrl(&CtrlResponse::AttachResult {
                        request_id,
                        session_id,
                        result: Ok(()),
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
                        c.queue_pty(&FromHelper::Exited {
                            tab,
                            code,
                            signal: None,
                        });
                    }
                }
            }
            CtrlRequest::Detach {
                session_id,
                request_id,
            } => {
                let (found, reason) = if let Some(sess) = self.sessions.get_mut(&session_id) {
                    if sess.detach_client(client_id) || !sess.is_attached() {
                        (true, None)
                    } else {
                        (
                            false,
                            Some("session is attached to another client".to_owned()),
                        )
                    }
                } else {
                    (false, Some("session not found".to_owned()))
                };
                self.queue_client_ctrl(
                    client_id,
                    &CtrlResponse::Ack {
                        request_id,
                        ok: found,
                        reason,
                    },
                );
            }
            CtrlRequest::Kill {
                session_id,
                request_id,
            } => {
                let mut peers = Vec::new();
                let found = if let Some(sess) = self.sessions.get_mut(&session_id) {
                    for sub in &sess.subscribers {
                        if sub.client_id != client_id {
                            peers.push((sub.client_id, sub.tab));
                        }
                    }
                    sess.initiate_kill();
                    true
                } else {
                    false
                };
                for (peer_cid, peer_tab) in peers {
                    self.queue_client_pty(peer_cid, &FromHelper::Disconnected { tab: peer_tab });
                }
                self.queue_session_ack(client_id, found, request_id);
            }
            CtrlRequest::PruneDetached { request_id } => {
                for sess in self.sessions.values_mut() {
                    if !sess.is_attached() && sess.closing.is_none() {
                        sess.initiate_kill();
                    }
                }
                self.queue_session_ack(client_id, true, request_id);
            }
            CtrlRequest::ReleaseClient {
                request_id,
                keep_sessions,
            } => {
                for sess in self.sessions.values_mut() {
                    if !sess.detach_client(client_id) {
                        continue;
                    }
                    // 若仍有其他客户端（如 tinc-web 或另一桌面窗口）订阅该会话，只解除本客户端订阅，绝不误杀。
                    if sess.is_attached() {
                        continue;
                    }
                    if sess.closing.is_some()
                        || !keep_sessions.iter().any(|sid| sid == &sess.session_id)
                    {
                        sess.initiate_kill();
                    }
                }
                self.queue_session_ack(client_id, true, request_id);
            }
            CtrlRequest::ReconcileDetached {
                request_id,
                keep_sessions,
                kill_busy_unclaimed,
            } => {
                for sess in self.sessions.values_mut() {
                    if sess.is_attached() || sess.closing.is_some() {
                        continue;
                    }
                    if keep_sessions.iter().any(|sid| sid == &sess.session_id) {
                        continue;
                    }
                    if kill_busy_unclaimed || !sess.is_busy() {
                        sess.initiate_kill();
                    }
                }
                self.queue_session_ack(client_id, true, request_id);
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
                    self.queue_client_pty(
                        client_id,
                        &FromHelper::Failed {
                            tab,
                            reason: StartFailure::Refused,
                            program: String::new(),
                            error: format!("terminal {tab} already exists"),
                        },
                    );
                    return;
                }
                // 初始终端尺寸同样来自客户端 u16；钳制后再交给 Terminal/openpty 分配。
                let size = clamp_terminal_size(size);
                let prog_bytes = program
                    .filter(|p| !p.is_empty())
                    .or_else(|| {
                        std::env::var_os("SHELL")
                            .filter(|s| !s.is_empty())
                            .map(|s| s.as_bytes().to_vec())
                    })
                    .or_else(user_login_shell)
                    .unwrap_or_else(|| b"/bin/sh".to_vec());
                let Some(resolved) = resolve_executable(&prog_bytes, &env) else {
                    self.queue_client_pty(
                        client_id,
                        &FromHelper::Failed {
                            tab,
                            reason: StartFailure::NotFound,
                            program: String::from_utf8_lossy(&prog_bytes).into_owned(),
                            error: String::new(),
                        },
                    );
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
                        feed_initial_output(&mut term, &replay, &banner);
                        let record_path = record
                            .filter(|r| !r.is_empty())
                            .map(|r| PathBuf::from(std::ffi::OsStr::from_bytes(&r)));
                        let record_save = record_path.is_some();
                        let spawn_role = self
                            .clients
                            .get(&client_id)
                            .map_or(AttachRole::Desktop, |c| c.default_role);
                        self.sessions.insert(
                            sid.clone(),
                            Session {
                                session_id: sid.clone(),
                                term,
                                master: Some(master),
                                child_pid: Some(child_pid),
                                subscribers: vec![Subscriber {
                                    client_id,
                                    tab,
                                    role: spawn_role,
                                    credit: true,
                                    needs_full: false,
                                }],
                                eof: false,
                                input: VecDeque::new(),
                                pasting: None,
                                pasting_owner: None,
                                title: String::new(),
                                cwd: effective_cwd,
                                last_status: None,
                                last_blocks: Vec::new(),
                                cols: size.cols,
                                rows: size.rows,
                                closing: None,
                                exited_code: None,
                                record_path,
                                record_save,
                                record_buf: VecDeque::new(),
                                last_process: None,
                                md_filter: crate::md_filter::MdFilter::new(),
                            },
                        );
                        self.queue_client_ctrl(
                            client_id,
                            &CtrlResponse::SessionCreated {
                                tab,
                                session_id: sid,
                            },
                        );
                    }
                    Err(err) => {
                        self.queue_client_pty(
                            client_id,
                            &FromHelper::Failed {
                                tab,
                                reason: StartFailure::Refused,
                                program: String::from_utf8_lossy(&prog_bytes).into_owned(),
                                error: err,
                            },
                        );
                    }
                }
            }
            ToHelper::Input { tab, bytes, rest } => {
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && sess.can_write_input(client_id)
                    && sess.master.is_some()
                    && !sess.eof
                    && sess.admit_input(client_id, bytes.len(), rest)
                {
                    sess.input.extend(bytes);
                    sess.write_input_nonblocking();
                }
            }
            ToHelper::Resize { tab, size } => {
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && sess.can_resize(client_id)
                {
                    sess.resize(size);
                }
            }
            ToHelper::Credit { tab } => {
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && let Some(sub) = sess.subscriber_mut(client_id)
                {
                    sub.credit = true;
                }
            }
            ToHelper::History {
                tab,
                id: request,
                start,
                end,
            } => {
                if let Some(sess) = self.session_for_tab(client_id, tab) {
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
                if let Some(sess) = self.session_for_tab(client_id, tab) {
                    let (first, lines) = sess.term.lines_between(start, end);
                    self.send_history_chunks(client_id, tab, request, first, lines);
                }
            }
            ToHelper::Clear { tab } => {
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && sess.can_write_input(client_id)
                {
                    sess.term.clear();
                }
            }
            ToHelper::Record { tab, save } => {
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && sess.can_write_input(client_id)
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
                let mut peers = Vec::new();
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && sess.can_write_input(client_id)
                {
                    for sub in &sess.subscribers {
                        if sub.client_id != client_id {
                            peers.push((sub.client_id, sub.tab));
                        }
                    }
                    sess.initiate_kill();
                }
                for (peer_cid, peer_tab) in peers {
                    self.queue_client_pty(peer_cid, &FromHelper::Disconnected { tab: peer_tab });
                }
            }
            ToHelper::Stop { tab } => {
                if let Some(sess) = self.session_for_tab_mut(client_id, tab)
                    && sess.can_write_input(client_id)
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
            // Winc 编辑器远端连接代理消息，Tinc 本地守护进程不承载远端 PTY 转发。
            ToHelper::SpawnRemote { .. } | ToHelper::Remote { .. } => {}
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

    /// 回收已退出的子进程并读取最后剩余输出；返回需在最终帧/事件之后发送的 `Exited` 通知。
    fn reap_children(&mut self) -> Vec<(u64, u16, i32)> {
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
            sess.term.process_exited();
            sess.child_pid = None;
            sess.master = None;
            sess.eof = true;
            sess.exited_code = Some(code);
            if sess.closing.is_none() {
                for sub in &sess.subscribers {
                    notifications.push((sub.client_id, sub.tab, code));
                }
            }
        }
        notifications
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
            } else if sess.exited_code.is_some() && !sess.is_attached() {
                // 已退出且无人附加的空壳会话直接回收，避免阻止守护进程空闲自退。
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
            if sess.eof {
                sess.finish_md_filter();
            }
            // 先处理终端自动回复（如 DA1/CPR 查询）写回 PTY。
            let responses = sess.term.take_responses();
            let reserved = sess.paste_reserved();
            if !responses.is_empty()
                && sess.master.is_some()
                && sess
                    .input
                    .len()
                    .saturating_add(responses.len())
                    .saturating_add(reserved)
                    <= MAX_PENDING_INPUT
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

            if !sess.is_attached() {
                // Detached 时保持终端状态最新，但丢弃中间帧 delta（附加时会下发全屏快照）。
                let _ = sess.term.take_frame();
                continue;
            }

            for event in &events {
                for sub in &sess.subscribers {
                    outgoing.push((
                        sub.client_id,
                        FromHelper::Event {
                            tab: sub.tab,
                            event: event.clone(),
                        },
                    ));
                }
            }
            if let Some(blocks) = blocks {
                let early = sess.term.renumbered();
                for sub in &sess.subscribers {
                    outgoing.push((
                        sub.client_id,
                        FromHelper::Blocks {
                            tab: sub.tab,
                            blocks: blocks.clone(),
                            early,
                        },
                    ));
                }
            }

            // 退出时最后一批输出不会再触发新的 Credit；即使当前 credit=false 或同步输出未结束，
            // 也要在 `Exited` 之前把最终增量帧取出来，避免自动关窗前丢失最后输出。
            let exiting = sess.exited_code.is_some();
            if !sess.term.syncing() || exiting {
                let any_delta_ready = sess
                    .subscribers
                    .iter()
                    .any(|s| !s.needs_full && (s.credit || exiting));
                if any_delta_ready && let Some(frame) = sess.term.take_frame() {
                    for sub in &mut sess.subscribers {
                        if sub.needs_full {
                            continue;
                        }
                        if sub.credit || exiting {
                            sub.credit = false;
                            outgoing.push((
                                sub.client_id,
                                FromHelper::Frame {
                                    tab: sub.tab,
                                    frame: frame.clone(),
                                },
                            ));
                        } else {
                            // 慢客户端暂未归还 Credit：不积压历史帧队列，仅标记待全量快照追平（O(1) 内存）。
                            sub.needs_full = true;
                        }
                    }
                }

                let any_catchup = sess
                    .subscribers
                    .iter()
                    .any(|s| s.needs_full && (s.credit || exiting));
                if any_catchup {
                    // `build_full_snapshot_frame` 只读当前终端全屏状态，不消费 `term.take_frame()`，
                    // 避免吞掉尚未下发给其他订阅者的增量脏行。
                    let snap = sess.build_full_snapshot_frame();
                    for sub in &mut sess.subscribers {
                        if sub.needs_full && (sub.credit || exiting) {
                            sub.needs_full = false;
                            sub.credit = false;
                            outgoing.push((
                                sub.client_id,
                                FromHelper::Frame {
                                    tab: sub.tab,
                                    frame: snap.clone(),
                                },
                            ));
                        }
                    }
                }
            }
        }
        for (cid, msg) in outgoing {
            self.queue_client_pty(cid, &msg);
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
                let name = crate::protocol::encode_process_name(&found.1, found.2);
                sess.last_process = Some(found);
                for sub in &sess.subscribers {
                    updates.push((sub.client_id, sub.tab, name.clone()));
                }
            }
        }
        for (cid, tab, name) in updates {
            self.queue_client_pty(cid, &FromHelper::Process { tab, name });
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
                    let budget = if sess.subscribers.iter().any(|s| s.credit) {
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
        // 按下一个真实期限睡眠：进程名轮询（200ms）或最近一个会话关闭期限。
        let now = Instant::now();
        let mut wait = PROCESS_POLL_INTERVAL;
        if let Some(at) = self.last_process_poll {
            wait = wait.min((at + PROCESS_POLL_INTERVAL).saturating_duration_since(now));
        }
        for sess in self.sessions.values() {
            if let Some(deadline) = sess.closing {
                wait = wait.min(deadline.saturating_duration_since(now));
            }
        }
        if let Some(until) = self.accept_backoff_until {
            wait = wait.min(until.saturating_duration_since(now));
        }
        let ms = wait.as_millis().min(PROCESS_POLL_INTERVAL.as_millis()) as i64;
        ms.clamp(1, libc::c_int::MAX as i64) as libc::c_int
    }

    fn tick_after_poll(&mut self) {
        let exited = self.reap_children();
        self.pending_exits.extend(exited);
        self.settle_closing();
        self.poll_foreground_processes();
        self.dispatch_session_outputs();
        // `Exited` 必须排在最终 Frame/Event/Blocks 之后：客户端据此自动关窗，过早到达会丢弃末帧。
        let mut pending = std::mem::take(&mut self.pending_exits);
        for (cid, tab, code) in pending.drain(..) {
            if self.find_session_by_tab(cid, tab).is_none() {
                // 会话已 Detach/断开或改挂到其他 tab：该客户端不再需要此通知。
                continue;
            }
            self.queue_client_pty(
                cid,
                &FromHelper::Exited {
                    tab,
                    code,
                    signal: None,
                },
            );
        }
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
            // 客户端断开仅解除自身订阅，绝不杀掉任何受管终端进程，也不影响其他并发订阅者！
            for sess in self.sessions.values_mut() {
                sess.detach_client(cid);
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
            let _ = self.reap_children();
            self.settle_closing();
            if self.sessions.is_empty() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(unix)]
fn hello_pty_message() -> FromHelper {
    FromHelper::Hello {
        magic: MAGIC,
        version: VERSION,
        build: winc_version::VERSION.to_owned(),
    }
}

/// 执行单次 `libc::poll`；被信号中断（`EINTR`）时返回 `Ok(false)` 提示调用方继续下一轮循环。
#[cfg(unix)]
fn poll_once(poll_fds: &mut [libc::pollfd], timeout_ms: libc::c_int) -> Result<bool, String> {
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
            return Ok(false);
        }
        return Err(format!("poll failed: {err}"));
    }
    Ok(true)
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

    let lock_path = sock_path.with_extension("lock");
    let daemon_lock = crate::acquire_process_lock(&lock_path)
        .ok_or_else(|| format!("acquire lock {} failed", lock_path.display()))?;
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

        // accept 持续失败时退避：用 fd=-1 让 poll 忽略 listener，直到退避截止再重新监听。
        if server
            .accept_backoff_until
            .is_some_and(|until| Instant::now() >= until)
        {
            server.accept_backoff_until = None;
        }
        let accept_paused = server.accept_backoff_until.is_some();
        poll_fds.push(libc::pollfd {
            fd: if accept_paused {
                -1
            } else {
                listener.as_raw_fd()
            },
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

        if !poll_once(&mut poll_fds, server.poll_timeout_ms())? {
            continue;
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
    daemon_lock.clean_exit();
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
        conn.queue_pty(&hello_pty_message());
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

            if !poll_once(&mut poll_fds, server.poll_timeout_ms())? {
                continue;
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
