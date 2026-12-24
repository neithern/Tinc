//! Linux / 非 macOS 平台集成：无边框窗口控制、X11/XIM、Wayland 拖放与阴影、
//! XDG 桌面门户及 D-Bus 单实例转发（与 `macos/` 目录对称组织）。

/// 非 macOS 无边框窗口控制按钮、GTK `button-layout` 解析与边缘缩放。
pub(crate) mod chrome;

/// 直接零拷贝挂载 `winc-app` 的 Wayland 协议辅助（`xdg-activation-v1` 与 `xdg-foreign-unstable-v2`）。
#[cfg(all(unix, not(target_os = "macos")))]
#[allow(dead_code, missing_docs)]
#[path = "../../../vendor/winc/crates/winc-app/src/wayland.rs"]
pub(crate) mod wayland;

/// 直接零拷贝挂载 `winc-app` 的 XDG 桌面门户文件/目录选择器（`org.freedesktop.portal.FileChooser` 与 `ParentWindow`）。
#[cfg(all(unix, not(target_os = "macos")))]
#[allow(dead_code, missing_docs)]
#[path = "../../../vendor/winc/crates/winc-app/src/portal.rs"]
pub(crate) mod portal;

/// X11 窗口辅助（`XQueryPointer` 落点查询 + 零拷贝挂载 `winc-app` 的直接 XIM 输入法候选框定位）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) mod x11;

/// Linux D-Bus 单实例转发（`org.freedesktop.Application`：`Activate` / `Open`）。
#[cfg(target_os = "linux")]
pub(crate) mod dbus_instance;

/// Wayland 客户端四边同步外阴影子表面（`wl_subsurface` + `wl_shm` `ARGB8888`）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) mod wayland_shadow;

/// Wayland 原生文件/目录拖放接收（`wl_data_device` `text/uri-list`）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) mod wayland_dnd;
