//! `tinc watch` 独立单线程事件流广播器（与短请求 IPC 线程池完全隔离）。
//!
//! - 无订阅者时 0 线程、零开销（`has_watchers()` 仅一次原子读取）；
//! - 有订阅者时按需懒启动单条 `tinc-ipc-watch` 线程，统一管理全部长连接（上限 `MAX_WATCHERS`）；
//! - 全部订阅者断开后自动回收线程；`publish_watch_event` 走有界 `try_send`，永不阻塞 GUI 主线程。

#[cfg(unix)]
use std::io::{Read as _, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(unix)]
use std::sync::{Mutex, OnceLock, mpsc};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
const MAX_WATCHERS: usize = 64;
#[cfg(unix)]
const WATCH_QUEUE_CAP: usize = 256;

#[cfg(unix)]
enum WatchMsg {
    Add {
        stream: UnixStream,
        pane: Option<u16>,
        tag: Option<String>,
    },
    Event {
        pane_id: u16,
        tag: Option<String>,
        line: String,
    },
}

#[cfg(unix)]
struct WatchClient {
    stream: UnixStream,
    pane: Option<u16>,
    tag: Option<String>,
}

#[cfg(unix)]
static WATCHER_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(unix)]
fn broadcaster_slot() -> &'static Mutex<Option<mpsc::SyncSender<WatchMsg>>> {
    static SLOT: OnceLock<Mutex<Option<mpsc::SyncSender<WatchMsg>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 主动停止广播线程并关闭全部 `tinc watch` 长连接（应用退出/更新重启前由 `IpcGuard::drop` 调用）。
#[cfg(unix)]
pub(super) fn shutdown_watchers() {
    let mut guard = broadcaster_slot().lock().unwrap_or_else(|e| e.into_inner());
    // 丢弃全局唯一 `SyncSender` 后，广播线程的 `rx.recv_timeout` 会立即收到 `Disconnected`
    // 并退出，随即将所有 `WatchClient` 套接字正常关闭（客户端即时收到 EOF）。
    *guard = None;
    WATCHER_COUNT.store(0, Ordering::Release);
}

/// 当前是否存在活跃的 `tinc watch` 订阅者（单次原子读取，无订阅者时零开销）。
pub(crate) fn has_watchers() -> bool {
    #[cfg(unix)]
    {
        WATCHER_COUNT.load(Ordering::Relaxed) > 0
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// 将已握手的 `watch` 长连接移交给独立单线程广播器，并立即归还短请求 worker 槽位。
#[cfg(unix)]
pub(super) fn register_watcher(mut stream: UnixStream, pane: Option<u16>, tag: Option<String>) {
    if WATCHER_COUNT.load(Ordering::Acquire) >= MAX_WATCHERS {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = write_watch_line(&mut stream, &super::json_error("too_many_watchers"));
        return;
    }

    // 在 `broadcaster_slot` 锁内完成非阻塞 `try_send(Add)`，与广播线程退出时的锁下清空严格互斥，
    // 彻底消除“刚克隆 tx 广播线程就退出导致新订阅被丢弃”的竞态窗口。
    let mut guard = broadcaster_slot().lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = WatchMsg::Add { stream, pane, tag };
    if let Some(existing) = guard.as_ref() {
        match existing.try_send(pending) {
            Ok(()) => return,
            Err(mpsc::TrySendError::Full(WatchMsg::Add { mut stream, .. })) => {
                drop(guard);
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = write_watch_line(&mut stream, &super::json_error("watch_busy"));
                return;
            }
            Err(mpsc::TrySendError::Disconnected(msg)) => {
                *guard = None;
                pending = msg;
            }
            Err(mpsc::TrySendError::Full(_)) => return,
        }
    }

    let (tx, rx) = mpsc::sync_channel::<WatchMsg>(WATCH_QUEUE_CAP);
    if std::thread::Builder::new()
        .name("tinc-ipc-watch".to_owned())
        .spawn(move || run_watch_broadcaster(rx))
        .is_err()
    {
        drop(guard);
        if let WatchMsg::Add { mut stream, .. } = pending {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            let _ = write_watch_line(&mut stream, &super::json_error("watch_unavailable"));
        }
        return;
    }
    *guard = Some(tx.clone());
    let _ = tx.try_send(pending);
}

/// 向所有匹配的 `tinc watch` 长连接订阅者非阻塞广播一条 NDJSON 事件。
pub(crate) fn publish_watch_event(pane_id: u16, tag: Option<&str>, json_line: &str) {
    #[cfg(unix)]
    {
        if !has_watchers() {
            return;
        }
        let tx = broadcaster_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(tx) = tx {
            let _ = tx.try_send(WatchMsg::Event {
                pane_id,
                tag: tag.map(str::to_owned),
                line: json_line.to_owned(),
            });
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pane_id, tag, json_line);
    }
}

#[cfg(unix)]
fn write_watch_line(stream: &mut UnixStream, line: &str) -> bool {
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .is_ok()
}

#[cfg(unix)]
fn peer_closed(stream: &mut UnixStream) -> bool {
    let mut probe = [0u8; 1];
    match stream.read(&mut probe) {
        Ok(0) => true,
        Err(e)
            if !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            true
        }
        _ => false,
    }
}

#[cfg(unix)]
fn client_matches(client: &WatchClient, pane_id: u16, tag: Option<&str>) -> bool {
    let pane_ok = client.pane.is_none() || client.pane == Some(pane_id);
    let tag_ok = client.tag.is_none() || client.tag.as_deref() == tag;
    pane_ok && tag_ok
}

#[cfg(unix)]
fn accept_watch_client(
    clients: &mut Vec<WatchClient>,
    mut stream: UnixStream,
    pane: Option<u16>,
    tag: Option<String>,
) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    if clients.len() >= MAX_WATCHERS {
        let _ = write_watch_line(&mut stream, &super::json_error("too_many_watchers"));
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1)));
    if write_watch_line(&mut stream, r#"{"ok":true,"event":"ready"}"#) {
        clients.push(WatchClient { stream, pane, tag });
        WATCHER_COUNT.store(clients.len(), Ordering::Release);
    }
}

#[cfg(unix)]
fn run_watch_broadcaster(rx: mpsc::Receiver<WatchMsg>) {
    let mut clients: Vec<WatchClient> = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(WatchMsg::Add { stream, pane, tag }) => {
                accept_watch_client(&mut clients, stream, pane, tag);
            }
            Ok(WatchMsg::Event { pane_id, tag, line }) => {
                clients.retain_mut(|c| {
                    if !client_matches(c, pane_id, tag.as_deref()) {
                        return true;
                    }
                    write_watch_line(&mut c.stream, &line)
                });
                WATCHER_COUNT.store(clients.len(), Ordering::Release);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                clients.retain_mut(|c| !peer_closed(&mut c.stream));
                WATCHER_COUNT.store(clients.len(), Ordering::Release);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // 所有订阅者都已断开时，在锁下排空待处理消息；确认无新 `Add` 后清空槽位并退出线程。
        if clients.is_empty() {
            let mut guard = broadcaster_slot().lock().unwrap_or_else(|e| e.into_inner());
            while let Ok(msg) = rx.try_recv() {
                if let WatchMsg::Add { stream, pane, tag } = msg {
                    drop(guard);
                    accept_watch_client(&mut clients, stream, pane, tag);
                    guard = broadcaster_slot().lock().unwrap_or_else(|e| e.into_inner());
                    if !clients.is_empty() {
                        break;
                    }
                }
            }
            if clients.is_empty() {
                *guard = None;
                WATCHER_COUNT.store(0, Ordering::Release);
                break;
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};

    #[test]
    fn watch_broadcaster_streams_filtered_events_over_unix_socket() {
        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        let _ = client_end.set_read_timeout(Some(Duration::from_secs(2)));
        register_watcher(server_end, Some(7), Some("worker".to_owned()));

        let mut reader = BufReader::new(client_end);
        let mut line = String::new();
        reader.read_line(&mut line).expect("ready line");
        assert_eq!(line.trim(), r#"{"ok":true,"event":"ready"}"#);

        // 不匹配的窗格与标签应被过滤。
        publish_watch_event(8, Some("worker"), r#"{"ok":true,"pane":8,"event":"status"}"#);
        publish_watch_event(7, Some("other"), r#"{"ok":true,"pane":7,"event":"status"}"#);
        publish_watch_event(7, Some("worker"), r#"{"ok":true,"pane":7,"event":"command_done"}"#);

        line.clear();
        reader.read_line(&mut line).expect("matched event");
        assert_eq!(
            line.trim(),
            r#"{"ok":true,"pane":7,"event":"command_done"}"#
        );
    }
}
