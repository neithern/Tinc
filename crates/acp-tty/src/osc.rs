//! `acp-tty` 的 OSC 7501 / OSC 7 / Base64 编码与终端列宽辅助。

#![allow(unsafe_code)]

use std::path::Path;

pub(super) fn sanitize_title(text: &str) -> String {
    sanitize_inline(text)
}

/// 清除任意终端控制字符（C0/C1/DEL），用于单行展示文本。
pub(super) fn sanitize_inline(text: &str) -> String {
    text.chars().filter(|&ch| !ch.is_control()).collect()
}

/// 清除不可信多行文本中的终端控制字符，仅保留换行与制表符，防止注入 ANSI/OSC 序列。
pub(super) fn sanitize_multiline(text: &str) -> String {
    text.chars()
        .filter(|&ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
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
    app: &str,
    state: &str,
    kind: Option<&str>,
    title: Option<&str>,
    msg: Option<&str>,
) -> String {
    let app_token = if app.trim().is_empty() { "acp" } else { app.trim() };
    let mut seq = format!("\x1b]7501;state={state}:app={app_token}");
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

/// 查询当前标准输出 TTY 列宽（失败或非 Unix 时回退 72）。
pub(super) fn terminal_cols() -> usize {
    #[cfg(unix)]
    {
        // SAFETY: `winsize` 为 C POD 结构体，零初始化后交由 `TIOCGWINSZ` 写入。
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        // SAFETY: `STDOUT_FILENO` 与 `&raw mut ws` 均为有效参数。
        if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &raw mut ws) } == 0
            && ws.ws_col >= 20
        {
            return usize::from(ws.ws_col);
        }
    }
    72
}

/// 生成铺满当前终端可用列宽的极简细分隔线。
pub(super) fn hairline_rule(cols: usize, ansi: bool) -> String {
    let width = cols.max(1);
    let rule = "─".repeat(width);
    if ansi {
        format!("\x1b[2m{rule}\x1b[0m")
    } else {
        rule
    }
}

/// 计算单行文本的终端视觉列宽（复用 `winc_pty::width::cells`）。
pub(super) fn display_width(text: &str) -> usize {
    winc_pty::width::cells(text).map(|(_, w)| w).sum()
}

/// 按终端视觉列宽（复用 `winc_pty::width::cells`）截断单行文本，防止窄窗格折行导致光标错位。
pub(super) fn truncate_display_width(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let total_cols = display_width(text);
    if total_cols <= max_cols {
        return text.to_owned();
    }
    let budget = max_cols.saturating_sub(1);
    let mut used = 0usize;
    let mut out = String::new();
    for (ch, w) in winc_pty::width::cells(text) {
        if used + w > budget {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.push('…');
    out
}

pub(super) fn preview_text(text: &str, limit: usize) -> String {
    let flat: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    if flat.chars().count() <= limit {
        return flat;
    }
    let keep = limit.saturating_sub(3);
    let mut out: String = flat.chars().take(keep).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_title_and_preview_text_strip_controls_and_truncate() {
        assert_eq!(sanitize_title("dsh\x07 (Tinc)\x7f\n"), "dsh (Tinc)");
        assert_eq!(
            sanitize_title("dsh\x1b]0;evil\x07\u{009b}2J\u{009d}"),
            "dsh]0;evil2J"
        );
        assert_eq!(sanitize_inline("a\x1b[31mb\u{009b}c"), "a[31mbc");
        assert_eq!(
            sanitize_multiline("a\x1b[31mb\nc\td\u{009b}e\r\x07"),
            "a[31mb\nc\tde"
        );
        assert_eq!(preview_text("  hello\n\tworld  ", 20), "hello world");
        let preview = preview_text("hi\x1b]0;evil\x07 there", 80);
        assert!(!preview.chars().any(char::is_control));
        assert_eq!(preview_text("abcdefghij", 7), "abcd...");
    }

    #[test]
    fn osc7501_base64_and_osc7_cwd_format_cleanly() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");

        let seq = format_osc7501("dsh", "blocked", Some("permission"), Some("Run\x07 bash"), Some("ls"));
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

    #[test]
    fn truncate_display_width_respects_cjk_cell_width_and_never_exceeds_budget() {
        assert_eq!(truncate_display_width("hello", 10), "hello");
        assert_eq!(truncate_display_width("abcdef", 4), "abc…");
        let cjk = truncate_display_width("输入指令，或键入 / 打开命令面板", 10);
        let cols: usize = winc_pty::width::cells(&cjk).map(|(_, w)| w).sum();
        assert!(cols <= 10);
        assert!(cjk.ends_with('…'));
        assert_eq!(hairline_rule(20, false).chars().count(), 20);
        assert_eq!(hairline_rule(160, false).chars().count(), 160);
    }
}
