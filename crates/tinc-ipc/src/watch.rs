//! `tinc watch` 独立单线程事件流广播器（与短请求 IPC 线程池完全隔离）。
//!
//! - 无订阅者时 0 线程、零开销（`has_watchers()` 仅一次原子读取）；
//! - 有订阅者时按需懒启动单条事件广播线程，统一管理全部长连接（上限 `MAX_WATCHERS`）；
//! - 全部订阅者断开后自动回收线程；`publish` 走有界 `try_send`，永不阻塞宿主主线程。

#[cfg(unix)]
use std::io::{Read as _, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(unix)]
use std::sync::{Arc, Mutex, mpsc};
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
struct Inner {
    count: AtomicUsize,
    slot: Mutex<Option<mpsc::SyncSender<WatchMsg>>>,
    thread_name: String,
}

/// 可克隆的 `tinc watch` 事件广播器句柄（每个 IPC Server 独立持有）。
#[derive(Clone)]
pub struct WatchBroadcaster {
    #[cfg(unix)]
    inner: Arc<Inner>,
}

impl Default for WatchBroadcaster {
    fn default() -> Self {
        Self::new("tinc-ipc-watch")
    }
}

impl WatchBroadcaster {
    /// 创建一个新的广播器（尚未启动后台线程）。
    pub fn new(thread_name: impl Into<String>) -> Self {
        #[cfg(unix)]
        {
            Self {
                inner: Arc::new(Inner {
                    count: AtomicUsize::new(0),
                    slot: Mutex::new(None),
                    thread_name: thread_name.into(),
                }),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = thread_name;
            Self {}
        }
    }

    /// 主动停止广播线程并关闭全部 `tinc watch` 长连接。
    pub fn shutdown(&self) {
        #[cfg(unix)]
        {
            let mut guard = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
            self.inner.count.store(0, Ordering::Release);
        }
    }

    /// 当前是否存在活跃的 `tinc watch` 订阅者（单次原子读取，无订阅者时零开销）。
    pub fn has_watchers(&self) -> bool {
        #[cfg(unix)]
        {
            self.inner.count.load(Ordering::Acquire) > 0
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// 将已握手的 `watch` 长连接移交给独立单线程广播器，并立即归还短请求 worker 槽位。
    #[cfg(unix)]
    pub fn register(&self, mut stream: UnixStream, pane: Option<u16>, tag: Option<String>) {
        if self.inner.count.load(Ordering::Acquire) >= MAX_WATCHERS {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            let _ = write_watch_line(&mut stream, &crate::json_error("too_many_watchers"));
            return;
        }

        let mut guard = self.inner.slot.lock().unwrap_or_else(|e| e.into_inner());
        let mut pending = WatchMsg::Add { stream, pane, tag };
        if let Some(existing) = guard.as_ref() {
            match existing.try_send(pending) {
                Ok(()) => return,
                Err(mpsc::TrySendError::Full(WatchMsg::Add { mut stream, .. })) => {
                    drop(guard);
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                    let _ = write_watch_line(&mut stream, &crate::json_error("watch_busy"));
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
        let inner = Arc::clone(&self.inner);
        let name = self.inner.thread_name.clone();
        if std::thread::Builder::new()
            .name(name)
            .spawn(move || run_watch_broadcaster(inner, rx))
            .is_err()
        {
            drop(guard);
            if let WatchMsg::Add { mut stream, .. } = pending {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = write_watch_line(&mut stream, &crate::json_error("watch_unavailable"));
            }
            return;
        }
        *guard = Some(tx.clone());
        let _ = tx.try_send(pending);
    }

    /// 向所有匹配的 `tinc watch` 长连接订阅者非阻塞广播一条 NDJSON 事件。
    pub fn publish(&self, pane_id: u16, tag: Option<&str>, json_line: &str) {
        #[cfg(unix)]
        {
            if !self.has_watchers() {
                return;
            }
            let tx = self
                .inner
                .slot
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
    inner: &Inner,
    clients: &mut Vec<WatchClient>,
    mut stream: UnixStream,
    pane: Option<u16>,
    tag: Option<String>,
) {
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    if clients.len() >= MAX_WATCHERS {
        let _ = write_watch_line(&mut stream, &crate::json_error("too_many_watchers"));
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1)));
    let idx = clients.len();
    clients.push(WatchClient { stream, pane, tag });
    inner.count.store(clients.len(), Ordering::Release);
    if !write_watch_line(&mut clients[idx].stream, r#"{"ok":true,"event":"ready"}"#) {
        clients.remove(idx);
        inner.count.store(clients.len(), Ordering::Release);
    }
}

#[cfg(unix)]
fn run_watch_broadcaster(inner: Arc<Inner>, rx: mpsc::Receiver<WatchMsg>) {
    let mut clients: Vec<WatchClient> = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(WatchMsg::Add { stream, pane, tag }) => {
                accept_watch_client(&inner, &mut clients, stream, pane, tag);
            }
            Ok(WatchMsg::Event { pane_id, tag, line }) => {
                clients.retain_mut(|c| {
                    if !client_matches(c, pane_id, tag.as_deref()) {
                        return true;
                    }
                    write_watch_line(&mut c.stream, &line)
                });
                inner.count.store(clients.len(), Ordering::Release);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                clients.retain_mut(|c| !peer_closed(&mut c.stream));
                inner.count.store(clients.len(), Ordering::Release);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if clients.is_empty() {
            let mut guard = inner.slot.lock().unwrap_or_else(|e| e.into_inner());
            while let Ok(msg) = rx.try_recv() {
                if let WatchMsg::Add { stream, pane, tag } = msg {
                    drop(guard);
                    accept_watch_client(&inner, &mut clients, stream, pane, tag);
                    guard = inner.slot.lock().unwrap_or_else(|e| e.into_inner());
                    if !clients.is_empty() {
                        break;
                    }
                }
            }
            if clients.is_empty() {
                *guard = None;
                inner.count.store(0, Ordering::Release);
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
        let broadcaster = WatchBroadcaster::new("tinc-ipc-watch-test");
        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        let _ = client_end.set_read_timeout(Some(Duration::from_secs(2)));
        broadcaster.register(server_end, Some(7), Some("worker".to_owned()));

        let mut reader = BufReader::new(client_end);
        let mut line = String::new();
        reader.read_line(&mut line).expect("ready line");
        assert_eq!(line.trim(), r#"{"ok":true,"event":"ready"}"#);

        broadcaster.publish(8, Some("worker"), r#"{"ok":true,"pane":8,"event":"status"}"#);
        broadcaster.publish(7, Some("other"), r#"{"ok":true,"pane":7,"event":"status"}"#);
        broadcaster.publish(7, Some("worker"), r#"{"ok":true,"pane":7,"event":"command_done"}"#);

        line.clear();
        reader.read_line(&mut line).expect("matched event");
        assert_eq!(
            line.trim(),
            r#"{"ok":true,"pane":7,"event":"command_done"}"#
        );
        broadcaster.shutdown();
    }
}
