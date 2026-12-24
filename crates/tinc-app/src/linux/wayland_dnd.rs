//! Wayland 原生文件/目录拖放接收（`wl_data_device_manager` + `wl_data_device` + `wl_data_offer`）。
//!
//! `winit 0.30` 的 Wayland 后端尚未实现 `wl_data_device` 拖放协议，导致从 Nautilus / Dolphin 等
//! Wayland 文件管理器向 Tinc 拖入目录或文件时无法接收 `WindowEvent::DroppedFile`。
//! 本模块接入 `winit` 的共享 `wl_display`，在独立 `EventQueue` 上绑定 `wl_data_device`，并在主线程
//! `about_to_wait` 中非阻塞 `dispatch_pending`，接收 `text/uri-list` 后转交现有 `on_dropped_file`。

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;

use crate::shell::TincEvent;

const MIME_URI_LIST: &str = "text/uri-list";
const MIME_PNG: &str = "image/png";
/// 单次拖放读取 `text/uri-list` 的最大字节数（1 MiB）。
const MAX_URI_LIST_BYTES: u64 = 1024 * 1024;
/// 单次从 Wayland 剪贴板读取 `image/png` 的最大字节数（50 MiB，与 `paste::MAX_UPLOAD` 对齐）。
const MAX_CLIPBOARD_PNG_BYTES: u64 = 50 * 1024 * 1024;

static WAYLAND_DND: OnceLock<Option<Mutex<WaylandDnd>>> = OnceLock::new();
static NEXT_DROP_ID: AtomicU64 = AtomicU64::new(1);

struct WaylandDnd {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    _manager: WlDataDeviceManager,
    _seat: WlSeat,
    _device: WlDataDevice,
}

#[derive(Default)]
struct OfferMeta {
    has_uri_list: bool,
    has_png: bool,
}

struct State {
    proxy: EventLoopProxy<TincEvent>,
    active_surface: Option<u32>,
    active_pos: (f32, f32),
    active_offer: Option<WlDataOffer>,
    /// 当前 Wayland 剪贴板（`wl_data_device::Selection`）offer，供零编解码直读 `image/png`。
    selection_offer: Option<WlDataOffer>,
    pending_finish: HashMap<u64, WlDataOffer>,
    finish_tx: mpsc::Sender<u64>,
    finish_rx: mpsc::Receiver<u64>,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: wayland_client::protocol::wl_data_device_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataOffer, Arc<Mutex<OfferMeta>>> for State {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        data: &Arc<Mutex<OfferMeta>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event
            && let Ok(mut meta) = data.lock()
        {
            if mime_type == MIME_URI_LIST {
                meta.has_uri_list = true;
            } else if mime_type == MIME_PNG {
                meta.has_png = true;
            }
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { .. } => {}
            wl_data_device::Event::Enter {
                serial,
                surface,
                x,
                y,
                id,
            } => {
                if let Some(prev) = state.active_offer.take() {
                    prev.destroy();
                }
                state.active_surface = Some(surface.id().protocol_id());
                state.active_pos = (x as f32, y as f32);
                if let Some(offer) = id {
                    let accepts = offer_has_uri_list(&offer);
                    if accepts {
                        offer.accept(serial, Some(MIME_URI_LIST.to_owned()));
                        if offer.version() >= 3 {
                            offer.set_actions(DndAction::Copy, DndAction::Copy);
                        }
                    } else {
                        offer.accept(serial, None);
                    }
                    state.active_offer = Some(offer);
                }
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                state.active_pos = (x as f32, y as f32);
            }
            wl_data_device::Event::Leave => {
                state.active_surface = None;
                if let Some(offer) = state.active_offer.take() {
                    offer.destroy();
                }
            }
            wl_data_device::Event::Drop => {
                let surface_id = state.active_surface.take();
                let pos = state.active_pos;
                let Some(offer) = state.active_offer.take() else {
                    return;
                };
                if !offer_has_uri_list(&offer) {
                    offer.destroy();
                    return;
                }
                let Ok((mut reader, writer)) = std::io::pipe() else {
                    offer.destroy();
                    return;
                };
                offer.receive(MIME_URI_LIST.to_owned(), writer.as_fd());
                let _ = conn.flush();
                // 必须在发完 `receive` 后立即关闭本端写口，发送端写完关闭后读端才能收到 EOF。
                drop(writer);

                let drop_id = NEXT_DROP_ID.fetch_add(1, Ordering::Relaxed);
                state.pending_finish.insert(drop_id, offer);
                let finish_tx = state.finish_tx.clone();
                let proxy = state.proxy.clone();

                let _ = crate::worker::run_blocking(move || {
                    let fd = reader.as_raw_fd();
                    let paths = read_fd_with_timeout(
                        &mut reader,
                        fd,
                        MAX_URI_LIST_BYTES as usize,
                        CLIPBOARD_PNG_TIMEOUT,
                    )
                    .map(|bytes| parse_uri_list(&String::from_utf8_lossy(&bytes)))
                    .unwrap_or_default();
                    let _ = finish_tx.send(drop_id);
                    let _ = proxy.send_event(TincEvent::WaylandDroppedFiles {
                        surface_id,
                        pos,
                        paths,
                    });
                });
            }
            wl_data_device::Event::Selection { id } => {
                // 保留当前剪贴板 offer（替换前释放旧 offer 避免泄漏），供粘贴截图时直读 `image/png`。
                if let Some(prev) = state.selection_offer.take() {
                    prev.destroy();
                }
                state.selection_offer = id;
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Arc::new(Mutex::new(OfferMeta::default()))),
    ]);
}

fn offer_has_uri_list(offer: &WlDataOffer) -> bool {
    offer
        .data::<Arc<Mutex<OfferMeta>>>()
        .and_then(|d| d.lock().ok())
        .is_some_and(|m| m.has_uri_list)
}

fn offer_has_png(offer: &WlDataOffer) -> bool {
    offer
        .data::<Arc<Mutex<OfferMeta>>>()
        .and_then(|d| d.lock().ok())
        .is_some_and(|m| m.has_png)
}

/// 剪贴板 PNG 管道与子进程回退读取的统一超时上限。
pub(crate) const CLIPBOARD_PNG_TIMEOUT: Duration = Duration::from_millis(1500);

/// 使用 `libc::poll(POLLIN)` 在限定超时内从管道文件描述符读取最多 `max_bytes` 字节。
/// 超时或发生底层错误时返回 `None`，避免主线程或后台线程被僵死发送方永久挂起。
pub(crate) fn read_fd_with_timeout<R: Read>(
    reader: &mut R,
    fd: RawFd,
    max_bytes: usize,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return None;
        };
        let timeout_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` 指向当前栈上的有效 `pollfd` 结构，长度为 1。
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return None;
        }
        if rc == 0 {
            return None;
        }
        if buf.len() >= max_bytes {
            // 已达上限：再探测 1 字节，仅当对端已 EOF 才确认未超限，否则拒绝截断载荷。
            let mut probe = [0u8; 1];
            match reader.read(&mut probe) {
                Ok(0) => break,
                Ok(_) => return None,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        let room = max_bytes - buf.len();
        let to_read = room.min(chunk.len());
        match reader.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(buf)
}

/// 非阻塞发起 Wayland `wl_data_device::Selection` 的 `image/png` 接收请求并返回读端管道。
/// 实际管道读取应交由后台线程配合 [`read_pipe_png_with_timeout`] 执行，主线程零阻塞。
pub(crate) fn begin_clipboard_png_read() -> Option<std::io::PipeReader> {
    let mutex = WAYLAND_DND.get()?.as_ref()?;
    let mut dnd = mutex.lock().ok()?;
    let WaylandDnd {
        connection,
        queue,
        state,
        ..
    } = &mut *dnd;
    let _ = queue.dispatch_pending(state);
    let offer = state.selection_offer.as_ref()?;
    if !offer_has_png(offer) {
        return None;
    }
    let (reader, writer) = std::io::pipe().ok()?;
    offer.receive(MIME_PNG.to_owned(), writer.as_fd());
    let _ = connection.flush();
    drop(writer);
    Some(reader)
}

/// 在后台线程中按有界超时读取 [`begin_clipboard_png_read`] 返回的管道并校验 PNG 魔数。
pub(crate) fn read_pipe_png_with_timeout(
    mut reader: std::io::PipeReader,
    timeout: Duration,
) -> Option<Vec<u8>> {
    const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
    let fd = reader.as_raw_fd();
    let buf = read_fd_with_timeout(&mut reader, fd, MAX_CLIPBOARD_PNG_BYTES as usize, timeout)?;
    buf.starts_with(PNG_MAGIC).then_some(buf)
}

/// 首次创建 Wayland 窗口时挂载 `wl_data_device` 拖放监听（非 Wayland 窗口直接忽略）。
pub(crate) fn ensure_init(window: &Window, proxy: &EventLoopProxy<TincEvent>) {
    let Ok(display) = window.display_handle() else {
        return;
    };
    let RawDisplayHandle::Wayland(display) = display.as_raw() else {
        return;
    };
    let _ = WAYLAND_DND.get_or_init(|| {
        // SAFETY: `display.display` 来自存活的 `winit` Wayland 窗口，在整个事件循环期间有效；
        // 连接存放在永不析构的静态 `OnceLock` 中，不拥有也不关闭 `wl_display`。
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
        let qh = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&qh, 1..=3, ()).ok()?;
        let seat: WlSeat = globals.bind(&qh, 1..=7, ()).ok()?;
        let device = manager.get_data_device(&seat, &qh, ());
        let (finish_tx, finish_rx) = mpsc::channel();
        let mut state = State {
            proxy: proxy.clone(),
            active_surface: None,
            active_pos: (0.0, 0.0),
            active_offer: None,
            selection_offer: None,
            pending_finish: HashMap::new(),
            finish_tx,
            finish_rx,
        };
        let _ = queue.dispatch_pending(&mut state);
        let _ = connection.flush();
        Some(Mutex::new(WaylandDnd {
            connection,
            queue,
            state,
            _manager: manager,
            _seat: seat,
            _device: device,
        }))
    });
}

/// 在主线程 `about_to_wait` 中非阻塞排空 Wayland 拖放事件并完成已读取完毕的 `offer.finish()`。
pub(crate) fn poll() {
    let Some(Some(mutex)) = WAYLAND_DND.get() else {
        return;
    };
    let Ok(mut dnd) = mutex.try_lock() else {
        return;
    };
    let WaylandDnd {
        connection,
        queue,
        state,
        ..
    } = &mut *dnd;
    let mut needs_flush = false;
    while let Ok(drop_id) = state.finish_rx.try_recv() {
        if let Some(offer) = state.pending_finish.remove(&drop_id) {
            if offer.version() >= 3 {
                offer.finish();
            }
            offer.destroy();
            needs_flush = true;
        }
    }
    if let Ok(dispatched) = queue.dispatch_pending(state)
        && dispatched > 0
    {
        needs_flush = true;
    }
    if needs_flush {
        let _ = connection.flush();
    }
}

/// 返回 Wayland 窗口主表面的协议 ID（用于将 `wl_data_device::Enter` 精确路由到目标窗口）。
pub(crate) fn window_surface_id(window: &Window) -> Option<u32> {
    let raw = window.window_handle().ok()?;
    let RawWindowHandle::Wayland(handle) = raw.as_raw() else {
        return None;
    };
    // SAFETY: `handle.surface` 是存活窗口的 `wl_surface` 指针，仅查询其协议对象 ID。
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) }
        .ok()?;
    Some(id.protocol_id())
}

/// 解析 `text/uri-list`（RFC 2483）：忽略空行与 `#` 注释行，将每条 `file://` URI 解码为本地路径。
pub(crate) fn parse_uri_list(raw: &str) -> Vec<PathBuf> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(crate::paths::decode_file_uri)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uri_list_decodes_multiple_files_and_skips_comments() {
        let raw = "# comment\r\nfile:///home/user/My%20Project\r\n\r\nfile://localhost/tmp/%E6%B5%8B%E8%AF%95.txt\nhttps://example.com\n";
        let paths = parse_uri_list(raw);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/user/My Project"),
                PathBuf::from("/tmp/测试.txt"),
            ]
        );
    }
}
