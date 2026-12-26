//! 本地 Unix Socket IPC 客户端：连接发现、单次请求、流式订阅与单实例唤醒转发。

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read as _, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use super::MAX_IPC_LINE_BYTES;
use super::{JsonWriter, json_is_ok};

/// 客户端向运行中的 Tinc GUI 发送一条 JSON 请求并读取单行 JSON 响应（默认 5 秒超时）。
///
/// # Errors
///
/// 当未找到活跃 Tinc 实例、Socket 连接/收发失败或响应超出长度限制时返回错误描述。
#[cfg(unix)]
pub fn send_request(payload: &str) -> Result<String, String> {
    send_request_with_timeout(payload, Duration::from_secs(5))
}

/// 客户端向运行中的 Tinc GUI 发送一条 JSON 请求并指定读取超时。
///
/// # Errors
///
/// 当未找到活跃 Tinc 实例、Socket 连接/收发超时或响应超出长度限制时返回错误描述。
#[cfg(unix)]
pub fn send_request_with_timeout(payload: &str, read_timeout: Duration) -> Result<String, String> {
    let mut stream = connect_client_socket()?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| crate::i18n::tr_fmt!("发送请求失败：{e}", "Failed to send request: {e}"))?;
    let mut line = String::new();
    let mut reader = BufReader::new((&stream).take((MAX_IPC_LINE_BYTES + 1) as u64));
    reader
        .read_line(&mut line)
        .map_err(|e| crate::i18n::tr_fmt!("读取响应失败：{e}", "Failed to read response: {e}"))?;
    if line.len() > MAX_IPC_LINE_BYTES {
        return Err(crate::i18n::tr(
            "IPC 响应超出最大长度限制",
            "IPC response exceeded maximum line length",
        )
        .to_owned());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// 客户端向运行中的 Tinc GUI 发送订阅请求并持续流式读取 NDJSON 事件行，
/// 直到服务端断开或 `on_line` 返回 `false`。
///
/// # Errors
///
/// 当未找到活跃 Tinc 实例或 Socket 连接/发送失败时返回错误描述。
#[cfg(unix)]
pub fn stream_request(payload: &str, mut on_line: impl FnMut(&str) -> bool) -> Result<(), String> {
    let mut stream = connect_client_socket()?;
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| crate::i18n::tr_fmt!("发送请求失败：{e}", "Failed to send request: {e}"))?;
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take((MAX_IPC_LINE_BYTES + 1) as u64)
            .read_line(&mut line)
            .map_err(|e| {
                crate::i18n::tr_fmt!("读取事件流失败：{e}", "Failed to read event stream: {e}")
            })?;
        if n == 0 {
            break;
        }
        if line.len() > MAX_IPC_LINE_BYTES {
            return Err(crate::i18n::tr(
                "IPC 响应超出最大长度限制",
                "IPC response exceeded maximum line length",
            )
            .to_owned());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if !trimmed.is_empty() && !on_line(trimmed) {
            break;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn send_request(_payload: &str) -> Result<String, String> {
    Err(crate::i18n::tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(not(unix))]
pub fn send_request_with_timeout(_payload: &str, _read_timeout: Duration) -> Result<String, String> {
    Err(crate::i18n::tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(not(unix))]
pub fn stream_request(
    _payload: &str,
    _on_line: impl FnMut(&str) -> bool,
) -> Result<(), String> {
    Err(crate::i18n::tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(unix)]
fn connect_client_socket() -> Result<UnixStream, String> {
    let mut last_err: Option<(PathBuf, std::io::Error)> = None;
    if let Some(env) = std::env::var_os("TINC_SOCKET") {
        let p = PathBuf::from(env);
        if p.exists() {
            match UnixStream::connect(&p) {
                Ok(stream) => return Ok(stream),
                Err(err) => last_err = Some((p, err)),
            }
        }
    }
    let ptr = super::server::pointer_path();
    if let Ok(saved) = std::fs::read_to_string(&ptr) {
        let p = PathBuf::from(saved.trim());
        if p.exists() {
            match UnixStream::connect(&p) {
                Ok(stream) => return Ok(stream),
                Err(err) => last_err = Some((p, err)),
            }
        }
    }
    if let Some((sock, err)) = last_err {
        return Err(crate::i18n::tr_fmt!(
            "无法连接到 Tinc 实例（{}）：{err}",
            "Failed to connect to Tinc instance ({}): {err}";
            sock.display()
        ));
    }
    Err(crate::i18n::tr(
        "未找到正在运行的 Tinc 实例（请先启动 Tinc，或在 Tinc 终端内运行）",
        "No running Tinc instance found (launch Tinc first, or run inside a Tinc terminal)",
    )
    .to_owned())
}

/// 将 `OpenTarget` 编码为 URI 字符串（`SshUrl` 原样保留，本地路径转为百分号编码的 `file://` URI）。
pub(crate) fn encode_open_target_uri(target: &crate::app::OpenTarget) -> String {
    match target {
        crate::app::OpenTarget::SshUrl(url) => url.clone(),
        crate::app::OpenTarget::Path(path) => encode_file_uri(path),
    }
}

/// 将本地绝对路径编码为 `file://` URI（复用 `app::links::percent_encode_url_path`）。
pub(crate) fn encode_file_uri(path: &Path) -> String {
    format!("file://{}", crate::app::links::percent_encode_url_path(path))
}

/// 将单实例唤醒收到的 URI 字符串解码为 `OpenTarget`。
pub(crate) fn decode_open_target_uri(raw: &str) -> Option<crate::app::OpenTarget> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ssh://"))
    {
        return Some(crate::app::OpenTarget::SshUrl(raw.to_owned()));
    }
    #[cfg(unix)]
    if let Some(path) = crate::paths::decode_file_uri(raw) {
        return Some(crate::app::OpenTarget::Path(path));
    }
    let path = PathBuf::from(raw);
    path.exists().then_some(crate::app::OpenTarget::Path(path))
}

/// 构造 `activate` 单实例唤醒 IPC JSON 请求负载。
pub(crate) fn build_activate_request_json(
    targets: &[crate::app::OpenTarget],
    activation_token: Option<&str>,
) -> String {
    let mut w = JsonWriter::with_capacity(96);
    w.object(|w| {
        w.field_str("op", "activate");
        w.field_array("uris", |w| {
            for target in targets {
                w.val_str(&encode_open_target_uri(target));
            }
        });
        if let Some(tok) = activation_token.filter(|s| !s.is_empty()) {
            w.field_str("activation_token", tok);
        }
    });
    w.into_string()
}

/// 尝试通过本地 Unix Socket 唤醒已运行的 Tinc 实例并转发打开目标与 `XDG_ACTIVATION_TOKEN`。
#[allow(dead_code)]
pub(crate) fn try_forward_activate(
    targets: &[crate::app::OpenTarget],
    activation_token: Option<&str>,
) -> bool {
    let payload = build_activate_request_json(targets, activation_token);
    send_request_with_timeout(&payload, Duration::from_millis(800))
        .is_ok_and(|resp| json_is_ok(&resp))
}
