//! 面向 AI Agent 与外部脚本的本地 Unix Socket 控制通道（借鉴 Rex CLI）。
//!
//! 模块职责划分：
//! - `ipc.rs`：协议类型（`IpcRequest` / `WaitCondition` / `WaitMode`）、JSON 解析与门面导出；
//! - `ipc/server.rs`：私有目录 Socket 监听、存活锁与惰性扩容短请求线程池；
//! - `ipc/client.rs`：客户端连接发现、单次请求、流式读取与单实例 `activate` 转发；
//! - `ipc/watch.rs`：独立懒启动单线程 `WatchBroadcaster`（与短请求线程池完全隔离）。

mod client;
mod server;
mod watch;

pub(crate) use client::decode_open_target_uri;
#[cfg(target_os = "linux")]
pub(crate) use client::try_forward_activate;
pub use client::{send_request, send_request_with_timeout, stream_request};
pub(crate) use server::IpcGuard;
pub use server::{current_socket_path, start_server, sweep_stale_ipc_sockets};
pub(crate) use watch::{has_watchers, publish_watch_event};

pub(crate) use winc_json::JsonWriter;
pub use winc_json::json_string;

/// 单条 IPC 请求行的最大字节数（1 MiB），防止恶意或异常长行占满内存。
#[cfg(unix)]
const MAX_IPC_LINE_BYTES: usize = 1024 * 1024;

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

/// 单个 IPC 请求（由监听线程解析后发往 `winit` 主线程执行）。
#[derive(Debug, Clone)]
pub enum IpcRequest {
    /// 列出所有窗口、标签与窗格（含 OSC 7501 状态、语义标签与启发式识别的 Agent）。
    List,
    /// 新建终端标签。
    New {
        /// 可选工作目录。
        cwd: Option<String>,
        /// 可选要运行的命令。
        cmd: Option<String>,
        /// 可选给新窗格绑定的语义标签。
        tag: Option<String>,
        /// 可选附加环境变量（`KEY=VAL` 列表）。
        env: Vec<(String, String)>,
    },
    /// 拆分指定或活动窗格。
    Split {
        /// 目标窗格编号（缺省时按 `target_tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位待拆分的源窗格。
        target_tag: Option<String>,
        /// 拆分方向（默认左右 `Horizontal`）。
        direction: SplitDirection,
        /// 可选工作目录。
        cwd: Option<String>,
        /// 可选要运行的命令。
        cmd: Option<String>,
        /// 可选给新拆分窗格绑定的语义标签。
        tag: Option<String>,
    },
    /// 向指定或活动窗格发送输入文本，可选括号粘贴与原子化等待目标状态。
    Send {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位单个目标窗格。
        tag: Option<String>,
        /// 按语义标签批量定位多个目标窗格。
        tags: Vec<String>,
        /// 要写入 PTY 的原始文本。
        text: String,
        /// 是否按括号粘贴模式编码（规范化换行并过滤提前结束标记）。
        paste: bool,
        /// 是否在末尾追加回车（`\r`）。
        enter: bool,
        /// 发送后原子化等待的目标条件（若目标当前已 `blocked` 则拒绝发送）。
        wait: Option<WaitCondition>,
        /// 等待超时（毫秒）。
        timeout_ms: Option<u64>,
    },
    /// 事件驱动等待单个或多个窗格达到目标状态。
    Wait {
        /// 目标窗格编号（单窗格兼容字段）。
        pane: Option<u16>,
        /// 多个目标窗格编号（非空时覆盖单 `pane`）。
        panes: Vec<u16>,
        /// 按语义标签定位单个目标窗格。
        tag: Option<String>,
        /// 按语义标签定位多个目标窗格。
        tags: Vec<String>,
        /// 多窗格并发等待模式（`any` / `all`）。
        mode: WaitMode,
        /// 等待条件。
        until: WaitCondition,
        /// 等待超时（毫秒，默认 300000）。
        timeout_ms: Option<u64>,
    },
    /// 抓取指定或活动窗格的屏幕与回滚文本，或上一条 OSC 133 命令块输出。
    Capture {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
        /// 最多抓取末尾行数（1..=5000，默认 200）。
        lines: usize,
        /// 是否仅抓取最近一条 OSC 133 命令块的输出。
        last_command: bool,
        /// 是否保留 ANSI SGR 样式转义序列。
        ansi: bool,
    },
    /// 重命名指定或活动窗格所在标签页（空字符串表示恢复自动标题）。
    Rename {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
        /// 新标签名称（空串恢复默认标题）。
        name: String,
    },
    /// 切换并聚焦到指定窗格。
    Focus {
        /// 目标窗格编号（缺省时按 `tag` 定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 关闭指定或活动窗格（程序化关闭，无需弹窗确认）。
    Close {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 清空指定或活动窗格的屏幕与回滚历史。
    Clear {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 切换指定窗格（或活动窗格）的分屏最大化状态。
    Zoom {
        /// 目标窗格编号（缺省时按 `tag` 或活动窗格定位）。
        pane: Option<u16>,
        /// 按语义标签定位目标窗格。
        tag: Option<String>,
    },
    /// 给指定窗格设置或清除语义标签。
    Tag {
        /// 目标窗格编号（缺省时取活动窗格）。
        pane: Option<u16>,
        /// 语义标签名（空字符串表示清除标签）。
        tag: String,
    },
    /// 使用系统默认应用打开一张或多张本地图片。
    Preview {
        /// 可选目标窗格编号（保留协议字段兼容）。
        #[allow(dead_code)]
        pane: Option<u16>,
        /// 本地图片绝对路径列表。
        paths: Vec<String>,
        /// 可选自定义标题（保留协议字段兼容）。
        #[allow(dead_code)]
        title: Option<String>,
        /// 兼容旧参数：若为 true 则直接返回成功。
        close: bool,
    },
    /// 单实例唤醒：激活已有窗口并可选打开一批目标 URI（经本地 `$TINC_SOCKET` 转发）。
    Activate {
        /// 要打开的 `file://` 或 `ssh://` URI 列表（可为空，仅聚焦窗口）。
        uris: Vec<String>,
        /// 可选 Wayland `XDG_ACTIVATION_TOKEN`。
        activation_token: Option<String>,
    },
    /// 长连接订阅终端与 Agent 语义事件流（NDJSON 持续推送）。
    Watch {
        /// 可选：仅订阅指定窗格编号的事件。
        pane: Option<u16>,
        /// 可选：仅订阅指定语义标签窗格的事件。
        tag: Option<String>,
    },
}

/// 构造错误 JSON 响应。
pub fn json_error(message: &str) -> String {
    let mut w = JsonWriter::with_capacity(message.len() + 28);
    w.object(|w| {
        w.field_bool("ok", false);
        w.field_str("error", message);
    });
    w.into_string()
}

/// 严格检查 IPC 响应 JSON 顶层 `"ok"` 字段是否为 `true`（避免正文内容误匹配）。
pub(crate) fn json_is_ok(resp: &str) -> bool {
    let Some(winc_config::Json::Object(obj)) = winc_config::Json::parse(resp) else {
        return false;
    };
    obj.iter()
        .any(|(k, v)| k == "ok" && matches!(v, winc_config::Json::Bool(true)))
}

fn json_u64(val: &winc_config::Json) -> Option<u64> {
    val.as_number().and_then(|n| {
        (n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= u64::MAX as f64)
            .then_some(n as u64)
    })
}

fn json_u64_array(val: &winc_config::Json) -> Option<Vec<u64>> {
    val.as_array()
        .and_then(|arr| arr.iter().map(json_u64).collect())
}

fn json_str_array(val: &winc_config::Json) -> Option<Vec<String>> {
    val.as_array()
        .and_then(|arr| arr.iter().map(|v| v.as_str().map(str::to_owned)).collect())
}

/// 解析客户端发来的 JSON 对象请求（复用 `winc_config::Json`）。
pub(crate) fn parse_request(input: &str) -> Result<IpcRequest, String> {
    let root = winc_config::Json::parse(input)
        .ok_or_else(|| "invalid JSON request".to_owned())?;
    let map = root
        .as_object()
        .ok_or_else(|| "expected JSON object".to_owned())?;
    let cmd = map
        .get("op")
        .and_then(winc_config::Json::as_str)
        .ok_or_else(|| "missing field 'op'".to_owned())?;
    let parse_pane = |key: &str| {
        map.get(key)
            .and_then(json_u64)
            .and_then(|n| u16::try_from(n).ok())
    };
    let parse_str = |key: &str| {
        map.get(key)
            .and_then(winc_config::Json::as_str)
            .map(str::to_owned)
    };
    match cmd {
        "ls" => Ok(IpcRequest::List),
        "new" => {
            let env = map
                .get("env")
                .and_then(winc_config::Json::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| {
                            v.as_str()
                                .filter(|_| !k.is_empty())
                                .map(|val| (k.clone(), val.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(IpcRequest::New {
                cwd: parse_str("cwd"),
                cmd: parse_str("cmd"),
                tag: parse_str("tag"),
                env,
            })
        }
        "split" => {
            let direction = match map.get("direction").and_then(winc_config::Json::as_str) {
                Some(s) => SplitDirection::parse(s)
                    .ok_or_else(|| format!("invalid direction '{s}' (expected h|v)"))?,
                None => SplitDirection::Horizontal,
            };
            Ok(IpcRequest::Split {
                pane: parse_pane("pane"),
                target_tag: parse_str("target_tag"),
                direction,
                cwd: parse_str("cwd"),
                cmd: parse_str("cmd"),
                tag: parse_str("tag"),
            })
        }
        "send" => {
            let text = map
                .get("text")
                .and_then(winc_config::Json::as_str)
                .ok_or_else(|| "missing field 'text'".to_owned())?
                .to_owned();
            let paste = map
                .get("paste")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let enter = map
                .get("enter")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let wait = match map.get("wait").and_then(winc_config::Json::as_str) {
                Some(s) => Some(
                    WaitCondition::parse(s)
                        .ok_or_else(|| format!("invalid wait condition '{s}'"))?,
                ),
                None => None,
            };
            let timeout_ms = map.get("timeout_ms").and_then(json_u64);
            let tags = map
                .get("tags")
                .and_then(json_str_array)
                .unwrap_or_default();
            Ok(IpcRequest::Send {
                pane: parse_pane("pane"),
                tag: parse_str("tag"),
                tags,
                text,
                paste,
                enter,
                wait,
                timeout_ms,
            })
        }
        "wait" => {
            let until = match map.get("until").and_then(winc_config::Json::as_str) {
                Some(s) => WaitCondition::parse(s)
                    .ok_or_else(|| format!("invalid wait condition '{s}'"))?,
                None => WaitCondition::Done,
            };
            let mode = match map.get("mode").and_then(winc_config::Json::as_str) {
                Some(s) => WaitMode::parse(s)
                    .ok_or_else(|| format!("invalid wait mode '{s}' (expected any|all)"))?,
                None => WaitMode::Any,
            };
            let panes = map
                .get("panes")
                .and_then(json_u64_array)
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|n| u16::try_from(n).ok())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let tags = map
                .get("tags")
                .and_then(json_str_array)
                .unwrap_or_default();
            let timeout_ms = map.get("timeout_ms").and_then(json_u64);
            Ok(IpcRequest::Wait {
                pane: parse_pane("pane"),
                panes,
                tag: parse_str("tag"),
                tags,
                mode,
                until,
                timeout_ms,
            })
        }
        "capture" => {
            let lines = map
                .get("lines")
                .and_then(json_u64)
                .map(|n| (n as usize).clamp(1, 5000))
                .unwrap_or(200);
            let last_command = map
                .get("last_command")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let ansi = map
                .get("ansi")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            Ok(IpcRequest::Capture {
                pane: parse_pane("pane"),
                tag: parse_str("tag"),
                lines,
                last_command,
                ansi,
            })
        }
        "rename" => {
            let name = map
                .get("name")
                .and_then(winc_config::Json::as_str)
                .ok_or_else(|| "missing field 'name'".to_owned())?
                .to_owned();
            Ok(IpcRequest::Rename {
                pane: parse_pane("pane"),
                tag: parse_str("tag"),
                name,
            })
        }
        "focus" => {
            let pane = parse_pane("pane");
            let tag = parse_str("tag");
            if pane.is_none() && tag.is_none() {
                return Err("missing field 'pane' or 'tag'".to_owned());
            }
            Ok(IpcRequest::Focus { pane, tag })
        }
        "close" => Ok(IpcRequest::Close {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        "clear" => Ok(IpcRequest::Clear {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        "zoom" => Ok(IpcRequest::Zoom {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        "tag" => {
            let tag = map
                .get("tag")
                .and_then(winc_config::Json::as_str)
                .ok_or_else(|| "missing field 'tag'".to_owned())?
                .to_owned();
            Ok(IpcRequest::Tag {
                pane: parse_pane("pane"),
                tag,
            })
        }
        "preview" => {
            let close = map
                .get("close")
                .and_then(winc_config::Json::as_bool)
                .unwrap_or(false);
            let paths = map
                .get("paths")
                .and_then(json_str_array)
                .unwrap_or_default();
            if !close && paths.is_empty() {
                return Err("missing field 'paths'".to_owned());
            }
            Ok(IpcRequest::Preview {
                pane: parse_pane("pane"),
                paths,
                title: parse_str("title"),
                close,
            })
        }
        "activate" => Ok(IpcRequest::Activate {
            uris: map
                .get("uris")
                .and_then(json_str_array)
                .unwrap_or_default(),
            activation_token: parse_str("activation_token"),
        }),
        "watch" => Ok(IpcRequest::Watch {
            pane: parse_pane("pane"),
            tag: parse_str("tag"),
        }),
        other => Err(format!("unknown op '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn activate_request_and_open_target_uris_roundtrip() {
        let targets = vec![
            crate::app::OpenTarget::SshUrl("ssh://alice@example.com:2222".to_owned()),
            crate::app::OpenTarget::Path(PathBuf::from("/tmp/my project/测试.sh")),
        ];
        assert_eq!(
            client::encode_file_uri(Path::new("/tmp/my project/测试.sh")),
            "file:///tmp/my%20project/%E6%B5%8B%E8%AF%95.sh"
        );
        let payload = client::build_activate_request_json(&targets, Some("tok-123"));
        match parse_request(&payload).expect("valid activate request") {
            IpcRequest::Activate {
                uris,
                activation_token,
            } => {
                assert_eq!(activation_token.as_deref(), Some("tok-123"));
                let decoded: Vec<_> = uris
                    .iter()
                    .filter_map(|u| decode_open_target_uri(u))
                    .collect();
                assert_eq!(decoded, targets);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn json_string_escapes_controls_and_quotes() {
        assert_eq!(
            json_string("a\"b\\c\n\x08\x0c\x01"),
            "\"a\\\"b\\\\c\\n\\b\\f\\u0001\""
        );
    }

    #[test]
    fn json_is_ok_checks_top_level_bool_only() {
        assert!(json_is_ok(r#"{"ok":true,"pane":1}"#));
        assert!(!json_is_ok(r#"{"ok":false,"text":"\"ok\":true"}"#));
        assert!(!json_is_ok("not json"));
    }

    #[test]
    fn json_writer_handles_escaping_nesting_empty_and_options() {
        let mut w = JsonWriter::with_capacity(128);
        w.object(|w| {
            w.field_bool("ok", true);
            w.field_str("esc", "a\"b\\c\n\r\t\x08\x0c\x01");
            w.field_opt_str("present", Some("hi"));
            w.field_opt_str("absent", None);
            w.field_opt_display("num_some", Some(42u16));
            w.field_opt_display("num_none", None::<u16>);
            w.field_opt_display_or_null("exit", None::<i32>);
            w.field_opt_display_or_null("dur", Some(120u64));
            w.field_array("empty_arr", |_| {});
            w.field_object("empty_obj", |_| {});
            w.field_array("nested", |w| {
                w.val_str("x");
                w.val_display(7);
                w.object(|w| {
                    w.field_str("k", "v");
                });
            });
        });
        let s = w.into_string();
        assert_eq!(
            s,
            r#"{"ok":true,"esc":"a\"b\\c\n\r\t\b\f\u0001","present":"hi","num_some":42,"exit":null,"dur":120,"empty_arr":[],"empty_obj":{},"nested":["x",7,{"k":"v"}]}"#
        );
        assert!(winc_config::Json::parse(&s).is_some());
    }

    #[test]
    fn parse_request_validates_fields_and_numbers() {
        let req = parse_request(
            r#"{"op":"wait","panes":[1,2],"tags":["build"],"mode":"all","until":"idle","timeout_ms":5000}"#,
        )
        .unwrap();
        assert!(matches!(
            req,
            IpcRequest::Wait {
                mode: WaitMode::All,
                until: WaitCondition::Idle,
                timeout_ms: Some(5000),
                ..
            }
        ));

        let cap = parse_request(r#"{"op":"capture","lines":-5}"#).unwrap();
        assert!(matches!(cap, IpcRequest::Capture { lines: 200, .. }));

        assert!(parse_request(r#"{"op":"unknown"}"#).is_err());
        assert!(parse_request(r#"{"op":"send"}"#).is_err());
        assert!(parse_request(r#"{"op":"focus"}"#).is_err());

        let send_default = parse_request(r#"{"op":"send","text":"hi"}"#).unwrap();
        assert!(matches!(send_default, IpcRequest::Send { paste: false, enter: false, .. }));
        let send_paste =
            parse_request(r#"{"op":"send","text":"a\nb","paste":true,"enter":true}"#).unwrap();
        assert!(matches!(send_paste, IpcRequest::Send { paste: true, enter: true, .. }));
        assert!(matches!(
            parse_request(r#"{"op":"clear","tag":"build"}"#).unwrap(),
            IpcRequest::Clear { pane: None, tag: Some(_) }
        ));
        assert!(matches!(
            parse_request(r#"{"op":"zoom","pane":3}"#).unwrap(),
            IpcRequest::Zoom { pane: Some(3), tag: None }
        ));
        let new_req = parse_request(r#"{"op":"new","env":{"FOO":"bar","BAZ":"1"}}"#).unwrap();
        assert!(matches!(new_req, IpcRequest::New { env, .. } if env.len() == 2));
        let ren_req = parse_request(r#"{"op":"rename","tag":"dev","name":"backend"}"#).unwrap();
        assert!(matches!(ren_req, IpcRequest::Rename { name, .. } if name == "backend"));
        assert!(parse_request(r#"{"op":"rename","pane":1}"#).is_err());
        let cap_ansi = parse_request(r#"{"op":"capture","ansi":true}"#).unwrap();
        assert!(matches!(cap_ansi, IpcRequest::Capture { ansi: true, .. }));
        let send_tags = parse_request(r#"{"op":"send","tags":["a","b"],"text":"pwd"}"#).unwrap();
        assert!(matches!(send_tags, IpcRequest::Send { tags, .. } if tags == ["a", "b"]));
        let watch_req = parse_request(r#"{"op":"watch","pane":7,"tag":"worker"}"#).unwrap();
        assert!(matches!(
            watch_req,
            IpcRequest::Watch {
                pane: Some(7),
                tag: Some(ref t)
            } if t == "worker"
        ));
    }
}
