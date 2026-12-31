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
/// Linux / 非 macOS 平台集成（窗口控制、X11/XIM、Wayland 拖放与阴影、XDG 门户）。
pub(crate) mod linux;
#[cfg(not(target_os = "macos"))]
pub(crate) use linux::chrome as linux_chrome;
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) use linux::{portal, wayland, wayland_dnd, wayland_shadow, x11};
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

/// 复用的上游 `winc-theme` 主题与配色 crate（位于 `crates/winc-theme`）。
pub(crate) use winc_theme as theme;

/// 内部精简的远端主机标识与本地路径辅助（原 `shims/winc-backend` 合并而来）。
pub(crate) mod winc_backend;

/// 内部精简的文本查找与行号锚点解析（原 `shims/winc-editor` 合并而来）。
pub(crate) mod winc_editor;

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

/// 供零拷贝挂载的 `winc-app` 平台模块（macOS `text_input.rs` / Linux `x11/xim.rs`）引用的最小事件代理适配层。
#[cfg(unix)]
pub(crate) mod winc {
    use std::sync::Arc;

    use crate::app::UserEvent;

    /// 供 `text_input` / `xim` 派发事件的轻量可克隆事件代理。
    #[derive(Clone)]
    pub(crate) struct WindowProxy(Arc<dyn Fn(UserEvent) + Send + Sync>);

    impl WindowProxy {
        pub(crate) fn new(f: impl Fn(UserEvent) + Send + Sync + 'static) -> Self {
            Self(Arc::new(f))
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
        #[cfg(unix)]
        if let Some(path) = paths::decode_file_uri(raw) {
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
    {
        let token = std::env::var("XDG_ACTIVATION_TOKEN")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("DESKTOP_STARTUP_ID")
                    .ok()
                    .filter(|s| !s.is_empty())
            });
        if ipc::try_forward_activate(&initial_targets, token.as_deref()) {
            return;
        }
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
