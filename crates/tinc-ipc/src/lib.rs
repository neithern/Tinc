//! Tinc 本地 Unix Socket IPC 客户端与协议共享类型（无 GUI / PTY 依赖）。

#![allow(missing_docs, clippy::missing_errors_doc, clippy::missing_panics_doc)]

mod client;
#[cfg(feature = "server")]
mod request;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
mod watch;

pub use client::{
    send_request, send_request_to, send_request_with_timeout, stream_request, stream_request_to,
};
#[cfg(feature = "server")]
pub use request::{IpcRequest, json_error, parse_request};
#[cfg(feature = "server")]
pub use watch::WatchBroadcaster;
pub use winc_json::{Json, JsonWriter, json_string};

use std::path::{Path, PathBuf};
use std::time::Duration;

/// 单条 IPC 请求行的最大字节数（1 MiB），防止恶意或异常长行占满内存。
pub const MAX_IPC_LINE_BYTES: usize = 1024 * 1024;

/// 等待类请求的默认超时（毫秒：5 分钟）。
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 300_000;
/// 等待类请求允许的最大超时（毫秒：1 小时）。
pub const MAX_WAIT_TIMEOUT_MS: u64 = 3_600_000;

/// `tinc wait` / `tinc send --wait` 的等待目标条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitCondition {
    /// 等待任务完成（OSC 7501 `done`、OSC 133 命令块正常结束或进程退出）。
    Done,
    /// 等待程序阻塞需要人工处理（OSC 7501 `blocked` 或识别到确认提示）。
    Blocked,
    /// 等待程序报错（OSC 7501 `error` 或非零退出码）。
    Error,
    /// 等待程序进入空闲状态（OSC 7501 `idle` 或命令结束）。
    Idle,
    /// 等待任意终态或需关注状态（`done` / `blocked` / `error` / 进程退出）。
    Any,
}

impl WaitCondition {
    /// 从字符串解析等待条件。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "error" => Some(Self::Error),
            "idle" => Some(Self::Idle),
            "any" => Some(Self::Any),
            _ => None,
        }
    }

    /// 返回条件的规范名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Idle => "idle",
            Self::Any => "any",
        }
    }
}

/// `tinc split` 的拆分方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDirection {
    /// 左右拆分（默认）。
    Horizontal,
    /// 上下拆分。
    Vertical,
}

impl SplitDirection {
    /// 从字符串解析拆分方向（支持 `h`/`horizontal`/`right` 与 `v`/`vertical`/`down`）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "h" | "horiz" | "horizontal" | "right" => Some(Self::Horizontal),
            "v" | "vert" | "vertical" | "down" => Some(Self::Vertical),
            _ => None,
        }
    }

    /// 返回规范短名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "h",
            Self::Vertical => "v",
        }
    }
}

/// 多窗格 `tinc wait` 的并发等待模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitMode {
    /// 任意一个窗格满足条件即返回（默认）。
    Any,
    /// 等待全部指定窗格均满足条件后汇总返回。
    All,
}

impl WaitMode {
    /// 从字符串解析并发等待模式。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "any" => Some(Self::Any),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// 返回规范名称。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::All => "all",
        }
    }
}

/// 严格检查 IPC 响应 JSON 顶层 `"ok"` 字段是否为 `true`（避免正文内容误匹配）。
pub fn json_is_ok(resp: &str) -> bool {
    let Some(Json::Object(obj)) = Json::parse(resp) else {
        return false;
    };
    obj.iter()
        .any(|(k, v)| k == "ok" && matches!(v, Json::Bool(true)))
}

/// 返回当前活跃 GUI 实例记录的 Socket 指针文件路径（不创建目录）。
pub fn pointer_path() -> PathBuf {
    tinc_support::paths::ipc_pointer_path()
}

/// 将本地路径编码为 `file://` URI。
pub fn encode_file_uri(path: &Path) -> String {
    let bytes = path_bytes(path);
    let mut out = String::with_capacity(bytes.len() + 7);
    out.push_str("file://");
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// 判断字符串是否为 `ssh://` URI（大小写不敏感）。
pub fn is_ssh_uri(raw: &str) -> bool {
    raw.get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ssh://"))
}

/// 将原始命令行目标参数规范化为 `activate` 请求的 URI 列表（本地路径转为绝对 `file://` URI）。
pub fn open_targets_to_uris(args: &[String]) -> Vec<String> {
    let mut uris = Vec::new();
    for raw in args {
        if raw.is_empty() || raw.starts_with('-') {
            continue;
        }
        if is_ssh_uri(raw) {
            uris.push(raw.clone());
            continue;
        }
        #[cfg(unix)]
        if let Some(path) = tinc_support::paths::decode_file_uri(raw) {
            uris.push(encode_file_uri(&path));
            continue;
        }
        if raw.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("file://")) {
            uris.push(raw.clone());
            continue;
        }
        let path = PathBuf::from(raw);
        let abs = if path.is_absolute() {
            path
        } else if let Ok(cwd) = std::env::current_dir() {
            cwd.join(path)
        } else {
            path
        };
        if abs.exists() {
            uris.push(encode_file_uri(&abs));
        }
    }
    uris
}

/// 构造 `activate` 单实例唤醒 IPC JSON 请求负载。
pub fn build_activate_request_json(uris: &[String], activation_token: Option<&str>) -> String {
    let mut w = JsonWriter::with_capacity(96 + uris.iter().map(String::len).sum::<usize>());
    w.object(|w| {
        w.field_str("op", "activate");
        w.field_array("uris", |w| {
            for uri in uris {
                w.val_str(uri);
            }
        });
        if let Some(tok) = activation_token.filter(|s| !s.is_empty()) {
            w.field_str("activation_token", tok);
        }
    });
    w.into_string()
}

/// 尝试通过本地 Unix Socket 唤醒已运行的 Tinc 实例并转发打开目标与 `XDG_ACTIVATION_TOKEN`。
pub fn try_forward_activate_uris(uris: &[String], activation_token: Option<&str>) -> bool {
    if !cfg!(unix) {
        return false;
    }
    let payload = build_activate_request_json(uris, activation_token);
    send_request_with_timeout(&payload, Duration::from_millis(800))
        .is_ok_and(|resp| json_is_ok(&resp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_ok_requires_top_level_boolean_true() {
        assert!(json_is_ok(r#"{"ok":true,"pane":1}"#));
        assert!(!json_is_ok(r#"{"ok":false,"text":"output had \"ok\":true"}"#));
    }

    #[test]
    fn open_targets_to_uris_filters_flags_keeps_ssh_and_encodes_existing_paths() {
        let dir = std::env::temp_dir();
        let args = vec![
            "--ignored".to_owned(),
            "ssh://user@example.com:2222".to_owned(),
            "not-existing-tinc-split-path".to_owned(),
            dir.to_string_lossy().into_owned(),
        ];
        let uris = open_targets_to_uris(&args);
        assert_eq!(uris.len(), 2);
        assert_eq!(uris[0], "ssh://user@example.com:2222");
        assert!(uris[1].starts_with("file:///"));
    }

    #[test]
    fn activate_payload_contains_uris_and_token() {
        let uris = vec!["ssh://example.com".to_owned(), "file:///tmp/a%20b".to_owned()];
        let payload = build_activate_request_json(&uris, Some("tok"));
        assert!(payload.contains(r#""op":"activate""#));
        assert!(payload.contains(r#""uris":["ssh://example.com","file:///tmp/a%20b"]"#));
        assert!(payload.contains(r#""activation_token":"tok""#));
    }
}
