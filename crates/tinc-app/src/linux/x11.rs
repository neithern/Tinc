//! X11 窗口辅助：零拷贝挂载 `vendor/winc` 的 `x11/xim.rs`（直接 XIM 输入法候选框定位），
//! 并提供 `XQueryPointer` 落点查询与 XID 提取（与 `vendor/winc/.../x11.rs` 保持一致）。

#![allow(unsafe_code)]

/// 直接零拷贝挂载 `winc-app` 的 X11 XIM 输入法模块。
#[allow(dead_code, missing_docs)]
#[path = "../../../../vendor/winc/crates/winc-app/src/x11/xim.rs"]
pub(crate) mod xim;

use std::os::raw::{c_int, c_uint, c_ulong};

use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use winit::window::Window;
use x11_dl::xlib::Xlib;

/// 返回鼠标此刻在窗口中的位置（逻辑像素，原点在左上角）；不是 X11 窗口或取不到时返回 `None`。
pub(crate) fn mouse_location(window: &Window) -> Option<(f32, f32)> {
    let (Ok(display), Ok(handle)) = (window.display_handle(), window.window_handle()) else {
        return None;
    };
    let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return None;
    };
    let display = display.display?.as_ptr().cast();
    let xlib = Xlib::open().ok()?;
    let (mut root, mut child): (c_ulong, c_ulong) = (0, 0);
    let (mut root_x, mut root_y, mut x, mut y): (c_int, c_int, c_int, c_int) = (0, 0, 0, 0);
    let mut mask: c_uint = 0;
    // SAFETY: `display` 和 `handle.window` 属于仍然存活的 `window`，在主线程调用；输出参数都是可写的栈变量。
    let same_screen = unsafe {
        (xlib.XQueryPointer)(
            display,
            handle.window,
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
