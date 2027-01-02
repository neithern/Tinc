//! 统一后端抽象：将桌面伴生 `bridge` 模式（`$TINC_SOCKET`）与 Headless 保活 `daemon` 模式
//! （`tinc-pty --daemon`）统一封装在 [`Backend`] 之后，供 HTTP 与 WebSocket 路由透明调用。

use std::sync::Arc;

use tokio::sync::broadcast;

use crate::bridge::DesktopBridge;
use crate::daemon::DaemonHub;
use crate::error::ApiError;

/// `tinc-web` 统一后端枚举。
#[derive(Clone)]
pub enum Backend {
    /// 桌面伴生模式：经 `tinc-ipc` 桥接活跃桌面 `tinc-gui`。
    Bridge(Arc<DesktopBridge>),
    /// Headless 保活模式：直连 `tinc-pty --daemon` 并提供多浏览器实时二进制流。
    Daemon(Arc<DaemonHub>),
}

impl Backend {
    /// 是否处于 Headless `daemon` 保活模式。
    pub fn is_daemon(&self) -> bool {
        matches!(self, Self::Daemon(_))
    }

    /// 底层连接是否就绪。
    pub fn is_connected(&self) -> bool {
        match self {
            Self::Bridge(b) => b.is_connected(),
            Self::Daemon(d) => d.is_connected(),
        }
    }

    /// 优雅关闭（`daemon` 模式自动移交存活会话保活）。
    pub fn shutdown(&self) {
        match self {
            Self::Bridge(b) => b.shutdown(),
            Self::Daemon(d) => d.shutdown(),
        }
    }

    /// 订阅全局事件广播通道。
    pub fn subscribe_events(&self) -> broadcast::Receiver<String> {
        match self {
            Self::Bridge(b) => b.subscribe(),
            Self::Daemon(d) => d.subscribe_events(),
        }
    }

    /// 列出全部窗格 JSON。
    ///
    /// # Errors
    ///
    /// 上游不可达时返回 503。
    pub fn list_panes(&self) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.list_panes(),
            Self::Daemon(d) => Ok(d.list_panes_json()),
        }
    }

    /// 新建终端窗格。
    ///
    /// # Errors
    ///
    /// 创建失败时返回错误。
    pub fn new_pane(
        &self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
    ) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.new_pane(cwd, cmd, tag),
            Self::Daemon(d) => d.new_pane(cwd, cmd, tag),
        }
    }

    /// 拆分窗格（`daemon` 模式下新建一个独立会话并由前端分屏容器并排挂载）。
    ///
    /// # Errors
    ///
    /// 创建失败时返回错误。
    pub fn split_pane(
        &self,
        pane: u16,
        direction: &str,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
    ) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.split_pane(pane, direction, cwd, cmd, tag),
            Self::Daemon(d) => d.new_pane(cwd, cmd, tag),
        }
    }

    /// 抓取指定窗格文本。
    ///
    /// # Errors
    ///
    /// 窗格不存在或上游不可达时返回错误。
    pub fn capture_pane(
        &self,
        pane: u16,
        lines: usize,
        ansi: bool,
        last_command: bool,
    ) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.capture_pane(pane, lines, ansi, last_command),
            Self::Daemon(d) => d.capture_pane(pane, lines, ansi),
        }
    }

    /// 发送输入文本。
    ///
    /// # Errors
    ///
    /// 窗格锁定、已退出或不存在时返回错误。
    pub fn send_input(
        &self,
        pane: u16,
        text: &str,
        paste: bool,
        enter: bool,
    ) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.send_input(pane, text, paste, enter),
            Self::Daemon(d) => d.send_input(pane, text, paste, enter),
        }
    }

    /// 一键批准快捷回复。
    ///
    /// # Errors
    ///
    /// 窗格锁定、已退出或不存在时返回错误。
    pub fn approve_pane(&self, pane: u16, reply: Option<&str>) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.approve_pane(pane, reply),
            Self::Daemon(d) => d.send_input(pane, reply.unwrap_or("y"), false, true),
        }
    }

    /// 聚焦、清空或关闭窗格。
    ///
    /// # Errors
    ///
    /// 窗格不存在或操作失败时返回错误。
    pub fn pane_simple_op(&self, op: &str, pane: u16) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.pane_simple_op(op, pane),
            Self::Daemon(d) => match op {
                "focus" => d.focus_pane(pane),
                "clear" => d.clear_pane(pane),
                "close" => d.close_pane(pane),
                other => Err(ApiError::bad_request(format!("不支持的操作：{other}"))),
            },
        }
    }

    /// 重命名窗格标签。
    ///
    /// # Errors
    ///
    /// 窗格不存在或操作失败时返回错误。
    pub fn rename_pane(&self, pane: u16, name: &str) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.rename_pane(pane, name),
            Self::Daemon(d) => d.rename_pane(pane, name),
        }
    }

    /// 设置或清除窗格语义标签。
    ///
    /// # Errors
    ///
    /// 窗格不存在或操作失败时返回错误。
    pub fn tag_pane(&self, pane: u16, tag: &str) -> Result<String, ApiError> {
        match self {
            Self::Bridge(b) => b.tag_pane(pane, tag),
            Self::Daemon(d) => d.tag_pane(pane, tag),
        }
    }

    /// 查询指定窗格的 OSC 133 命令块列表。
    ///
    /// # Errors
    ///
    /// 窗格不存在时返回 404。
    pub fn list_blocks(&self, pane: u16) -> Result<String, ApiError> {
        match self {
            Self::Daemon(d) => d.list_blocks_json(pane),
            Self::Bridge(_) => Ok(format!(r#"{{"ok":true,"pane":{pane},"blocks":[]}}"#)),
        }
    }

    /// 切换指定窗格的写入锁状态（`daemon` 模式实时生效；`bridge` 模式提示在桌面端按 `⇧⌘L`）。
    ///
    /// # Errors
    ///
    /// `bridge` 模式或窗格不存在时返回错误。
    pub fn toggle_lock(&self, pane: u16, explicit: Option<bool>) -> Result<String, ApiError> {
        match self {
            Self::Daemon(d) => d.toggle_lock(pane, explicit),
            Self::Bridge(_) => Err(ApiError::bad_request(
                "桌面伴生模式下请在桌面端按 ⇧⌘L 切换窗格写入锁",
            )),
        }
    }

    /// 重启已结束的窗格（`daemon` 模式沿用工作目录新建会话并移除旧窗格）。
    ///
    /// # Errors
    ///
    /// `bridge` 模式或窗格不存在时返回错误。
    pub fn restart_pane(&self, pane: u16) -> Result<String, ApiError> {
        match self {
            Self::Daemon(d) => d.restart_pane(pane),
            Self::Bridge(_) => Err(ApiError::bad_request(
                "桌面伴生模式下请在桌面端重新启动窗格",
            )),
        }
    }

    /// 通知后端切换终端配色（`daemon` 模式同步 OSC 10/11/12 与 Mode 2031）。
    pub fn apply_theme(&self, theme_id: &str) {
        if let Self::Daemon(d) = self {
            d.apply_theme_by_id(theme_id);
        }
    }
}
