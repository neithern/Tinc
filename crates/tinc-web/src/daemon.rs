//! Headless 保活终端后端（M1/M2）：直连并复用 `tinc-pty --daemon`。
//!
//! - 网关进程作为唯一 `DaemonClient` 接入 `tinc-pty --daemon`，在内存中维护多浏览器广播 Hub，
//!   使多个浏览器设备/标签可同时观看与操作同一个后台保活会话，不触发 `AlreadyAttached`；
//! - 复用 `winc_pty::ansi::FrameAnsiEncoder` 将 `FromHelper::Frame` 编码为标准 ANSI 增量流，
//!   实现断线重连 0 闪烁恢复（含 TUI 备选屏与回滚历史）与服务端 `Credit` 背压合并；
//! - 网关优雅退出时发送 `ReleaseClient` 移交全部存活会话，确保重启网关不中断任何终端或 Agent。

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tinc_ipc::{
    DEFAULT_WAIT_TIMEOUT_MS, JsonWriter, MAX_WAIT_TIMEOUT_MS, WaitCondition, WatchBroadcaster,
    json_error,
};
use tinc_pty::client::DaemonClient;
use tinc_pty::protocol::{AttachRole, CtrlResponse, decode_process_name};
use tinc_support::theme_tokens::{detect_builtin_agent, remote_or_container_env_name};
use tokio::sync::broadcast;
use winc_pty::ansi::FrameAnsiEncoder;
use winc_pty::client::Poll;
use winc_pty::protocol::{
    Block, Cursor, Event, Frame, FromHelper, Line, Modes, ProgramStatus, Size, StatusKind,
    StatusState, Theme, ToHelper,
};

use crate::config::DesktopDefaults;
use crate::error::ApiError;

/// 取命令块首行命令摘要（用于窗格列表中的运行/最近命令胶囊，截断到 200 字符）。
fn block_cmd_summary(block: &Block) -> Option<String> {
    let line = block.text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut out: String = line.chars().take(200).collect();
    if line.chars().count() > 200 {
        out.push('…');
    }
    Some(out)
}

/// 单个窗格在网关内存缓存的最大主屏回滚历史行数（供新连入浏览器灌入 scrollback）。
const MAX_CACHED_HISTORY: usize = 1500;
/// 每个窗格的增量 ANSI 广播队列容量。
const PANE_STREAM_CAP: usize = 128;
/// 单次 `ToHelper::Input` 切片上限（与桌面端一致）。
const INPUT_CHUNK: usize = 32 * 1024;

struct ManagedPane {
    tab: u16,
    session_id: Option<String>,
    cols: u16,
    rows: u16,
    name: String,
    tag: Option<String>,
    /// 新建窗格时使用的启动命令（重启时沿用；认领的保活会话为 `None`）。
    launch_cmd: Option<String>,
    locked: bool,
    /// 正在执行 `restart_pane` 期间的并发防重入锁。
    restarting: bool,
    title: String,
    cwd: String,
    process: String,
    elevated_root: bool,
    status: Option<ProgramStatus>,
    blocks: Vec<Block>,
    ended: Option<i32>,
    screen: Vec<Line>,
    history: VecDeque<Line>,
    /// `tinc-pty` 报告的绝对行坐标范围 `(history_start, history_end)`（屏幕首行位于 `history_range.1`）。
    history_range: (u64, u64),
    cursor: Cursor,
    modes: Modes,
    encoder: FrameAnsiEncoder,
    stream_tx: broadcast::Sender<Vec<u8>>,
    /// 认领已存活后台会话后待拉取最近回滚历史（等首帧拿到 `frame.history` 后再按精确尾部区间请求）。
    pending_history_fetch: bool,
}

impl ManagedPane {
    fn new(tab: u16, session_id: Option<String>, cols: u16, rows: u16, tag: Option<String>) -> Self {
        let (stream_tx, _) = broadcast::channel(PANE_STREAM_CAP);
        let rows = rows.max(1);
        Self {
            tab,
            session_id,
            cols: cols.max(1),
            rows,
            name: String::new(),
            tag,
            launch_cmd: None,
            locked: false,
            restarting: false,
            title: String::new(),
            cwd: String::new(),
            process: String::new(),
            elevated_root: false,
            status: None,
            blocks: Vec::new(),
            ended: None,
            screen: vec![Line::default(); usize::from(rows)],
            history: VecDeque::new(),
            history_range: (0, 0),
            cursor: Cursor::default(),
            modes: Modes::default(),
            encoder: FrameAnsiEncoder::new(),
            stream_tx,
            pending_history_fetch: false,
        }
    }

    fn env_name(&self) -> Option<&'static str> {
        if self.elevated_root {
            return Some("Root");
        }
        remote_or_container_env_name(&self.process)
    }

    fn agent_name(&self) -> Option<&'static str> {
        if self.ended.is_some() {
            return None;
        }
        detect_builtin_agent(
            &self.process,
            self.status.as_ref().and_then(|s| s.app.as_deref()),
            &self.title,
        )
    }

    fn display_label(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        if let Some(agent) = self.agent_name() {
            return agent.to_owned();
        }
        if !self.title.is_empty() {
            return self.title.clone();
        }
        if !self.process.is_empty() {
            return self.process.clone();
        }
        format!("Shell #{}", self.tab)
    }

    fn apply_frame(&mut self, frame: &Frame) -> Vec<u8> {
        self.cols = frame.cols.max(1);
        self.rows = frame.rows.max(1);
        let target_rows = usize::from(self.rows);

        if frame.full {
            self.screen.clear();
            self.screen.resize_with(target_rows, Line::default);
        } else {
            if self.screen.len() != target_rows {
                self.screen.resize_with(target_rows, Line::default);
            }
            if frame.scroll > 0 && !frame.modes.has(Modes::ALT_SCREEN) {
                let shift = usize::from(frame.scroll).min(self.screen.len());
                for line in self.screen.drain(..shift) {
                    if self.history.len() >= MAX_CACHED_HISTORY {
                        self.history.pop_front();
                    }
                    self.history.push_back(line);
                }
                self.screen.resize_with(target_rows, Line::default);
            } else if frame.scroll > 0 {
                let shift = usize::from(frame.scroll).min(self.screen.len());
                self.screen.drain(..shift);
                self.screen.resize_with(target_rows, Line::default);
            }
        }

        for (row, line) in &frame.lines {
            let idx = usize::from(*row);
            if idx < self.screen.len() {
                self.screen[idx] = line.clone();
            }
        }

        self.cursor = frame.cursor;
        self.modes = frame.modes;
        self.history_range = frame.history;
        self.encoder.encode_frame(frame)
    }

    fn line_at(&self, abs: u64) -> Option<&Line> {
        let screen_start = self.history_range.1;
        if abs >= screen_start {
            return self.screen.get((abs - screen_start) as usize);
        }
        let cached_start = screen_start.saturating_sub(self.history.len() as u64);
        if abs >= cached_start {
            return self.history.get((abs - cached_start) as usize);
        }
        None
    }

    fn last_finished_block_id(&self) -> Option<u32> {
        self.blocks.iter().rev().find(|b| b.exit.is_some()).map(|b| b.id)
    }

    fn snapshot_ansi(&self) -> Vec<u8> {
        let mut enc = FrameAnsiEncoder::new();
        let hist: Vec<Line> = self.history.iter().cloned().collect();
        enc.encode_snapshot(&hist, &self.screen, self.cursor, self.modes)
    }

    fn capture_text(&self, max_lines: usize, ansi: bool) -> String {
        let total = self.history.len() + self.screen.len();
        let take = max_lines.clamp(1, 5000).min(total);
        let skip = total.saturating_sub(take);
        let mut out = Vec::with_capacity(take);
        for line in self.history.iter().chain(self.screen.iter()).skip(skip) {
            if ansi {
                out.push(winc_pty::ansi::line_to_ansi(line));
            } else {
                out.push(winc_pty::strip_ansi(line.trimmed()).into_owned());
            }
        }
        while out.last().is_some_and(|l| l.is_empty()) {
            out.pop();
        }
        out.join("\n")
    }
}

/// 窗格状态变更事件类型（供无头 `wait` 与 `watch` 使用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaitEvent {
    Status,
    Blocks,
    Exited,
    Disconnected,
    Closed,
}

struct PaneWaiter {
    id: u64,
    pane: u16,
    until: WaitCondition,
    baseline_block_id: Option<u32>,
    deadline: Instant,
    reply: std::sync::mpsc::Sender<String>,
}

struct HubState {
    panes: BTreeMap<u16, ManagedPane>,
    next_tab: u16,
    active_pane: Option<u16>,
    history_req_seq: u32,
    waiters: Vec<PaneWaiter>,
    next_waiter_id: u64,
}

impl HubState {
    fn alloc_tab(&mut self) -> u16 {
        let mut id = self.next_tab.max(1);
        while self.panes.contains_key(&id) {
            id = id.wrapping_add(1).max(1);
        }
        self.next_tab = id.wrapping_add(1).max(1);
        id
    }
}

/// 面向浏览器多端共享的 `tinc-pty --daemon` 保活枢纽。
pub struct DaemonHub {
    client: Arc<DaemonClient>,
    state: Arc<Mutex<HubState>>,
    events: broadcast::Sender<String>,
    wake_pair: Arc<(Mutex<bool>, Condvar)>,
    connected: AtomicBool,
    shutdown: AtomicBool,
    /// 新建窗格默认回滚行数（与桌面 `DesktopDefaults::scrollback` 一致）。
    default_scrollback: u32,
    /// 当前是否处于深色主题（用于新建窗格注入 `COLORFGBG`）。
    is_dark: AtomicBool,
    /// 无头 `$TINC_SOCKET` 路径（启用无头 IPC 后写入新派生窗格环境变量）。
    ipc_socket: Mutex<Option<PathBuf>>,
    /// 无头 `tinc watch` 事件广播器句柄。
    watcher: Mutex<Option<WatchBroadcaster>>,
}

impl DaemonHub {
    /// 连接已有 `tinc-pty --daemon` 或自动拉起新守护进程，并认领所有未附加的后台保活会话。
    ///
    /// # Errors
    ///
    /// 未找到 `tinc-pty` 可执行文件或连接守护进程失败时返回错误。
    pub fn start(
        explicit_pty_bin: Option<&Path>,
        defaults: &DesktopDefaults,
    ) -> Result<Arc<Self>, String> {
        let pty_bin = locate_tinc_pty(explicit_pty_bin).ok_or_else(|| {
            "未找到 `tinc-pty` 可执行文件，请先构建/安装 `tinc-pty`，或通过 `--tinc-pty` / `$TINC_PTY` 指定路径".to_owned()
        })?;

        let wake_pair = Arc::new((Mutex::new(false), Condvar::new()));
        let wake_ref = Arc::clone(&wake_pair);
        let wake_fn: tinc_pty::client::WakeFn = Arc::new(move || {
            let (lock, cv) = &*wake_ref;
            let mut flag = lock.lock().unwrap_or_else(|e| e.into_inner());
            *flag = true;
            cv.notify_one();
        });

        let client = Arc::new(DaemonClient::connect_or_spawn_with_wake_and_role(
            &pty_bin,
            Some(wake_fn),
            AttachRole::Secondary,
        )?);
        let (events, _) = broadcast::channel(256);

        let hub = Arc::new(Self {
            client,
            state: Arc::new(Mutex::new(HubState {
                panes: BTreeMap::new(),
                next_tab: 1,
                active_pane: None,
                history_req_seq: 1,
                waiters: Vec::new(),
                next_waiter_id: 1,
            })),
            events,
            wake_pair,
            connected: AtomicBool::new(true),
            shutdown: AtomicBool::new(false),
            default_scrollback: defaults.scrollback.max(100),
            is_dark: AtomicBool::new(defaults.theme_mode != "light"),
            ipc_socket: Mutex::new(None),
            watcher: Mutex::new(None),
        });

        let initial_theme = if defaults.theme_mode == "light" {
            defaults.light_theme.as_str()
        } else {
            defaults.dark_theme.as_str()
        };
        hub.apply_theme_by_id(initial_theme);
        hub.adopt_existing_sessions();
        hub.spawn_pump_thread();
        Ok(hub)
    }

    fn adopt_existing_sessions(&self) {
        let Ok(list) = self.client.list_sessions(Duration::from_secs(2)) else {
            return;
        };
        for info in list {
            let tab = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st
                    .panes
                    .values()
                    .any(|p| p.session_id.as_deref() == Some(info.session_id.as_str()))
                {
                    continue;
                }
                st.alloc_tab()
            };
            let size = Size {
                cols: info.cols.max(1),
                rows: info.rows.max(1),
                width: 0,
                height: 0,
            };
            if self
                .client
                .attach_with_role(
                    &info.session_id,
                    tab,
                    size,
                    AttachRole::Secondary,
                    Duration::from_secs(2),
                )
                .is_ok()
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut pane = ManagedPane::new(
                    tab,
                    Some(info.session_id.clone()),
                    size.cols,
                    size.rows,
                    None,
                );
                pane.title = info.title;
                pane.cwd = info.cwd;
                pane.pending_history_fetch = true;
                st.panes.insert(tab, pane);
                if st.active_pane.is_none() {
                    st.active_pane = Some(tab);
                }
            }
        }
    }

    fn spawn_pump_thread(self: &Arc<Self>) {
        let hub = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("tinc-web-daemon-pump".to_owned())
            .spawn(move || hub.run_pump_loop());
    }

    fn run_pump_loop(&self) {
        while !self.shutdown.load(Ordering::Acquire) {
            let mut snapshot_dirty = false;

            while let Some(ctrl) = self.client.poll_ctrl() {
                if let CtrlResponse::SessionCreated { tab, session_id } = ctrl {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(pane) = st.panes.get_mut(&tab) {
                        pane.session_id = Some(session_id);
                        snapshot_dirty = true;
                    }
                }
            }

            loop {
                match self.client.poll() {
                    Poll::Message(msg) => {
                        if self.handle_pty_message(msg) {
                            snapshot_dirty = true;
                        }
                    }
                    Poll::Empty => break,
                    Poll::Closed => {
                        self.connected.store(false, Ordering::Release);
                        let _ = self
                            .events
                            .send(r#"{"type":"desktop.state","connected":false}"#.to_owned());
                        return;
                    }
                }
            }

            if snapshot_dirty {
                self.broadcast_snapshot();
            }

            self.expire_timed_out_waiters();

            let (lock, cv) = &*self.wake_pair;
            let mut flag = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !*flag && !self.shutdown.load(Ordering::Acquire) {
                let (guard, _) = cv
                    .wait_timeout(flag, Duration::from_millis(50))
                    .unwrap_or_else(|e| e.into_inner());
                flag = guard;
            }
            *flag = false;
        }
    }

    fn handle_pty_message(&self, msg: FromHelper) -> bool {
        match msg {
            FromHelper::Frame { tab, frame } => {
                let (bytes, hist_req) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let next_req_id = st.history_req_seq;
                    let mut used_req_id = false;
                    let res = st.panes.get_mut(&tab).map(|pane| {
                        let bytes = pane.apply_frame(&frame);
                        let tx = pane.stream_tx.clone();
                        let req = if pane.pending_history_fetch {
                            pane.pending_history_fetch = false;
                            let (hist_start, hist_end) = frame.history;
                            if hist_end > hist_start {
                                used_req_id = true;
                                let start = hist_end
                                    .saturating_sub(MAX_CACHED_HISTORY as u64)
                                    .max(hist_start);
                                Some(ToHelper::History {
                                    tab,
                                    id: next_req_id,
                                    start,
                                    end: hist_end,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        ((bytes, tx), req)
                    });
                    if used_req_id {
                        st.history_req_seq = st.history_req_seq.wrapping_add(1).max(1);
                    }
                    match res {
                        Some((stream, req)) => (Some(stream), req),
                        None => (None, None),
                    }
                };
                if let Some((bytes, tx)) = bytes
                    && !bytes.is_empty()
                {
                    let _ = tx.send(bytes);
                }
                if let Some(req) = hist_req {
                    let _ = self.client.send(&req);
                }
                let _ = self.client.send(&ToHelper::Credit { tab });
                false
            }
            FromHelper::History { tab, lines, .. } => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pane) = st.panes.get_mut(&tab) {
                    // 将拉取到的历史行前置到已实时滚出的行之前，保持严格时间顺序。
                    for line in lines.into_iter().rev() {
                        if pane.history.len() >= MAX_CACHED_HISTORY {
                            break;
                        }
                        pane.history.push_front(line);
                    }
                }
                false
            }
            FromHelper::Event { tab, event } => {
                let (dirty, status_changed) = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(pane) = st.panes.get_mut(&tab) else {
                        return false;
                    };
                    match event {
                        Event::Title(title) => {
                            if pane.title != title {
                                pane.title = title;
                                (true, false)
                            } else {
                                (false, false)
                            }
                        }
                        Event::Cwd(bytes) => {
                            let cwd = String::from_utf8_lossy(&bytes).into_owned();
                            if pane.cwd != cwd {
                                pane.cwd = cwd;
                                (true, false)
                            } else {
                                (false, false)
                            }
                        }
                        Event::Status(status) if pane.status != status => {
                            pane.status = status;
                            (true, true)
                        }
                        _ => (false, false),
                    }
                };
                if status_changed {
                    self.notify_ipc_waiters(tab, WaitEvent::Status, None);
                }
                dirty
            }
            FromHelper::Blocks { tab, blocks, .. } => {
                let updated = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(pane) = st.panes.get_mut(&tab) {
                        pane.blocks = blocks;
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    self.notify_ipc_waiters(tab, WaitEvent::Blocks, None);
                }
                updated
            }
            FromHelper::Process { tab, name } => {
                let (clean, elevated) = decode_process_name(&name);
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pane) = st.panes.get_mut(&tab)
                    && (pane.process != clean || pane.elevated_root != elevated)
                {
                    pane.process = clean.to_owned();
                    pane.elevated_root = elevated;
                    return true;
                }
                false
            }
            FromHelper::Exited { tab, code, .. } => {
                let updated = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(pane) = st.panes.get_mut(&tab) {
                        pane.ended = Some(code);
                        let notice = format!("\r\n\x1b[2m[进程已退出 ({code})]\x1b[0m\r\n");
                        let _ = pane.stream_tx.send(notice.into_bytes());
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    self.notify_ipc_waiters(tab, WaitEvent::Exited, None);
                }
                updated
            }
            FromHelper::Failed {
                tab,
                program,
                error,
                ..
            } => {
                let updated = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(pane) = st.panes.get_mut(&tab) {
                        pane.ended = Some(127);
                        let detail = if error.is_empty() {
                            format!("找不到命令 `{program}`")
                        } else {
                            format!("{program}: {error}")
                        };
                        let notice = format!("\r\n\x1b[31m[启动失败：{detail}]\x1b[0m\r\n");
                        let _ = pane.stream_tx.send(notice.into_bytes());
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    self.notify_ipc_waiters(tab, WaitEvent::Exited, None);
                }
                updated
            }
            FromHelper::Disconnected { tab } => {
                let updated = {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(pane) = st.panes.get_mut(&tab) {
                        pane.session_id = None;
                        pane.ended.get_or_insert(0);
                        let _ = pane
                            .stream_tx
                            .send(b"\r\n\x1b[33m[PTY \xe8\xbf\x9e\xe6\x8e\xa5\xe5\xb7\xb2\xe6\x96\xad\xe5\xbc\x80]\x1b[0m\r\n".to_vec());
                        true
                    } else {
                        false
                    }
                };
                if updated {
                    self.notify_ipc_waiters(tab, WaitEvent::Disconnected, None);
                }
                updated
            }
            FromHelper::Hello { .. } | FromHelper::Remote { .. } => false,
        }
    }

    /// 绑定无头 IPC Socket 路径与 `tinc watch` 事件广播器（启动后新派生的窗格自动注入 `TINC_SOCKET`）。
    pub fn set_ipc_context(&self, socket_path: PathBuf, watcher: WatchBroadcaster) {
        *self.ipc_socket.lock().unwrap_or_else(|e| e.into_inner()) = Some(socket_path);
        *self.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(watcher);
    }

    /// 优雅退出：把全部存活会话移交给 `tinc-pty --daemon` 后台保活（绝不杀死用户进程）。
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for waiter in st.waiters.drain(..) {
                let _ = waiter.reply.send(json_error("server_shutdown"));
            }
        }
        {
            let (lock, cv) = &*self.wake_pair;
            let mut flag = lock.lock().unwrap_or_else(|e| e.into_inner());
            *flag = true;
            cv.notify_all();
        }
        let keep_sessions: Vec<String> = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.panes
                .values()
                .filter(|p| p.ended.is_none())
                .filter_map(|p| p.session_id.clone())
                .collect()
        };
        let _ = self
            .client
            .release_client(keep_sessions, Duration::from_secs(2));
    }

    /// 守护进程当前是否处于连接状态。
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// 订阅网关全局事件流。
    pub fn subscribe_events(&self) -> broadcast::Receiver<String> {
        self.events.subscribe()
    }

    /// 订阅指定窗格的实时 ANSI 二进制流，并原子返回当前全屏 + 历史回滚快照。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn subscribe_pane(
        &self,
        pane_id: u16,
    ) -> Result<(Vec<u8>, broadcast::Receiver<Vec<u8>>), ApiError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pane = st
            .panes
            .get(&pane_id)
            .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
        let rx = pane.stream_tx.subscribe();
        let snapshot = pane.snapshot_ansi();
        Ok((snapshot, rx))
    }

    /// 生成全部窗格的 JSON 列表（结构与桌面端 `tinc ls` 兼容，附加 `env` / `keep_alive` /
    /// `session_id` / 运行中与最近完成的命令块摘要）。
    pub fn list_panes_json(&self) -> String {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = JsonWriter::with_capacity(512);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_array("panes", |w| {
                for (idx, pane) in st.panes.values().enumerate() {
                    let is_active = st.active_pane == Some(pane.tab);
                    w.object(|w| {
                        w.field_display("window", 0u32);
                        w.field_display("tab", idx);
                        w.field_display("pane", pane.tab);
                        w.field_bool("active", is_active);
                        w.field_bool("focused", is_active);
                        w.field_str("title", &pane.title);
                        w.field_str("label", &pane.display_label());
                        w.field_str("name", &pane.name);
                        w.field_str("cwd", &pane.cwd);
                        w.field_str("process", &pane.process);
                        w.field_display("cols", pane.cols);
                        w.field_display("rows", pane.rows);
                        w.field_bool("ended", pane.ended.is_some());
                        w.field_opt_display("exit_code", pane.ended);
                        w.field_bool("locked", pane.locked);
                        w.field_bool("keep_alive", pane.session_id.is_some() && pane.ended.is_none());
                        w.field_opt_str("session_id", pane.session_id.as_deref());
                        w.field_opt_str("env", pane.env_name());
                        w.field_opt_str("tag", pane.tag.as_deref());
                        w.field_opt_str("agent", pane.agent_name());
                        if let Some(block) = pane.blocks.iter().rev().find(|b| b.running()) {
                            let cmd = block_cmd_summary(block).unwrap_or_default();
                            w.field_object("running_block", |w| {
                                w.field_display("id", block.id);
                                w.field_str("cmd", &cmd);
                            });
                        }
                        if let Some(block) = pane
                            .blocks
                            .iter()
                            .rev()
                            .find(|b| b.output.is_some() && b.exit.is_some())
                        {
                            let cmd = block_cmd_summary(block).unwrap_or_default();
                            w.field_object("last_block", |w| {
                                w.field_display("id", block.id);
                                w.field_str("cmd", &cmd);
                                w.field_opt_display("exit", block.exit);
                                w.field_opt_display("duration_ms", block.duration);
                            });
                        }
                        if let Some(status) = &pane.status {
                            w.field_object("status", |w| write_status_json(w, status));
                        }
                    });
                }
            });
        });
        w.into_string()
    }

    fn broadcast_snapshot(&self) {
        let raw = self.list_panes_json();
        let envelope = format!(r#"{{"type":"panes.snapshot","connected":true,"data":{raw}}}"#);
        let _ = self.events.send(envelope);
    }

    /// 新建一个后台保活终端会话（可选 `cwd`、`cmd`、`tag`）。
    ///
    /// # Errors
    ///
    /// 守护进程连接断开时返回 503。
    pub fn new_pane(
        &self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
    ) -> Result<String, ApiError> {
        self.new_pane_with_env(cwd, cmd, tag, &[])
    }

    /// 新建一个后台保活终端会话（支持附加自定义环境变量）。
    ///
    /// # Errors
    ///
    /// 守护进程连接断开时返回 503。
    pub fn new_pane_with_env(
        &self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
        extra_env: &[(String, String)],
    ) -> Result<String, ApiError> {
        let tab = self.create_pane(cwd, cmd, tag, extra_env)?;
        self.broadcast_snapshot();
        let mut w = JsonWriter::with_capacity(48);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", tab);
        });
        Ok(w.into_string())
    }

    /// 重启已结束的窗格：沿用原工作目录、启动命令、自定义名称与标签新建会话并移除旧窗格，返回新窗格编号。
    ///
    /// # Errors
    ///
    /// 窗格不存在、窗格未结束或已锁定、守护进程连接断开或启动新会话失败时返回错误。
    pub fn restart_pane(&self, pane_id: u16) -> Result<String, ApiError> {
        let (cwd, cmd, tag, name, session_id) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            if pane.locked {
                return Err(ApiError::forbidden(format!(
                    "pane_locked: 窗格 {pane_id} 已锁定，拒绝重启"
                )));
            }
            if pane.ended.is_none() {
                return Err(ApiError::bad_request(format!(
                    "窗格 {pane_id} 仍在运行中，无需重启"
                )));
            }
            if pane.restarting {
                return Err(ApiError::bad_request(format!(
                    "窗格 {pane_id} 正在重启中，请勿重复操作"
                )));
            }
            pane.restarting = true;
            (
                (!pane.cwd.is_empty()).then(|| pane.cwd.clone()),
                pane.launch_cmd.clone(),
                pane.tag.clone(),
                pane.name.clone(),
                pane.session_id.clone(),
            )
        };
        let tab = match self.create_pane(cwd.as_deref(), cmd.as_deref(), tag.as_deref(), &[]) {
            Ok(tab) => tab,
            Err(err) => {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(old) = st.panes.get_mut(&pane_id) {
                    old.restarting = false;
                }
                return Err(err);
            }
        };
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(new_pane) = st.panes.get_mut(&tab) {
                new_pane.name = name;
            }
            st.panes.remove(&pane_id);
            if st.active_pane == Some(pane_id) {
                st.active_pane = Some(tab);
            }
        }
        if let Some(sid) = session_id {
            let _ = self.client.kill(&sid, Duration::from_secs(2));
        } else {
            let _ = self.client.send(&ToHelper::Close { tab: pane_id });
        }
        self.broadcast_snapshot();
        let mut w = JsonWriter::with_capacity(64);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", tab);
            w.field_display("replaced", pane_id);
        });
        Ok(w.into_string())
    }

    fn create_pane(
        &self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
        extra_env: &[(String, String)],
    ) -> Result<u16, ApiError> {
        let (tab, cols, rows) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let tab = st.alloc_tab();
            let cleaned_tag = tag
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mut pane = ManagedPane::new(tab, None, 100, 30, cleaned_tag);
            pane.launch_cmd = cmd
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            st.panes.insert(tab, pane);
            st.active_pane = Some(tab);
            (tab, 100u16, 30u16)
        };

        let cwd_bytes = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_else(default_cwd_bytes);

        let (program, args, login) = match cmd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => {
                let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
                (
                    Some(shell.into_bytes()),
                    vec![b"-lc".to_vec(), c.as_bytes().to_vec()],
                    false,
                )
            }
            None => (None, Vec::new(), true),
        };

        let colorfgbg: &[u8] = if self.is_dark.load(Ordering::Acquire) {
            b"15;0"
        } else {
            b"0;15"
        };
        let mut env = vec![
            (b"TERM_PROGRAM".to_vec(), b"tinc".to_vec()),
            (b"COLORTERM".to_vec(), b"truecolor".to_vec()),
            (b"COLORFGBG".to_vec(), colorfgbg.to_vec()),
            (b"TINC_WINDOW".to_vec(), b"0".to_vec()),
            (b"TINC_PANE".to_vec(), tab.to_string().into_bytes()),
        ];
        if let Some(sock) = self
            .ipc_socket
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                env.push((
                    b"TINC_SOCKET".to_vec(),
                    sock.as_os_str().as_bytes().to_vec(),
                ));
            }
            #[cfg(not(unix))]
            {
                env.push((
                    b"TINC_SOCKET".to_vec(),
                    sock.to_string_lossy().into_owned().into_bytes(),
                ));
            }
        }
        if !has_utf8_locale_env() {
            let locale: &[u8] = if std::path::Path::new("/usr/share/locale/C.UTF-8").is_dir() {
                b"C.UTF-8"
            } else {
                b"en_US.UTF-8"
            };
            env.push((b"LANG".to_vec(), locale.to_vec()));
        }
        for (k, v) in extra_env {
            if !k.is_empty() {
                env.push((k.as_bytes().to_vec(), v.as_bytes().to_vec()));
            }
        }

        let integration = shell_integration_dir_bytes();

        if let Err(err) = self.client.send(&ToHelper::Spawn {
            tab,
            program,
            args,
            login,
            cwd: cwd_bytes,
            env,
            scrollback: self.default_scrollback,
            size: Size {
                cols,
                rows,
                width: 0,
                height: 0,
            },
            integration,
            banner: Vec::new(),
            replay: Vec::new(),
            record: None,
        }) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.panes.remove(&tab);
            return Err(ApiError::unavailable(format!("启动终端会话失败：{err}")));
        }
        Ok(tab)
    }

    /// 写入原始输入或括号粘贴文本到指定保活会话。
    ///
    /// # Errors
    ///
    /// 窗格不存在、已锁定、已退出或守护进程断开时返回错误。
    pub fn send_input(
        &self,
        pane_id: u16,
        text: &str,
        paste: bool,
        enter: bool,
    ) -> Result<String, ApiError> {
        let modes = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            if pane.locked {
                return Err(ApiError::forbidden(format!(
                    "pane_locked: 窗格 {pane_id} 已锁定，拒绝外部写入"
                )));
            }
            if pane.ended.is_some() {
                return Err(ApiError::bad_request(format!("窗格 {pane_id} 进程已退出")));
            }
            pane.modes
        };

        let mut bytes = if paste {
            let mut buf = Vec::with_capacity(text.len() + 16);
            winc_pty::input::paste(text, modes, &mut buf);
            buf
        } else {
            text.as_bytes().to_vec()
        };
        if enter {
            bytes.push(b'\r');
        }
        self.write_raw_bytes(pane_id, &bytes)?;

        let mut w = JsonWriter::with_capacity(48);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
        });
        Ok(w.into_string())
    }

    /// 直接把原始字节分片写入指定会话。
    ///
    /// # Errors
    ///
    /// 窗格锁定/不存在或守护进程不可达时返回错误。
    pub fn write_raw_bytes(&self, pane_id: u16, bytes: &[u8]) -> Result<(), ApiError> {
        if bytes.is_empty() {
            return Ok(());
        }
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            if pane.locked {
                return Err(ApiError::forbidden(format!(
                    "pane_locked: 窗格 {pane_id} 已锁定"
                )));
            }
            if pane.ended.is_some() {
                return Err(ApiError::bad_request(format!("窗格 {pane_id} 已退出")));
            }
        }

        let mut rest = bytes.len() as u64;
        for chunk in bytes.chunks(INPUT_CHUNK) {
            rest -= chunk.len() as u64;
            self.client
                .send(&ToHelper::Input {
                    tab: pane_id,
                    bytes: chunk.to_vec(),
                    rest,
                })
                .map_err(|e| ApiError::unavailable(format!("写入 PTY 失败：{e}")))?;
        }
        Ok(())
    }

    /// 同步调整指定会话的终端尺寸。
    ///
    /// # Errors
    ///
    /// 窗格不存在或发送失败时返回错误。
    pub fn resize_pane(&self, pane_id: u16, cols: u16, rows: u16) -> Result<(), ApiError> {
        let cols = cols.clamp(2, 1000);
        let rows = rows.clamp(2, 400);
        let changed = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            if pane.cols == cols && pane.rows == rows {
                false
            } else {
                pane.cols = cols;
                pane.rows = rows;
                true
            }
        };
        if changed {
            self.client
                .send(&ToHelper::Resize {
                    tab: pane_id,
                    size: Size {
                        cols,
                        rows,
                        width: 0,
                        height: 0,
                    },
                })
                .map_err(|e| ApiError::unavailable(format!("调整终端尺寸失败：{e}")))?;
        }
        Ok(())
    }

    /// 抓取指定窗格的最近文本（支持 ANSI 颜色）。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn capture_pane(&self, pane_id: u16, lines: usize, ansi: bool) -> Result<String, ApiError> {
        let text = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            pane.capture_text(lines, ansi)
        };
        let mut w = JsonWriter::with_capacity(text.len() + 64);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_str("text", &text);
        });
        Ok(w.into_string())
    }

    /// 返回指定窗格的 OSC 133 命令块摘要列表（最新 20 条）。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn list_blocks_json(&self, pane_id: u16) -> Result<String, ApiError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pane = st
            .panes
            .get(&pane_id)
            .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
        let mut w = JsonWriter::with_capacity(256);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_array("blocks", |w| {
                let start = pane.blocks.len().saturating_sub(20);
                for b in &pane.blocks[start..] {
                    let cmd = block_cmd_summary(b).unwrap_or_default();
                    w.object(|w| {
                        w.field_display("id", b.id);
                        w.field_str("cmd", &cmd);
                        w.field_bool("running", b.running());
                        w.field_opt_display("exit", b.exit);
                        w.field_opt_display("duration_ms", b.duration);
                    });
                }
            });
        });
        Ok(w.into_string())
    }

    /// 切换指定窗格的写入锁状态。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn toggle_lock(&self, pane_id: u16, explicit: Option<bool>) -> Result<String, ApiError> {
        let locked = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            pane.locked = explicit.unwrap_or(!pane.locked);
            pane.locked
        };
        self.broadcast_snapshot();
        let mut w = JsonWriter::with_capacity(64);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_bool("locked", locked);
        });
        Ok(w.into_string())
    }

    /// 聚焦指定窗格。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn focus_pane(&self, pane_id: u16) -> Result<String, ApiError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.panes.contains_key(&pane_id) {
                return Err(ApiError::not_found(format!("未找到窗格 {pane_id}")));
            }
            st.active_pane = Some(pane_id);
        }
        self.broadcast_snapshot();
        Ok(format!(r#"{{"ok":true,"pane":{pane_id}}}"#))
    }

    /// 清空指定窗格屏幕与回滚历史。
    ///
    /// # Errors
    ///
    /// 窗格不存在或发送失败时返回错误。
    pub fn clear_pane(&self, pane_id: u16) -> Result<String, ApiError> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            pane.history.clear();
        }
        self.client
            .send(&ToHelper::Clear { tab: pane_id })
            .map_err(|e| ApiError::unavailable(format!("清屏失败：{e}")))?;
        Ok(format!(r#"{{"ok":true,"pane":{pane_id}}}"#))
    }

    /// 重命名指定窗格标签。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn rename_pane(&self, pane_id: u16, name: &str) -> Result<String, ApiError> {
        let cleaned = name.trim().to_owned();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            pane.name.clone_from(&cleaned);
        }
        self.broadcast_snapshot();
        let mut w = JsonWriter::with_capacity(cleaned.len() + 64);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_str("name", &cleaned);
        });
        Ok(w.into_string())
    }

    /// 为指定窗格设置或清除语义标签。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn tag_pane(&self, pane_id: u16, tag: &str) -> Result<String, ApiError> {
        let cleaned = tag.trim();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .get_mut(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            pane.tag = (!cleaned.is_empty()).then(|| cleaned.to_owned());
        }
        self.broadcast_snapshot();
        let mut w = JsonWriter::with_capacity(cleaned.len() + 64);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_str("tag", cleaned);
        });
        Ok(w.into_string())
    }

    /// 按 `pane` / `tag` / 活动窗格顺序解析目标窗格编号（供无头 IPC 调度器使用）。
    pub(crate) fn resolve_target_pane(
        &self,
        pane: Option<u16>,
        tag: Option<&str>,
    ) -> Result<u16, String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = pane {
            return st
                .panes
                .contains_key(&id)
                .then_some(id)
                .ok_or_else(|| format!("未找到窗格 {id}"));
        }
        if let Some(t) = tag.map(str::trim).filter(|s| !s.is_empty()) {
            let matches: Vec<u16> = st
                .panes
                .values()
                .filter(|p| p.tag.as_deref() == Some(t))
                .map(|p| p.tab)
                .collect();
            return match matches.as_slice() {
                [] => Err(format!("未找到标签为 `{t}` 的窗格")),
                [only] => Ok(*only),
                many => st
                    .active_pane
                    .filter(|a| many.contains(a))
                    .ok_or_else(|| format!("标签 `{t}` 匹配多个窗格，请显式指定 --pane")),
            };
        }
        st.active_pane
            .filter(|id| st.panes.contains_key(id))
            .or_else(|| st.panes.keys().next().copied())
            .ok_or_else(|| "当前没有可用窗格".to_owned())
    }

    /// 列出所有匹配指定标签的窗格编号（按编号升序）。
    pub(crate) fn resolve_panes_by_tag(&self, tag: &str) -> Vec<u16> {
        let t = tag.trim();
        if t.is_empty() {
            return Vec::new();
        }
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.panes
            .values()
            .filter(|p| p.tag.as_deref() == Some(t))
            .map(|p| p.tab)
            .collect()
    }

    /// 按 OSC 133 命令块结构化抓取指定窗格最近一条命令的文本、退出码、耗时与输出。
    pub(crate) fn capture_last_command(
        &self,
        pane_id: u16,
        max_lines: usize,
        ansi: bool,
    ) -> Result<String, ApiError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pane = st
            .panes
            .get(&pane_id)
            .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
        let block = pane
            .blocks
            .iter()
            .rev()
            .find(|b| b.exit.is_some())
            .or_else(|| pane.blocks.iter().rev().find(|b| b.output.is_some()));
        let Some(block) = block else {
            let text = pane.capture_text(max_lines, ansi);
            let mut w = JsonWriter::with_capacity(text.len() + 64);
            w.object(|w| {
                w.field_bool("ok", true);
                w.field_display("pane", pane.tab);
                w.field_bool("has_block", false);
                w.field_str("text", &text);
            });
            return Ok(w.into_string());
        };
        let limit = max_lines.clamp(1, 5000) as u64;
        let screen_end = pane.history_range.1 + pane.screen.len() as u64;
        let out_start = block.output.unwrap_or(block.command);
        let out_end = block.end.unwrap_or(screen_end).min(screen_end);
        let cached_start = pane
            .history_range
            .1
            .saturating_sub(pane.history.len() as u64);
        let start = out_end
            .saturating_sub(limit)
            .max(out_start)
            .max(cached_start);
        let mut lines: Vec<String> = Vec::new();
        for abs in start..out_end {
            if let Some(line) = pane.line_at(abs) {
                lines.push(if ansi {
                    winc_pty::ansi::line_to_ansi(line)
                } else {
                    winc_pty::strip_ansi(line.trimmed()).into_owned()
                });
            }
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let command = if !block.text.is_empty() {
            block.text.clone()
        } else {
            pane.line_at(block.command)
                .map(|l| winc_pty::strip_ansi(l.trimmed()).into_owned())
                .unwrap_or_default()
        };
        let cwd = if !block.cwd.is_empty() {
            String::from_utf8_lossy(&block.cwd).into_owned()
        } else {
            pane.cwd.clone()
        };
        let text = lines.join("\n");
        let mut w = JsonWriter::with_capacity(command.len() + cwd.len() + text.len() + 128);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane.tab);
            w.field_bool("has_block", true);
            w.field_display("block_id", block.id);
            w.field_str("command", &command);
            w.field_str("cwd", &cwd);
            w.field_opt_display_or_null("exit_code", block.exit);
            w.field_opt_display_or_null("duration_ms", block.duration);
            w.field_bool("running", block.running());
            w.field_str("text", &text);
        });
        Ok(w.into_string())
    }

    /// 抓屏并返回带光标位置的完整 IPC JSON（与桌面端 `tinc capture` 字段对齐）。
    pub(crate) fn capture_pane_ipc(
        &self,
        pane_id: u16,
        lines: usize,
        ansi: bool,
    ) -> Result<String, ApiError> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pane = st
            .panes
            .get(&pane_id)
            .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
        let text = pane.capture_text(lines, ansi);
        let total = pane.history.len() + pane.screen.len();
        let take = lines.clamp(1, 5000).min(total);
        let skip = total.saturating_sub(take);
        let cursor_idx = pane.history.len() + usize::from(pane.cursor.row);
        let cursor_row = (cursor_idx >= skip && cursor_idx < total).then_some(cursor_idx - skip);
        let mut w = JsonWriter::with_capacity(text.len() + 96);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_str("text", &text);
            w.field_opt_display("cursor_row", cursor_row);
            w.field_display("cursor_col", pane.cursor.col);
            w.field_bool("cursor_visible", pane.cursor.visible);
        });
        Ok(w.into_string())
    }

    /// 事件驱动等待指定窗格达到目标状态。
    pub(crate) fn ipc_wait_pane(
        &self,
        pane_id: u16,
        until: WaitCondition,
        timeout_ms: Option<u64>,
        reply: std::sync::mpsc::Sender<String>,
    ) {
        let ms = timeout_ms
            .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
            .clamp(100, MAX_WAIT_TIMEOUT_MS);
        let deadline = Instant::now() + Duration::from_millis(ms);
        let immediate = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pane) = st.panes.get(&pane_id) else {
                drop(st);
                let _ = reply.send(json_error(&format!("未找到窗格 {pane_id}")));
                return;
            };
            if let Some(reason) = wait_condition_satisfied_now(pane, until) {
                Some(wait_response_json(pane, reason))
            } else {
                let baseline_block_id = pane.last_finished_block_id();
                let id = st.next_waiter_id;
                st.next_waiter_id = st.next_waiter_id.wrapping_add(1).max(1);
                st.waiters.push(PaneWaiter {
                    id,
                    pane: pane_id,
                    until,
                    baseline_block_id,
                    deadline,
                    reply: reply.clone(),
                });
                None
            }
        };
        if let Some(resp) = immediate {
            let _ = reply.send(resp);
        }
    }

    /// 原子化发送输入并等待窗格达成目标条件（目标处于 `blocked` 或 `locked` 时拒绝发送）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ipc_send_and_wait(
        &self,
        pane_id: u16,
        text: &str,
        paste: bool,
        enter: bool,
        until: WaitCondition,
        timeout_ms: Option<u64>,
        reply: std::sync::mpsc::Sender<String>,
    ) {
        let ms = timeout_ms
            .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
            .clamp(100, MAX_WAIT_TIMEOUT_MS);
        let deadline = Instant::now() + Duration::from_millis(ms);
        let (waiter_id, modes) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pane) = st.panes.get(&pane_id) else {
                drop(st);
                let _ = reply.send(json_error(&format!("未找到窗格 {pane_id}")));
                return;
            };
            if pane.locked {
                drop(st);
                let _ = reply.send(json_error(&format!(
                    "pane_locked: 窗格 {pane_id} 已锁定，拒绝外部写入"
                )));
                return;
            }
            if pane.ended.is_some() {
                drop(st);
                let _ = reply.send(json_error(&format!("窗格 {pane_id} 进程已退出")));
                return;
            }
            if pane
                .status
                .as_ref()
                .is_some_and(|s| s.state == StatusState::Blocked)
            {
                drop(st);
                let _ = reply.send(json_error(
                    "agent_blocked: 目标窗格当前处于等待处理状态，已取消发送",
                ));
                return;
            }
            let modes = pane.modes;
            let baseline_block_id = pane.last_finished_block_id();
            let id = st.next_waiter_id;
            st.next_waiter_id = st.next_waiter_id.wrapping_add(1).max(1);
            st.waiters.push(PaneWaiter {
                id,
                pane: pane_id,
                until,
                baseline_block_id,
                deadline,
                reply: reply.clone(),
            });
            (id, modes)
        };

        let mut bytes = if paste {
            let mut buf = Vec::with_capacity(text.len() + 16);
            winc_pty::input::paste(text, modes, &mut buf);
            buf
        } else {
            text.as_bytes().to_vec()
        };
        if enter {
            bytes.push(b'\r');
        }
        if let Err(err) = self.write_raw_bytes(pane_id, &bytes) {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.waiters.retain(|w| w.id != waiter_id);
            drop(st);
            let _ = reply.send(json_error(&err.message));
        }
    }

    fn expire_timed_out_waiters(&self) {
        let now = Instant::now();
        let expired: Vec<std::sync::mpsc::Sender<String>> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.waiters.is_empty() {
                return;
            }
            let mut timed_out = Vec::new();
            let mut i = 0;
            while i < st.waiters.len() {
                if now >= st.waiters[i].deadline {
                    timed_out.push(st.waiters.swap_remove(i).reply);
                } else {
                    i += 1;
                }
            }
            timed_out
        };
        for tx in expired {
            let _ = tx.send(json_error("wait_timeout"));
        }
    }

    fn notify_ipc_waiters(&self, pane_id: u16, event: WaitEvent, closed_tag: Option<String>) {
        let watcher = self
            .watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let watch_payload = if let Some(w) = &watcher
            && w.has_watchers()
        {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            build_watch_event_payload(&st, pane_id, event, closed_tag.as_deref())
        } else {
            None
        };
        if let Some((w, (tag, json))) = watcher.zip(watch_payload) {
            w.publish(pane_id, tag.as_deref(), &json);
        }

        let responses: Vec<(std::sync::mpsc::Sender<String>, String)> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.waiters.is_empty() {
                return;
            }
            let mut ready = Vec::new();
            let mut i = 0;
            while i < st.waiters.len() {
                if st.waiters[i].pane != pane_id {
                    i += 1;
                    continue;
                }
                if matches!(event, WaitEvent::Closed) {
                    let waiter = st.waiters.swap_remove(i);
                    ready.push((waiter.reply, json_error("pane_closed")));
                    continue;
                }
                let matched = st.panes.get(&pane_id).and_then(|pane| {
                    let waiter = &st.waiters[i];
                    wait_condition_matched_event(
                        pane,
                        waiter.until,
                        waiter.baseline_block_id,
                        event,
                    )
                    .map(|reason| wait_response_json(pane, reason))
                });
                if let Some(resp) = matched {
                    let waiter = st.waiters.swap_remove(i);
                    ready.push((waiter.reply, resp));
                } else {
                    i += 1;
                }
            }
            ready
        };
        for (tx, resp) in responses {
            let _ = tx.send(resp);
        }
    }

    /// 显式关闭并终止指定窗格及其后台 PTY 进程。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn close_pane(&self, pane_id: u16) -> Result<String, ApiError> {
        let (session_id, tag) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pane = st
                .panes
                .remove(&pane_id)
                .ok_or_else(|| ApiError::not_found(format!("未找到窗格 {pane_id}")))?;
            if st.active_pane == Some(pane_id) {
                st.active_pane = st.panes.keys().next().copied();
            }
            (pane.session_id, pane.tag)
        };
        self.notify_ipc_waiters(pane_id, WaitEvent::Closed, tag);
        if let Some(sid) = session_id {
            let _ = self.client.kill(&sid, Duration::from_secs(2));
        } else {
            let _ = self.client.send(&ToHelper::Close { tab: pane_id });
        }
        self.broadcast_snapshot();
        Ok(format!(r#"{{"ok":true,"pane":{pane_id}}}"#))
    }

    /// 向 `tinc-pty` 推送当前主题色板（用于 OSC 10/11/12 配色查询与 Mode 2031 深浅色推送）。
    pub fn apply_theme_by_id(&self, theme_id: &str) {
        let Some(t) = tinc_support::theme_tokens::CURATED_THEMES
            .iter()
            .find(|t| t.id == theme_id)
        else {
            return;
        };
        self.is_dark.store(t.dark, Ordering::Release);
        let to_rgb = |hex: u32| -> [u8; 3] {
            [((hex >> 16) & 0xff) as u8, ((hex >> 8) & 0xff) as u8, (hex & 0xff) as u8]
        };
        let mut palette = [[0u8; 3]; 16];
        for (dst, &src) in palette.iter_mut().zip(t.ansi.iter()) {
            *dst = to_rgb(src);
        }
        let _ = self.client.send(&ToHelper::Theme(Theme {
            fg: to_rgb(t.text),
            bg: to_rgb(t.card),
            cursor: to_rgb(t.accent),
            palette,
        }));
    }
}

fn match_status_condition(until: WaitCondition, state: StatusState) -> Option<&'static str> {
    match (until, state) {
        (WaitCondition::Done, StatusState::Done) => Some("done"),
        (WaitCondition::Done, StatusState::Idle) => Some("idle"),
        (WaitCondition::Done, StatusState::Blocked) => Some("blocked"),
        (WaitCondition::Done, StatusState::Error) => Some("error"),
        (WaitCondition::Blocked, StatusState::Blocked) => Some("blocked"),
        (WaitCondition::Error, StatusState::Error) => Some("error"),
        (WaitCondition::Idle, StatusState::Idle) => Some("idle"),
        (WaitCondition::Idle, StatusState::Done) => Some("done"),
        (WaitCondition::Any, StatusState::Blocked) => Some("blocked"),
        (WaitCondition::Any, StatusState::Error) => Some("error"),
        (WaitCondition::Any, StatusState::Done) => Some("done"),
        (WaitCondition::Any, StatusState::Idle) => Some("idle"),
        _ => None,
    }
}

fn wait_condition_satisfied_now(pane: &ManagedPane, until: WaitCondition) -> Option<&'static str> {
    if pane.ended.is_some() {
        return Some("exited");
    }
    let status = pane.status.as_ref()?;
    match_status_condition(until, status.state)
}

fn wait_condition_matched_event(
    pane: &ManagedPane,
    until: WaitCondition,
    baseline_block_id: Option<u32>,
    event: WaitEvent,
) -> Option<&'static str> {
    match event {
        WaitEvent::Exited => Some("exited"),
        WaitEvent::Disconnected => Some("disconnected"),
        WaitEvent::Closed => None,
        WaitEvent::Blocks => {
            let block = pane.blocks.iter().rev().find(|b| b.exit.is_some())?;
            if Some(block.id) == baseline_block_id {
                return None;
            }
            let failed = block.exit != Some(0);
            match until {
                WaitCondition::Done | WaitCondition::Idle | WaitCondition::Any => {
                    Some(if failed { "command_error" } else { "command_done" })
                }
                WaitCondition::Error if failed => Some("command_error"),
                _ => None,
            }
        }
        WaitEvent::Status => {
            let status = pane.status.as_ref()?;
            match_status_condition(until, status.state)
        }
    }
}

fn wait_response_json(pane: &ManagedPane, event: &str) -> String {
    let mut w = JsonWriter::with_capacity(128);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_display("pane", pane.tab);
        w.field_str("event", event);
        w.field_bool("ended", pane.ended.is_some());
        w.field_opt_str("agent", pane.agent_name());
        if let Some(status) = &pane.status {
            w.field_object("status", |w| write_status_json(w, status));
        }
    });
    w.into_string()
}

fn build_watch_event_payload(
    st: &HubState,
    pane_id: u16,
    event: WaitEvent,
    closed_tag: Option<&str>,
) -> Option<(Option<String>, String)> {
    if matches!(event, WaitEvent::Closed) {
        let mut w = JsonWriter::with_capacity(64);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_display("pane", pane_id);
            w.field_str("event", "closed");
            w.field_opt_str("tag", closed_tag);
        });
        return Some((closed_tag.map(str::to_owned), w.into_string()));
    }
    let pane = st.panes.get(&pane_id)?;
    let tag = pane.tag.as_deref();
    let (event_name, exit_code) = match event {
        WaitEvent::Exited => ("exited", None),
        WaitEvent::Disconnected => ("disconnected", None),
        WaitEvent::Status => ("status", None),
        WaitEvent::Blocks => {
            let b = pane.blocks.last()?;
            match b.exit {
                Some(0) => ("command_done", Some(0)),
                Some(code) => ("command_error", Some(code)),
                None => ("command_start", None),
            }
        }
        WaitEvent::Closed => return None,
    };
    let mut w = JsonWriter::with_capacity(160);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_display("pane", pane.tab);
        w.field_str("event", event_name);
        w.field_opt_str("tag", tag);
        w.field_opt_display("exit", exit_code);
        w.field_bool("ended", pane.ended.is_some());
        w.field_opt_str("agent", pane.agent_name());
        if let Some(status) = &pane.status {
            w.field_object("status", |w| write_status_json(w, status));
        }
    });
    Some((tag.map(str::to_owned), w.into_string()))
}

fn write_status_json(w: &mut JsonWriter, status: &ProgramStatus) {
    let state_str = match status.state {
        StatusState::Idle => "idle",
        StatusState::Done => "done",
        StatusState::Working => "working",
        StatusState::Error => "error",
        StatusState::Blocked => "blocked",
    };
    w.field_str("state", state_str);
    if let Some(kind) = status.kind {
        let kind_str = match kind {
            StatusKind::Permission => "permission",
            StatusKind::Question => "question",
            StatusKind::Auth => "auth",
        };
        w.field_str("kind", kind_str);
    }
    w.field_opt_display("progress", status.progress);
    w.field_opt_str("app", status.app.as_deref().filter(|s| !s.is_empty()));
    w.field_opt_str("title", status.title.as_deref().filter(|s| !s.is_empty()));
    w.field_opt_str("msg", status.msg.as_deref().filter(|s| !s.is_empty()));
}

fn has_utf8_locale_env() -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"].into_iter().any(|k| {
        std::env::var(k).ok().is_some_and(|v| {
            let lower = v.to_ascii_lowercase();
            lower.contains("utf-8") || lower.contains("utf8")
        })
    })
}

fn default_cwd_bytes() -> Vec<u8> {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).to_string_lossy().into_owned().into_bytes();
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned().into_bytes())
        .unwrap_or_else(|_| b"/".to_vec())
}

/// 返回用于注入 OSC 133 / OSC 7 Shell Integration 脚本的用户私有目录字节路径。
fn shell_integration_dir_bytes() -> Option<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        tinc_support::paths::secure_private_temp_dir("tinc-shell-int")
            .map(|dir| dir.into_os_string().as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// 定位 `tinc-pty` 可执行文件：优先显式路径 / `$TINC_PTY`，其次同目录，最后 `$PATH`。
pub fn locate_tinc_pty(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit
        && p.is_file()
    {
        return Some(p.to_path_buf());
    }
    if let Some(env) = std::env::var_os("TINC_PTY").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(env);
        if p.is_file() {
            return Some(p);
        }
    }
    let name = format!("tinc-pty{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe() {
        let real = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(parent) = real.parent() {
            let sibling = parent.join(&name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(&name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_pane_tracks_scroll_history_env_and_agent_metadata() {
        let mut pane = ManagedPane::new(1, Some("sess-1".to_owned()), 80, 2, Some("work".to_owned()));
        let first = Frame {
            cols: 80,
            rows: 2,
            full: true,
            scroll: 0,
            lines: vec![
                (0, Line { text: "line-0".to_owned(), ..Line::default() }),
                (1, Line { text: "line-1".to_owned(), ..Line::default() }),
            ],
            ..Frame::default()
        };
        let bytes = pane.apply_frame(&first);
        assert!(!bytes.is_empty());

        let scrolled = Frame {
            cols: 80,
            rows: 2,
            full: false,
            scroll: 1,
            lines: vec![(1, Line { text: "line-2".to_owned(), ..Line::default() })],
            ..Frame::default()
        };
        let _ = pane.apply_frame(&scrolled);
        assert_eq!(pane.history.len(), 1);
        assert_eq!(pane.history[0].trimmed(), "line-0");
        assert_eq!(pane.capture_text(10, false), "line-0\nline-1\nline-2");

        let snap = String::from_utf8(pane.snapshot_ansi()).unwrap();
        assert!(snap.contains("line-0\x1b[K\r\n"));
        assert!(snap.contains("line-2"));

        pane.process = "ssh".to_owned();
        assert_eq!(pane.env_name(), Some("SSH"));
        pane.elevated_root = true;
        assert_eq!(pane.env_name(), Some("Root"));

        pane.elevated_root = false;
        pane.process = "claude".to_owned();
        assert_eq!(pane.agent_name(), Some("Claude Code"));
    }

    #[test]
    fn block_cmd_summary_uses_first_non_empty_line_and_truncates() {
        let block = Block {
            text: "\n  echo hello  \nsecond line".to_owned(),
            ..Block::default()
        };
        assert_eq!(block_cmd_summary(&block).as_deref(), Some("echo hello"));
        assert_eq!(block_cmd_summary(&Block::default()), None);

        let long = Block {
            text: "x".repeat(260),
            ..Block::default()
        };
        let summary = block_cmd_summary(&long).expect("non-empty command");
        assert_eq!(summary.chars().count(), 201);
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn line_at_wait_conditions_and_watch_payloads_match_desktop_semantics() {
        let mut pane = ManagedPane::new(3, Some("sess-3".to_owned()), 80, 2, Some("build".to_owned()));
        pane.history.push_back(Line {
            text: "hist-0".to_owned(),
            ..Line::default()
        });
        let frame = Frame {
            cols: 80,
            rows: 2,
            full: true,
            history: (10, 11),
            lines: vec![
                (0, Line { text: "out-1".to_owned(), ..Line::default() }),
                (1, Line { text: "out-2".to_owned(), ..Line::default() }),
            ],
            ..Frame::default()
        };
        let _ = pane.apply_frame(&frame);
        assert_eq!(pane.line_at(10).map(Line::trimmed), Some("hist-0"));
        assert_eq!(pane.line_at(11).map(Line::trimmed), Some("out-1"));
        assert_eq!(pane.line_at(12).map(Line::trimmed), Some("out-2"));
        assert!(pane.line_at(9).is_none());

        pane.blocks.push(Block {
            id: 42,
            command: 10,
            output: Some(11),
            end: Some(13),
            exit: Some(0),
            duration: Some(125),
            text: "echo ok".to_owned(),
            cwd: b"/tmp".to_vec(),
            ..Block::default()
        });
        assert_eq!(
            wait_condition_matched_event(&pane, WaitCondition::Done, Some(41), WaitEvent::Blocks),
            Some("command_done")
        );
        assert_eq!(
            wait_condition_matched_event(&pane, WaitCondition::Done, Some(42), WaitEvent::Blocks),
            None
        );

        let st = HubState {
            panes: BTreeMap::from([(3, pane)]),
            next_tab: 4,
            active_pane: Some(3),
            history_req_seq: 1,
            waiters: Vec::new(),
            next_waiter_id: 1,
        };
        let (tag, payload) =
            build_watch_event_payload(&st, 3, WaitEvent::Blocks, None).expect("watch payload");
        assert_eq!(tag.as_deref(), Some("build"));
        assert!(payload.contains(r#""event":"command_done""#));
        assert!(payload.contains(r#""exit":0"#));
    }
}
