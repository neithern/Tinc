//! 桌面 GUI 侧 IPC 服务端薄封装：复用 `tinc-ipc::server`，默认采用 `AlwaysClaim`（桌面优先）指针策略。

use std::path::PathBuf;
use std::sync::{OnceLock, mpsc};

use tinc_ipc::server::{IpcGuard, PointerPolicy, ServerConfig};
use tinc_ipc::{IpcRequest, WatchBroadcaster};

static ACTIVE_SOCKET: OnceLock<PathBuf> = OnceLock::new();
static ACTIVE_WATCHER: OnceLock<WatchBroadcaster> = OnceLock::new();
#[cfg(unix)]
static ACTIVE_FAILED: OnceLock<std::sync::Arc<std::sync::atomic::AtomicBool>> = OnceLock::new();

/// 返回当前 GUI 进程监听的 Socket 路径（若已启动且未绑定失败）。
pub fn current_socket_path() -> Option<&'static PathBuf> {
    #[cfg(unix)]
    if ACTIVE_FAILED
        .get()
        .is_some_and(|f| f.load(std::sync::atomic::Ordering::Acquire))
    {
        return None;
    }
    ACTIVE_SOCKET.get()
}

/// 扫描私有 IPC 目录，清理崩溃残留的 `tinc-*.sock`。
pub fn sweep_stale_ipc_sockets() -> tinc_support::lock::SweepSummary {
    tinc_ipc::server::sweep_stale_ipc_sockets()
}

/// 当前是否存在活跃的 `tinc watch` 订阅者（无订阅者时仅一次原子读取）。
pub(crate) fn has_watchers() -> bool {
    ACTIVE_WATCHER
        .get()
        .is_some_and(WatchBroadcaster::has_watchers)
}

/// 向活跃 `tinc watch` 订阅者非阻塞广播 NDJSON 事件。
pub(crate) fn publish_watch_event(pane_id: u16, tag: Option<&str>, json_line: &str) {
    if let Some(watcher) = ACTIVE_WATCHER.get() {
        watcher.publish(pane_id, tag, json_line);
    }
}

/// 启动桌面 GUI 本地 Unix Socket 监听线程（主线程零阻塞）。
pub fn start_server(
    dispatch: impl Fn(IpcRequest, mpsc::Sender<String>) + Send + Sync + 'static,
) -> Option<IpcGuard> {
    let cfg = ServerConfig {
        sock_prefix: "tinc-".to_owned(),
        socket_path: None,
        pointer_policy: PointerPolicy::AlwaysClaim,
        thread_prefix: "tinc-ipc".to_owned(),
    };
    let guard = tinc_ipc::server::start_server(cfg, dispatch)?;
    let _ = ACTIVE_SOCKET.set(guard.socket_path().to_path_buf());
    let _ = ACTIVE_WATCHER.set(guard.watcher());
    #[cfg(unix)]
    let _ = ACTIVE_FAILED.set(guard.failed_flag());
    Some(guard)
}
