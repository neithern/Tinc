//! 本地 Unix Socket IPC 客户端：连接发现、单次请求与流式订阅。

#[cfg(unix)]
use std::io::{BufRead, BufReader, Read as _, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::time::Duration;

use tinc_support::i18n::{tr, tr_fmt};

#[cfg(unix)]
use super::{MAX_IPC_LINE_BYTES, pointer_path};

/// 客户端向运行中的 Tinc GUI 发送一条 JSON 请求并读取单行 JSON 响应（默认 5 秒超时）。
#[cfg(unix)]
pub fn send_request(payload: &str) -> Result<String, String> {
    send_request_with_timeout(payload, Duration::from_secs(5))
}

/// 客户端向运行中的 Tinc GUI 发送一条 JSON 请求并指定读取超时。
#[cfg(unix)]
pub fn send_request_with_timeout(payload: &str, read_timeout: Duration) -> Result<String, String> {
    send_request_to(None, payload, read_timeout)
}

/// 向指定（或自动发现的）Tinc GUI Socket 发送单条 JSON 请求并读取单行响应。
#[cfg(unix)]
pub fn send_request_to(
    socket: Option<&Path>,
    payload: &str,
    read_timeout: Duration,
) -> Result<String, String> {
    let mut stream = connect_client_socket(socket)?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| tr_fmt!("发送请求失败：{e}", "Failed to send request: {e}"))?;
    let mut line = String::new();
    let mut reader = BufReader::new((&stream).take((MAX_IPC_LINE_BYTES + 1) as u64));
    reader
        .read_line(&mut line)
        .map_err(|e| tr_fmt!("读取响应失败：{e}", "Failed to read response: {e}"))?;
    if line.len() > MAX_IPC_LINE_BYTES {
        return Err(tr(
            "IPC 响应超出最大长度限制",
            "IPC response exceeded maximum line length",
        )
        .to_owned());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// 客户端向运行中的 Tinc GUI 发送订阅请求并持续流式读取 NDJSON 事件行，直到断开或回调返回 `false`。
#[cfg(unix)]
pub fn stream_request(payload: &str, on_line: impl FnMut(&str) -> bool) -> Result<(), String> {
    stream_request_to(None, payload, on_line)
}

/// 向指定（或自动发现的）Tinc GUI Socket 发送订阅请求并持续流式读取 NDJSON 事件行。
#[cfg(unix)]
pub fn stream_request_to(
    socket: Option<&Path>,
    payload: &str,
    mut on_line: impl FnMut(&str) -> bool,
) -> Result<(), String> {
    let mut stream = connect_client_socket(socket)?;
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| tr_fmt!("发送请求失败：{e}", "Failed to send request: {e}"))?;
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take((MAX_IPC_LINE_BYTES + 1) as u64)
            .read_line(&mut line)
            .map_err(|e| tr_fmt!("读取事件流失败：{e}", "Failed to read event stream: {e}"))?;
        if n == 0 {
            break;
        }
        if line.len() > MAX_IPC_LINE_BYTES {
            return Err(tr(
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
    Err(tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(not(unix))]
pub fn send_request_with_timeout(_payload: &str, _read_timeout: Duration) -> Result<String, String> {
    Err(tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(not(unix))]
pub fn send_request_to(
    _socket: Option<&std::path::Path>,
    _payload: &str,
    _read_timeout: Duration,
) -> Result<String, String> {
    Err(tr(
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
    Err(tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(not(unix))]
pub fn stream_request_to(
    _socket: Option<&std::path::Path>,
    _payload: &str,
    _on_line: impl FnMut(&str) -> bool,
) -> Result<(), String> {
    Err(tr(
        "当前平台暂不支持本地 IPC 控制",
        "Local IPC control is not supported on this platform",
    )
    .to_owned())
}

#[cfg(unix)]
fn connect_client_socket(explicit: Option<&Path>) -> Result<UnixStream, String> {
    let mut last_err: Option<(PathBuf, std::io::Error)> = None;
    if let Some(p) = explicit {
        return UnixStream::connect(p).map_err(|err| {
            tr_fmt!(
                "无法连接到指定的 Tinc Socket（{}）：{err}",
                "Failed to connect to specified Tinc socket ({}): {err}";
                p.display()
            )
        });
    }
    if let Some(env) = std::env::var_os("TINC_SOCKET") {
        let p = PathBuf::from(env);
        if p.exists() {
            match UnixStream::connect(&p) {
                Ok(stream) => return Ok(stream),
                Err(err) => last_err = Some((p, err)),
            }
        }
    }
    let ptr = pointer_path();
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
        return Err(tr_fmt!(
            "无法连接到 Tinc 实例（{}）：{err}",
            "Failed to connect to Tinc instance ({}): {err}";
            sock.display()
        ));
    }
    Err(tr(
        "未找到运行中的 Tinc 实例，请先启动 Tinc",
        "No running Tinc instance found; launch Tinc first",
    )
    .to_owned())
}
