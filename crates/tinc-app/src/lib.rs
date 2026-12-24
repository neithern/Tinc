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
/// 供零拷贝挂载的 `view/fields/page.rs` 引用的最小多行输入框排版类型桩（不引入 Winc 插件系统）。
#[allow(dead_code, missing_docs)]
pub(crate) mod plugin_page {
    #[derive(Debug)]
    pub(crate) struct FieldLines {
        pub font: cpui_render::Font,
        pub preedit: Option<(usize, Option<usize>, String)>,
        pub wrap: crate::field::AreaWrap<crate::field::Rows>,
        pub widths: std::collections::VecDeque<f32>,
        pub spans: Option<[(usize, usize); 2]>,
        pub needed: usize,
        pub tail: Option<Box<FieldTail>>,
    }

    #[derive(Debug)]
    pub(crate) struct FieldTail {
        pub starts: crate::field::Rows,
    }
}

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

/// 将命令行位置参数解析为图形界面启动时的打开目标（文件夹、脚本、`file://` 与 `ssh://`）。
fn parse_cli_open_targets(args: &[String]) -> Vec<app::OpenTarget> {
    let mut targets = Vec::new();
    for raw in args {
        if raw.is_empty() || raw.starts_with('-') {
            continue;
        }
        if raw.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("ssh://")) {
            targets.push(app::OpenTarget::SshUrl(raw.clone()));
            continue;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(path) = linux_chrome::decode_file_uri(raw) {
            targets.push(app::OpenTarget::Path(path));
            continue;
        }
        let path = std::path::PathBuf::from(raw);
        let abs = if path.is_absolute() {
            path
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(path)
        } else {
            path
        };
        if abs.exists() {
            targets.push(app::OpenTarget::Path(abs));
        }
    }
    targets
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
    let initial_targets = parse_cli_open_targets(&args);
    #[cfg(target_os = "linux")]
    if dbus_instance::try_forward_to_running(&initial_targets) {
        return;
    }
    shell::run(initial_targets);
}

#[cfg(test)]
mod cli_open_target_tests {
    use super::*;

    #[test]
    fn parse_cli_open_targets_handles_utf8_and_ssh_urls() {
        let dir = std::env::temp_dir();
        let args = vec![
            "-v".to_owned(),
            "中文路径不存在.sh".to_owned(),
            "SSH://user@example.com:2222".to_owned(),
            dir.to_string_lossy().into_owned(),
        ];
        let parsed = parse_cli_open_targets(&args);
        assert_eq!(parsed.len(), 2);
        assert!(matches!(&parsed[0], app::OpenTarget::SshUrl(u) if u == "SSH://user@example.com:2222"));
        assert!(matches!(&parsed[1], app::OpenTarget::Path(p) if p == &dir));
    }
}
