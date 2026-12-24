//! Tinc 独立终端桌面应用实现。
//!
//! 通过 `#[path]` 直接复用 `crates/winc-app` 中的主题、图标、输入框、文字整形与终端核心模块，
//! 搭配独立的轻量主窗口与事件循环，不引入编辑器、LSP、Git、预览和远端通道依赖。

/// 多 AI Agent 统一抽象、探测、命令构造、集成安装与内置桥接器。
pub(crate) mod agent;
/// 终端与界面状态。
pub(crate) mod app;
/// 面向 AI Agent 与外部脚本的 CLI 控制子命令。
pub(crate) mod cli;
/// Tinc 专属中英双语界面文案辅助。
pub(crate) mod i18n;
/// 本地 Unix Socket IPC 通道。
pub(crate) mod ipc;
/// 非 macOS 无边框窗口控制按钮、GTK `button-layout` 解析与边缘缩放。
pub(crate) mod linux_chrome;
/// 直接零拷贝挂载 `winc-app` 的 Wayland 协议辅助（`xdg-activation-v1` 与 `xdg-foreign-unstable-v2`）。
#[cfg(all(unix, not(target_os = "macos")))]
#[allow(dead_code, missing_docs)]
#[path = "../../../vendor/winc/crates/winc-app/src/wayland.rs"]
pub(crate) mod wayland;
/// Wayland 客户端四边同步外阴影子表面（`wl_subsurface` + `wl_shm` `ARGB8888`）。
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) mod wayland_shadow;
/// 内置 stdio JSON-RPC 2.0 MCP Server。
pub(crate) mod mcp;
/// macOS 原生菜单栏与右键菜单。
#[cfg(target_os = "macos")]
pub(crate) mod macos;
/// 跨平台菜单命令定义。
pub(crate) mod menu;
/// 独立配置、会话状态、主题与 Shell 集成目录路径。
pub(crate) mod paths;
/// 多窗口事件循环与独立主窗口壳。
pub(crate) mod shell;
/// 命令行入口安装与卸载（`/usr/local/bin/tinc`）。
pub(crate) mod shell_command;
/// 主窗口、终端与设置浮层视图绘制（镜像 `winc-app/src/view` 结构）。
pub(crate) mod view;
/// 进程级懒启动常驻后台 worker 轻量封装（`FifoWorker` / `QueueWorker` / `LatestSlot`）。
pub(crate) mod worker;

/// 直接挂载 `winc-app` 的界面图标模块。
#[allow(dead_code, missing_docs, unused_imports)]
pub(crate) mod icons;

/// 复用的上游 `winc-theme` 主题与配色 crate（零拷贝封装于 `shims/winc-theme`）。
pub(crate) use winc_theme as theme;

/// 直接挂载 `winc-app` 的单行/多行输入框模块（通过符号链接保持 `field/tests.rs` 子模块解析）。
#[allow(dead_code)]
pub(crate) mod field;

/// 供零拷贝挂载的 `winc-app/src/macos/text_input.rs` 引用的最小事件代理适配层。
#[cfg(target_os = "macos")]
pub(crate) mod winc {
    use crate::app::UserEvent;

    /// 供 `text_input` 派发 `UserEvent::NativeText` 的轻量事件代理。
    pub(crate) struct WindowProxy(Box<dyn Fn(UserEvent) + Send + Sync>);

    impl WindowProxy {
        pub(crate) fn new(f: impl Fn(UserEvent) + Send + Sync + 'static) -> Self {
            Self(Box::new(f))
        }

        pub(crate) fn send_event(&self, event: UserEvent) -> Result<(), ()> {
            (self.0)(event);
            Ok(())
        }
    }
}

/// 启动 Tinc 独立终端应用（命令行命中控制子命令时以无界面 CLI 模式执行）。
pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::try_run(&args) {
        std::process::exit(if code == std::process::ExitCode::SUCCESS {
            0
        } else {
            1
        });
    }
    shell::run();
}
