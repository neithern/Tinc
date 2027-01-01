//! 本地 Unix Socket IPC 服务端：私有目录校验、存活锁、惰性扩容短请求线程池与退出清理。

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read as _, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
#[cfg(unix)]
use std::time::Duration;

use super::{IpcRequest, MAX_IPC_LINE_BYTES};
#[cfg(unix)]
use super::{DEFAULT_WAIT_TIMEOUT_MS, MAX_WAIT_TIMEOUT_MS, json_error, parse_request};

/// IPC 服务器允许同时排队与处理的最大短请求连接数（避免异常客户端风暴耗尽内存）。
#[cfg(unix)]
const MAX_CONCURRENT_IPC: usize = 32;

/// IPC 复用工作线程上限（按需惰性扩容，空闲时不创建，并发 `tinc wait` + `tinc ls` 时互不阻塞）。
#[cfg(unix)]
const IPC_MAX_WORKERS: usize = 8;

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

/// 记录当前活跃实例 Socket 路径的确定性指针文件路径（与 `tinc-ipc` 客户端共用实现）。
pub(super) fn pointer_path() -> PathBuf {
    tinc_ipc::pointer_path()
}

/// 持有 IPC 监听资源，应用退出或更新重启前释放时自动清理本进程创建的 Socket、指针文件、存活锁与订阅流。
pub struct IpcGuard {
    path: PathBuf,
    #[cfg(unix)]
    created: std::sync::Arc<AtomicBool>,
    #[cfg(unix)]
    shutdown: std::sync::Arc<AtomicBool>,
    #[cfg(unix)]
    proc_lock: std::sync::Arc<std::sync::Mutex<Option<tinc_pty::ProcessLockGuard>>>,
}

impl Drop for IpcGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            self.shutdown.store(true, Ordering::Release);
            super::watch::shutdown_watchers();
            let _ptr_guard = IPC_POINTER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if self.created.load(Ordering::Acquire) {
                let _ = std::fs::remove_file(&self.path);
                let ptr = pointer_path();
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
            let ptr = pointer_path();
            if let Ok(saved) = std::fs::read_to_string(&ptr)
                && Path::new(saved.trim()) == self.path
            {
                let _ = std::fs::remove_file(ptr);
            }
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
    let shutdown = std::sync::Arc::new(AtomicBool::new(false));
    let shutdown_bg = std::sync::Arc::clone(&shutdown);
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
                if shutdown_bg.load(Ordering::Acquire) {
                    return;
                }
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

            let (tx, rx) = mpsc::sync_channel::<UnixStream>(MAX_CONCURRENT_IPC);
            let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
            let alive_workers = std::sync::Arc::new(AtomicUsize::new(0));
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
        shutdown,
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
        Ok(IpcRequest::Watch { pane, tag }) => {
            // 移交独立单线程 WatchBroadcaster，短请求 worker 立即返回并归还 `busy` 槽位。
            super::watch::register_watcher(stream, pane, tag);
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
        let (mut client, server) = UnixStream::pair().expect("UnixStream::pair");
        let _ = client.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = client.set_write_timeout(Some(Duration::from_secs(5)));
        let handler = std::thread::spawn(move || {
            handle_connection(server, &dispatch);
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
}
