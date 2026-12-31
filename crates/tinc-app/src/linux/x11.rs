//! X11 窗口辅助：内化的 `x11/xim.rs`（直接 XIM 输入法候选框定位），
//! 并提供 `XQueryPointer` 落点查询与 XID 提取（与上游 Winc `x11.rs` 保持一致）。

#![allow(unsafe_code)]

/// 直接零拷贝挂载 `winc-app` 的 X11 XIM 输入法模块（符号链接保留 `xim/watch.rs` 子模块解析）。
#[allow(dead_code, missing_docs)]
pub(crate) mod xim;

use std::os::raw::{c_int, c_uint, c_ulong};

use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;
use x11_dl::xlib::{self, Xlib};

/// 只在窗口存活期间借用 winit 的 X11 连接。
fn handles(window: &Window) -> Option<(Xlib, *mut xlib::Display, c_int, c_ulong)> {
    let RawDisplayHandle::Xlib(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    Some((
        Xlib::open().ok()?,
        display.display?.as_ptr().cast(),
        display.screen,
        c_ulong::from(x11_id(window)?),
    ))
}

/// 从 `DESKTOP_STARTUP_ID` 等启动令牌解析非零 `_TIME<ts>` X11 时间戳。
fn parse_startup_timestamp(token: &str) -> Option<u32> {
    token
        .rsplit_once("_TIME")
        .and_then(|(_, t)| t.parse::<u32>().ok())
        .filter(|&t| t != 0)
}

/// 使用文件管理器启动通知中的用户操作时间请求激活，是否切换桌面由窗口管理器决定。
/// 没有有效时间时交回 winit 的常规聚焦流程。
pub(crate) fn activate(window: &Window, token: &str) -> bool {
    let Some(time) = parse_startup_timestamp(token) else {
        return false;
    };
    let Some((xlib, display, screen, id)) = handles(window) else {
        return false;
    };
    let mut data = xlib::ClientMessageData::default();
    data.set_long(0, 1); // 请求来自应用。
    data.set_long(1, time as _);
    // SAFETY: 窗口、连接和屏幕来自同一存活的窗口，事件及其数据在调用期间有效。
    unsafe {
        let atom = (xlib.XInternAtom)(display, c"_NET_ACTIVE_WINDOW".as_ptr(), xlib::True);
        if atom == 0 {
            return false;
        }
        let mut event = xlib::XEvent {
            client_message: xlib::XClientMessageEvent {
                type_: xlib::ClientMessage,
                serial: 0,
                send_event: xlib::True,
                display,
                window: id,
                message_type: atom,
                format: 32,
                data,
            },
        };
        let root = (xlib.XRootWindow)(display, screen);
        let mask = xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask;
        let sent = (xlib.XSendEvent)(display, root, xlib::False, mask, &mut event);
        (xlib.XFlush)(display);
        sent != 0
    }
}

/// 返回鼠标此刻在窗口中的位置（逻辑像素，原点在左上角）；不是 X11 窗口或取不到时返回 `None`。
pub(crate) fn mouse_location(window: &Window) -> Option<(f32, f32)> {
    let (xlib, display, _, id) = handles(window)?;
    let (mut root, mut child): (c_ulong, c_ulong) = (0, 0);
    let (mut root_x, mut root_y, mut x, mut y): (c_int, c_int, c_int, c_int) = (0, 0, 0, 0);
    let mut mask: c_uint = 0;
    // SAFETY: `display` 和 `id` 属于仍然存活的 `window`，在主线程调用；输出参数都是可写的栈变量。
    let same_screen = unsafe {
        (xlib.XQueryPointer)(
            display,
            id,
            &mut root,
            &mut child,
            &mut root_x,
            &mut root_y,
            &mut x,
            &mut y,
            &mut mask,
        )
    };
    if same_screen == 0 {
        return None;
    }
    let scale = window.scale_factor() as f32;
    Some((x as f32 / scale, y as f32 / scale))
}

/// 返回 X11 窗口的 XID；不是 X11 窗口时返回 `None`（供零拷贝挂载的 `xim.rs` 调用）。
pub(super) fn x11_id(window: &Window) -> Option<u32> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => Some(handle.window as u32),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_startup_timestamp;

    #[test]
    fn parse_startup_timestamp_accepts_nonzero_time_suffix() {
        assert_eq!(parse_startup_timestamp("app-123_TIME45678"), Some(45678));
        assert_eq!(parse_startup_timestamp("foo_TIMEbar_TIME9"), Some(9));
        assert_eq!(parse_startup_timestamp("app-123_TIME0"), None);
        assert_eq!(parse_startup_timestamp("app-123"), None);
        assert_eq!(parse_startup_timestamp("app-123_TIMEnope"), None);
    }
}
