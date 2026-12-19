//! `tinc dsh-tty` 的 OSC 7501 / OSC 7 / Base64 编码与紧凑文本/JSON 格式化辅助。

use std::path::Path;

use winc_config::Json;

use crate::ipc::JsonWriter;

pub(super) fn sanitize_title(text: &str) -> String {
    text.chars().filter(|&ch| ch >= ' ' && ch != '\x7f').collect()
}

pub(super) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn encode_osc7501_text(text: &str, max_decoded_bytes: usize) -> Option<String> {
    let clean = sanitize_title(text);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut end = trimmed.len().min(max_decoded_bytes);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    Some(base64_encode(&trimmed.as_bytes()[..end]))
}

pub(super) fn format_osc7501(
    state: &str,
    kind: Option<&str>,
    title: Option<&str>,
    msg: Option<&str>,
) -> String {
    let mut seq = format!("\x1b]7501;state={state}:app=dsh");
    if let Some(k) = kind {
        seq.push_str(":kind=");
        seq.push_str(k);
    }
    if let Some(t) = title.and_then(|s| encode_osc7501_text(s, 192)) {
        seq.push_str(":title=");
        seq.push_str(&t);
    }
    if let Some(m) = msg.and_then(|s| encode_osc7501_text(s, 512)) {
        seq.push_str(":msg=");
        seq.push_str(&m);
    }
    seq.push('\x07');
    seq
}

pub(super) fn format_osc7_cwd(path: &Path) -> String {
    use std::fmt::Write as _;
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("\x1b]7;file://localhost");
    if !raw.starts_with('/') {
        encoded.push('/');
    }
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(b as char);
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    encoded.push('\x07');
    encoded
}

pub(super) fn preview_text(text: &str, limit: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let keep = limit.saturating_sub(3);
    let mut out: String = flat.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// 将任意 `Json` 值序列化为紧凑单行 JSON（供 `tool_call.rawInput` 预览与 JSON-RPC 响应复用）。
pub(super) fn format_json_compact(val: &Json) -> String {
    match val {
        Json::Null => "null".to_owned(),
        Json::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Json::Number(n) => {
            if n.fract() == 0.0 && *n >= i64::MIN as f64 && *n <= i64::MAX as f64 {
                (*n as i64).to_string()
            } else {
                n.to_string()
            }
        }
        Json::String(s) => crate::ipc::json_string(s),
        Json::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&format_json_compact(item));
            }
            out.push(']');
            out
        }
        Json::Object(map) => {
            let mut w = JsonWriter::with_capacity(128);
            w.object(|w| {
                for (k, v) in map {
                    w.field_raw(k, &format_json_compact(v));
                }
            });
            w.into_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_title_and_preview_text_strip_controls_and_truncate() {
        assert_eq!(sanitize_title("dsh\x07 (Tinc)\x7f\n"), "dsh (Tinc)");
        assert_eq!(preview_text("  hello\n\tworld  ", 20), "hello world");
        assert_eq!(preview_text("abcdefghij", 7), "abcd...");
    }

    #[test]
    fn osc7501_base64_and_osc7_cwd_format_cleanly() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");

        let seq = format_osc7501("blocked", Some("permission"), Some("Run\x07 bash"), Some("ls"));
        assert_eq!(
            seq,
            "\x1b]7501;state=blocked:app=dsh:kind=permission:title=UnVuIGJhc2g=:msg=bHM=\x07"
        );

        let cwd = format_osc7_cwd(Path::new("/Users/a/my project/中文"));
        assert_eq!(
            cwd,
            "\x1b]7;file://localhost/Users/a/my%20project/%E4%B8%AD%E6%96%87\x07"
        );
    }
}
