//! `tinc-pty` 辅助进程生命周期、事件轮询、环境变量与终端主题同步。

use crate::i18n::tr;
use tinc_pty::client::DaemonClient;
use tinc_pty::protocol::{CtrlRequest, CtrlResponse};
use super::*;

/// 单个窗格应使用的底层传输路由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PaneRoute {
    /// 直连 `tinc-pty` 管道（普通本地窗格，以及所有 `herdr-core` 窗格——严格不嵌套进 `tinc-pty --daemon`）。
    Pipe,
    /// 走 `tinc pty-daemon` 保活连接（`socket` 为 `Some` 时优先回连历史 daemon，否则连当前活跃 daemon）。
    Daemon { socket: Option<String> },
}

/// 纯函数判定单个窗格的传输路由（严格保证 `hc` 窗格永不嵌套进 `pty-daemon`）。
pub(crate) fn resolve_pane_route(
    backend: hc::TerminalBackend,
    local_keep_alive: hc::LocalKeepAlive,
    has_hc: bool,
    saved_daemon_session: Option<&str>,
    saved_daemon_socket: Option<&str>,
) -> PaneRoute {
    if has_hc {
        return PaneRoute::Pipe;
    }
    if saved_daemon_session.is_some_and(|s| !s.is_empty()) {
        return PaneRoute::Daemon {
            socket: saved_daemon_socket
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        };
    }
    if backend == hc::TerminalBackend::Local && local_keep_alive != hc::LocalKeepAlive::Off {
        return PaneRoute::Daemon { socket: None };
    }
    PaneRoute::Pipe
}

/// 纯函数判定优雅关窗/退出时某个 `pty-daemon` 窗格是否应保留在后台（Detach）还是立即结束（Kill）。
pub(crate) fn should_keep_daemon_session(
    mode: hc::LocalKeepAlive,
    is_busy: bool,
    is_ended: bool,
) -> bool {
    if is_ended {
        return false;
    }
    match mode {
        hc::LocalKeepAlive::Off => false,
        hc::LocalKeepAlive::BusyOnly => is_busy,
        hc::LocalKeepAlive::All => true,
    }
}

/// 同窗混排与跨版本升级共存的副传输连接池与窗格会话元数据（装箱挂载于 `TincApp`，仅占 8 B）。
#[derive(Default)]
pub(crate) struct DaemonPool {
    /// 当主传输为 `Daemon` 时，按需惰性拉起的副 `Pipe` 客户端（专供同窗 `herdr-core` 或普通窗格使用）。
    pub(crate) aux_pipe: Option<Client>,
    /// 副守护进程连接表（按 socket 路径索引，支持 `Pipe` 主窗混排保活窗格及跨版本升级回连旧 daemon）。
    pub(crate) aux_daemons: HashMap<PathBuf, DaemonClient>,
    /// 每个保活窗格绑定的 `(session_id, socket_path)`（与 `hc_panes` 严格互斥）。
    pub(crate) pane_sessions: HashMap<u16, (String, String)>,
    /// 每个窗格的传输路由表：`None` 表示走 `Pipe`，`Some(path)` 表示走指定 socket 的 `Daemon`。
    pub(crate) pane_routes: HashMap<u16, Option<PathBuf>>,
}

/// 终端辅助进程通信传输层：直连管道（`tinc-pty` 子进程）或常驻守护进程（`tinc-pty --daemon`）。
pub(crate) enum PtyTransport {
    /// 直连子进程 stdio 管道（默认模式，零额外开销）。
    Pipe(Client),
    /// 经由本地 Unix Domain Socket 连接常驻守护进程（装箱以维持 `TincApp` 紧凑内存布局）。
    Daemon(Box<DaemonClient>),
}

impl PtyTransport {
    /// 发送一条 `winc_pty::protocol::ToHelper` 消息。
    pub(crate) fn send(&self, message: &ToHelper) {
        match self {
            Self::Pipe(client) => client.send(message),
            Self::Daemon(client) => {
                let _ = client.send(message);
            }
        }
    }

    /// 非阻塞轮询下一条 `winc_pty::protocol::FromHelper` 消息。
    pub(crate) fn poll(&self) -> Poll {
        match self {
            Self::Pipe(client) => client.poll(),
            Self::Daemon(client) => client.poll(),
        }
    }

    /// 非阻塞轮询一条守护进程控制响应（`Pipe` 模式恒返回 `None`）。
    pub(crate) fn poll_ctrl(&self) -> Option<CtrlResponse> {
        match self {
            Self::Pipe(_) => None,
            Self::Daemon(client) => client.poll_ctrl(),
        }
    }

    /// 若为 `Daemon` 模式则返回当前连接的 Unix Socket 路径。
    pub(crate) fn socket_path(&self) -> Option<&Path> {
        match self {
            Self::Pipe(_) => None,
            Self::Daemon(client) => Some(client.socket_path()),
        }
    }

    /// 当前连接是否走守护进程模式。
    #[allow(dead_code)]
    pub(crate) const fn is_daemon(&self) -> bool {
        matches!(self, Self::Daemon(_))
    }
}

impl TincApp {
    /// 是否存在至少一个活跃的终端传输通道（主传输、副 `Pipe` 或副 `Daemon`）。
    pub(crate) fn has_any_transport(&self) -> bool {
        self.client.is_some()
            || self.daemon_pool.aux_pipe.is_some()
            || !self.daemon_pool.aux_daemons.is_empty()
    }

    /// 按 socket 路径查找对应的 `DaemonClient`（统一主传输与副守护进程连接池）。
    pub(super) fn daemon_client_for_socket(&self, sock: &Path) -> Option<&DaemonClient> {
        if let Some(PtyTransport::Daemon(dc)) = &self.client
            && dc.socket_path() == sock
        {
            return Some(dc);
        }
        self.daemon_pool.aux_daemons.get(sock)
    }

    /// 向所有活跃传输通道（主传输、副 `Pipe` 与全部副 `Daemon`）广播当前终端主题。
    pub(super) fn broadcast_theme(&self) {
        let msg = ToHelper::Theme(pty_theme(&self.terminal_palette));
        if let Some(client) = &self.client {
            client.send(&msg);
        }
        if let Some(pipe) = &self.daemon_pool.aux_pipe {
            pipe.send(&msg);
        }
        for dc in self.daemon_pool.aux_daemons.values() {
            let _ = dc.send(&msg);
        }
    }

    /// 启动主终端传输层：本地启用保活（`BusyOnly` / `All`）时优先连接或拉起 `tinc-pty --daemon`（失败时平滑回退直连管道）。
    pub fn start_helper(&mut self) {
        if self.client.is_some() || self.prewarm_pending {
            return;
        }
        let Some(path) = helper_path() else {
            self.show_notice_level(
                NoticeLevel::Error,
                tr(
                    "未找到 tinc-pty（请先构建 tinc-pty 或设置环境变量 TINC_PTY）",
                    "tinc-pty not found (build tinc-pty or set TINC_PTY)",
                )
                .to_owned(),
            );
            return;
        };
        if self.hc_config.backend == hc::TerminalBackend::Local
            && self.hc_config.local_keep_alive != hc::LocalKeepAlive::Off
            && let Ok(dc) =
                DaemonClient::connect_or_spawn_with_wake(&path, Some(Arc::clone(&self.wake)))
            && dc.hello(Duration::from_secs(2)).is_ok()
        {
            let transport = PtyTransport::Daemon(Box::new(dc));
            transport.send(&ToHelper::Theme(pty_theme(&self.terminal_palette)));
            self.client = Some(transport);
            self.crashed = false;
            self.dismiss_notice();
            return;
        }
        let wake = Arc::clone(&self.wake);
        match Client::start(&path, move || wake()) {
            Ok(client) => {
                let transport = PtyTransport::Pipe(client);
                transport.send(&ToHelper::Theme(pty_theme(&self.terminal_palette)));
                self.client = Some(transport);
                self.crashed = false;
                self.dismiss_notice();
            }
            Err(err) => {
                self.show_notice_level(
                    NoticeLevel::Error,
                    crate::i18n::tr_fmt!("启动 tinc-pty 失败：{err}", "Failed to launch tinc-pty: {err}"),
                );
            }
        }
    }

    /// 接收后台 `tinc-pty` 预热结果并完成非阻塞挂接；若后台预热失败则回退到常规 `start_helper()`。
    pub(crate) fn finish_prewarm(&mut self, transport: Option<PtyTransport>) {
        if !self.prewarm_pending {
            return;
        }
        self.prewarm_pending = false;
        if self.client.is_some() || self.is_settings_window || self.should_close {
            return;
        }
        if let Some(transport) = transport {
            self.client = Some(transport);
            self.crashed = false;
            self.broadcast_theme();
            self.poll_terminal();
        } else {
            self.start_helper();
            if self.has_any_transport() {
                self.poll_terminal();
            }
        }
    }

    /// 确保存在可用的直连 `Pipe` 传输（主传输已是 `Pipe` 时直接复用，否则按需惰性拉起 `aux_pipe`）。
    ///
    /// 供 `herdr-core` 窗格使用，严格保证 `hc attach` 永不嵌套进 `tinc pty-daemon`。
    pub(super) fn ensure_pipe_transport(&mut self) -> bool {
        if matches!(self.client, Some(PtyTransport::Pipe(_))) || self.daemon_pool.aux_pipe.is_some()
        {
            return true;
        }
        let Some(path) = helper_path() else {
            return false;
        };
        let wake = Arc::clone(&self.wake);
        match Client::start(&path, move || wake()) {
            Ok(client) => {
                client.send(&ToHelper::Theme(pty_theme(&self.terminal_palette)));
                if self.client.is_none() {
                    self.client = Some(PtyTransport::Pipe(client));
                } else {
                    self.daemon_pool.aux_pipe = Some(client);
                }
                true
            }
            Err(_) => false,
        }
    }

    /// 强制通过直连 `Pipe` 发送消息（专供 `hc` 窗格与非保活路径使用）。
    pub(super) fn send_to_pipe(&self, msg: &ToHelper) {
        if let Some(PtyTransport::Pipe(client)) = &self.client {
            client.send(msg);
        } else if let Some(client) = &self.daemon_pool.aux_pipe {
            client.send(msg);
        }
    }

    /// 确保存在到指定 socket（或当前活跃 `tinc pty-daemon`）的连接，返回实际连接的 socket 路径。
    pub(super) fn ensure_daemon_transport(&mut self, socket: Option<&str>) -> Option<PathBuf> {
        if let Some(sock_str) = socket {
            let target = PathBuf::from(sock_str);
            if self
                .client
                .as_ref()
                .and_then(PtyTransport::socket_path)
                .is_some_and(|p| p == target)
            {
                return Some(target);
            }
            if self.daemon_pool.aux_daemons.contains_key(&target) {
                return Some(target);
            }
            let dc = DaemonClient::connect_socket_with_wake(
                &target,
                Some(Arc::clone(&self.wake)),
            )
            .ok()?;
            dc.hello(Duration::from_secs(1)).ok()?;
            let _ = dc.send(&ToHelper::Theme(pty_theme(&self.terminal_palette)));
            self.daemon_pool.aux_daemons.insert(target.clone(), dc);
            return Some(target);
        }
        if let Some(path) = self.client.as_ref().and_then(PtyTransport::socket_path) {
            return Some(path.to_path_buf());
        }
        // 主传输为 `Pipe`（如运行中才开启保活）时，优先复用已在 `aux_daemons` 中的活跃守护进程连接，
        // 避免新建连接覆盖旧句柄导致同窗已有保活标签意外 Detach。
        if let Some(active_sock) = tinc_pty::client::read_active_socket_path()
            && self.daemon_pool.aux_daemons.contains_key(&active_sock)
        {
            return Some(active_sock);
        }
        let helper_bin = helper_path()?;
        let dc =
            DaemonClient::connect_or_spawn_with_wake(&helper_bin, Some(Arc::clone(&self.wake)))
                .ok()?;
        dc.hello(Duration::from_secs(2)).ok()?;
        let _ = dc.send(&ToHelper::Theme(pty_theme(&self.terminal_palette)));
        let path = dc.socket_path().to_path_buf();
        if self.client.is_none() {
            self.client = Some(PtyTransport::Daemon(Box::new(dc)));
        } else {
            self.daemon_pool
                .aux_daemons
                .entry(path.clone())
                .or_insert(dc);
        }
        Some(path)
    }

    /// 按窗格所属传输通道发送 `ToHelper`（支持同窗混排 `Daemon` + `Pipe` + 多版本旧 daemon）。
    pub(super) fn send_to_pane_transport(&self, pane_id: u16, msg: &ToHelper) {
        if let Some(route) = self.daemon_pool.pane_routes.get(&pane_id) {
            match route {
                None => {
                    self.send_to_pipe(msg);
                    return;
                }
                Some(sock) => {
                    if let Some(dc) = self.daemon_client_for_socket(sock) {
                        let _ = dc.send(msg);
                        return;
                    }
                }
            }
        }
        if let Some(client) = &self.client {
            client.send(msg);
        }
    }

    /// 统一处理来自主传输、副 `Pipe` 与副 `Daemon` 的单条 `FromHelper` 消息（含 perf 统计与失效标记）。
    fn process_polled_message(
        &mut self,
        msg: FromHelper,
        changed: &mut bool,
        invalidate_panel: &mut bool,
        frame_only_msg: &mut bool,
    ) {
        if matches!(msg, FromHelper::Frame { .. }) {
            *frame_only_msg = true;
        } else {
            *invalidate_panel = true;
        }
        if self.perf.is_some()
            && let Some((tab_id, is_frame_meta)) = pty_msg_meta(&msg)
        {
            let is_active = self.is_pane_in_active_tab(tab_id);
            if let Some(perf) = &mut self.perf {
                perf.record_pty_msg(is_frame_meta, is_active);
            }
        }
        if self.handle_message(msg) {
            *changed = true;
        }
    }

    /// 尝试将已保存的 `daemon_session` 附加回指定窗格；失败（例如旧 daemon 已退出或系统重启）时返回 `false`。
    pub(super) fn try_attach_daemon_pane(
        &mut self,
        pane_id: u16,
        session_id: &str,
        socket: Option<&str>,
        size: Size,
    ) -> bool {
        let Some(sock_path) = self.ensure_daemon_transport(socket) else {
            return false;
        };
        let Some(dc) = self.daemon_client_for_socket(&sock_path) else {
            return false;
        };
        let attach_res = dc.attach(session_id, pane_id, size, Duration::from_secs(2));
        if attach_res.is_ok() {
            self.daemon_pool.pane_routes.insert(pane_id, Some(sock_path.clone()));
            self.daemon_pool.pane_sessions.insert(
                pane_id,
                (session_id.to_owned(), sock_path.to_string_lossy().into_owned()),
            );
            true
        } else {
            false
        }
    }

    /// 按路由决定将本地窗格 `Spawn` 发送到 `Daemon` 或 `Pipe`（`Daemon` 连接失败时自动回退 `Pipe`）。
    pub(super) fn spawn_local_on_routed_transport(&mut self, pane_id: u16, msg: &ToHelper) {
        let route = resolve_pane_route(
            self.hc_config.backend,
            self.hc_config.local_keep_alive,
            false,
            None,
            None,
        );
        if let PaneRoute::Daemon { socket } = route
            && let Some(sock_path) = self.ensure_daemon_transport(socket.as_deref())
        {
            self.daemon_pool.pane_routes.insert(pane_id, Some(sock_path));
            self.send_to_pane_transport(pane_id, msg);
            return;
        }
        if self.ensure_pipe_transport() {
            self.daemon_pool.pane_routes.insert(pane_id, None);
            self.send_to_pipe(msg);
        } else if let Some(client) = &self.client {
            client.send(msg);
        }
    }

    /// 判定优雅关窗/退出时指定窗格的 `pty-daemon` 会话是否应保留（Detach）；返回 `false` 时应回收（Kill）。
    pub(super) fn should_keep_daemon_pane_on_close(&self, pane: &TermTab) -> bool {
        let is_busy = self.busy_pane_confirm_title(pane).is_some()
            || ipc_ops::detect_agent_name(pane).is_some();
        should_keep_daemon_session(
            self.hc_config.local_keep_alive,
            is_busy,
            pane.ended.is_some(),
        )
    }

    /// 退出收尾前为刚发出的 `Spawn` 留出短暂窗口：排空迟到的 `SessionCreated`，
    /// 避免快照漏掉新保活窗格、清理阶段又因映射缺失而留下孤儿会话。
    pub(crate) fn await_pending_daemon_sessions(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            self.drain_daemon_ctrl_events();
            let pending = self.tabs.iter().flat_map(|tab| tab.panes()).any(|pane| {
                pane.ended.is_none()
                    && !self.daemon_pool.pane_sessions.contains_key(&pane.id)
                    && matches!(self.daemon_pool.pane_routes.get(&pane.id), Some(Some(_)))
            });
            if !pending || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.drain_daemon_ctrl_events();
    }

    /// 优雅关窗或 `⌘Q` 退出时（在 `save_state()` 之后调用）：按 `LocalKeepAlive` 策略清理无需保留的空闲/已退出 daemon 会话。
    ///
    /// 逐条确认 `Kill` 后直接释放空闲连接；`tinc-pty --daemon` 在无存活会话且无活跃客户端时会自动立即退出。
    pub(crate) fn cleanup_daemon_sessions_on_close(&mut self, force_kill_all: bool) {
        self.drain_daemon_ctrl_events();
        let kill_all = force_kill_all || self.config.terminal_restore_session == Some(false);
        let to_kill: Vec<u16> = self
            .daemon_pool
            .pane_sessions
            .keys()
            .copied()
            .filter(|&pane_id| {
                kill_all
                    || !self
                        .pane_by_id(pane_id)
                        .is_some_and(|p| self.should_keep_daemon_pane_on_close(p))
            })
            .collect();
        for pane_id in to_kill {
            if let Some((session_id, sock_str)) = self.daemon_pool.pane_sessions.remove(&pane_id) {
                let sock = PathBuf::from(&sock_str);
                if let Some(dc) = self.daemon_client_for_socket(&sock) {
                    let _ = dc.kill(&session_id, Duration::from_millis(200));
                }
                self.daemon_pool.pane_routes.remove(&pane_id);
            }
        }
        if !force_kill_all {
            if matches!(self.client, Some(PtyTransport::Daemon(_))) {
                self.client = None;
                self.ready = false;
            }
            self.daemon_pool.aux_daemons.clear();
        }
    }

    /// 释放已不再持有任何保活会话或待创建路由的空闲 daemon 连接；连接断开后无会话的 `tinc-pty --daemon` 将自动退出。
    pub(crate) fn release_idle_daemon_transports(&mut self) {
        // 仍有窗格的崩溃回放在后台等待发送 Spawn 时，保留路由和守护进程连接。
        if !self.pending_replays.is_empty() {
            return;
        }
        self.drain_daemon_ctrl_events();
        let active_sockets: HashSet<&str> = self
            .daemon_pool
            .pane_sessions
            .values()
            .map(|(_, sock)| sock.as_str())
            .collect();
        let has_deferred_on = |sock: Option<&Path>| {
            self.deferred_tab_spawns.iter().any(|batch| {
                batch.panes.iter().any(|item| {
                    let tabs::DeferredPaneSpawn::Local {
                        pane_id,
                        daemon_session,
                        daemon_socket,
                        ..
                    } = item
                    else {
                        return false;
                    };
                    let exists = self
                        .tabs
                        .iter()
                        .flat_map(|t| t.panes())
                        .any(|p| p.id == *pane_id);
                    if !exists {
                        return false;
                    }
                    match sock {
                        Some(target) => daemon_socket
                            .as_deref()
                            .is_some_and(|s| Path::new(s) == target),
                        None => {
                            daemon_session.is_some()
                                || (self.hc_config.backend == hc::TerminalBackend::Local
                                    && self.hc_config.local_keep_alive != hc::LocalKeepAlive::Off)
                        }
                    }
                })
            })
        };
        let has_route_on = |sock: Option<&Path>| {
            self.tabs.iter().flat_map(|t| t.panes()).any(|p| {
                p.ended.is_none()
                    && !self.hc_panes.contains_key(&p.id)
                    && match (sock, self.daemon_pool.pane_routes.get(&p.id)) {
                        (Some(target), Some(Some(r))) => r.as_path() == target,
                        (None, Some(Some(_))) => true,
                        _ => false,
                    }
            })
        };
        self.daemon_pool.aux_daemons.retain(|sock, _| {
            active_sockets.contains(sock.to_string_lossy().as_ref())
                || has_route_on(Some(sock))
                || has_deferred_on(Some(sock))
        });
        if self.daemon_pool.pane_sessions.is_empty()
            && !has_route_on(None)
            && !has_deferred_on(None)
            && matches!(self.client, Some(PtyTransport::Daemon(_)))
        {
            if let Some(pipe) = self.daemon_pool.aux_pipe.take() {
                // 同窗仍有存活的 Pipe/Herdr 窗格时将其提升为主传输，保持 `self.ready = true`（避免阻塞缩放/新建）。
                self.client = Some(PtyTransport::Pipe(pipe));
            } else {
                self.client = None;
                self.ready = false;
            }
        }
    }

    /// 显式关闭单个窗格（`⌘W` / 关闭标签 / IPC `tinc close`）：保活窗格发送 `Kill`，普通窗格发送 `ToHelper::Close`。
    ///
    /// 当关闭的是该守护进程连接上的最后一个已知保活窗格时，同步等待一次 `Ack` 屏障，
    /// 保证此前批量发出的非阻塞 `Kill` / `Close` 帧均已由守护进程处理完毕，再释放空闲连接。
    pub(super) fn kill_or_close_pane_transport(&mut self, pane_id: u16, had_output: bool) {
        self.drain_daemon_ctrl_events();
        if had_output {
            self.send_to_pane_transport(
                pane_id,
                &ToHelper::Record {
                    tab: pane_id,
                    save: false,
                },
            );
        }
        if let Some((session_id, sock_str)) = self.daemon_pool.pane_sessions.remove(&pane_id) {
            let last_on_socket = !self
                .daemon_pool
                .pane_sessions
                .values()
                .any(|(_, s)| s == &sock_str);
            let sock = PathBuf::from(&sock_str);
            if let Some(dc) = self.daemon_client_for_socket(&sock) {
                if last_on_socket {
                    let _ = dc.kill(&session_id, Duration::from_millis(200));
                } else {
                    let _ = dc.send_ctrl(&CtrlRequest::Kill {
                        session_id,
                        request_id: tinc_pty::client::next_ctrl_request_id(),
                    });
                }
            }
        } else {
            self.send_to_pane_transport(pane_id, &ToHelper::Close { tab: pane_id });
            if let Some(Some(sock)) = self.daemon_pool.pane_routes.get(&pane_id) {
                let sock_str = sock.to_string_lossy();
                let last_on_socket = !self
                    .daemon_pool
                    .pane_sessions
                    .values()
                    .any(|(_, s)| s.as_str() == sock_str.as_ref());
                if last_on_socket && let Some(dc) = self.daemon_client_for_socket(sock) {
                    let _ = dc.hello(Duration::from_millis(200));
                }
            }
        }
        self.daemon_pool.pane_routes.remove(&pane_id);
        self.release_idle_daemon_transports();
    }

    /// 处理守护进程控制响应（记录 `SessionCreated` 映射到 `daemon_pool.pane_sessions`）。
    pub(super) fn drain_daemon_ctrl_events(&mut self) {
        let mut created: Vec<(u16, String, String)> = Vec::new();
        if let Some(client) = &self.client
            && let Some(sock) = client.socket_path().map(|p| p.to_string_lossy().into_owned())
        {
            while let Some(resp) = client.poll_ctrl() {
                if let CtrlResponse::SessionCreated { tab, session_id } = resp {
                    created.push((tab, session_id, sock.clone()));
                }
            }
        }
        for (sock_path, dc) in &self.daemon_pool.aux_daemons {
            let sock = sock_path.to_string_lossy().into_owned();
            while let Some(resp) = dc.poll_ctrl() {
                if let CtrlResponse::SessionCreated { tab, session_id } = resp {
                    created.push((tab, session_id, sock.clone()));
                }
            }
        }
        if !created.is_empty() {
            let mut recorded = false;
            for (tab, session_id, sock) in created {
                match self.pane_by_id(tab) {
                    None => {
                        // 窗格在 `SessionCreated` 到达前已关闭：补发 `Kill` 避免孤儿会话残留。
                        let sock_path = PathBuf::from(&sock);
                        if let Some(dc) = self.daemon_client_for_socket(&sock_path) {
                            let _ = dc.send_ctrl(&CtrlRequest::Kill {
                        session_id,
                        request_id: tinc_pty::client::next_ctrl_request_id(),
                    });
                        }
                    }
                    Some(pane) if pane.ended.is_none() && !self.hc_panes.contains_key(&tab) => {
                        self.daemon_pool
                            .pane_sessions
                            .insert(tab, (session_id, sock));
                        recorded = true;
                    }
                    Some(_) => {}
                }
            }
            if recorded {
                self.mark_state_dirty();
            }
        }
    }

    /// 统一处理主/副传输通道异常关闭：标记受影响本地窗格为 `Disconnected`、对 `Pipe` 上托管的 `herdr-core` 窗格触发重连复查，
    /// 并仅在所有传输通道均不可用时置 `self.crashed = true`（避免同窗混排时锁死仍存活的其他传输窗格）。
    fn handle_transport_closed(
        &mut self,
        was_pipe: bool,
        closed_sock: Option<&Path>,
        include_unrouted: bool,
    ) -> bool {
        let mut affected_local = Vec::new();
        let mut affected_hc = Vec::new();
        for tab in &self.tabs {
            for pane in tab.panes() {
                if pane.ended.is_some() {
                    continue;
                }
                let belongs = match self.daemon_pool.pane_routes.get(&pane.id) {
                    Some(None) => was_pipe,
                    Some(Some(sock)) => closed_sock.is_some_and(|s| s == sock.as_path()),
                    None => include_unrouted,
                };
                if !belongs {
                    continue;
                }
                if self.hc_panes.contains_key(&pane.id) {
                    if was_pipe {
                        affected_hc.push(pane.id);
                    }
                } else {
                    affected_local.push(pane.id);
                }
            }
        }
        let mut changed = false;
        for pid in affected_local {
            if let Some(pane) = self.pane_by_id_mut(pid)
                && pane.ended.is_none()
            {
                pane.ended = Some(TabEnd::Disconnected);
                changed = true;
            }
            self.daemon_pool.pane_sessions.remove(&pid);
            self.daemon_pool.pane_routes.remove(&pid);
        }
        for pid in affected_hc {
            self.daemon_pool.pane_routes.remove(&pid);
            self.on_hc_attach_exited(pid);
            changed = true;
        }
        if !self.has_any_transport() {
            self.crashed = true;
            self.clear_all_inline_agents();
        }
        changed
    }

    /// 收取辅助进程与保活守护进程发来的待处理消息（所有传输共享单轮 5ms 时间片预算）。
    pub fn poll_terminal(&mut self) {
        const POLL_BUDGET: Duration = Duration::from_millis(5);
        const PANEL_FRAME_INVAL_INTERVAL: Duration = Duration::from_millis(150);

        self.drain_daemon_ctrl_events();
        let mut changed = false;
        let mut invalidate_panel = false;
        let mut frame_only_msg = false;
        let started = Instant::now();
        let mut count = 0usize;
        let mut hit_budget = false;
        while let Some(poll) = self.client.as_ref().map(PtyTransport::poll) {
            match poll {
                Poll::Message(msg) => {
                    self.process_polled_message(
                        msg,
                        &mut changed,
                        &mut invalidate_panel,
                        &mut frame_only_msg,
                    );
                    count += 1;
                    if count & 31 == 0 && started.elapsed() >= POLL_BUDGET {
                        hit_budget = true;
                        break;
                    }
                }
                Poll::Empty => break,
                Poll::Closed => {
                    invalidate_panel = true;
                    let closed_sock = self
                        .client
                        .as_ref()
                        .and_then(PtyTransport::socket_path)
                        .map(Path::to_path_buf);
                    let was_pipe = matches!(self.client, Some(PtyTransport::Pipe(_)));
                    self.client = None;
                    self.ready = false;
                    self.handle_transport_closed(was_pipe, closed_sock.as_deref(), true);
                    changed = true;
                    break;
                }
            }
        }
        // 共享同一时间片预算轮询副 Pipe 与副 Daemon 连接（同窗混排或升级共存场景）。
        if !hit_budget && self.daemon_pool.aux_pipe.is_some() {
            while let Some(poll) = self.daemon_pool.aux_pipe.as_ref().map(Client::poll) {
                match poll {
                    Poll::Message(msg) => {
                        self.process_polled_message(
                            msg,
                            &mut changed,
                            &mut invalidate_panel,
                            &mut frame_only_msg,
                        );
                        count += 1;
                        if count & 31 == 0 && started.elapsed() >= POLL_BUDGET {
                            hit_budget = true;
                            break;
                        }
                    }
                    Poll::Empty => break,
                    Poll::Closed => {
                        self.daemon_pool.aux_pipe = None;
                        if self.handle_transport_closed(true, None, false) {
                            changed = true;
                            invalidate_panel = true;
                        }
                        break;
                    }
                }
            }
        }
        if !hit_budget && !self.daemon_pool.aux_daemons.is_empty() {
            let aux_keys: Vec<PathBuf> = self.daemon_pool.aux_daemons.keys().cloned().collect();
            let mut dead_keys = Vec::new();
            'aux: for key in aux_keys {
                while let Some(poll) = self.daemon_pool.aux_daemons.get(&key).map(DaemonClient::poll)
                {
                    match poll {
                        Poll::Message(msg) => {
                            self.process_polled_message(
                                msg,
                                &mut changed,
                                &mut invalidate_panel,
                                &mut frame_only_msg,
                            );
                            count += 1;
                            if count & 31 == 0 && started.elapsed() >= POLL_BUDGET {
                                hit_budget = true;
                                break 'aux;
                            }
                        }
                        Poll::Empty => break,
                        Poll::Closed => {
                            dead_keys.push(key);
                            break;
                        }
                    }
                }
            }
            for k in dead_keys {
                self.daemon_pool.aux_daemons.remove(&k);
                if self.handle_transport_closed(false, Some(&k), false) {
                    changed = true;
                    invalidate_panel = true;
                }
            }
        }
        self.drain_daemon_ctrl_events();
        if hit_budget {
            (self.wake)();
        }
        if invalidate_panel {
            self.invalidate_agent_panel_cache();
            self.last_agent_panel_frame_inval = None;
            self.agent_panel_inval_due = None;
        } else if frame_only_msg {
            let now = Instant::now();
            if self
                .last_agent_panel_frame_inval
                .is_none_or(|t| now.duration_since(t) >= PANEL_FRAME_INVAL_INTERVAL)
            {
                self.invalidate_agent_panel_cache();
                self.last_agent_panel_frame_inval = Some(now);
                self.agent_panel_inval_due = None;
                if !changed {
                    let outcome = self.sync_agent_snapshots();
                    if outcome.needs_redraw(
                        self.agent_panel.open || self.agent_panel.popover_anchor.is_some(),
                    ) {
                        changed = true;
                    }
                }
            } else if self.agent_panel_inval_due.is_none()
                && let Some(last) = self.last_agent_panel_frame_inval
            {
                self.agent_panel_inval_due = Some(last + PANEL_FRAME_INVAL_INTERVAL);
            }
        }
        if self.poll_hc_events() {
            self.invalidate_agent_panel_cache();
            changed = true;
        }
        if self.poll_paste_events() {
            changed = true;
        }
        if self.settings.poll_probe() {
            self.hc_available = self.settings.hc_bin_path.is_some();
            self.shell.notify_config();
            changed = true;
        }
        if self.settings.poll_action() {
            self.agents_probed = true;
            self.agents_probe_started_at = None;
            self.installed_agents_mask =
                crate::agent::installed_agents_mask(&self.settings.installed_agents);
            self.shell.notify_config();
            changed = true;
        }
        let probe_gen = links::link_probe_gen();
        if probe_gen != self.last_link_probe_gen {
            self.last_link_probe_gen = probe_gen;
            if self.refresh_hover_link() {
                changed = true;
            }
        }
        if self.poll_update_check() {
            changed = true;
        }
        if self.poll_update_download() {
            changed = true;
        }
        if self.poll_release_notes() {
            changed = true;
        }
        if changed {
            self.schedule_pty_redraw();
        }
    }

    /// 处理单条辅助进程消息；仅当消息影响当前可见界面或顶栏展示时返回 `true`。
    fn handle_message(&mut self, msg: FromHelper) -> bool {
        match msg {
            FromHelper::Hello { magic, version, .. } => {
                if magic == MAGIC && version == VERSION {
                    self.ready = true;
                    self.crashed = false;
                    self.dsh_seen_tool_blocks.clear();
                    self.restore_session_tabs();
                    self.flush_spawns();
                    self.maybe_show_hc_guide_notice();
                } else {
                    self.client = None;
                    self.show_notice_level(
                        NoticeLevel::Error,
                        tr("tinc-pty 协议版本不匹配", "tinc-pty protocol version mismatch").to_owned(),
                    );
                }
                true
            }
            FromHelper::Frame { tab: id, frame } => {
                let active = self.is_pane_in_active_tab(id);
                if self.hover_link_key.is_some_and(|(pane, _, _, _)| pane == id) {
                    self.hover_link_key = None;
                }
                if let Some(tab) = self.pane_by_id_mut(id) {
                    tab.apply(frame);
                    if let Some(blocks) = tab.early_blocks.take() {
                        tab.set_blocks(blocks);
                    }
                    tab.credit_due = true;
                }
                self.auto_fold_dsh_tool_blocks(id);
                if let Some(find) = &mut self.find
                    && find.tab == id
                    && find.matcher.is_some()
                {
                    find.stale = true;
                }
                if active {
                    self.fetch_missing_history_for(id);
                }
                self.notify_ipc_waiters(id, WaitEvent::Frame);
                active
            }
            FromHelper::History {
                tab: id,
                id: req_id,
                start,
                lines,
                more,
            } => {
                let kind = if more {
                    self.requests.get(&req_id).map(|&(_, k)| k)
                } else {
                    self.requests.remove(&req_id).map(|(_, k)| k)
                };
                match kind {
                    None => false,
                    Some(ReqKind::Find) => {
                        if let Some(find) = self.find.as_mut().filter(|f| f.tab == id) {
                            let chunk: Vec<(String, bool)> = lines
                                .iter()
                                .map(|l| (logical_text(l).to_owned(), l.wrapped))
                                .collect();
                            if !chunk.is_empty() {
                                let pos = find.chunks.partition_point(|(s, _)| *s < start);
                                if find.chunks.get(pos).is_some_and(|(s, _)| *s == start) {
                                    find.chunks[pos].1 = chunk;
                                } else {
                                    find.chunks.insert(pos, (start, chunk));
                                }
                            }
                            if !more {
                                find.loaded = true;
                                self.recompute_find_preserve_current();
                                return true;
                            }
                        }
                        false
                    }
                    Some(ReqKind::Copy) => {
                        if let Some(tab) = self.pane_by_id_mut(id) {
                            tab.store_history(start, lines);
                        }
                        let still_waiting = self
                            .requests
                            .values()
                            .any(|&(t, k)| t == id && k == ReqKind::Copy);
                        let mut cleared = false;
                        if !still_waiting {
                            if let Some(text) = self
                                .pane_by_id(id)
                                .and_then(|tab| self.selected_text_for(tab, true).ok().flatten())
                                && let Some(cb) = self.clipboard_mut()
                            {
                                let _ = cb.set_text(text);
                            }
                            if let Some(tab) = self.pane_by_id_mut(id)
                                && tab.clear_after_copy
                            {
                                tab.clear_after_copy = false;
                                tab.selection = None;
                                cleared = true;
                            }
                            if cleared && self.rect_select == Some(id) {
                                self.rect_select = None;
                            }
                        }
                        cleared
                    }
                    Some(ReqKind::CopyBlockOutput(block_id)) => {
                        if let Some(tab) = self.pane_by_id_mut(id) {
                            tab.store_history(start, lines);
                        }
                        let still_waiting = self.requests.values().any(|&(t, k)| {
                            t == id && k == ReqKind::CopyBlockOutput(block_id)
                        });
                        if !still_waiting {
                            self.finish_copy_block_output(id, block_id);
                        }
                        false
                    }
                    Some(ReqKind::View) => {
                        if let Some(tab) = self.pane_by_id_mut(id) {
                            tab.store_history(start, lines);
                        }
                        let active = self.is_pane_in_active_tab(id);
                        let folded = self.auto_fold_dsh_tool_blocks(id);
                        if folded && active {
                            self.fetch_missing_history_for(id);
                        }
                        active || folded
                    }
                }
            }
            FromHelper::Event { tab: id, event } => match event {
                Event::Title(title) => {
                    let mut changed = false;
                    let mut is_idle = None;
                    if let Some(tab) = self.pane_by_id_mut(id) {
                        is_idle = Some(ipc_ops::is_idle_shell_prompt(tab));
                        if tab.title != title {
                            tab.title = title.clone();
                            changed = true;
                        }
                    }
                    match is_idle {
                        Some(true) => {
                            self.pane_shell_titles.insert(id, title);
                            self.pane_command_titles.remove(&id);
                        }
                        Some(false) => {
                            self.pane_command_titles.insert(id, title);
                        }
                        None => {}
                    }
                    changed
                }
                Event::Cwd(path) => {
                    let mut changed = false;
                    let mut redraw_tab = false;
                    if let Some(tab) = self.pane_by_id_mut(id)
                        && tab.cwd != path
                    {
                        tab.cwd = path;
                        changed = true;
                        redraw_tab = tab.name.is_empty() && tab.title.is_empty();
                    }
                    if changed {
                        self.mark_state_dirty();
                    }
                    redraw_tab
                }
                // 按 OSC 52 权限策略处理可见窗格的剪贴板写入请求，后台标签始终忽略。
                Event::Clipboard(text) => {
                    if self.is_pane_viewed(id) {
                        match self.prefs.osc52_write {
                            settings::Osc52Policy::Allow => {
                                if let Some(cb) = self.clipboard_mut() {
                                    let _ = cb.set_text(text);
                                }
                                false
                            }
                            settings::Osc52Policy::Ask if !text.is_empty() => {
                                let chars = text.chars().count();
                                let msg = crate::i18n::tr_fmt!("程序请求写入系统剪贴板（{chars} 字符）", "Program requested to write {chars} chars to clipboard");
                                self.show_notice_with_action(
                                    NoticeLevel::Info,
                                    msg,
                                    ToastAction {
                                        label: tr("允许写入", "Allow").to_owned(),
                                        kind: ToastActionKind::WriteClipboard(text),
                                    },
                                    Duration::from_secs(10),
                                );
                                true
                            }
                            settings::Osc52Policy::Ask | settings::Osc52Policy::Deny => false,
                        }
                    } else {
                        false
                    }
                }
                Event::Link(link, uri) => {
                    if let Some(tab) = self.pane_by_id_mut(id) {
                        tab.set_link(link, uri);
                    }
                    false
                }
                Event::Status(status) => {
                    let is_viewed = self.is_pane_viewed(id);
                    let notify = status.as_ref().is_some_and(|s| {
                        matches!(
                            s.state,
                            StatusState::Blocked | StatusState::Error | StatusState::Done
                        )
                    });
                    let mut changed = false;
                    let mut tab_label = String::new();
                    if let Some(tab) = self.pane_by_id_mut(id) {
                        changed = tab.status != status;
                        tab.status = status.clone();
                        tab_label = tab.label().to_owned();
                        if notify && !is_viewed {
                            tab.status_seen = false;
                        }
                    }
                    if notify && !self.focused {
                        self.request_attention();
                    }
                    #[cfg(target_os = "macos")]
                    if notify
                        && changed
                        && (!self.focused || !is_viewed)
                        && let Some(s) = status.as_ref()
                    {
                        match self.prefs.agent_notify {
                            settings::AgentNotifyMode::Off => {}
                            settings::AgentNotifyMode::Sound => {
                                crate::macos::play_notification_sound(&self.prefs.agent_notify_sound);
                            }
                            settings::AgentNotifyMode::System => {
                                let title = s
                                    .app
                                    .as_deref()
                                    .filter(|v| !v.is_empty())
                                    .unwrap_or(if tab_label.is_empty() { "Tinc" } else { &tab_label });
                                let subtitle = s.title.as_deref().unwrap_or("");
                                let default_body = match (s.state, s.kind) {
                                    (StatusState::Blocked, Some(StatusKind::Permission)) => tr("等待你批准操作", "Waiting for your approval"),
                                    (StatusState::Blocked, Some(StatusKind::Question)) => tr("等待你回答问题", "Waiting for your answer"),
                                    (StatusState::Blocked, Some(StatusKind::Auth)) => tr("需要登录或验证凭据", "Login or authentication required"),
                                    (StatusState::Blocked, None) => tr("等待你的处理", "Waiting for your action"),
                                    (StatusState::Error, _) => tr("任务执行出错", "Task failed with error"),
                                    (StatusState::Done, _) => tr("任务已完成", "Task completed"),
                                    _ => "",
                                };
                                let body = s
                                    .msg
                                    .as_deref()
                                    .filter(|v| !v.is_empty())
                                    .unwrap_or(default_body);
                                crate::macos::post_notification(title, subtitle, body);
                            }
                        }
                    }
                    self.notify_ipc_waiters(id, WaitEvent::Status);
                    changed
                }
                Event::Bell => {
                    if !self.focused {
                        self.request_attention();
                    }
                    let mut redraw_bell = false;
                    if matches!(
                        self.prefs.bell_mode,
                        settings::BellMode::Visual | settings::BellMode::Both
                    ) && self.is_pane_viewed(id)
                    {
                        self.bell_flashes.insert(id, Instant::now());
                        redraw_bell = true;
                    }
                    #[cfg(target_os = "macos")]
                    if matches!(
                        self.prefs.bell_mode,
                        settings::BellMode::Sound | settings::BellMode::Both
                    ) {
                        crate::macos::play_notification_sound(&self.prefs.bell_sound);
                    }
                    redraw_bell
                }
                Event::Notify { title, body } => {
                    if !self.focused {
                        self.request_attention();
                    }
                    #[cfg(target_os = "macos")]
                    if !self.focused || !self.is_pane_viewed(id) {
                        match self.prefs.agent_notify {
                            settings::AgentNotifyMode::Off => {}
                            settings::AgentNotifyMode::Sound => {
                                crate::macos::play_notification_sound(&self.prefs.agent_notify_sound);
                            }
                            settings::AgentNotifyMode::System => {
                                let fallback = self
                                    .pane_by_id_mut(id)
                                    .map(|t| t.label().to_owned())
                                    .unwrap_or_else(|| "Tinc".to_owned());
                                let display_title = if title.is_empty() {
                                    fallback.as_str()
                                } else {
                                    title.as_str()
                                };
                                crate::macos::post_notification(display_title, "", &body);
                            }
                        }
                    }
                    false
                }
                Event::Graphics(gfx) => {
                    if let Some(tab) = self.pane_by_id_mut(id) {
                        tab.images.apply(gfx);
                    }
                    self.is_pane_in_active_tab(id)
                }
                Event::Open { .. } | Event::Command(_) => false,
            },
            FromHelper::Blocks {
                tab: id,
                blocks,
                early,
            } => {
                if early {
                    if let Some(tab) = self.pane_by_id_mut(id) {
                        tab.early_blocks = Some(blocks);
                    }
                    return false;
                }
                let is_active = self.is_pane_in_active_tab(id);
                let is_viewed = self.is_pane_viewed(id);
                let mut notify_attention = false;
                let mut unseen_changed = false;
                let mut was_busy = false;
                if let Some(tab) = self.pane_by_id_mut(id) {
                    was_busy = !ipc_ops::is_idle_shell_prompt(tab);
                    let prev_last = tab.blocks.last().map(|b| (b.id, b.exit));
                    let new_last_id = blocks.last().map(|b| b.id);
                    let new_done = blocks.last().and_then(|b| {
                        let exit = b.exit?;
                        if prev_last == Some((b.id, Some(exit))) {
                            return None;
                        }
                        let long_or_failed = exit != 0 || b.duration.is_some_and(|ms| ms >= 10_000);
                        long_or_failed.then_some(exit != 0)
                    });
                    tab.set_blocks(blocks);
                    if new_last_id != prev_last.map(|(bid, _)| bid)
                        && tab.status.as_ref().is_some_and(|s| {
                            matches!(s.state, StatusState::Error | StatusState::Done)
                        })
                        && ipc_ops::detect_agent_name(tab).is_none()
                    {
                        tab.status = None;
                        unseen_changed = true;
                    }
                    if let Some(failed) = new_done {
                        if !is_viewed {
                            tab.unseen = Some(failed);
                            unseen_changed = true;
                        }
                        if !self.focused {
                            notify_attention = true;
                        }
                    }
                }
                let folded = self.auto_fold_dsh_tool_blocks(id);
                if folded && is_active {
                    self.fetch_missing_history_for(id);
                }
                let restored = self.restore_pane_after_command_exit(id, was_busy);
                if notify_attention {
                    self.request_attention();
                }
                self.notify_ipc_waiters(id, WaitEvent::Blocks);
                is_active || unseen_changed || restored || folded
            }
            FromHelper::Process { tab: id, name } => {
                let mut changed = false;
                let mut was_busy = false;
                if let Some(tab) = self.pane_by_id_mut(id) {
                    was_busy = !ipc_ops::is_idle_shell_prompt(tab);
                    if tab.process != name {
                        tab.process = name;
                        changed = true;
                    }
                }
                let restored = self.restore_pane_after_command_exit(id, was_busy);
                changed || restored
            }
            FromHelper::Exited { tab: id, code } => {
                if self
                    .hc_panes
                    .get(&id)
                    .is_some_and(|hp| !hp.starting && !hp.addr.is_empty())
                {
                    self.on_hc_attach_exited(id);
                    return false;
                }
                let typed = self.pane_by_id_mut(id).is_some_and(|tab| {
                    tab.ended = Some(TabEnd::Exited(code));
                    tab.typed
                });
                if self.daemon_pool.pane_sessions.remove(&id).is_some() {
                    self.mark_state_dirty();
                    self.release_idle_daemon_transports();
                }
                self.discard_inline_agent_for_pane(id);
                self.notify_ipc_waiters(id, WaitEvent::Exited);
                // 同步上游 Winc `3f2c0b06c`：POSIX Shell 无参 `exit`/⌃D 会沿用上条命令退出码，
                // 用户已交互过的窗格无论退出码如何均按偏好自动关闭；未输入即非零退出的仍保留便于排错。
                if self.prefs.close_on_clean_exit && (code == 0 || typed) {
                    self.close_pane_by_id(id);
                }
                true
            }
            FromHelper::Disconnected { tab: id } => {
                if let Some(tab) = self.pane_by_id_mut(id) {
                    tab.ended = Some(TabEnd::Disconnected);
                }
                self.discard_inline_agent_for_pane(id);
                self.notify_ipc_waiters(id, WaitEvent::Disconnected);
                true
            }
            FromHelper::Failed {
                tab: id,
                program,
                error,
                ..
            } => {
                self.close_pane_by_id(id);
                self.show_notice_level(
                    NoticeLevel::Error,
                    crate::i18n::tr_fmt!("启动 {program} 失败：{error}", "Failed to start {program}: {error}"),
                );
                true
            }
        }
    }

    /// 当命令或 Agent 退出并回到空闲 Shell 提示符时，恢复此前 Shell 标题（或清空以回退进程名），
    /// 并清理残留的 `Working`/`Blocked` 状态，确保顶部标签栏与 Agent 面板标题与状态点同步更新。
    fn restore_pane_after_command_exit(&mut self, id: u16, was_busy: bool) -> bool {
        if !was_busy {
            return false;
        }
        let now_idle = self
            .pane_by_id(id)
            .is_some_and(ipc_ops::is_idle_shell_prompt);
        if !now_idle {
            return false;
        }
        let cmd_title = self.pane_command_titles.remove(&id);
        let fallback_title = self.pane_shell_titles.get(&id).cloned().unwrap_or_default();
        let mut changed = false;
        if let Some(tab) = self.pane_by_id_mut(id) {
            if cmd_title.as_deref() == Some(tab.title.as_str()) && tab.title != fallback_title {
                tab.title = fallback_title;
                changed = true;
            }
            if tab
                .status
                .as_ref()
                .is_some_and(|s| matches!(s.state, StatusState::Working | StatusState::Blocked))
            {
                tab.status = None;
                changed = true;
            }
        }
        changed
    }

    pub(super) fn is_pane_viewed(&self, id: u16) -> bool {
        self.focused
            && self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.panes().any(|p| p.id == id))
    }

    pub(super) fn request_attention(&self) {
        if !self.focused
            && let Some(window) = &self.window
        {
            window.request_user_attention(Some(UserAttentionType::Informational));
        }
    }

    /// 解析启动新终端时使用的 `(program, args)`（优先显式选择，其次 `config.terminal_shell`）。
    pub(super) fn spawn_shell(
        &self,
        explicit: Option<(String, Vec<String>)>,
    ) -> (Option<Vec<u8>>, Vec<Vec<u8>>) {
        if let Some((prog, args)) = explicit {
            return (
                Some(prog.into_bytes()),
                args.into_iter().map(String::into_bytes).collect(),
            );
        }
        if let Some(cmd) = self.config.terminal_shell.as_deref()
            && let Some((prog, args)) = terminal::command_words(cmd)
        {
            return (
                Some(prog.into_bytes()),
                args.into_iter().map(String::into_bytes).collect(),
            );
        }
        (None, Vec::new())
    }

    /// 在 `FromHelper::Frame` / `FromHelper::Blocks` 更新后，自动折叠 `acp-tty` 新完成的多行工具块
    /// （仅当 `tab.line(b.prompt)` 已渲染出 `▸` 工具前缀时折叠，且每块仅默认折叠一次，不覆盖用户手动展开）。
    fn auto_fold_dsh_tool_blocks(&mut self, id: u16) -> bool {
        let prefix = crate::agent::TOOL_BLOCK_PREFIX;
        let Some((live_ids, candidates)) = self.pane_by_id(id).and_then(|tab| {
            let is_agent = tab
                .status
                .as_ref()
                .and_then(|s| s.app.as_deref())
                .is_some_and(|app| !app.is_empty())
                || ipc_ops::detect_agent_name(tab).is_some();
            if !is_agent {
                return None;
            }
            let live: HashSet<u32> = if self.dsh_seen_tool_blocks.is_empty() {
                HashSet::new()
            } else {
                tab.blocks.iter().map(|b| b.id).collect()
            };
            let cands: Vec<u32> = tab
                .blocks
                .iter()
                .filter(|b| {
                    b.exit == Some(0)
                        && !self.dsh_seen_tool_blocks.contains(&(id, b.id))
                        && b.output
                            .zip(b.end)
                            .is_some_and(|(out, end)| end > out.saturating_add(1))
                        && tab
                            .line(b.prompt)
                            .is_some_and(|line| line.text.trim_start().starts_with(prefix))
                })
                .map(|b| b.id)
                .collect();
            Some((live, cands))
        }) else {
            return false;
        };

        if !self.dsh_seen_tool_blocks.is_empty() {
            self.dsh_seen_tool_blocks
                .retain(|&(pane, bid)| pane != id || live_ids.contains(&bid));
        }
        let mut to_fold = Vec::new();
        for bid in candidates {
            if self.dsh_seen_tool_blocks.insert((id, bid)) {
                to_fold.push(bid);
            }
        }
        if !to_fold.is_empty()
            && let Some(tab) = self.pane_by_id_mut(id)
        {
            for bid in to_fold {
                tab.set_folded(bid, true);
            }
            return true;
        }
        false
    }
}

fn pty_msg_meta(msg: &FromHelper) -> Option<(u16, bool)> {
    match msg {
        FromHelper::Frame { tab, .. } => Some((*tab, true)),
        FromHelper::History { tab, .. }
        | FromHelper::Event { tab, .. }
        | FromHelper::Blocks { tab, .. }
        | FromHelper::Process { tab, .. }
        | FromHelper::Exited { tab, .. }
        | FromHelper::Disconnected { tab, .. }
        | FromHelper::Failed { tab, .. } => Some((*tab, false)),
        FromHelper::Hello { .. } => None,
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

pub(super) fn integration_dir(config: &Config) -> Option<Vec<u8>> {
    if config.terminal_shell_integration == Some(false) {
        return None;
    }
    let path = crate::paths::shell_dir()?;
    Some(os_bytes(path.as_os_str()))
}

pub(super) fn local_env(config: &Config, window_key: u32, pane_id: u16) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut env: Vec<(Vec<u8>, Vec<u8>)> = std::env::vars_os()
        .filter(|(k, _)| {
            !matches!(
                k.to_str(),
                Some("TERM_PROGRAM" | "TINC_WINDOW" | "TINC_PANE" | "TINC_SOCKET")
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
pub(super) fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
pub(super) fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    s.to_string_lossy().into_owned().into_bytes()
}

fn rgb_bytes(c: Color) -> [u8; 3] {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [b(c.r), b(c.g), b(c.b)]
}

pub(super) fn pty_theme(p: &Palette) -> PtyTheme {
    let mut palette = [[0; 3]; 16];
    for (slot, &color) in palette.iter_mut().zip(&p.ansi) {
        *slot = rgb_bytes(color);
    }
    PtyTheme {
        fg: rgb_bytes(p.syntax_text),
        bg: rgb_bytes(p.editor_bg),
        cursor: rgb_bytes(p.caret),
        palette,
    }
}

impl TincApp {
    pub(super) fn request_history(&mut self, tab_id: u16, (mut from, end): (u64, u64), kind: ReqKind) {
        if !self.has_any_transport() {
            return;
        }
        while from < end {
            let to = end.min(from + REQUEST_LINES);
            self.next_request = self.next_request.wrapping_add(1);
            let req_id = self.next_request;
            self.requests.insert(req_id, (tab_id, kind));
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

    pub(super) fn fetch_missing_history(&mut self) {
        if let Some(id) = self.tabs.get(self.active).map(|t| t.id) {
            self.fetch_missing_history_for(id);
        }
    }

    pub(super) fn fetch_missing_history_for(&mut self, tab_id: u16) {
        let Some(range) = self.pane_by_id_mut(tab_id).and_then(|tab| {
            let range = tab.missing()?;
            if tab.requested == Some(range) {
                return None;
            }
            tab.requested = Some(range);
            Some(range)
        }) else {
            return;
        };
        self.request_history(tab_id, range, ReqKind::View);
    }

    pub(super) fn send_visible_credits(&mut self) {
        let mut due_ids = Vec::new();
        if let Some(tab) = self.tabs.get_mut(self.active) {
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

    pub(super) fn send_bytes_to_pane(&mut self, pane_id: u16, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(hp) = self.hc_panes.get_mut(&pane_id)
            && hp.starting
        {
            hp.buffer_input(&bytes);
            return;
        }
        if !self.has_any_transport() {
            return;
        }
        let submitted = bytes.contains(&b'\r') || bytes.contains(&b'\n');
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
        self.note_manual_pane_input(pane_id, submitted);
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

    pub(super) fn send_input(&mut self, bytes: Vec<u8>) {
        self.reset_blink();
        if bytes.is_empty() {
            return;
        }
        if self.active_tab_broadcast().is_some() {
            let pane_ids: Vec<u16> = self
                .tabs
                .get(self.active)
                .map(|t| t.split_order().into_iter().map(|p| p.id).collect())
                .unwrap_or_default();
            for id in pane_ids {
                self.send_bytes_to_pane(id, bytes.clone());
            }
        } else if let Some(active_id) = self.tabs.get(self.active).map(|t| t.id) {
            self.send_bytes_to_pane(active_id, bytes);
        } else {
            return;
        }
        self.request_redraw_with(perf::RedrawCause::Input);
    }

    /// 按各目标窗格各自的括号粘贴模式编码并发送粘贴文本（开启广播输入时同步发送到本标签所有窗格）。
    pub(super) fn paste_text_to_active(&mut self, text: &str) {
        self.reset_blink();
        let targets: Vec<(u16, Modes)> = if self.active_tab_broadcast().is_some() {
            self.tabs
                .get(self.active)
                .map(|t| t.split_order().into_iter().map(|p| (p.id, p.modes)).collect())
                .unwrap_or_default()
        } else {
            self.tabs
                .get(self.active)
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

#[cfg(test)]
mod pty_daemon_routing_tests {
    use super::{PaneRoute, resolve_pane_route, should_keep_daemon_session};
    use crate::app::hc::{HcConfig, LocalKeepAlive, TerminalBackend};

    #[test]
    fn resolve_route_never_nests_hc_in_daemon() {
        assert_eq!(
            resolve_pane_route(
                TerminalBackend::Local,
                LocalKeepAlive::All,
                true,
                Some("s1"),
                Some("/tmp/old.sock"),
            ),
            PaneRoute::Pipe
        );
        assert_eq!(
            resolve_pane_route(
                TerminalBackend::HerdrCore,
                LocalKeepAlive::BusyOnly,
                true,
                None,
                None,
            ),
            PaneRoute::Pipe
        );
    }

    #[test]
    fn resolve_route_selects_daemon_for_keep_alive_modes_and_saved_session() {
        assert_eq!(
            resolve_pane_route(TerminalBackend::Local, LocalKeepAlive::Off, false, None, None),
            PaneRoute::Pipe
        );
        assert_eq!(
            resolve_pane_route(
                TerminalBackend::Local,
                LocalKeepAlive::BusyOnly,
                false,
                None,
                None,
            ),
            PaneRoute::Daemon { socket: None }
        );
        assert_eq!(
            resolve_pane_route(TerminalBackend::Local, LocalKeepAlive::All, false, None, None),
            PaneRoute::Daemon { socket: None }
        );
        assert_eq!(
            resolve_pane_route(
                TerminalBackend::HerdrCore,
                LocalKeepAlive::All,
                false,
                None,
                None,
            ),
            PaneRoute::Pipe
        );
        assert_eq!(
            resolve_pane_route(
                TerminalBackend::Local,
                LocalKeepAlive::Off,
                false,
                Some("sess-42"),
                Some("/tmp/tinc-pty/daemon-v1-100.sock"),
            ),
            PaneRoute::Daemon {
                socket: Some("/tmp/tinc-pty/daemon-v1-100.sock".to_owned()),
            }
        );
        assert_eq!(
            resolve_pane_route(
                TerminalBackend::Local,
                LocalKeepAlive::Off,
                false,
                Some("sess-42"),
                None,
            ),
            PaneRoute::Daemon { socket: None }
        );
    }

    #[test]
    fn should_keep_daemon_session_enforces_busy_only_all_and_off() {
        assert!(!should_keep_daemon_session(LocalKeepAlive::Off, true, false));
        assert!(!should_keep_daemon_session(LocalKeepAlive::Off, false, false));

        assert!(should_keep_daemon_session(LocalKeepAlive::BusyOnly, true, false));
        assert!(!should_keep_daemon_session(LocalKeepAlive::BusyOnly, false, false));
        assert!(!should_keep_daemon_session(LocalKeepAlive::BusyOnly, true, true));

        assert!(should_keep_daemon_session(LocalKeepAlive::All, true, false));
        assert!(should_keep_daemon_session(LocalKeepAlive::All, false, false));
        assert!(!should_keep_daemon_session(LocalKeepAlive::All, false, true));
    }

    #[test]
    fn hc_config_orthogonal_backend_and_keep_alive_json_compat() {
        assert_eq!(TerminalBackend::default(), TerminalBackend::Local);
        assert_eq!(LocalKeepAlive::default(), LocalKeepAlive::BusyOnly);

        let def = HcConfig::from_config_json_str("{}");
        assert_eq!(def.backend, TerminalBackend::Local);
        assert_eq!(def.local_keep_alive, LocalKeepAlive::BusyOnly);

        let explicit_off = HcConfig::from_config_json_str(
            r#"{"tinc":{"hc":{"localKeepAlive":"off"}}}"#,
        );
        assert_eq!(explicit_off.backend, TerminalBackend::Local);
        assert_eq!(explicit_off.local_keep_alive, LocalKeepAlive::Off);

        // 旧配置 `"backend": "local_persistent"` 自动迁移为 `Local` + `LocalKeepAlive::All`。
        let migrated = HcConfig::from_config_json_str(
            r#"{"tinc":{"hc":{"backend":"local_persistent"}}}"#,
        );
        assert_eq!(migrated.backend, TerminalBackend::Local);
        assert_eq!(migrated.local_keep_alive, LocalKeepAlive::All);

        // 若同级显式指定 `localKeepAlive`，以显式值为准。
        let override_ka = HcConfig::from_config_json_str(
            r#"{"tinc":{"hc":{"backend":"local_persistent","localKeepAlive":"off"}}}"#,
        );
        assert_eq!(override_ka.backend, TerminalBackend::Local);
        assert_eq!(override_ka.local_keep_alive, LocalKeepAlive::Off);

        let hc_with_ka = HcConfig::from_config_json_str(
            r#"{"tinc":{"hc":{"backend":"herdr_core","localKeepAlive":"all"}}}"#,
        );
        assert_eq!(hc_with_ka.backend, TerminalBackend::HerdrCore);
        assert_eq!(hc_with_ka.local_keep_alive, LocalKeepAlive::All);
    }
}
