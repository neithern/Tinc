//! 本地 Unix Socket IPC 服务端：私有目录校验、存活锁、惰性扩容短请求线程池与退出清理。

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read as _, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(unix)]
use std::sync::{Arc, Condvar, Mutex};
use std::sync::mpsc;
use std::time::Duration;

use crate::{IpcRequest, WatchBroadcaster};
#[cfg(unix)]
use crate::{
    DEFAULT_WAIT_TIMEOUT_MS, MAX_IPC_LINE_BYTES, MAX_WAIT_TIMEOUT_MS, json_error, parse_request,
};

/// IPC 服务器允许同时排队与处理的最大短请求连接数。
#[cfg(unix)]
const MAX_CONCURRENT_IPC: usize = 32;

/// IPC 复用工作线程上限（按需惰性扩容，空闲时不创建）。
#[cfg(unix)]
const IPC_MAX_WORKERS: usize = 8;

/// 全局 `active.sock-path` 指针维护策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerPolicy {
    /// 总是写入全局 `active.sock-path`（桌面 GUI 默认，桌面优先）。
    AlwaysClaim,
    /// 仅当当前无存活实例持有 `active.sock-path` 时写入（无头兜底）。
    ClaimIfVacant,
    /// 从不触碰全局 `active.sock-path`（显式指定自定义 Socket 时默认）。
    Never,
}

/// IPC 服务端启动配置。
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// 默认 Socket 文件名前缀（如 `"tinc-"` 或 `"tinc-web-"`）。
    pub sock_prefix: String,
    /// 可选显式 Socket 路径（设置后直接使用该路径）。
    pub socket_path: Option<PathBuf>,
    /// 全局 `active.sock-path` 指针策略。
    pub pointer_policy: PointerPolicy,
    /// 工作线程名前缀（如 `"tinc-ipc"` 或 `"tinc-headless-ipc"`）。
    pub thread_prefix: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            sock_prefix: "tinc-".to_owned(),
            socket_path: None,
            pointer_policy: PointerPolicy::AlwaysClaim,
            thread_prefix: "tinc-ipc".to_owned(),
        }
    }
}

/// 串行化本进程 `tinc-ipc` 绑定写指针与启动期 `sweep_stale_ipc_sockets`。
#[cfg(unix)]
static IPC_POINTER_LOCK: Mutex<()> = Mutex::new(());

/// 扫描私有 IPC 目录，基于内核 `flock` 零等待清理已崩溃进程残留的 `tinc-*.sock`。
pub fn sweep_stale_ipc_sockets() -> tinc_support::lock::SweepSummary {
    #[cfg(unix)]
    {
        let _guard = IPC_POINTER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = tinc_support::paths::secure_private_temp_dir("tinc-ipc") {
            return tinc_support::lock::sweep_dead_socket_dir(
                &dir,
                "tinc-",
                Some(std::process::id()),
            );
        }
    }
    tinc_support::lock::SweepSummary::default()
}

/// 计算当前用户私有 IPC 目录的确定性路径（不做磁盘创建或权限校验）。
pub fn expected_ipc_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "tinc-ipc-{}",
        tinc_support::paths::current_user_tag()
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(unix)]
enum InitState {
    Pending,
    Ready { claimed_pointer: bool },
    Failed,
}

/// 持有 IPC 监听资源，退出释放时自动清理本进程创建的 Socket、指针文件、存活锁与订阅流。
pub struct IpcGuard {
    path: PathBuf,
    watcher: WatchBroadcaster,
    #[cfg(unix)]
    created: Arc<AtomicBool>,
    #[cfg(unix)]
    shutdown: Arc<AtomicBool>,
    #[cfg(unix)]
    failed: Arc<AtomicBool>,
    #[cfg(unix)]
    init_state: Arc<(Mutex<InitState>, Condvar)>,
    #[cfg(unix)]
    proc_lock: Arc<Mutex<Option<tinc_support::lock::ProcessLockGuard>>>,
}

impl IpcGuard {
    /// 返回本服务端监听的确定性 Socket 路径。
    pub fn socket_path(&self) -> &Path {
        &self.path
    }

    /// 返回绑定到本服务端的 `WatchBroadcaster` 句柄。
    pub fn watcher(&self) -> WatchBroadcaster {
        self.watcher.clone()
    }

    /// 返回后台绑定或目录校验是否已失败。
    pub fn is_failed(&self) -> bool {
        #[cfg(unix)]
        {
            self.failed.load(Ordering::Acquire)
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    /// 返回共享的异步绑定失败标记（供宿主在不持有 `IpcGuard` 引用的位置查询）。
    #[cfg(unix)]
    pub fn failed_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.failed)
    }

    /// 阻塞等待后台绑定完成，返回是否接管了全局 `active.sock-path` 指针。
    pub fn wait_ready(&self, timeout: Duration) -> Result<bool, String> {
        #[cfg(unix)]
        {
            let deadline = std::time::Instant::now() + timeout;
            let (lock, cv) = &*self.init_state;
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match *state {
                    InitState::Ready { claimed_pointer } => return Ok(claimed_pointer),
                    InitState::Failed => {
                        return Err(format!("bind IPC socket {} failed", self.path.display()));
                    }
                    InitState::Pending => {
                        let rem = deadline.saturating_duration_since(std::time::Instant::now());
                        if rem.is_zero() {
                            return Err("timed out waiting for IPC socket bind".to_owned());
                        }
                        let (next, _) = cv
                            .wait_timeout(state, rem)
                            .unwrap_or_else(|e| e.into_inner());
                        state = next;
                    }
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = timeout;
            Err("IPC Unix socket is not supported on this platform".to_owned())
        }
    }
}

impl Drop for IpcGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            self.shutdown.store(true, Ordering::Release);
            self.watcher.shutdown();
            let _ptr_guard = IPC_POINTER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if self.created.load(Ordering::Acquire) {
                let _ = std::fs::remove_file(&self.path);
                let ptr = crate::pointer_path();
                if let Ok(saved) = std::fs::read_to_string(&ptr)
                    && Path::new(saved.trim()) == self.path
                {
                    let _ = std::fs::remove_file(ptr);
                }
            }
            if let Some(lock) = self
                .proc_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                lock.clean_exit();
            }
        }
        #[cfg(not(unix))]
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(unix)]
fn set_init_state(failed: &AtomicBool, slot: &(Mutex<InitState>, Condvar), next: InitState) {
    if matches!(next, InitState::Failed) {
        failed.store(true, Ordering::Release);
    }
    let (lock, cv) = slot;
    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
    *state = next;
    cv.notify_all();
}

/// 启动本地 Unix Socket 监听线程（主线程仅计算路径并立即返回，绝不阻塞冷启动首帧）。
#[cfg(unix)]
pub fn start_server(
    cfg: ServerConfig,
    dispatch: impl Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync + 'static,
) -> Option<IpcGuard> {
    use std::os::unix::fs::PermissionsExt;

    let pid = std::process::id();
    let custom_socket = cfg.socket_path.is_some();
    let expected_dir = expected_ipc_dir();
    let path = cfg
        .socket_path
        .unwrap_or_else(|| expected_dir.join(format!("{}{pid}.sock", cfg.sock_prefix)));

    let watcher = WatchBroadcaster::new(format!("{}-watch", cfg.thread_prefix));
    let watcher_bg = watcher.clone();
    let dispatch = Arc::new(dispatch);
    let busy = Arc::new(AtomicUsize::new(0));
    let created = Arc::new(AtomicBool::new(false));
    let created_bg = Arc::clone(&created);
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_bg = Arc::clone(&shutdown);
    let failed = Arc::new(AtomicBool::new(false));
    let failed_bg = Arc::clone(&failed);
    let init_state = Arc::new((Mutex::new(InitState::Pending), Condvar::new()));
    let init_state_bg = Arc::clone(&init_state);
    let proc_lock = Arc::new(Mutex::new(None));
    let proc_lock_bg = Arc::clone(&proc_lock);
    let bg_path = path.clone();
    let thread_prefix = cfg.thread_prefix;
    let pointer_policy = cfg.pointer_policy;

    std::thread::Builder::new()
        .name(thread_prefix.clone())
        .spawn(move || {
            let bind_dir = if custom_socket {
                let Some(parent) = bg_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                };
                if std::fs::create_dir_all(parent).is_err() {
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                }
                parent.to_path_buf()
            } else {
                let Some(dir) = tinc_support::paths::secure_private_temp_dir("tinc-ipc") else {
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                };
                if dir != expected_dir {
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                }
                dir
            };

            let (listener, claimed_pointer) = {
                let _ptr_guard = IPC_POINTER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                if shutdown_bg.load(Ordering::Acquire) {
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                }
                let Some(lock_guard) =
                    tinc_support::lock::acquire_process_lock(&bg_path.with_extension("lock"))
                else {
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                };
                *proc_lock_bg.lock().unwrap_or_else(|e| e.into_inner()) = Some(lock_guard);
                let _ = std::fs::remove_file(&bg_path);
                let Ok(listener) = UnixListener::bind(&bg_path) else {
                    let _ = proc_lock_bg
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    set_init_state(&failed_bg, &init_state_bg, InitState::Failed);
                    return;
                };
                created_bg.store(true, Ordering::Release);
                let _ = std::fs::set_permissions(&bg_path, std::fs::Permissions::from_mode(0o600));

                let ptr_path = if custom_socket {
                    crate::pointer_path()
                } else {
                    bind_dir.join("active.sock-path")
                };
                let should_claim = match pointer_policy {
                    PointerPolicy::AlwaysClaim => true,
                    PointerPolicy::ClaimIfVacant => {
                        !tinc_support::lock::is_live_socket_pointer(&ptr_path)
                    }
                    PointerPolicy::Never => false,
                };
                let claimed = if should_claim {
                    tinc_support::paths::write_atomic(
                        &ptr_path,
                        &bg_path.to_string_lossy(),
                        true,
                    )
                    .is_ok()
                } else {
                    false
                };
                (listener, claimed)
            };

            set_init_state(
                &failed_bg,
                &init_state_bg,
                InitState::Ready { claimed_pointer },
            );

            let (tx, rx) = mpsc::sync_channel::<UnixStream>(MAX_CONCURRENT_IPC);
            let rx = Arc::new(Mutex::new(rx));
            let alive_workers = Arc::new(AtomicUsize::new(0));
            let mut next_worker_id = 0usize;

            for stream in listener.incoming().flatten() {
                if shutdown_bg.load(Ordering::Acquire) {
                    break;
                }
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
                    let worker_rx = Arc::clone(&rx);
                    let worker_busy = Arc::clone(&busy);
                    let worker_alive = Arc::clone(&alive_workers);
                    let worker_dispatch = Arc::clone(&dispatch);
                    let worker_watcher = watcher_bg.clone();
                    alive_workers.fetch_add(1, Ordering::AcqRel);
                    if std::thread::Builder::new()
                        .name(format!("{thread_prefix}-worker-{worker_id}"))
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
                                handle_connection(stream, &*worker_dispatch, &worker_watcher);
                            }
                        })
                        .is_ok()
                    {
                        next_worker_id = next_worker_id.wrapping_add(1);
                    } else {
                        alive_workers.fetch_sub(1, Ordering::AcqRel);
                        if alive_workers.load(Ordering::Acquire) == 0 {
                            let queued = rx
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .try_recv()
                                .ok();
                            if let Some(stream) = queued {
                                let _guard = DecOnDrop(&busy);
                                handle_connection(stream, &*dispatch, &watcher_bg);
                            }
                        }
                    }
                }
            }
        })
        .ok()?;

    Some(IpcGuard {
        path,
        watcher,
        created,
        shutdown,
        failed,
        init_state,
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
    _cfg: ServerConfig,
    _dispatch: impl Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync + 'static,
) -> Option<IpcGuard> {
    None
}

#[cfg(unix)]
fn handle_connection(
    mut stream: UnixStream,
    dispatch: &(dyn Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync),
    watcher: &WatchBroadcaster,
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
        Ok(IpcRequest::Watch { pane, tag }) => {
            watcher.register(stream, pane, tag);
            return;
        }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn send_and_read(
        payload: &[u8],
        dispatch: impl Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync + 'static,
    ) -> String {
        let watcher = WatchBroadcaster::new("tinc-ipc-watch-unit");
        let (mut client, server) = UnixStream::pair().expect("UnixStream::pair");
        let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = client.set_write_timeout(Some(Duration::from_secs(5)));
        let handler = std::thread::spawn(move || {
            handle_connection(server, &dispatch, &watcher);
        });
        let data = payload.to_vec();
        let mut writer = client.try_clone().expect("try_clone");
        let writer_h = std::thread::spawn(move || {
            let _ = writer.write_all(&data);
            let _ = writer.flush();
            let _ = writer.shutdown(std::net::Shutdown::Write);
        });
        let mut resp = String::new();
        client.read_to_string(&mut resp).expect("read response");
        let _ = writer_h.join();
        handler.join().expect("handler thread ok");
        resp
    }

    #[test]
    fn handle_connection_rejects_oversized_line() {
        let oversized = vec![b'a'; MAX_IPC_LINE_BYTES + 1];
        let resp = send_and_read(&oversized, |_req, _tx| {
            panic!("dispatch must not be called for oversized line");
        });
        assert!(resp.contains(r#""ok":false"#), "resp={resp}");
        assert!(resp.contains("request_too_large"), "resp={resp}");
    }

    #[test]
    fn handle_connection_returns_json_error_for_malformed_or_unknown_op() {
        let bad_json = send_and_read(b"{not valid json\n", |_req, _tx| {
            panic!("dispatch must not be called for malformed json");
        });
        assert!(bad_json.contains(r#""ok":false"#), "resp={bad_json}");

        let unknown_op = send_and_read(b"{\"op\":\"no_such_op\"}\n", |_req, _tx| {
            panic!("dispatch must not be called for unknown op");
        });
        assert!(unknown_op.contains(r#""ok":false"#), "resp={unknown_op}");
    }

    #[test]
    fn handle_connection_ignores_empty_request_and_dispatches_valid_ls() {
        let empty = send_and_read(b"   \n", |_req, _tx| {
            panic!("dispatch must not be called for empty line");
        });
        assert!(empty.is_empty(), "expected empty reply, got: {empty:?}");

        let ok = send_and_read(b"{\"op\":\"ls\"}\n", |req, tx| {
            assert!(matches!(req, IpcRequest::List));
            let _ = tx.send(r#"{"ok":true,"panes":[]}"#.to_owned());
        });
        assert_eq!(ok.trim(), r#"{"ok":true,"panes":[]}"#);
    }

    #[test]
    fn pointer_policy_claim_if_vacant_respects_live_owner() {
        let dir = std::env::temp_dir().join(format!("tinc-ipc-ptr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ptr = dir.join("active.sock-path");
        let desktop_sock = dir.join("tinc-1001.sock");
        let desktop_lock = dir.join("tinc-1001.lock");
        std::fs::write(&desktop_sock, b"").unwrap();
        let _desktop_guard =
            tinc_support::lock::acquire_process_lock(&desktop_lock).expect("desktop lock");
        std::fs::write(&ptr, desktop_sock.to_string_lossy().as_bytes()).unwrap();

        assert!(tinc_support::lock::is_live_socket_pointer(&ptr));
        drop(_desktop_guard);
        assert!(!tinc_support::lock::is_live_socket_pointer(&ptr));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
