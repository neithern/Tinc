//! 面向 AI Agent 与外部脚本的本地 Unix Socket 控制通道（借鉴 Rex CLI）。
//!
//! Tinc 启动 GUI 时在临时目录创建仅当前用户可读写的 Unix Domain Socket，
//! 并将路径写入 `$TINC_SOCKET`（连同 `$TINC_WINDOW`、`$TINC_PANE`、`TERM_PROGRAM=tinc`）
//! 注入到每个终端 PTY；外部脚本或 Coding Agent 通过 `tinc ls / split / send / capture / focus`
//! 即可查询窗口状态、拆分窗格、注入命令或抓取终端输出。

pub(crate) mod remote_proxy;

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read as _, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

/// IPC 服务器允许同时排队与处理的最大连接数（避免异常客户端风暴耗尽内存）。
#[cfg(unix)]
const MAX_CONCURRENT_IPC: usize = 32;

/// IPC 复用工作线程上限（按需惰性扩容，空闲时不创建，并发 `tinc wait` + `tinc ls` 时互不阻塞）。
#[cfg(unix)]
const IPC_MAX_WORKERS: usize = 8;

/// 单条 IPC 请求行的最大字节数（1 MiB），防止恶意或异常长行占满内存。
#[cfg(unix)]
const MAX_IPC_LINE_BYTES: usize = 1024 * 1024;

/// `tinc wait` / `tinc send --wait` 的等待目标条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitCondition {
    /// 等待任务完成（OSC 7501 `done`、OSC 133 命令块正常结束或进程退出）。
    Done,
    /// 等待程序阻塞需要人工处理（OSC 7501 `blocked` 或识别到确认提示）。
    Blocked,
    /// 等待程序报错（OSC 7501 `error` 或非零退出码）。
    Error,
    /// 等待程序进入空闲状态（OSC 7501 `idle` 或命令结束）。
    Idle,
    /// 等待任意终态或需关注状态（`done` / `blocked` / `error` / 进程退出）。
    Any,
}

impl WaitCondition {
    /// 从字符串解析等待条件。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "error" => Some(Self::Error),
            "idle" => Some(Self::Idle),
            "any" => Some(Self::Any),
            _ => None,
        }
    }

    /// 返回条件的规范名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Idle => "idle",
            Self::Any => "any",
        }
    }
}

/// `tinc split` 的拆分方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDirection {
    /// 左右拆分（默认）。
    Horizontal,
    /// 上下拆分。
    Vertical,
}

impl SplitDirection {
    /// 从字符串解析拆分方向（支持 `h`/`horizontal`/`right` 与 `v`/`vertical`/`down`）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "h" | "horiz" | "horizontal" | "right" => Some(Self::Horizontal),
            "v" | "vert" | "vertical" | "down" => Some(Self::Vertical),
            _ => None,
        }
    }

    /// 返回规范短名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "h",
            Self::Vertical => "v",
        }
    }
}

/// 多窗格 `tinc wait` 的并发等待模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitMode {
    /// 任意一个窗格满足条件即返回（默认）。
    Any,
    /// 等待全部指定窗格均满足条件后汇总返回。
    All,
}

impl WaitMode {
    /// 从字符串解析并发等待模式。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "any" => Some(Self::Any),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// 返回规范名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::All => "all",
        }
    }
}

/// 单个 IPC 请求（由监听线程解析后发往 `winit` 主线程执行）。
#[derive(Debug, Clone)]
pub enum IpcRequest {
    /// 列出所有窗口、标签与窗格（含 OSC 7501 状态、语义标签与启发式识别的 Agent）。
    List,
    /// 新建终端标签。
    New {
        /// 可选工作目录。
        cwd: Option<String>,
        /// 可选要运行的命令。
        cmd: Option<String>,
        /// 可选给新窗格绑定的语义标签。
        tag: Option<String>,
        /// 可选附加环境变量（`KEY=VAL` 列表）。
        env: Vec<(String, String)>,
    },
    /// 拆分指定或活动窗格。
    Split {
        /// 目标窗格编号（缺省时按 `target_tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位待拆分的源窗格。
        target_tag: Option<String>,
        /// 拆分方向（默认左右 `Horizontal`）。
        direction: SplitDirection,
        /// 可选工作目录。
        cwd: Option<String>,
        /// 可选要运行的命令。
        cmd: Option<String>,
        /// 可选给新拆分窗格绑定的语义标签。
        tag: Option<String>,
    },
    /// 向指定或活动窗格发送输入文本，可选括号粘贴与原子化等待目标状态。
    Send {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位单个目标窗格。
        tag: Option<String>,
        /// 按语义标签批量定位多个目标窗格。
        tags: Vec<String>,
        /// 要写入 PTY 的原始文本。
        text: String,
        /// 是否按括号粘贴模式编码（规范化换行并过滤提前结束标记）。
        paste: bool,
        /// 是否在末尾追加回车（`\r`）。
        enter: bool,
        /// 发送后原子化等待的目标条件（若目标当前已 `blocked` 则拒绝发送）。
        wait: Option<WaitCondition>,
        /// 等待超时（毫秒）。
        timeout_ms: Option<u64>,
    },
    /// 事件驱动等待单个或多个窗格达到目标状态。
    Wait {
        /// 目标窗格编号（单窗格兼容字段）。
        pane: Option<u16>,
        /// 多个目标窗格编号（非空时覆盖单 `pane`）。
        panes: Vec<u16>,
        /// 按语义标签定位单个目标窗格。
        tag: Option<String>,
        /// 按语义标签定位多个目标窗格。
        tags: Vec<String>,
        /// 多窗格并发等待模式（`any` / `all`）。
        mode: WaitMode,
        /// 等待条件。
        until: WaitCondition,
        /// 等待超时（毫秒，默认 300000）。
        timeout_ms: Option<u64>,
    },
    /// 抓取指定或活动窗格的可见屏幕、历史行或最后一条命令块（OSC 133）。
    Capture {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
        /// 最多返回的行数（默认 200）。
        lines: usize,
        /// 若为 true 则按 OSC 133 命令块结构化抓取最后一条命令及退出码。
        last_command: bool,
        /// 是否保留并重建 ANSI SGR 样式/颜色转义序列。
        ansi: bool,
    },
    /// 重命名指定窗格所在标签页（空字符串清除自定义名称）。
    Rename {
        /// 目标窗格编号。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
        /// 新标签名（空字符串清除自定义名）。
        name: String,
    },
    /// 切换到并聚焦指定窗格。
    Focus {
        /// 目标窗格编号。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 关闭指定窗格（跳过交互确认框，供自动化编排清理一次性窗格）。
    Close {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 清空指定窗格（或活动窗格）的屏幕与回滚历史。
    Clear {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 切换指定窗格（或活动窗格）的分屏最大化状态。
    Zoom {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 给指定窗格设置或清除语义标签。
    Tag {
        /// 目标窗格编号（缺省时取活动窗格）。
        pane: Option<u16>,
        /// 语义标签名（空字符串表示清除标签）。
        tag: String,
    },
    /// 使用系统默认应用打开一张或多张本地图片。
    Preview {
        /// 可选目标窗格编号（保留协议字段兼容）。
        #[allow(dead_code)]
        pane: Option<u16>,
        /// 本地图片绝对路径列表。
        paths: Vec<String>,
        /// 可选自定义标题（保留协议字段兼容）。
        #[allow(dead_code)]
        title: Option<String>,
        /// 兼容旧参数：若为 true 则直接返回成功。
        close: bool,
    },
}

/// 等待类请求的默认超时（毫秒：5 分钟）。
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 300_000;
/// 等待类请求允许的最大超时（毫秒：1 小时）。
pub const MAX_WAIT_TIMEOUT_MS: u64 = 3_600_000;

/// 当前 GUI 实例监听的 Socket 路径（供 `local_env` 注入 `$TINC_SOCKET`）。
static SOCKET_PATH: OnceLock<PathBuf> = OnceLock::new();
/// 后台 `bind` / 目录安全校验失败标记（置位后不再对外暴露不可连接的 `$TINC_SOCKET`）。
#[cfg(unix)]
static SOCKET_FAILED: AtomicBool = AtomicBool::new(false);

/// 返回当前 GUI 进程监听的 Socket 路径（若已启动且未绑定失败）。
pub fn current_socket_path() -> Option<&'static PathBuf> {
    #[cfg(unix)]
    if SOCKET_FAILED.load(Ordering::Acquire) {
        return None;
    }
    SOCKET_PATH.get()
}

/// 计算当前用户私有 IPC 目录的确定性路径（不做磁盘创建或权限校验，供主线程零阻塞生成 Socket 路径）。
#[cfg(unix)]
fn expected_ipc_dir() -> PathBuf {
    std::env::temp_dir().join(format!("tinc-ipc-{}", crate::paths::current_user_tag()))
}

/// 返回当前用户私有的 IPC 目录（`0700` 权限且校验非符号链接），消除共享临时目录的竞态窗口。
#[cfg(unix)]
fn secure_ipc_dir() -> Option<PathBuf> {
    crate::paths::secure_private_temp_dir("tinc-ipc")
}

/// 记录当前活跃实例 Socket 路径的指针文件（供未在 Tinc 内运行的 CLI 查找活跃窗口）。
fn pointer_path() -> PathBuf {
    #[cfg(unix)]
    if let Some(dir) = secure_ipc_dir() {
        return dir.join("active.sock-path");
    }
    let dir = std::env::temp_dir();
    let user = crate::paths::current_user_tag();
    dir.join(format!("tinc-{user}.sock-path"))
}

/// 持有 IPC 监听资源，应用退出时自动清理本进程创建的 Socket 文件与存活锁。
pub struct IpcGuard {
    path: PathBuf,
    #[cfg(unix)]
    created: std::sync::Arc<AtomicBool>,
    #[cfg(unix)]
    proc_lock: std::sync::Arc<std::sync::Mutex<Option<tinc_pty::ProcessLockGuard>>>,
}

impl Drop for IpcGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        let had_socket = self.created.load(Ordering::Acquire);
        #[cfg(not(unix))]
        let had_socket = true;

        if had_socket {
            let _ = std::fs::remove_file(&self.path);
            let ptr = pointer_path();
            if let Ok(saved) = std::fs::read_to_string(&ptr)
                && Path::new(saved.trim()) == self.path
            {
                let _ = std::fs::remove_file(ptr);
            }
        }
        #[cfg(unix)]
        if let Some(lock) = self
            .proc_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            lock.clean_exit();
        }
    }
}

/// 串行化本进程 `tinc-ipc` 绑定写指针与启动期 `sweep_stale_ipc_sockets`，防止删除刚写入的 `active.sock-path`。
#[cfg(unix)]
static IPC_POINTER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 扫描私有 IPC 目录，基于内核 `flock` 零等待清理上次崩溃残留的 `tinc-<old_pid>.sock`，
/// 并返回当前系统上其他存活 Tinc GUI 实例的数量。
pub fn sweep_stale_ipc_sockets() -> tinc_pty::SweepSummary {
    #[cfg(unix)]
    {
        let _guard = IPC_POINTER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = secure_ipc_dir() {
            return tinc_pty::sweep_dead_socket_dir(&dir, "tinc-", Some(std::process::id()));
        }
    }
    tinc_pty::SweepSummary::default()
}

/// 启动本地 Unix Socket 监听线程；主线程仅计算确定性 Socket 路径并写入 `SOCKET_PATH`，
/// 目录安全校验、旧文件清理、`bind` 与指针落盘均在后台线程完成，避免阻塞冷启动首帧。
#[cfg(unix)]
pub fn start_server(
    dispatch: impl Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync + 'static,
) -> Option<IpcGuard> {
    use std::os::unix::fs::PermissionsExt;

    let pid = std::process::id();
    let expected_dir = expected_ipc_dir();
    let path = expected_dir.join(format!("tinc-{pid}.sock"));
    let _ = SOCKET_PATH.set(path.clone());

    let dispatch = std::sync::Arc::new(dispatch);
    let busy = std::sync::Arc::new(AtomicUsize::new(0));
    let created = std::sync::Arc::new(AtomicBool::new(false));
    let created_bg = std::sync::Arc::clone(&created);
    let proc_lock = std::sync::Arc::new(std::sync::Mutex::new(None));
    let proc_lock_bg = std::sync::Arc::clone(&proc_lock);
    let bg_path = path.clone();

    std::thread::Builder::new()
        .name("tinc-ipc".to_owned())
        .spawn(move || {
            let Some(dir) = secure_ipc_dir() else {
                SOCKET_FAILED.store(true, Ordering::Release);
                return;
            };
            if dir != expected_dir {
                SOCKET_FAILED.store(true, Ordering::Release);
                return;
            }
            let listener = {
                let _ptr_guard = IPC_POINTER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let Some(lock_guard) =
                    tinc_pty::acquire_process_lock(&bg_path.with_extension("lock"))
                else {
                    SOCKET_FAILED.store(true, Ordering::Release);
                    return;
                };
                *proc_lock_bg.lock().unwrap_or_else(|e| e.into_inner()) = Some(lock_guard);
                let _ = std::fs::remove_file(&bg_path);
                let Ok(listener) = UnixListener::bind(&bg_path) else {
                    let _ = proc_lock_bg
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    SOCKET_FAILED.store(true, Ordering::Release);
                    return;
                };
                created_bg.store(true, Ordering::Release);
                let _ = std::fs::set_permissions(&bg_path, std::fs::Permissions::from_mode(0o600));
                let _ = crate::paths::write_atomic(
                    &dir.join("active.sock-path"),
                    &bg_path.to_string_lossy(),
                    true,
                );
                listener
            };

            // 有界队列 + 按需惰性扩容的复用工作线程池（0 → 最多 `IPC_MAX_WORKERS` 条，避免每次连接新建线程）。
            // `busy` 统计排队中 + 处理中的总在途连接数，既严格限制总并发不超过 `MAX_CONCURRENT_IPC`，
            // 也确保同时到达 `tinc wait` 与 `tinc ls` 时立即扩容、互不阻塞。
            // `alive_workers` 追踪当前存活的 worker 数，避免某个 worker 意外 panic 后永不补拉导致连接滞留。
            let (tx, rx) = mpsc::sync_channel::<UnixStream>(MAX_CONCURRENT_IPC);
            let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
            let alive_workers = std::sync::Arc::new(AtomicUsize::new(0));
            let mut next_worker_id = 0usize;

            for stream in listener.incoming().flatten() {
                let mut cur = busy.load(Ordering::Acquire);
                let in_flight = loop {
                    if cur >= MAX_CONCURRENT_IPC {
                        break None;
                    }
                    match busy.compare_exchange_weak(
                        cur,
                        cur + 1,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => break Some(cur + 1),
                        Err(next) => cur = next,
                    }
                };
                let Some(in_flight) = in_flight else {
                    reject_too_many(stream);
                    continue;
                };
                if let Err(err) = tx.try_send(stream) {
                    busy.fetch_sub(1, Ordering::AcqRel);
                    let stream = match err {
                        mpsc::TrySendError::Full(s) | mpsc::TrySendError::Disconnected(s) => s,
                    };
                    reject_too_many(stream);
                    continue;
                }
                let alive = alive_workers.load(Ordering::Acquire);
                if in_flight > alive && alive < IPC_MAX_WORKERS {
                    let worker_id = next_worker_id;
                    let worker_rx = std::sync::Arc::clone(&rx);
                    let worker_busy = std::sync::Arc::clone(&busy);
                    let worker_alive = std::sync::Arc::clone(&alive_workers);
                    let worker_dispatch = std::sync::Arc::clone(&dispatch);
                    alive_workers.fetch_add(1, Ordering::AcqRel);
                    if std::thread::Builder::new()
                        .name(format!("tinc-ipc-worker-{worker_id}"))
                        .spawn(move || {
                            let _alive_guard = DecOnDrop(&worker_alive);
                            loop {
                                let stream = {
                                    let guard = worker_rx.lock().unwrap_or_else(|e| e.into_inner());
                                    guard.recv()
                                };
                                let Ok(stream) = stream else {
                                    break;
                                };
                                let _guard = DecOnDrop(&worker_busy);
                                handle_connection(stream, &*worker_dispatch);
                            }
                        })
                        .is_ok()
                    {
                        next_worker_id = next_worker_id.wrapping_add(1);
                    } else {
                        alive_workers.fetch_sub(1, Ordering::AcqRel);
                        if alive_workers.load(Ordering::Acquire) == 0 {
                            // 极端场景下无任何存活 worker 且线程创建失败：在 accept 线程内联处理，避免连接永久滞留通道。
                            let queued = rx
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .try_recv()
                                .ok();
                            if let Some(stream) = queued {
                                let _guard = DecOnDrop(&busy);
                                handle_connection(stream, &*dispatch);
                            }
                        }
                    }
                }
            }
        })
        .ok()?;

    Some(IpcGuard {
        path,
        created,
        proc_lock,
    })
}

#[cfg(unix)]
fn reject_too_many(mut stream: UnixStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let resp = json_error("too_many_connections");
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.write_all(b"\n");
    let _ = stream.flush();
}

#[cfg(unix)]
struct DecOnDrop<'a>(&'a AtomicUsize);

#[cfg(unix)]
impl Drop for DecOnDrop<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(not(unix))]
pub fn start_server(
    _dispatch: impl Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync + 'static,
) -> Option<IpcGuard> {
    None
}

#[cfg(unix)]
fn handle_connection(
    mut stream: UnixStream,
    dispatch: &(dyn Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync),
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    {
        let mut reader = BufReader::new((&stream).take((MAX_IPC_LINE_BYTES + 1) as u64));
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            return;
        }
    }
    if line.len() > MAX_IPC_LINE_BYTES {
        let resp = json_error("request_too_large");
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
        return;
    }
    let response = match parse_request(line.trim()) {
        Ok(req) => {
            let wait_timeout = match &req {
                IpcRequest::Wait { timeout_ms, .. }
                | IpcRequest::Send {
                    wait: Some(_),
                    timeout_ms,
                    ..
                } => {
                    let ms = timeout_ms
                        .unwrap_or(DEFAULT_WAIT_TIMEOUT_MS)
                        .clamp(100, MAX_WAIT_TIMEOUT_MS);
                    Duration::from_millis(ms.saturating_add(1_500))
                }
                _ => Duration::from_secs(5),
            };
            let (tx, rx) = mpsc::channel();
            dispatch(req, tx);
            rx.recv_timeout(wait_timeout)
                .unwrap_or_else(|_| json_error("wait_timeout"))
        }
        Err(err) => json_error(&err),
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(b"\n");
    let _ = stream.flush();
}

/// 客户端向运行中的 Tinc GUI 发送一条 JSON 请求并读取单行 JSON 响应（默认 5 秒超时）。
///
/// # Errors
///
/// 当未找到活跃 Tinc 实例、Socket 连接/收发失败或响应超出长度限制时返回错误描述。
#[cfg(unix)]
pub fn send_request(payload: &str) -> Result<String, String> {
    send_request_with_timeout(payload, Duration::from_secs(5))
}

/// 客户端向运行中的 Tinc GUI 发送一条 JSON 请求并指定读取超时。
///
/// # Errors
///
/// 当未找到活跃 Tinc 实例、Socket 连接/收发超时或响应超出长度限制时返回错误描述。
#[cfg(unix)]
pub fn send_request_with_timeout(payload: &str, read_timeout: Duration) -> Result<String, String> {
    let mut stream = connect_client_socket()?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| {
            crate::i18n::tr_fmt!("发送请求失败：{e}", "Failed to send request: {e}")
        })?;
    let mut line = String::new();
    let mut reader = BufReader::new((&stream).take((MAX_IPC_LINE_BYTES + 1) as u64));
    reader.read_line(&mut line).map_err(|e| {
        crate::i18n::tr_fmt!("读取响应失败：{e}", "Failed to read response: {e}")
    })?;
    if line.len() > MAX_IPC_LINE_BYTES {
        return Err(crate::i18n::tr(
            "IPC 响应超出最大长度限制",
            "IPC response exceeded maximum line length",
        )
        .to_owned());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

#[cfg(not(unix))]
pub fn send_request(_payload: &str) -> Result<String, String> {
    Err(crate::i18n::tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(not(unix))]
pub fn send_request_with_timeout(_payload: &str, _read_timeout: Duration) -> Result<String, String> {
    Err(crate::i18n::tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(unix)]
fn connect_client_socket() -> Result<UnixStream, String> {
    let mut last_err: Option<(PathBuf, std::io::Error)> = None;
    if let Some(env) = std::env::var_os("TINC_SOCKET") {
        let p = PathBuf::from(env);
        if p.exists() {
            match UnixStream::connect(&p) {
                Ok(stream) => return Ok(stream),
                Err(err) => last_err = Some((p, err)),
            }
        }
    }
    let ptr = pointer_path();
    if let Ok(saved) = std::fs::read_to_string(&ptr) {
        let p = PathBuf::from(saved.trim());
        if p.exists() {
            match UnixStream::connect(&p) {
                Ok(stream) => return Ok(stream),
                Err(err) => last_err = Some((p, err)),
            }
        }
    }
    if let Some((sock, err)) = last_err {
        return Err(crate::i18n::tr_fmt!("无法连接到 Tinc 实例（{}）：{err}", "Failed to connect to Tinc instance ({}): {err}"; sock.display()));
    }
    Err(crate::i18n::tr(
        "未找到正在运行的 Tinc 实例（请先启动 Tinc，或在 Tinc 终端内运行）",
        "No running Tinc instance found (launch Tinc first, or run inside a Tinc terminal)",
    )
    .to_owned())
}

/// 构造错误 JSON 响应。
pub fn json_error(message: &str) -> String {
    let mut w = JsonWriter::with_capacity(message.len() + 28);
    w.object(|w| {
        w.field_bool("ok", false);
        w.field_str("error", message);
    });
    w.into_string()
}

/// 严格检查 IPC 响应 JSON 顶层 `"ok"` 字段是否为 `true`（避免正文内容误匹配）。
pub(crate) fn json_is_ok(resp: &str) -> bool {
    let Some(winc_config::Json::Object(obj)) = winc_config::Json::parse(resp) else {
        return false;
    };
    obj.iter()
        .any(|(k, v)| k == "ok" && matches!(v, winc_config::Json::Bool(true)))
}

/// 将字符串按 RFC 8259 转义并直接写入目标缓冲区（带双引号，零中间分配）。
pub(crate) fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 将字符串按 RFC 8259 转义为带引号的 JSON 字符串。
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    write_json_str(&mut out, s);
    out
}

/// 零中间堆分配的流式 JSON 构造器，直接向预分配 `String` 缓冲区写入对象、数组与标量。
pub(crate) struct JsonWriter {
    buf: String,
    need_comma: bool,
    pretty: bool,
    depth: usize,
}

impl JsonWriter {
    #[inline]
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
            pretty: false,
            depth: 0,
        }
    }

    /// 构造带 2 空格缩进与换行的格式化 JSON 构造器（用于 `config.json` 等可读配置文件）。
    #[inline]
    pub(crate) fn with_capacity_pretty(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
            pretty: true,
            depth: 0,
        }
    }

    #[inline]
    pub(crate) fn into_string(mut self) -> String {
        if self.pretty && !self.buf.ends_with('\n') {
            self.buf.push('\n');
        }
        self.buf
    }

    #[inline]
    fn write_indent(&mut self) {
        for _ in 0..self.depth {
            self.buf.push_str("  ");
        }
    }

    #[inline]
    fn sep(&mut self) {
        if self.need_comma {
            self.buf.push(',');
        }
        if self.pretty && self.depth > 0 {
            self.buf.push('\n');
            self.write_indent();
        }
        self.need_comma = true;
    }

    #[inline]
    fn write_key(&mut self, key: &str) {
        self.sep();
        write_json_str(&mut self.buf, key);
        if self.pretty {
            self.buf.push_str(": ");
        } else {
            self.buf.push(':');
        }
    }

    #[inline]
    pub(crate) fn object(&mut self, f: impl FnOnce(&mut Self)) {
        self.sep();
        self.buf.push('{');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_fields = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_fields {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push('}');
        self.need_comma = prev;
    }

    #[inline]
    pub(crate) fn val_str(&mut self, s: &str) {
        self.sep();
        write_json_str(&mut self.buf, s);
    }

    #[inline]
    pub(crate) fn val_display(&mut self, v: impl std::fmt::Display) {
        use std::fmt::Write as _;
        self.sep();
        let _ = write!(self.buf, "{v}");
    }

    #[inline]
    pub(crate) fn field_str(&mut self, key: &str, val: &str) {
        self.write_key(key);
        write_json_str(&mut self.buf, val);
    }

    #[inline]
    pub(crate) fn field_opt_str(&mut self, key: &str, val: Option<&str>) {
        if let Some(v) = val {
            self.field_str(key, v);
        }
    }

    #[inline]
    pub(crate) fn field_bool(&mut self, key: &str, val: bool) {
        self.write_key(key);
        self.buf.push_str(if val { "true" } else { "false" });
    }

    #[inline]
    pub(crate) fn field_display(&mut self, key: &str, val: impl std::fmt::Display) {
        use std::fmt::Write as _;
        self.write_key(key);
        let _ = write!(self.buf, "{val}");
    }

    #[inline]
    pub(crate) fn field_opt_display(&mut self, key: &str, val: Option<impl std::fmt::Display>) {
        if let Some(v) = val {
            self.field_display(key, v);
        }
    }

    #[inline]
    pub(crate) fn field_opt_display_or_null(
        &mut self,
        key: &str,
        val: Option<impl std::fmt::Display>,
    ) {
        self.write_key(key);
        match val {
            Some(v) => {
                use std::fmt::Write as _;
                let _ = write!(self.buf, "{v}");
            }
            None => self.buf.push_str("null"),
        }
    }

    #[inline]
    pub(crate) fn field_raw(&mut self, key: &str, raw_json: &str) {
        self.write_key(key);
        self.buf.push_str(raw_json);
    }

    #[inline]
    pub(crate) fn field_object(&mut self, key: &str, f: impl FnOnce(&mut Self)) {
        self.write_key(key);
        self.buf.push('{');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_fields = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_fields {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push('}');
        self.need_comma = prev;
    }

    #[inline]
    pub(crate) fn field_array(&mut self, key: &str, f: impl FnOnce(&mut Self)) {
        self.write_key(key);
        self.buf.push('[');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_items = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_items {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push(']');
        self.need_comma = prev;
    }
}

fn json_u64(val: &winc_config::Json) -> Option<u64> {
    val.as_number().and_then(|n| {
        (n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= u64::MAX as f64)
            .then_some(n as u64)
    })
}

fn json_u64_array(val: &winc_config::Json) -> Option<Vec<u64>> {
    val.as_array()
        .and_then(|arr| arr.iter().map(json_u64).collect())
}

fn json_str_array(val: &winc_config::Json) -> Option<Vec<String>> {
    val.as_array()
        .and_then(|arr| arr.iter().map(|v| v.as_str().map(str::to_owned)).collect())
}

/// 解析客户端发来的 JSON 对象请求（复用 `winc_config::Json`）。
fn parse_request(input: &str) -> Result<IpcRequest, String> {
    let root = winc_config::Json::parse(input)
        .ok_or_else(|| "invalid JSON request".to_owned())?;
    let map = root
        .as_object()
        .ok_or_else(|| "expected JSON object".to_owned())?;
    let cmd = map
        .get("op")
        .and_then(winc_config::Json::as_str)
        .ok_or_else(|| "missing field 'op'".to_owned())?;
    let parse_pane = |key: &str| {
        map.get(key)
            .and_then(json_u64)
            .and_then(|n| u16::try_from(n).ok())
    };
    let parse_str = |key: &str| {
        map.get(key)
            .and_then(winc_config::Json::as_str)
            .map(str::to_owned)
    };
    match cmd {
        "ls" => Ok(IpcRequest::List),
        "new" => {
            let env = map
                .get("env")
                .and_then(winc_config::Json::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| {
                            v.as_str()
                                .filter(|_| !k.is_empty())
                                .map(|val| (k.clone(), val.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(IpcRequest::New {
                cwd: parse_str("cwd"),
                cmd: parse_str("cmd"),
                tag: parse_str("tag"),
                env,
            })
        }
        "split" => {
            let direction = match map.get("direction").and_then(winc_config::Json::as_str) {
                Some(s) => SplitDirection::parse(s)
                    .ok_or_else(|| format!("invalid direction '{s}' (expected h|v)"))?,
                None => SplitDirection::Horizontal,
            };
            Ok(IpcRequest::Split {
                pane: parse_pane("pane"),
                target_tag: parse_str("target_tag"),
                direction,
                cwd: parse_str("cwd"),
                cmd: parse_str("cmd"),
                tag: parse_str("tag"),
            })
        }
        "send" => {
            let text = map
                .get("text")
                .and_then(winc_config::Json::as_str)
                .ok_or_else(|| "missing field 'text'".to_owned())?
                .to_owned();
            let paste = map
                .get("paste")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let enter = map
                .get("enter")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let wait = match map.get("wait").and_then(winc_config::Json::as_str) {
                Some(s) => Some(
                    WaitCondition::parse(s)
                        .ok_or_else(|| format!("invalid wait condition '{s}'"))?,
                ),
                None => None,
            };
            let timeout_ms = map.get("timeout_ms").and_then(json_u64);
            let tags = map
                .get("tags")
                .and_then(json_str_array)
                .unwrap_or_default();
            Ok(IpcRequest::Send {
                pane: parse_pane("pane"),
                tag: parse_str("tag"),
                tags,
                text,
                paste,
                enter,
                wait,
                timeout_ms,
            })
        }
        "wait" => {
            let until = match map.get("until").and_then(winc_config::Json::as_str) {
                Some(s) => WaitCondition::parse(s)
                    .ok_or_else(|| format!("invalid wait condition '{s}'"))?,
                None => WaitCondition::Done,
            };
            let mode = match map.get("mode").and_then(winc_config::Json::as_str) {
                Some(s) => WaitMode::parse(s)
                    .ok_or_else(|| format!("invalid wait mode '{s}' (expected any|all)"))?,
                None => WaitMode::Any,
            };
            let panes = map
                .get("panes")
                .and_then(json_u64_array)
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|n| u16::try_from(n).ok())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let tags = map
                .get("tags")
                .and_then(json_str_array)
                .unwrap_or_default();
            let timeout_ms = map.get("timeout_ms").and_then(json_u64);
            Ok(IpcRequest::Wait {
                pane: parse_pane("pane"),
                panes,
                tag: parse_str("tag"),
                tags,
                mode,
                until,
                timeout_ms,
            })
        }
        "capture" => {
            let lines = map
                .get("lines")
                .and_then(json_u64)
                .map(|n| (n as usize).clamp(1, 5000))
                .unwrap_or(200);
            let last_command = map
                .get("last_command")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let ansi = map
                .get("ansi")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            Ok(IpcRequest::Capture {
                pane: parse_pane("pane"),
                tag: parse_str("tag"),
                lines,
                last_command,
                ansi,
            })
        }
        "rename" => {
            let name = map
                .get("name")
                .and_then(winc_config::Json::as_str)
                .ok_or_else(|| "missing field 'name'".to_owned())?
                .to_owned();
            Ok(IpcRequest::Rename {
                pane: parse_pane("pane"),
                tag: parse_str("tag"),
                name,
            })
        }
        "focus" => {
            let pane = parse_pane("pane");
            let tag = parse_str("tag");
            if pane.is_none() && tag.is_none() {
                return Err("missing field 'pane' or 'tag'".to_owned());
            }
            Ok(IpcRequest::Focus { pane, tag })
        }
        "close" => Ok(IpcRequest::Close {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        "clear" => Ok(IpcRequest::Clear {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        "zoom" => Ok(IpcRequest::Zoom {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        "tag" => {
            let tag = map
                .get("tag")
                .and_then(winc_config::Json::as_str)
                .ok_or_else(|| "missing field 'tag'".to_owned())?
                .to_owned();
            Ok(IpcRequest::Tag {
                pane: parse_pane("pane"),
                tag,
            })
        }
        "preview" => {
            let close = map
                .get("close")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let paths = map
                .get("paths")
                .and_then(json_str_array)
                .unwrap_or_default();
            if !close && paths.is_empty() {
                return Err("missing field 'paths'".to_owned());
            }
            Ok(IpcRequest::Preview {
                pane: parse_pane("pane"),
                paths,
                title: parse_str("title"),
                close,
            })
        }
        other => Err(format!("unknown op '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_string_escapes_controls_and_quotes() {
        assert_eq!(
            json_string("a\"b\\c\n\x08\x0c\x01"),
            "\"a\\\"b\\\\c\\n\\b\\f\\u0001\""
        );
    }

    #[test]
    fn json_is_ok_checks_top_level_bool_only() {
        assert!(json_is_ok(r#"{"ok":true,"pane":1}"#));
        assert!(!json_is_ok(r#"{"ok":false,"text":"\"ok\":true"}"#));
        assert!(!json_is_ok("not json"));
    }

    #[test]
    fn json_writer_handles_escaping_nesting_empty_and_options() {
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_str("esc", "a\"b\\c\n\r\t\x08\x0c\x01");
            w.field_opt_str("present", Some("hi"));
            w.field_opt_str("absent", None);
            w.field_opt_display("num_some", Some(42u16));
            w.field_opt_display("num_none", None::<u16>);
            w.field_opt_display_or_null("exit", None::<i32>);
            w.field_opt_display_or_null("dur", Some(120u64));
            w.field_array("empty_arr", |_| {});
            w.field_object("empty_obj", |_| {});
            w.field_array("nested", |w| {
                w.val_str("x");
                w.val_display(7);
                w.object(|w| {
                    w.field_str("k", "v");
                });
            });
        });
        let s = w.into_string();
        assert_eq!(
            s,
            r#"{"ok":true,"esc":"a\"b\\c\n\r\t\b\f\u0001","present":"hi","num_some":42,"exit":null,"dur":120,"empty_arr":[],"empty_obj":{},"nested":["x",7,{"k":"v"}]}"#
        );
        assert!(winc_config::Json::parse(&s).is_some());
    }

    #[test]
    fn parse_request_validates_fields_and_numbers() {
        let req = parse_request(
            r#"{"op":"wait","panes":[1,2],"tags":["build"],"mode":"all","until":"idle","timeout_ms":5000}"#,
        )
        .unwrap();
        assert!(matches!(
            req,
            IpcRequest::Wait {
                mode: WaitMode::All,
                until: WaitCondition::Idle,
                timeout_ms: Some(5000),
                ..
            }
        ));

        // 负数或浮点不应被当作有效整数。
        let cap = parse_request(r#"{"op":"capture","lines":-5}"#).unwrap();
        assert!(matches!(cap, IpcRequest::Capture { lines: 200, .. }));

        assert!(parse_request(r#"{"op":"unknown"}"#).is_err());
        assert!(parse_request(r#"{"op":"send"}"#).is_err());
        assert!(parse_request(r#"{"op":"focus"}"#).is_err());

        let send_default = parse_request(r#"{"op":"send","text":"hi"}"#).unwrap();
        assert!(matches!(send_default, IpcRequest::Send { paste: false, enter: false, .. }));
        let send_paste =
            parse_request(r#"{"op":"send","text":"a\nb","paste":true,"enter":true}"#).unwrap();
        assert!(matches!(send_paste, IpcRequest::Send { paste: true, enter: true, .. }));
        assert!(matches!(
            parse_request(r#"{"op":"clear","tag":"build"}"#).unwrap(),
            IpcRequest::Clear { pane: None, tag: Some(_) }
        ));
        assert!(matches!(
            parse_request(r#"{"op":"zoom","pane":3}"#).unwrap(),
            IpcRequest::Zoom { pane: Some(3), tag: None }
        ));
        let new_req = parse_request(r#"{"op":"new","env":{"FOO":"bar","BAZ":"1"}}"#).unwrap();
        assert!(matches!(new_req, IpcRequest::New { env, .. } if env.len() == 2));
        let ren_req = parse_request(r#"{"op":"rename","tag":"dev","name":"backend"}"#).unwrap();
        assert!(matches!(ren_req, IpcRequest::Rename { name, .. } if name == "backend"));
        assert!(parse_request(r#"{"op":"rename","pane":1}"#).is_err());
        let cap_ansi = parse_request(r#"{"op":"capture","ansi":true}"#).unwrap();
        assert!(matches!(cap_ansi, IpcRequest::Capture { ansi: true, .. }));
        let send_tags = parse_request(r#"{"op":"send","tags":["a","b"],"text":"pwd"}"#).unwrap();
        assert!(matches!(send_tags, IpcRequest::Send { tags, .. } if tags == ["a", "b"]));
    }
}
