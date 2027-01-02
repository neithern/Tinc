//! `tinc-pty` 辅助进程生命周期、事件轮询、环境变量与终端主题同步。

use crate::i18n::tr;
use tinc_pty::client::{DaemonAttachError, DaemonClient};
use tinc_pty::protocol::{CtrlRequest, CtrlResponse};
use super::*;
mod tail;
pub(crate) use tail::{
    helper_path, integration_dir, os_bytes, pty_msg_meta, pty_theme,
};

/// 判断 `FromHelper::Frame` 是否应立即放行后台 IPC/Bridge 额度（不等待前台重绘）。
pub(in crate::app) const fn should_grant_ipc_credit(
    has_transport: bool,
    is_hidden: bool,
    active: bool,
    ended: bool,
    ipc_leased: bool,
) -> bool {
    has_transport && (is_hidden || !active) && ipc_leased && !ended
}

/// 单轮 `poll_terminal` 消费辅助进程/守护进程消息的时间片预算（所有传输共享）。
const POLL_BUDGET: Duration = Duration::from_millis(5);
/// 辅助进程 `Frame` 触发的 Agent 面板缓存失效最小间隔。
const PANEL_FRAME_INVAL_INTERVAL: Duration = Duration::from_millis(150);
/// 单次 daemon 会话恢复 Attach 的最大等待时间（无共享预算的正常路径沿用）。
const DAEMON_ATTACH_TIMEOUT: Duration = Duration::from_secs(2);

/// 计算共享恢复预算下本次 Attach 可用超时：
/// - `deadline == None`：沿用常规每次 `per_call` 上限（跨窗口移入/延迟恢复后的正常 Attach）；
/// - `deadline == Some`：收紧到剩余预算，预算耗尽返回 `None`，调用方直接回退而不阻塞。
fn attach_timeout_within(
    deadline: Option<Instant>,
    per_call: Duration,
    now: Instant,
) -> Option<Duration> {
    match deadline {
        None => Some(per_call),
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(now);
            (remaining > Duration::ZERO).then(|| remaining.min(per_call))
        }
    }
}

/// 纯函数判断单轮时间片是否耗尽（在取消息前与每处理一条消息后各判定一次）。
fn poll_budget_exhausted(elapsed: Duration, budget: Duration) -> bool {
    elapsed >= budget
}

/// 尝试附加已保存 daemon 会话的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DaemonAttachOutcome {
    /// 已成功附加。
    Attached,
    /// 确认该 daemon 会话已经不存在，可以启动新 Shell。
    SessionGone,
    /// 暂时无法附加（超时、占用、连接失败等），应保留旧会话指针等待重试。
    Retryable,
}

/// 将 daemon 的结构化 Attach 失败类型归类为不可恢复或可重试。
fn classify_attach_failure(error: &DaemonAttachError) -> DaemonAttachOutcome {
    match error {
        DaemonAttachError::SessionNotFound | DaemonAttachError::SessionClosing => {
            DaemonAttachOutcome::SessionGone
        }
        DaemonAttachError::AlreadyAttached
        | DaemonAttachError::Transport(_)
        | DaemonAttachError::Unexpected(_) => DaemonAttachOutcome::Retryable,
    }
}

/// 单个窗格应使用的底层传输路由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PaneRoute {
    /// 直连 `tinc-pty` 管道（普通本地窗格，以及所有 `herdr-core` 窗格——严格不嵌套进 `tinc-pty --daemon`）。
    Pipe,
    /// 走 `tinc pty-daemon` 保活连接（`socket` 为 `Some` 时优先回连历史 daemon，否则连当前活跃 daemon）。
    Daemon { socket: Option<String> },
}

/// 纯函数判定单个窗格的传输路由。
pub(crate) fn resolve_pane_route(
    local_keep_alive: settings::prefs::LocalKeepAlive,
    saved_daemon_session: Option<&str>,
    saved_daemon_socket: Option<&str>,
) -> PaneRoute {
    if saved_daemon_session.is_some_and(|s| !s.is_empty()) {
        return PaneRoute::Daemon {
            socket: saved_daemon_socket
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        };
    }
    if local_keep_alive != settings::prefs::LocalKeepAlive::Off {
        return PaneRoute::Daemon { socket: None };
    }
    PaneRoute::Pipe
}

/// 窗格处于「会话活跃」维度的原因（独立于任务忙闲维度：未退出的 Agent 与外部/提权会话即便停在空闲提示符也视为活跃）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneActiveReason {
    /// 前台正在执行真实用户任务或任务终端命令。
    RunningTask,
    /// 未退出的内置或自定义 Agent 会话（含空闲等待输入）。
    AgentSession,
    /// 未退出的外部或提权会话（SSH / Docker / Herdr / Root 等，含空闲提示符）。
    ExternalSession,
}

/// 窗格「会话活跃」维度状态（供后台保活策略判定，区别于任务忙闲与视觉圆点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneSessionActivity {
    /// 已退出，或本地空闲 Shell（无运行任务、无 Agent、无外部/提权会话）。
    Inactive,
    /// 会话仍活跃（`BusyOnly` 保活策略下关窗/退出应保留）。
    Active(PaneActiveReason),
}

impl PaneSessionActivity {
    pub(crate) fn is_active(self) -> bool {
        matches!(self, Self::Active(_))
    }
}

/// 纯函数判定单个窗格的会话活跃维度。
///
/// 只要尚未退出：运行中任务、Agent 会话（即使空闲）、外部/提权会话（即使空闲）均为 `Active`；
/// 已退出的窗格或无上述特征的本地空闲 Shell 为 `Inactive`。
pub(crate) fn classify_pane_session_activity(
    ended: bool,
    has_running_task: bool,
    has_external_session: bool,
    has_active_agent: bool,
) -> PaneSessionActivity {
    if ended {
        return PaneSessionActivity::Inactive;
    }
    if has_running_task {
        PaneSessionActivity::Active(PaneActiveReason::RunningTask)
    } else if has_active_agent {
        PaneSessionActivity::Active(PaneActiveReason::AgentSession)
    } else if has_external_session {
        PaneSessionActivity::Active(PaneActiveReason::ExternalSession)
    } else {
        PaneSessionActivity::Inactive
    }
}

/// 纯函数判定优雅关窗/退出时某个 `pty-daemon` 窗格是否应保留在后台（Detach）还是立即结束（Kill）。
pub(crate) fn should_keep_daemon_session(
    mode: settings::prefs::LocalKeepAlive,
    is_active: bool,
    is_ended: bool,
) -> bool {
    if is_ended {
        return false;
    }
    match mode {
        settings::prefs::LocalKeepAlive::Off => false,
        settings::prefs::LocalKeepAlive::BusyOnly => is_active,
        settings::prefs::LocalKeepAlive::All => true,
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

/// 后台异步事件轮询的重绘影响分类（区分仅更新右上角 Toast 进度条与整窗状态变更）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PollOutcome {
    None,
    ToastProgress,
    Full,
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
}

impl TincApp {
    /// 是否存在至少一个活跃的终端传输通道（主传输、副 `Pipe` 或副 `Daemon`）。
    pub(crate) fn has_any_transport(&self) -> bool {
        self.transport_state.client.is_some()
            || self.transport_state.daemon_pool.aux_pipe.is_some()
            || !self.transport_state.daemon_pool.aux_daemons.is_empty()
    }

    /// 按 socket 路径查找对应的 `DaemonClient`（统一主传输与副守护进程连接池）。
    pub(super) fn daemon_client_for_socket(&self, sock: &Path) -> Option<&DaemonClient> {
        if let Some(PtyTransport::Daemon(dc)) = &self.transport_state.client
            && dc.socket_path() == sock
        {
            return Some(dc);
        }
        self.transport_state.daemon_pool.aux_daemons.get(sock)
    }

    /// 向所有活跃传输通道（主传输、副 `Pipe` 与全部副 `Daemon`）广播当前终端主题。
    pub(super) fn broadcast_theme(&self) {
        let msg = ToHelper::Theme(pty_theme(&self.theme_state.terminal_palette));
        if let Some(client) = &self.transport_state.client {
            client.send(&msg);
        }
        if let Some(pipe) = &self.transport_state.daemon_pool.aux_pipe {
            pipe.send(&msg);
        }
        for dc in self.transport_state.daemon_pool.aux_daemons.values() {
            let _ = dc.send(&msg);
        }
    }

    /// 启动主终端传输层：本地启用保活（`BusyOnly` / `All`）时优先连接或拉起 `tinc-pty --daemon`（失败时平滑回退直连管道）。
    pub fn start_helper(&mut self) {
        if self.transport_state.client.is_some() || self.window_host.flags.prewarm_pending {
            return;
        }
        let Some(path) = helper_path() else {
            self.show_notice_level(
                NoticeLevel::Error,
                tr(
                    "未找到 tinc-pty（可设置 TINC_PTY 指定路径）",
                    "tinc-pty not found (set TINC_PTY to override)",
                )
                .to_owned(),
            );
            return;
        };
        if self.prefs_state.prefs.local_keep_alive != settings::prefs::LocalKeepAlive::Off
            && let Ok(dc) =
                DaemonClient::connect_or_spawn_with_wake(&path, Some(Arc::clone(&self.window_host.wake)))
        {
            let transport = PtyTransport::Daemon(Box::new(dc));
            transport.send(&ToHelper::Theme(pty_theme(&self.theme_state.terminal_palette)));
            self.transport_state.client = Some(transport);
            self.window_host.flags.crashed = false;
            self.dismiss_notice();
            return;
        }
        let wake = Arc::clone(&self.window_host.wake);
        match Client::start(&path, move || wake()) {
            Ok(client) => {
                let transport = PtyTransport::Pipe(client);
                transport.send(&ToHelper::Theme(pty_theme(&self.theme_state.terminal_palette)));
                self.transport_state.client = Some(transport);
                self.window_host.flags.crashed = false;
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
        if !self.window_host.flags.prewarm_pending {
            return;
        }
        self.window_host.flags.prewarm_pending = false;
        if self.transport_state.client.is_some() || self.window_host.flags.is_settings_window || self.window_host.flags.should_close {
            return;
        }
        if let Some(transport) = transport {
            self.transport_state.client = Some(transport);
            self.window_host.flags.crashed = false;
            self.broadcast_theme();
            self.poll_terminal();
        } else {
            self.start_helper();
            if self.has_any_transport() {
                self.poll_terminal();
            }
        }
        if !self.tabs_state.tabs.is_empty() {
            self.request_redraw();
        }
    }

    /// 确保存在可用的直连 `Pipe` 传输（主传输已是 `Pipe` 时直接复用，否则按需惰性拉起 `aux_pipe`）。
    ///
    /// 供 `herdr-core` 窗格使用，严格保证 `hc attach` 永不嵌套进 `tinc pty-daemon`。
    pub(super) fn ensure_pipe_transport(&mut self) -> bool {
        if matches!(self.transport_state.client, Some(PtyTransport::Pipe(_))) || self.transport_state.daemon_pool.aux_pipe.is_some()
        {
            return true;
        }
        let Some(path) = helper_path() else {
            return false;
        };
        let wake = Arc::clone(&self.window_host.wake);
        match Client::start(&path, move || wake()) {
            Ok(client) => {
                client.send(&ToHelper::Theme(pty_theme(&self.theme_state.terminal_palette)));
                if self.transport_state.client.is_none() {
                    self.transport_state.client = Some(PtyTransport::Pipe(client));
                } else {
                    self.transport_state.daemon_pool.aux_pipe = Some(client);
                }
                true
            }
            Err(_) => false,
        }
    }

    /// 强制通过直连 `Pipe` 发送消息（专供 `hc` 窗格与非保活路径使用）。
    pub(super) fn send_to_pipe(&self, msg: &ToHelper) {
        if let Some(PtyTransport::Pipe(client)) = &self.transport_state.client {
            client.send(msg);
        } else if let Some(client) = &self.transport_state.daemon_pool.aux_pipe {
            client.send(msg);
        }
    }

    /// 确保存在到指定 socket（或当前活跃 `tinc pty-daemon`）的连接，返回实际连接的 socket 路径。
    pub(super) fn ensure_daemon_transport(&mut self, socket: Option<&str>) -> Option<PathBuf> {
        if let Some(sock_str) = socket {
            let target = PathBuf::from(sock_str);
            if self
                .transport_state.client
                .as_ref()
                .and_then(PtyTransport::socket_path)
                .is_some_and(|p| p == target)
            {
                return Some(target);
            }
            if self.transport_state.daemon_pool.aux_daemons.contains_key(&target) {
                return Some(target);
            }
            let dc = DaemonClient::connect_socket_with_wake(
                &target,
                Some(Arc::clone(&self.window_host.wake)),
            )
            .ok()?;
            dc.hello(Duration::from_secs(1)).ok()?;
            let _ = dc.send(&ToHelper::Theme(pty_theme(&self.theme_state.terminal_palette)));
            self.transport_state.daemon_pool.aux_daemons.insert(target.clone(), dc);
            return Some(target);
        }
        if let Some(path) = self.transport_state.client.as_ref().and_then(PtyTransport::socket_path) {
            return Some(path.to_path_buf());
        }
        // 主传输为 `Pipe`（如运行中才开启保活）时，优先复用已在 `aux_daemons` 中的活跃守护进程连接，
        // 避免新建连接覆盖旧句柄导致同窗已有保活标签意外 Detach。
        if let Some(active_sock) = tinc_pty::client::read_active_socket_path()
            && self.transport_state.daemon_pool.aux_daemons.contains_key(&active_sock)
        {
            return Some(active_sock);
        }
        let helper_bin = helper_path()?;
        let dc =
            DaemonClient::connect_or_spawn_with_wake(&helper_bin, Some(Arc::clone(&self.window_host.wake)))
                .ok()?;
        let _ = dc.send(&ToHelper::Theme(pty_theme(&self.theme_state.terminal_palette)));
        let path = dc.socket_path().to_path_buf();
        if self.transport_state.client.is_none() {
            self.transport_state.client = Some(PtyTransport::Daemon(Box::new(dc)));
        } else {
            self.transport_state.daemon_pool
                .aux_daemons
                .entry(path.clone())
                .or_insert(dc);
        }
        Some(path)
    }

    /// 按窗格所属传输通道发送 `ToHelper`（支持同窗混排 `Daemon` + `Pipe` + 多版本旧 daemon）。
    pub(super) fn send_to_pane_transport(&self, pane_id: u16, msg: &ToHelper) {
        if let Some(route) = self.transport_state.daemon_pool.pane_routes.get(&pane_id) {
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
        if let Some(client) = &self.transport_state.client {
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
        non_frame_change: &mut bool,
    ) {
        let is_frame = matches!(msg, FromHelper::Frame { .. });
        if is_frame {
            *frame_only_msg = true;
        } else {
            *invalidate_panel = true;
        }
        if self.runtime_caches.render_cache.perf.is_some()
            && let Some((tab_id, is_frame_meta)) = pty_msg_meta(&msg)
        {
            let is_active = self.is_pane_in_active_tab(tab_id);
            if let Some(perf) = &mut self.runtime_caches.render_cache.perf {
                perf.record_pty_msg(is_frame_meta, is_active);
            }
        }
        if self.handle_message(msg) {
            *changed = true;
            if !is_frame {
                *non_frame_change = true;
            }
        }
    }

    /// 尝试将已保存的 `daemon_session` 附加回指定窗格，并区分会话已消失与暂时失败。
    pub(super) fn try_attach_daemon_pane(
        &mut self,
        pane_id: u16,
        session_id: &str,
        socket: Option<&str>,
        size: Size,
        attach_deadline: Option<Instant>,
    ) -> DaemonAttachOutcome {
        // 共享预算已耗尽：保留旧会话指针，等待用户重试，不启动新 Shell。
        if attach_timeout_within(attach_deadline, DAEMON_ATTACH_TIMEOUT, Instant::now()).is_none() {
            return DaemonAttachOutcome::Retryable;
        }
        // 显式保存的 socket 路径已不存在或无人监听（已崩溃 daemon 的残留文件），会话已消失。
        let socket_gone = |sock: &str| {
            let path = Path::new(sock);
            if !path.exists() {
                return true;
            }
            #[cfg(unix)]
            {
                matches!(
                    std::os::unix::net::UnixStream::connect(path).err().map(|e| e.kind()),
                    Some(std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound)
                )
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                false
            }
        };
        let explicit_socket = socket.map(str::trim).filter(|s| !s.is_empty());
        if explicit_socket.is_some_and(socket_gone) {
            return DaemonAttachOutcome::SessionGone;
        }
        let Some(sock_path) = self.ensure_daemon_transport(socket) else {
            return if explicit_socket.is_some_and(socket_gone) {
                DaemonAttachOutcome::SessionGone
            } else {
                DaemonAttachOutcome::Retryable
            };
        };
        let Some(dc) = self.daemon_client_for_socket(&sock_path) else {
            return DaemonAttachOutcome::Retryable;
        };
        // `ensure_daemon_transport` 的连接/握手也可能消耗预算，按同一 deadline 重新收紧本次 Attach 超时。
        let Some(timeout) =
            attach_timeout_within(attach_deadline, DAEMON_ATTACH_TIMEOUT, Instant::now())
        else {
            return DaemonAttachOutcome::Retryable;
        };
        match dc.attach(session_id, pane_id, size, timeout) {
            Ok(()) => {
                self.transport_state.daemon_pool.pane_routes.insert(pane_id, Some(sock_path.clone()));
                self.transport_state.daemon_pool.pane_sessions.insert(
                    pane_id,
                    (session_id.to_owned(), sock_path.to_string_lossy().into_owned()),
                );
                DaemonAttachOutcome::Attached
            }
            Err(error) => classify_attach_failure(&error),
        }
    }

    /// 按路由决定将本地窗格 `Spawn` 发送到 `Daemon` 或 `Pipe`（`Daemon` 连接失败时自动回退 `Pipe`）。
    pub(super) fn spawn_local_on_routed_transport(&mut self, pane_id: u16, msg: &ToHelper) {
        let route = resolve_pane_route(self.prefs_state.prefs.local_keep_alive, None, None);
        if let PaneRoute::Daemon { socket } = route
            && let Some(sock_path) = self.ensure_daemon_transport(socket.as_deref())
        {
            self.transport_state.daemon_pool.pane_routes.insert(pane_id, Some(sock_path));
            self.send_to_pane_transport(pane_id, msg);
            return;
        }
        if self.ensure_pipe_transport() {
            self.transport_state.daemon_pool.pane_routes.insert(pane_id, None);
            self.send_to_pipe(msg);
        } else if let Some(client) = &self.transport_state.client {
            client.send(msg);
        }
    }

    /// 判断窗格当前是否识别为内置或自定义 Agent 会话（含快照中的屏幕识别结果与空闲等待态）。
    fn pane_has_active_agent(&self, pane: &TermTab) -> bool {
        self.pane_agent_snapshot(pane.id)
            .is_some_and(|s| s.agent_name.is_some())
            || ipc_ops::pane_agent_name_with_custom(pane, &self.prefs_state.prefs.custom_agents)
                .is_some()
    }

    /// 返回窗格的「会话活跃」维度（独立于任务忙闲状态）：
    /// 未退出的运行任务、Agent 会话（含空闲）以及外部/提权会话（含空闲）均为 `Active`。
    pub(crate) fn pane_session_activity(&self, pane: &TermTab) -> PaneSessionActivity {
        classify_pane_session_activity(
            pane.ended.is_some(),
            ipc_ops::pane_effective_busy(pane).is_some(),
            self.tab_session_env_name(pane).is_some(),
            self.pane_has_active_agent(pane),
        )
    }

    /// 判定优雅关窗/退出时指定窗格的 `pty-daemon` 会话是否应保留（Detach）；返回 `false` 时应回收（Kill）。
    pub(super) fn should_keep_daemon_pane_on_close(&self, pane: &TermTab) -> bool {
        should_keep_daemon_session(
            self.prefs_state.prefs.local_keep_alive,
            self.pane_session_activity(pane).is_active(),
            pane.ended.is_some(),
        )
    }

    /// 退出收尾前为刚发出的 `Spawn` 留出极短窗口：基于 `Condvar` 唤醒排空在途 `SessionCreated`，
    /// 无在途创建（99.9%+ 场景）时 0ns 直接返回。
    pub(crate) fn await_pending_daemon_sessions(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            self.drain_daemon_ctrl_events();
            let pending_sock = self
                .tabs_state
                .tabs
                .iter()
                .flat_map(|tab| tab.panes())
                .find_map(|pane| {
                    if pane.ended.is_some()
                        || self
                            .transport_state
                            .daemon_pool
                            .pane_sessions
                            .contains_key(&pane.id)
                    {
                        return None;
                    }
                    self.transport_state
                        .daemon_pool
                        .pane_routes
                        .get(&pane.id)
                        .and_then(|r| r.clone())
                });
            let Some(sock) = pending_sock else {
                break;
            };
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if let Some(dc) = self.daemon_client_for_socket(&sock) {
                dc.wait_for_ctrl_activity(remaining.min(Duration::from_millis(15)));
            } else {
                break;
            }
        }
        self.drain_daemon_ctrl_events();
    }

    /// 优雅关窗或 `⌘Q` 退出时（在 `save_state()` 之后调用）：对每个已连接的守护进程仅发送单帧
    /// `ReleaseClient { keep_sessions }`，一次性由服务端原子分离保活会话并终止其余会话（含尚未消费
    /// `SessionCreated` 的在途会话），随后立即释放连接。
    pub(crate) fn cleanup_daemon_sessions_on_close(&mut self, force_kill_all: bool) {
        self.sync_agent_snapshots();
        self.drain_daemon_ctrl_events();
        let kill_all = force_kill_all || self.config.terminal_restore_session == Some(false);
        let pane_ids: Vec<u16> = self
            .transport_state
            .daemon_pool
            .pane_sessions
            .keys()
            .copied()
            .collect();
        let mut keep_by_sock: std::collections::HashMap<PathBuf, Vec<String>> =
            std::collections::HashMap::new();
        for pane_id in pane_ids {
            let keep = !kill_all
                && self
                    .pane_by_id(pane_id)
                    .is_some_and(|p| self.should_keep_daemon_pane_on_close(p));
            if keep {
                if let Some((session_id, sock_str)) =
                    self.transport_state.daemon_pool.pane_sessions.get(&pane_id)
                {
                    keep_by_sock
                        .entry(PathBuf::from(sock_str))
                        .or_default()
                        .push(session_id.clone());
                }
            } else {
                self.transport_state
                    .daemon_pool
                    .pane_sessions
                    .remove(&pane_id);
                self.transport_state
                    .daemon_pool
                    .pane_routes
                    .remove(&pane_id);
            }
        }

        if kill_all
            || self.prefs_state.prefs.local_keep_alive
                == settings::prefs::LocalKeepAlive::Off
        {
            let saved: Vec<DaemonSessionRef> = self
                .tabs_state
                .tabs
                .iter()
                .flat_map(|tab| tab.panes())
                .filter_map(|pane| pane.saved_daemon.clone())
                .collect();
            for saved in saved {
                self.kill_saved_daemon_session(&saved);
            }
        }
        const RELEASE_ACK_BUDGET: Duration = Duration::from_millis(120);
        if matches!(self.transport_state.client, Some(PtyTransport::Daemon(_)))
            && let Some(PtyTransport::Daemon(dc)) = self.transport_state.client.take()
        {
            let keep = keep_by_sock.remove(dc.socket_path()).unwrap_or_default();
            let _ = dc.release_client(keep, RELEASE_ACK_BUDGET);
            self.window_host.flags.ready = false;
        }
        for (sock, dc) in std::mem::take(&mut self.transport_state.daemon_pool.aux_daemons) {
            let keep = keep_by_sock.remove(&sock).unwrap_or_default();
            let _ = dc.release_client(keep, RELEASE_ACK_BUDGET);
        }
    }

    /// 释放已不再持有任何保活会话或待创建路由的空闲 daemon 连接；连接断开后无会话的 `tinc-pty --daemon` 将自动退出。
    pub(crate) fn release_idle_daemon_transports(&mut self) {
        // 仍有窗格的崩溃回放在后台等待发送 Spawn 时，保留路由和守护进程连接。
        if !self.tabs_state.session_lifecycle.pending_replays.is_empty() {
            return;
        }
        self.drain_daemon_ctrl_events();
        let active_sockets: HashSet<&str> = self
            .transport_state.daemon_pool
            .pane_sessions
            .values()
            .map(|(_, sock)| sock.as_str())
            .collect();
        let has_deferred_on = |sock: Option<&Path>| {
            self.tabs_state.session_lifecycle.deferred_tab_spawns.iter().any(|batch| {
                batch.panes.iter().any(|item| {
                    let exists = self
                        .tabs_state.tabs
                        .iter()
                        .flat_map(|t| t.panes())
                        .any(|p| p.id == item.pane_id);
                    if !exists {
                        return false;
                    }
                    match sock {
                        Some(target) => item
                            .daemon_socket
                            .as_deref()
                            .is_some_and(|s| Path::new(s) == target),
                        None => {
                            item.daemon_session.is_some()
                                || self.prefs_state.prefs.local_keep_alive
                                    != settings::prefs::LocalKeepAlive::Off
                        }
                    }
                })
            })
        };
        let has_route_on = |sock: Option<&Path>| {
            self.tabs_state.tabs.iter().flat_map(|t| t.panes()).any(|p| {
                p.ended.is_none()
                    && match (sock, self.transport_state.daemon_pool.pane_routes.get(&p.id)) {
                        (Some(target), Some(Some(r))) => r.as_path() == target,
                        (None, Some(Some(_))) => true,
                        _ => false,
                    }
            })
        };
        let has_saved_on = |sock: Option<&Path>| {
            self.tabs_state.tabs.iter().flat_map(|t| t.panes()).any(|p| {
                p.saved_daemon.as_ref().is_some_and(|saved| match sock {
                    Some(target) => saved
                        .socket
                        .as_deref()
                        .is_some_and(|s| Path::new(s) == target),
                    None => saved.socket.is_none(),
                })
            })
        };
        self.transport_state.daemon_pool.aux_daemons.retain(|sock, _| {
            active_sockets.contains(sock.to_string_lossy().as_ref())
                || has_route_on(Some(sock))
                || has_deferred_on(Some(sock))
                || has_saved_on(Some(sock))
        });
        let has_saved_daemon = self
            .tabs_state
            .tabs
            .iter()
            .flat_map(|t| t.panes())
            .any(|p| p.saved_daemon.is_some());
        let client_saved = self
            .transport_state
            .client
            .as_ref()
            .and_then(PtyTransport::socket_path)
            .is_some_and(|sock| has_saved_on(Some(sock)))
            || has_saved_daemon;
        if self.transport_state.daemon_pool.pane_sessions.is_empty()
            && !has_route_on(None)
            && !has_deferred_on(None)
            && !client_saved
            && matches!(self.transport_state.client, Some(PtyTransport::Daemon(_)))
        {
            if let Some(pipe) = self.transport_state.daemon_pool.aux_pipe.take() {
                // 同窗仍有存活的 Pipe/Herdr 窗格时将其提升为主传输，保持 `self.window_host.flags.ready = true`（避免阻塞缩放/新建）。
                self.transport_state.client = Some(PtyTransport::Pipe(pipe));
            } else {
                self.transport_state.client = None;
                self.window_host.flags.ready = false;
            }
        }
    }

    /// 尽力终止已保存但当前未附加的 daemon 会话（用于用户显式关闭断线窗格）。
    pub(super) fn kill_saved_daemon_session(&mut self, saved: &DaemonSessionRef) {
        let Some(sock) = saved
            .socket
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
        else {
            // 旧状态缺少 socket 路径时尽量通过当前活跃 daemon 连接发送 Kill。
            if let Some(PtyTransport::Daemon(dc)) = &self.transport_state.client {
                let _ = dc.kill(&saved.session_id, Duration::from_millis(200));
            }
            return;
        };
        if let Some(dc) = self.daemon_client_for_socket(&sock) {
            let _ = dc.kill(&saved.session_id, Duration::from_millis(200));
            return;
        }
        if let Ok(dc) = DaemonClient::connect_socket_with_wake(
            &sock,
            Some(Arc::clone(&self.window_host.wake)),
        ) && dc.hello(Duration::from_millis(500)).is_ok()
        {
            let _ = dc.kill(&saved.session_id, Duration::from_millis(200));
        }
    }

    /// 显式关闭单个窗格（`⌘W` / 关闭标签 / IPC `tinc close`）：保活窗格发送 `Kill`，普通窗格发送 `ToHelper::Close`。
    ///
    /// 当关闭的是该守护进程连接上的最后一个已知保活窗格时，同步等待一次 `Ack` 屏障，
    /// 保证此前批量发出的非阻塞 `Kill` / `Close` 帧均已由守护进程处理完毕，再释放空闲连接。
    pub(super) fn kill_or_close_pane_transport(
        &mut self,
        pane_id: u16,
        had_output: bool,
        saved_daemon: Option<&DaemonSessionRef>,
    ) {
        self.drain_daemon_ctrl_events();
        if had_output && saved_daemon.is_none() {
            self.send_to_pane_transport(
                pane_id,
                &ToHelper::Record {
                    tab: pane_id,
                    save: false,
                },
            );
        }
        if let Some((session_id, sock_str)) = self.transport_state.daemon_pool.pane_sessions.remove(&pane_id) {
            let last_on_socket = !self
                .transport_state.daemon_pool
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
        } else if let Some(saved) = saved_daemon {
            self.kill_saved_daemon_session(saved);
        } else {
            self.send_to_pane_transport(pane_id, &ToHelper::Close { tab: pane_id });
            if let Some(Some(sock)) = self.transport_state.daemon_pool.pane_routes.get(&pane_id) {
                let sock_str = sock.to_string_lossy();
                let last_on_socket = !self
                    .transport_state.daemon_pool
                    .pane_sessions
                    .values()
                    .any(|(_, s)| s.as_str() == sock_str.as_ref());
                if last_on_socket && let Some(dc) = self.daemon_client_for_socket(sock) {
                    let _ = dc.hello(Duration::from_millis(200));
                }
            }
        }
        self.transport_state.daemon_pool.pane_routes.remove(&pane_id);
        self.release_idle_daemon_transports();
    }

    /// 处理守护进程控制响应（记录 `SessionCreated` 映射到 `daemon_pool.pane_sessions`）。
    pub(super) fn drain_daemon_ctrl_events(&mut self) {
        let mut created: Vec<(u16, String, String)> = Vec::new();
        if let Some(client) = &self.transport_state.client
            && let Some(sock) = client.socket_path().map(|p| p.to_string_lossy().into_owned())
        {
            while let Some(resp) = client.poll_ctrl() {
                if let CtrlResponse::SessionCreated { tab, session_id } = resp {
                    created.push((tab, session_id, sock.clone()));
                }
            }
        }
        for (sock_path, dc) in &self.transport_state.daemon_pool.aux_daemons {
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
                    Some(pane) if pane.ended.is_none() => {
                        self.transport_state.daemon_pool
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
    /// 并仅在所有传输通道均不可用时置 `self.window_host.flags.crashed = true`（避免同窗混排时锁死仍存活的其他传输窗格）。
    fn handle_transport_closed(
        &mut self,
        was_pipe: bool,
        closed_sock: Option<&Path>,
        include_unrouted: bool,
    ) -> bool {
        let mut affected_local = Vec::new();
        for tab in &self.tabs_state.tabs {
            for pane in tab.panes() {
                if pane.ended.is_some() {
                    continue;
                }
                let belongs = match self.transport_state.daemon_pool.pane_routes.get(&pane.id) {
                    Some(None) => was_pipe,
                    Some(Some(sock)) => closed_sock.is_some_and(|s| s == sock.as_path()),
                    None => include_unrouted,
                };
                if belongs {
                    affected_local.push(pane.id);
                }
            }
        }
        let mut changed = false;
        for pid in affected_local {
            let saved = self
                .transport_state
                .daemon_pool
                .pane_sessions
                .remove(&pid);
            self.transport_state.daemon_pool.pane_routes.remove(&pid);
            if let Some(pane) = self.pane_by_id_mut(pid)
                && pane.ended.is_none()
            {
                pane.ended = Some(TabEnd::Disconnected);
                pane.end_program_status();
                if let Some((session_id, sock)) = saved {
                    pane.saved_daemon = Some(DaemonSessionRef {
                        session_id,
                        socket: Some(sock),
                    });
                }
                changed = true;
            }
        }
        if !self.has_any_transport() {
            self.window_host.flags.crashed = true;
            self.clear_all_inline_agents();
        }
        if changed {
            self.mark_state_dirty();
        }
        changed
    }

    /// 收取辅助进程与保活守护进程发来的待处理消息（所有传输共享单轮 5ms 时间片预算）。
    ///
    /// 取消息前与处理**每一条**消息后都检查时间片，避免连续多条重消息（`Frame`/`History`/find）
    /// 合计突破预算；超时后置 `hit_budget` 并经 `wake` 续轮处理剩余消息。
    pub fn poll_terminal(&mut self) {
        self.drain_daemon_ctrl_events();
        let mut changed = false;
        let mut invalidate_panel = false;
        let mut frame_only_msg = false;
        let mut non_frame_change = false;
        let started = Instant::now();
        let mut hit_budget = false;
        // 先检查预算再 `poll()`：`poll()` 会取走一条消息，超时后不能弹出却不处理。
        loop {
            if poll_budget_exhausted(started.elapsed(), POLL_BUDGET) {
                hit_budget = true;
                break;
            }
            let Some(poll) = self.transport_state.client.as_ref().map(PtyTransport::poll) else {
                break;
            };
            match poll {
                Poll::Message(msg) => {
                    self.process_polled_message(
                        msg,
                        &mut changed,
                        &mut invalidate_panel,
                        &mut frame_only_msg,
                        &mut non_frame_change,
                    );
                    if poll_budget_exhausted(started.elapsed(), POLL_BUDGET) {
                        hit_budget = true;
                        break;
                    }
                }
                Poll::Empty => break,
                Poll::Closed => {
                    invalidate_panel = true;
                    let closed_sock = self
                        .transport_state.client
                        .as_ref()
                        .and_then(PtyTransport::socket_path)
                        .map(Path::to_path_buf);
                    let was_pipe = matches!(self.transport_state.client, Some(PtyTransport::Pipe(_)));
                    self.transport_state.client = None;
                    self.window_host.flags.ready = false;
                    self.handle_transport_closed(was_pipe, closed_sock.as_deref(), true);
                    changed = true;
                    non_frame_change = true;
                    break;
                }
            }
        }
        // 共享同一时间片预算轮询副 Pipe 与副 Daemon 连接（同窗混排或升级共存场景）。
        if !hit_budget && self.transport_state.daemon_pool.aux_pipe.is_some() {
            loop {
                if poll_budget_exhausted(started.elapsed(), POLL_BUDGET) {
                    hit_budget = true;
                    break;
                }
                let Some(poll) = self.transport_state.daemon_pool.aux_pipe.as_ref().map(Client::poll) else {
                    break;
                };
                match poll {
                    Poll::Message(msg) => {
                        self.process_polled_message(
                            msg,
                            &mut changed,
                            &mut invalidate_panel,
                            &mut frame_only_msg,
                            &mut non_frame_change,
                        );
                        if poll_budget_exhausted(started.elapsed(), POLL_BUDGET) {
                            hit_budget = true;
                            break;
                        }
                    }
                    Poll::Empty => break,
                    Poll::Closed => {
                        self.transport_state.daemon_pool.aux_pipe = None;
                        if self.handle_transport_closed(true, None, false) {
                            changed = true;
                            invalidate_panel = true;
                            non_frame_change = true;
                        }
                        break;
                    }
                }
            }
        }
        if !hit_budget && !self.transport_state.daemon_pool.aux_daemons.is_empty() {
            let aux_keys: Vec<PathBuf> = self.transport_state.daemon_pool.aux_daemons.keys().cloned().collect();
            let mut dead_keys = Vec::new();
            'aux: for key in aux_keys {
                loop {
                    if poll_budget_exhausted(started.elapsed(), POLL_BUDGET) {
                        hit_budget = true;
                        break 'aux;
                    }
                    let Some(poll) = self.transport_state.daemon_pool.aux_daemons.get(&key).map(DaemonClient::poll) else {
                        break;
                    };
                    match poll {
                        Poll::Message(msg) => {
                            self.process_polled_message(
                                msg,
                                &mut changed,
                                &mut invalidate_panel,
                                &mut frame_only_msg,
                                &mut non_frame_change,
                            );
                            if poll_budget_exhausted(started.elapsed(), POLL_BUDGET) {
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
                self.transport_state.daemon_pool.aux_daemons.remove(&k);
                if self.handle_transport_closed(false, Some(&k), false) {
                    changed = true;
                    invalidate_panel = true;
                    non_frame_change = true;
                }
            }
        }
        self.drain_daemon_ctrl_events();
        if hit_budget {
            (self.window_host.wake)();
        }
        if invalidate_panel {
            self.invalidate_agent_panel_cache();
            self.runtime_caches.last_agent_panel_frame_inval = None;
            self.runtime_caches.agent_panel_inval_due = None;
            non_frame_change = true;
        } else if frame_only_msg {
            let now = Instant::now();
            if self
                .runtime_caches.last_agent_panel_frame_inval
                .is_none_or(|t| now.duration_since(t) >= PANEL_FRAME_INVAL_INTERVAL)
            {
                self.invalidate_agent_panel_cache();
                self.runtime_caches.last_agent_panel_frame_inval = Some(now);
                self.runtime_caches.agent_panel_inval_due = None;
                let outcome = self.sync_agent_snapshots();
                if outcome.needs_redraw(
                    self.tabs_state.agent_panel.open || self.tabs_state.agent_panel.popover_anchor.is_some(),
                ) {
                    self.try_queue_visual_diff();
                }
            } else if self.runtime_caches.agent_panel_inval_due.is_none()
                && let Some(last) = self.runtime_caches.last_agent_panel_frame_inval
            {
                self.runtime_caches.agent_panel_inval_due = Some(last + PANEL_FRAME_INVAL_INTERVAL);
            }
        }
        let mut other_polled = false;
        let mut toast_progress_only = false;
        match self.poll_paste_events() {
            PollOutcome::Full => other_polled = true,
            PollOutcome::ToastProgress => toast_progress_only = true,
            PollOutcome::None => {}
        }
        if self.poll_remote_collab_events() {
            other_polled = true;
        }
        if self.poll_palette_dir_scan() {
            other_polled = true;
        }
        let settings_visible = self.settings.open || self.window_host.flags.is_settings_window;
        if self.settings.poll_probe() {
            if settings_visible {
                self.try_queue_visual_diff();
            } else {
                other_polled = true;
            }
        }
        if self.settings.poll_action() {
            if settings_visible {
                self.try_queue_visual_diff();
            } else {
                other_polled = true;
            }
        }
        let probe_gen = links::link_probe_gen();
        if probe_gen != self.runtime_caches.last_link_probe_gen {
            self.runtime_caches.last_link_probe_gen = probe_gen;
            if self.refresh_hover_link() {
                other_polled = true;
            }
        }
        if self.poll_update_check() {
            other_polled = true;
        }
        match self.poll_update_download() {
            PollOutcome::Full => other_polled = true,
            PollOutcome::ToastProgress => toast_progress_only = true,
            PollOutcome::None => {}
        }
        if self.poll_release_notes() {
            other_polled = true;
        }
        if self.poll_discovered_agent_probe() {
            other_polled = true;
        }
        if self.poll_agent_setup_probe() {
            other_polled = true;
        }
        if other_polled {
            changed = true;
            non_frame_change = true;
        }
        if changed {
            if non_frame_change || toast_progress_only {
                self.runtime_caches.render_cache.scroll_blit.invalidate_content();
            }
            self.schedule_pty_redraw(!non_frame_change && !toast_progress_only);
        } else if toast_progress_only {
            if let Some(rect) = self.toast_progress_damage_rect() {
                self.request_damage_rects(&[rect]);
            } else {
                self.schedule_pty_redraw(false);
            }
        }
    }

    /// 处理单条辅助进程消息；仅当消息影响当前可见界面或顶栏展示时返回 `true`。
    pub(in crate::app) fn handle_message(&mut self, msg: FromHelper) -> bool {
        match msg {
            FromHelper::Hello { magic, version, .. } => {
                if magic == MAGIC && version == VERSION {
                    self.window_host.flags.ready = true;
                    self.window_host.flags.crashed = false;
                    self.restore_session_tabs();
                    self.flush_spawns();
                } else {
                    self.transport_state.client = None;
                    self.show_notice_level(
                        NoticeLevel::Error,
                        tr("tinc-pty 协议版本不匹配", "tinc-pty protocol version mismatch").to_owned(),
                    );
                }
                true
            }
            FromHelper::Frame { tab: id, frame } => {
                let active = self.is_pane_in_active_tab(id);
                if self.tabs_state.header_state.hover_state.hover_link_key.is_some_and(|(pane, _, _, _)| pane == id) {
                    self.tabs_state.header_state.hover_state.hover_link_key = None;
                }
                let check_remote_probe = self.pane_has_ssh_control(id);
                let mut has_remote_signal = check_remote_probe
                    && frame.lines.iter().any(|(_, l)| !l.text.trim().is_empty());
                let has_find_on_pane = self
                    .tabs_state
                    .search_state
                    .find
                    .as_ref()
                    .is_some_and(|f| f.tab == id);
                let has_inline_on_pane = self.pane_has_inline_agent(id);
                let is_hidden = self.is_hidden();
                let has_transport = self.has_any_transport();
                let mut clean_pty_ranges: Option<super::scroll_blit::LineRanges> = None;
                let mut invalidate_scroll_blit = false;
                let mut grant_ipc_credit = false;
                if let Some(tab) = self.pane_by_id_mut(id) {
                    if active {
                        let clean_frame = !frame.full
                            && tab.ended.is_none()
                            && tab.early_blocks.is_none()
                            && tab.images.is_empty()
                            && tab.selection.is_none()
                            && frame.cleared == tab.cleared
                            && frame.modes.has(Modes::ALT_SCREEN) == tab.modes.has(Modes::ALT_SCREEN)
                            && frame.modes.has(Modes::REVERSE) == tab.modes.has(Modes::REVERSE)
                            && tab.rows.len() == usize::from(frame.rows)
                            && tab.grid_rows() == tab.rows.len()
                            && !has_inline_on_pane
                            && !has_find_on_pane;
                        if clean_frame {
                            // 栈上直接收集绝对行号脏区间（零堆分配），超限时升级整帧。
                            let mut ranges = super::scroll_blit::LineRanges::default();
                            let mut fits = true;
                            for &(r, _) in &frame.lines {
                                let abs = frame.history.1 + u64::from(r);
                                if !ranges.add(abs, abs + 1) {
                                    fits = false;
                                    break;
                                }
                            }
                            if fits && frame.scroll > 0 {
                                let bottom_start = frame.rows.saturating_sub(frame.scroll);
                                let start_abs = frame.history.1 + u64::from(bottom_start);
                                let end_abs = frame.history.1 + u64::from(frame.rows);
                                fits = ranges.add(start_abs, end_abs);
                            }
                            if fits {
                                clean_pty_ranges = Some(ranges);
                            } else {
                                invalidate_scroll_blit = true;
                            }
                        } else {
                            invalidate_scroll_blit = true;
                        }
                    }
                    tab.apply(frame);
                    if let Some(blocks) = tab.early_blocks.take() {
                        tab.set_blocks(blocks);
                        if active {
                            invalidate_scroll_blit = true;
                        }
                    }
                    // 当桌面窗口被完全遮挡/最小化，或该窗格不在当前活动标签，且存在活跃 Bridge/IPC 租约时，
                    // 立即返还 `Credit` 以保持终端状态实时更新，同时桌面 GUI 仍保持 0 FPS 停绘。
                    let ipc_leased = if let Some(until) = tab.ipc_credit_until {
                        if Instant::now() < until {
                            true
                        } else {
                            tab.ipc_credit_until = None;
                            false
                        }
                    } else {
                        false
                    };
                    if should_grant_ipc_credit(
                        has_transport,
                        is_hidden,
                        active,
                        tab.ended.is_some(),
                        ipc_leased,
                    ) {
                        tab.credit_due = false;
                        grant_ipc_credit = true;
                    } else {
                        tab.credit_due = true;
                    }
                    if check_remote_probe {
                        has_remote_signal |= !tab.cwd.is_empty() || !tab.title.is_empty();
                    }
                }
                if grant_ipc_credit {
                    self.send_to_pane_transport(id, &ToHelper::Credit { tab: id });
                }
                if invalidate_scroll_blit {
                    self.runtime_caches.render_cache.scroll_blit.invalidate_content();
                } else if let Some(ranges) = clean_pty_ranges {
                    self.runtime_caches
                        .render_cache
                        .scroll_blit
                        .record_pty_ranges(id, ranges);
                }
                if has_remote_signal {
                    self.maybe_probe_remote_capabilities(id);
                }
                if let Some(find) = &mut self.tabs_state.search_state.find
                    && find.tab == id
                    && find.matcher.is_some()
                {
                    find.stale = true;
                }
                if active {
                    self.fetch_missing_history_for(id);
                }
                self.sync_prompt_idle_col(id);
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
                    self.runtime_caches.request_state.requests.get(&req_id).map(|&(_, k)| k)
                } else {
                    self.runtime_caches.request_state.requests.remove(&req_id).map(|(_, k)| k)
                };
                match kind {
                    None => false,
                    Some(ReqKind::Find) => {
                        if let Some(find) = self.tabs_state.search_state.find.as_mut().filter(|f| f.tab == id) {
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
                            .runtime_caches.request_state.requests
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
                        }
                        cleared
                    }
                    Some(ReqKind::CopyBlockOutput(block_id)) => {
                        if let Some(tab) = self.pane_by_id_mut(id) {
                            tab.store_history(start, lines);
                        }
                        let still_waiting = self.runtime_caches.request_state.requests.values().any(|&(t, k)| {
                            t == id && k == ReqKind::CopyBlockOutput(block_id)
                        });
                        if !still_waiting {
                            self.finish_copy_block_output(id, block_id);
                        }
                        false
                    }
                    Some(ReqKind::View) => {
                        let received_any = !lines.is_empty();
                        if let Some(tab) = self.pane_by_id_mut(id) {
                            tab.store_history(start, lines);
                        }
                        let active = self.is_pane_in_active_tab(id);
                        // `TermTab::missing()` 每次仅返回第一段缺失区间（例如先取吸顶行或首段缺口）；
                        // 当前请求收齐且确实写入了新行时继续拉取下一段缺口，避免快速跳转后视口留白。
                        if active && !more && received_any {
                            self.fetch_missing_history_for(id);
                        }
                        active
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
                            self.tabs_state.pane_ui.pane_shell_titles.insert(id, title);
                            self.tabs_state.pane_ui.pane_command_titles.remove(&id);
                        }
                        Some(false) => {
                            self.tabs_state.pane_ui.pane_command_titles.insert(id, title);
                        }
                        None => {}
                    }
                    changed
                }
                Event::Cwd(path) => {
                    let mut changed = false;
                    let mut redraw_tab = false;
                    let mut record_path = None;
                    if let Some(tab) = self.pane_by_id_mut(id)
                        && tab.cwd != path
                    {
                        record_path = Some(path.clone());
                        tab.cwd = path;
                        changed = true;
                        redraw_tab = tab.name.is_empty() && tab.title.is_empty();
                    }
                    if let Some(recorded) = record_path {
                        self.record_pane_recent_dir(id, &recorded);
                    }
                    if changed {
                        self.mark_state_dirty();
                    }
                    redraw_tab
                }
                // 按 OSC 52 权限策略处理可见窗格的剪贴板写入请求，后台标签始终忽略。
                Event::Clipboard(text) => {
                    if self.is_pane_viewed(id) {
                        match self.prefs_state.prefs.osc52_write {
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
                    if notify && !self.window_host.flags.focused {
                        self.request_attention();
                    }
                    if notify
                        && changed
                        && (!self.window_host.flags.focused || !is_viewed)
                        && let Some(s) = status.as_ref()
                    {
                        match self.prefs_state.prefs.agent_notify {
                            settings::AgentNotifyMode::Off => {}
                            settings::AgentNotifyMode::Sound => {
                                crate::app::play_notification_sound(
                                    &self.prefs_state.prefs.agent_notify_sound,
                                );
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
                                crate::app::post_system_notification(title, subtitle, body);
                            }
                        }
                    }
                    self.notify_ipc_waiters(id, WaitEvent::Status);
                    changed
                }
                Event::Bell => {
                    if !self.window_host.flags.focused {
                        self.request_attention();
                    }
                    let mut redraw_bell = false;
                    if matches!(
                        self.prefs_state.prefs.bell_mode,
                        settings::BellMode::Visual | settings::BellMode::Both
                    ) && self.is_pane_viewed(id)
                    {
                        self.tabs_state.pane_ui.bell_flashes.insert(id, Instant::now());
                        redraw_bell = true;
                    }
                    if matches!(
                        self.prefs_state.prefs.bell_mode,
                        settings::BellMode::Sound | settings::BellMode::Both
                    ) {
                        crate::app::play_notification_sound(&self.prefs_state.prefs.bell_sound);
                    }
                    redraw_bell
                }
                Event::Notify { title, body } => {
                    if !self.window_host.flags.focused {
                        self.request_attention();
                    }
                    if !self.window_host.flags.focused || !self.is_pane_viewed(id) {
                        match self.prefs_state.prefs.agent_notify {
                            settings::AgentNotifyMode::Off => {}
                            settings::AgentNotifyMode::Sound => {
                                crate::app::play_notification_sound(
                                    &self.prefs_state.prefs.agent_notify_sound,
                                );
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
                                crate::app::post_system_notification(display_title, "", &body);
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
                let mut check_clear_status = false;
                let mut started_ssh_target: Option<String> = None;
                if let Some(tab) = self.pane_by_id_mut(id) {
                    was_busy = !ipc_ops::is_idle_shell_prompt(tab);
                    let prev_last = tab.blocks.last().map(|b| (b.id, b.exit));
                    let prev_running_id = tab.blocks.last().filter(|b| b.running()).map(|b| b.id);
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
                    if let Some(b) = tab.blocks.last()
                        && b.running()
                        && Some(b.id) != prev_running_id
                    {
                        started_ssh_target =
                            ssh_config::extract_interactive_ssh_target(&b.text);
                    }
                    if new_last_id != prev_last.map(|(bid, _)| bid)
                        && tab.status.as_ref().is_some_and(|s| {
                            matches!(s.state, StatusState::Error | StatusState::Done)
                        })
                    {
                        check_clear_status = true;
                    }
                    if let Some(failed) = new_done {
                        if !is_viewed {
                            tab.unseen = Some(failed);
                            unseen_changed = true;
                        }
                        if !self.window_host.flags.focused {
                            notify_attention = true;
                        }
                    }
                }
                if check_clear_status
                    && self.pane_by_id(id).is_some_and(|tab| {
                        ipc_ops::pane_agent_name_with_custom(
                            tab,
                            &self.prefs_state.prefs.custom_agents,
                        )
                        .is_none()
                    })
                    && let Some(tab) = self.pane_by_id_mut(id)
                {
                    tab.status = None;
                    unseen_changed = true;
                }
                let restored = self.restore_pane_after_command_exit(id, was_busy);
                if notify_attention {
                    self.request_attention();
                }
                if let Some(target) = started_ssh_target {
                    self.record_recent_ssh(&target);
                }
                self.sync_prompt_idle_col(id);
                self.notify_ipc_waiters(id, WaitEvent::Blocks);
                is_active || unseen_changed || restored
            }
            FromHelper::Process { tab: id, name } => {
                let (clean_name, elevated) = tinc_pty::protocol::decode_process_name(&name);
                let mut changed = false;
                let mut was_busy = false;
                let mut found = false;
                if let Some(tab) = self.pane_by_id_mut(id) {
                    found = true;
                    was_busy = !ipc_ops::is_idle_shell_prompt(tab);
                    if tab.process != clean_name {
                        clean_name.clone_into(&mut tab.process);
                        changed = true;
                    }
                }
                if found {
                    let elev_changed = if elevated {
                        self.tabs_state.pane_ui.elevated_panes.insert(id)
                    } else {
                        self.tabs_state.pane_ui.elevated_panes.remove(&id)
                    };
                    changed |= elev_changed;
                }
                let restored = self.restore_pane_after_command_exit(id, was_busy);
                changed || restored
            }
            FromHelper::Exited { tab: id, code, .. } => {
                self.tabs_state.pane_ui.elevated_panes.remove(&id);
                let typed = self.pane_by_id_mut(id).is_some_and(|tab| {
                    tab.ended = Some(TabEnd::Exited(code));
                    tab.end_program_status();
                    tab.typed
                });
                if self.transport_state.daemon_pool.pane_sessions.remove(&id).is_some() {
                    self.mark_state_dirty();
                    self.release_idle_daemon_transports();
                }
                self.discard_inline_agent_for_pane(id);
                self.notify_ipc_waiters(id, WaitEvent::Exited);
                // 同步上游 Winc `3f2c0b06c`：POSIX Shell 无参 `exit`/⌃D 会沿用上条命令退出码，
                // 用户已交互过的窗格无论退出码如何均按偏好自动关闭；未输入即非零退出的仍保留便于排错。
                if self.prefs_state.prefs.close_on_clean_exit && (code == 0 || typed) {
                    self.close_pane_by_id(id);
                }
                true
            }
            FromHelper::Disconnected { tab: id } => {
                self.tabs_state.pane_ui.elevated_panes.remove(&id);
                if let Some(tab) = self.pane_by_id_mut(id) {
                    tab.ended = Some(TabEnd::Disconnected);
                    tab.end_program_status();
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
            // Winc 编辑器远端连接代理消息，Tinc 不走编辑器远端隧道转发。
            FromHelper::Remote { .. } => false,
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
        let cmd_title = self.tabs_state.pane_ui.pane_command_titles.remove(&id);
        let fallback_title = self.tabs_state.pane_ui.pane_shell_titles.get(&id).cloned().unwrap_or_default();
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
        self.window_host.flags.focused
            && self
                .tabs_state.tabs
                .get(self.tabs_state.active)
                .is_some_and(|t| t.panes().any(|p| p.id == id))
    }

    pub(super) fn request_attention(&self) {
        if !self.window_host.flags.focused
            && let Some(window) = &self.window_host.window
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

}

#[cfg(test)]
mod poll_budget_tests {
    use super::{POLL_BUDGET, poll_budget_exhausted};
    use std::time::Duration;

    #[test]
    fn poll_budget_is_exhausted_at_or_after_limit_only() {
        assert!(!poll_budget_exhausted(Duration::ZERO, POLL_BUDGET));
        assert!(!poll_budget_exhausted(Duration::from_micros(4_999), POLL_BUDGET));
        assert!(poll_budget_exhausted(POLL_BUDGET, POLL_BUDGET));
        assert!(poll_budget_exhausted(
            POLL_BUDGET + Duration::from_millis(1),
            POLL_BUDGET
        ));
        assert_eq!(POLL_BUDGET, Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod attach_budget_tests {
    use super::*;

    #[test]
    fn attach_timeout_is_capped_by_shared_restore_deadline() {
        let now = Instant::now();
        let per_call = Duration::from_secs(2);
        assert_eq!(attach_timeout_within(None, per_call, now), Some(per_call));

        let deadline = now + Duration::from_millis(400);
        assert_eq!(
            attach_timeout_within(Some(deadline), per_call, now),
            Some(Duration::from_millis(400))
        );
        let later = now + Duration::from_millis(100);
        assert_eq!(
            attach_timeout_within(Some(deadline), per_call, later),
            Some(Duration::from_millis(300))
        );
        // 预算恰好耗尽或已过期：不再等待，调用方直接回退新 Spawn。
        assert_eq!(attach_timeout_within(Some(deadline), per_call, deadline), None);
        assert_eq!(
            attach_timeout_within(Some(deadline), per_call, deadline + Duration::from_millis(1)),
            None
        );
        // 剩余预算高于单次上限时仍按单次上限截断。
        let far = now + Duration::from_secs(60);
        assert_eq!(attach_timeout_within(Some(far), per_call, now), Some(per_call));
    }
}
