//! 桌面伴生 IPC 桥接层：通过 `tinc-ipc` 连接活跃桌面 `$TINC_SOCKET`，
//! 后台维护 `watch` 订阅断线重连，并把 REST / WS 操作安全转发至桌面 `tinc-gui`。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::broadcast;
use winc_json::{Json, JsonWriter};

use crate::error::ApiError;
use crate::util::{json_bool, json_str};

/// 桌面伴生 IPC 桥接器。
pub struct DesktopBridge {
    socket: Option<PathBuf>,
    events: broadcast::Sender<String>,
    connected: AtomicBool,
    shutdown: AtomicBool,
}

impl DesktopBridge {
    /// 创建桥接器（不立即拉起后台线程）。
    pub fn new(socket: Option<PathBuf>) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Self {
            socket,
            events,
            connected: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
        })
    }

    /// 后台启动 `tinc watch` 订阅线程：收到事件即广播，桌面重启/退出时自动退避重连。
    pub fn start_watcher(self: &Arc<Self>) {
        let bridge = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("tinc-web-watch".to_owned())
            .spawn(move || {
                while !bridge.shutdown.load(Ordering::Acquire) {
                    let socket_ref = bridge.socket.as_deref();
                    let was_connected = bridge.connected.load(Ordering::Acquire);
                    let res = tinc_ipc::stream_request_to(
                        socket_ref,
                        r#"{"op":"watch"}"#,
                        |line| {
                            if bridge.shutdown.load(Ordering::Acquire) {
                                return false;
                            }
                            if !bridge.connected.swap(true, Ordering::AcqRel) {
                                bridge.broadcast_desktop_state(true);
                            }
                            bridge.broadcast_watch_event(line);
                            true
                        },
                    );
                    let now_disconnected = bridge.connected.swap(false, Ordering::AcqRel);
                    if now_disconnected || (was_connected && res.is_err()) {
                        bridge.broadcast_desktop_state(false);
                    }
                    // 分段休眠以便优雅关闭时迅速退出。
                    for _ in 0..15 {
                        if bridge.shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            });
    }

    /// 通知后台订阅线程退出。
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
    }

    /// 当前是否已连接到桌面端 IPC 事件流。
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// 订阅网关内部事件广播流。
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.events.subscribe()
    }

    /// 向桌面端发送一条原始 IPC JSON 请求并校验顶层 `ok` 字段。
    ///
    /// # Errors
    ///
    /// Socket 不可达时返回 503，桌面端业务报错按语义映射为 403/404/400。
    pub fn request_raw(&self, payload: &str) -> Result<String, ApiError> {
        let resp = tinc_ipc::send_request_to(
            self.socket.as_deref(),
            payload,
            Duration::from_secs(5),
        )
        .map_err(|err| {
            self.connected.store(false, Ordering::Release);
            ApiError::unavailable(err)
        })?;
        self.connected.store(true, Ordering::Release);
        check_ipc_response(&resp)?;
        Ok(resp)
    }

    /// 列出全部桌面窗口、标签与窗格（含 Agent 与 OSC 7501 状态）。
    ///
    /// # Errors
    ///
    /// 上游桌面未连接或返回错误时失败。
    pub fn list_panes(&self) -> Result<String, ApiError> {
        self.request_raw(r#"{"op":"ls"}"#)
    }

    /// 抓取指定窗格的最近屏幕与回滚文本（可选保留 ANSI SGR 转义序列）。
    ///
    /// # Errors
    ///
    /// 窗格不存在或桌面未连接时返回错误。
    pub fn capture_pane(
        &self,
        pane: u16,
        lines: usize,
        ansi: bool,
        last_command: bool,
    ) -> Result<String, ApiError> {
        let clamped = lines.clamp(1, 5000);
        let mut w = JsonWriter::with_capacity(96);
        w.object(|w| {
            w.field_str("op", "capture");
            w.field_display("pane", pane);
            w.field_display("lines", clamped);
            w.field_bool("ansi", ansi);
            w.field_bool("last_command", last_command);
        });
        self.request_raw(&w.into_string())
    }

    /// 向指定窗格发送输入文本（支持括号粘贴与追加回车）。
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
        let mut w = JsonWriter::with_capacity(text.len() + 96);
        w.object(|w| {
            w.field_str("op", "send");
            w.field_display("pane", pane);
            w.field_str("text", text);
            w.field_bool("paste", paste);
            w.field_bool("enter", enter);
        });
        self.request_raw(&w.into_string())
    }

    /// 一键批准或发送快捷回复到指定窗格（默认发送 `y` + 回车）。
    ///
    /// # Errors
    ///
    /// 窗格锁定、已退出或不存在时返回错误。
    pub fn approve_pane(&self, pane: u16, reply: Option<&str>) -> Result<String, ApiError> {
        let text = reply.unwrap_or("y");
        self.send_input(pane, text, false, true)
    }

    /// 新建终端标签。
    ///
    /// # Errors
    ///
    /// 桌面未连接或创建失败时返回错误。
    pub fn new_pane(
        &self,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
    ) -> Result<String, ApiError> {
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_str("op", "new");
            w.field_opt_str("cwd", cwd.filter(|s| !s.is_empty()));
            w.field_opt_str("cmd", cmd.filter(|s| !s.is_empty()));
            w.field_opt_str("tag", tag.filter(|s| !s.is_empty()));
        });
        self.request_raw(&w.into_string())
    }

    /// 拆分指定窗格。
    ///
    /// # Errors
    ///
    /// 窗格不存在、达到分屏上限或桌面未连接时返回错误。
    pub fn split_pane(
        &self,
        pane: u16,
        direction: &str,
        cwd: Option<&str>,
        cmd: Option<&str>,
        tag: Option<&str>,
    ) -> Result<String, ApiError> {
        let dir = match direction.trim().to_ascii_lowercase().as_str() {
            "v" | "vert" | "vertical" | "down" => "v",
            _ => "h",
        };
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_str("op", "split");
            w.field_display("pane", pane);
            w.field_str("direction", dir);
            w.field_opt_str("cwd", cwd.filter(|s| !s.is_empty()));
            w.field_opt_str("cmd", cmd.filter(|s| !s.is_empty()));
            w.field_opt_str("tag", tag.filter(|s| !s.is_empty()));
        });
        self.request_raw(&w.into_string())
    }

    /// 聚焦、清空或关闭指定窗格。
    ///
    /// # Errors
    ///
    /// 窗格不存在或桌面未连接时返回错误。
    pub fn pane_simple_op(&self, op: &str, pane: u16) -> Result<String, ApiError> {
        let mut w = JsonWriter::with_capacity(48);
        w.object(|w| {
            w.field_str("op", op);
            w.field_display("pane", pane);
        });
        self.request_raw(&w.into_string())
    }

    /// 重命名指定窗格所在标签。
    ///
    /// # Errors
    ///
    /// 窗格不存在或桌面未连接时返回错误。
    pub fn rename_pane(&self, pane: u16, name: &str) -> Result<String, ApiError> {
        let mut w = JsonWriter::with_capacity(name.len() + 64);
        w.object(|w| {
            w.field_str("op", "rename");
            w.field_display("pane", pane);
            w.field_str("name", name);
        });
        self.request_raw(&w.into_string())
    }

    /// 为指定窗格设置或清除语义标签。
    ///
    /// # Errors
    ///
    /// 窗格不存在或桌面未连接时返回错误。
    pub fn tag_pane(&self, pane: u16, tag: &str) -> Result<String, ApiError> {
        let mut w = JsonWriter::with_capacity(tag.len() + 64);
        w.object(|w| {
            w.field_str("op", "tag");
            w.field_display("pane", pane);
            w.field_str("tag", tag);
        });
        self.request_raw(&w.into_string())
    }

    fn broadcast_desktop_state(&self, connected: bool) {
        let mut w = JsonWriter::with_capacity(64);
        w.object(|w| {
            w.field_str("type", "desktop.state");
            w.field_bool("connected", connected);
        });
        let _ = self.events.send(w.into_string());
    }

    fn broadcast_watch_event(&self, raw_json: &str) {
        let msg = format!(r#"{{"type":"watch.event","data":{raw_json}}}"#);
        let _ = self.events.send(msg);
    }
}

/// 校验桌面 IPC JSON 响应并将错误码映射为合适的 HTTP 错误。
pub fn check_ipc_response(raw: &str) -> Result<(), ApiError> {
    if tinc_ipc::json_is_ok(raw) {
        return Ok(());
    }
    let msg = Json::parse(raw)
        .and_then(|j| json_str(&j, "error").map(str::to_owned))
        .unwrap_or_else(|| "桌面 Tinc 返回未知错误".to_owned());
    if msg.starts_with("pane_locked") {
        return Err(ApiError::forbidden(msg));
    }
    if msg.contains("未找到窗格") || msg.contains("not found") {
        return Err(ApiError::not_found(msg));
    }
    Err(ApiError::bad_request(msg))
}

/// `bridge` 模式抓屏快照（文本 + 可选光标坐标与可见性）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedScreen {
    /// 抓取的终端文本（可含 ANSI SGR 序列）。
    pub text: String,
    /// 光标相对 `text` 首行的 0-based 逻辑行号。
    pub cursor_row: Option<usize>,
    /// 光标 0-based 单元格列号。
    pub cursor_col: Option<u16>,
    /// 光标是否可见。
    pub cursor_visible: Option<bool>,
}

/// 从 `capture` JSON 响应中提取终端文本与光标元数据。
pub fn extract_capture_screen(raw: &str) -> Option<CapturedScreen> {
    let json = Json::parse(raw)?;
    let text = json_str(&json, "text")?.to_owned();
    let cursor_row = json
        .get("cursor_row")
        .and_then(Json::as_number)
        .and_then(|n| (n.is_finite() && n >= 0.0).then_some(n as usize));
    let cursor_col = json
        .get("cursor_col")
        .and_then(Json::as_number)
        .and_then(|n| (n.is_finite() && n >= 0.0 && n <= f64::from(u16::MAX)).then_some(n as u16));
    let cursor_visible = json_bool(&json, "cursor_visible");
    Some(CapturedScreen {
        text,
        cursor_row,
        cursor_col,
        cursor_visible,
    })
}

/// 从 `capture` JSON 响应中提取终端文本内容。
#[cfg(test)]
pub fn extract_capture_text(raw: &str) -> Option<String> {
    extract_capture_screen(raw).map(|s| s.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_error_mapping_preserves_semantics() {
        assert!(check_ipc_response(r#"{"ok":true,"panes":[]}"#).is_ok());

        let locked = check_ipc_response(r#"{"ok":false,"error":"pane_locked: locked"}"#).unwrap_err();
        assert_eq!(locked.status, axum::http::StatusCode::FORBIDDEN);

        let missing = check_ipc_response(r#"{"ok":false,"error":"未找到窗格 99"}"#).unwrap_err();
        assert_eq!(missing.status, axum::http::StatusCode::NOT_FOUND);
    }

    #[test]
    fn extract_capture_text_handles_ansi_escapes() {
        let raw = r#"{"ok":true,"pane":1,"text":"\u001b[32mhello\u001b[0m\nworld"}"#;
        assert_eq!(
            extract_capture_text(raw).as_deref(),
            Some("\x1b[32mhello\x1b[0m\nworld")
        );
    }

    #[test]
    fn extract_capture_screen_parses_cursor_metadata() {
        let raw = r#"{"ok":true,"pane":1,"text":"nanling ~ >        16:40:38","cursor_row":0,"cursor_col":12,"cursor_visible":true}"#;
        let screen = extract_capture_screen(raw).unwrap();
        assert_eq!(screen.text, "nanling ~ >        16:40:38");
        assert_eq!(screen.cursor_row, Some(0));
        assert_eq!(screen.cursor_col, Some(12));
        assert_eq!(screen.cursor_visible, Some(true));
    }
}
