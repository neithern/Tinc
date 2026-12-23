//! `acp-tty` 工具调用参数（`rawInput`）的语义结构化格式化与纯文本摘要辅助。

use std::collections::BTreeMap;

use winc_json::Json;

use super::osc::{preview_text, sanitize_inline};

const FMT_MAX_STR_CHARS: usize = 180;
const FMT_MAX_ITEMS: usize = 10;
const FMT_MAX_LINES: usize = 14;
const FMT_MAX_CMD_LINES: usize = 6;

/// 剥离外层 JSON 字符串包装（若字符串本身是 `{...}` / `[...]` 则解析返回）。
fn unwrap_json_input<'a>(raw: &'a Json, parsed_slot: &'a mut Option<Json>) -> &'a Json {
    if let Json::String(s) = raw {
        let trimmed = s.trim();
        if (trimmed.starts_with('{') || trimmed.starts_with('['))
            && let Some(v) = Json::parse(trimmed)
            && matches!(v, Json::Object(_) | Json::Array(_))
        {
            *parsed_slot = Some(v);
            return parsed_slot.as_ref().unwrap_or(raw);
        }
    }
    raw
}

/// 从 `tool_call.rawInput` 提取适合 `OSC 7501` 状态栏的纯文本单行摘要（优先提取常见命令/路径字段）。
pub(super) fn summarize_tool_input_plain(raw: &Json, limit: usize) -> String {
    let mut parsed = None;
    let val = unwrap_json_input(raw, &mut parsed);
    match val {
        Json::Null => String::new(),
        Json::String(s) => preview_text(s, limit),
        Json::Object(map) => {
            for key in [
                "command",
                "cmd",
                "script",
                "file_path",
                "path",
                "query",
                "url",
                "pattern",
                "title",
            ] {
                if let Some(Json::String(s)) = map.get(key)
                    && !s.trim().is_empty()
                {
                    return preview_text(s, limit);
                }
            }
            preview_text(&val.compact(), limit)
        }
        other => preview_text(&other.compact(), limit),
    }
}

fn json_as_i64(val: &Json) -> Option<i64> {
    match val {
        Json::Number(n) if n.fract() == 0.0 && *n >= i64::MIN as f64 && *n <= i64::MAX as f64 => {
            Some(*n as i64)
        }
        _ => None,
    }
}

fn push_ansi(out: &mut String, ansi: bool, code: &str, text: &str) {
    if ansi {
        out.push_str(code);
        out.push_str(text);
        out.push_str("\x1b[0m");
    } else {
        out.push_str(text);
    }
}

fn sanitize_single_line(text: &str, limit: usize) -> String {
    let clean: String = text
        .chars()
        .map(|ch| match ch {
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let trimmed = clean.trim();
    let count = trimmed.chars().count();
    if count <= limit {
        return trimmed.to_owned();
    }
    let head: String = trimmed.chars().take(limit).collect();
    format!("{head}... (+{} chars)", count - limit)
}

fn format_scalar_value(val: &Json, ansi: bool) -> String {
    let mut out = String::new();
    match val {
        Json::Null => push_ansi(&mut out, ansi, "\x1b[35m", "null"),
        Json::Bool(b) => push_ansi(&mut out, ansi, "\x1b[35m", if *b { "true" } else { "false" }),
        Json::Number(_) => push_ansi(&mut out, ansi, "\x1b[33m", &val.compact()),
        Json::String(s) => {
            let clean = sanitize_single_line(s, FMT_MAX_STR_CHARS);
            out.push_str(&clean);
        }
        Json::Array(_) | Json::Object(_) => {
            let compact = preview_text(&val.compact(), FMT_MAX_STR_CHARS);
            push_ansi(&mut out, ansi, "\x1b[2m", &compact);
        }
    }
    out
}

fn push_kv_rows<'a>(entries: &[(&'a str, &'a Json)], ansi: bool, lines: &mut Vec<String>) {
    if entries.is_empty() {
        return;
    }
    let shown = entries.len().min(FMT_MAX_ITEMS);
    let max_key_len = entries
        .iter()
        .take(shown)
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(4, 18);

    for (k, v) in entries.iter().take(shown) {
        let mut row = String::new();
        let clean_key = sanitize_inline(k);
        let padded_key = format!("{clean_key:<max_key_len$}");
        push_ansi(&mut row, ansi, "\x1b[2m", &padded_key);
        row.push_str("  ");
        row.push_str(&format_scalar_value(v, ansi));
        lines.push(row);
    }
    if entries.len() > shown {
        push_omitted_note(lines, ansi, entries.len() - shown, "more");
    }
}

fn push_omitted_note(lines: &mut Vec<String>, ansi: bool, count: usize, label: &str) {
    let mut more = String::new();
    let note = format!("... (+{count} {label})");
    push_ansi(&mut more, ansi, "\x1b[2m", &note);
    lines.push(more);
}

fn push_remaining_kv(
    map: &BTreeMap<String, Json>,
    consumed: &[&str],
    ansi: bool,
    lines: &mut Vec<String>,
) {
    let rest: Vec<(&str, &Json)> = map
        .iter()
        .filter(|(k, v)| !consumed.contains(&k.as_str()) && !matches!(v, Json::Null))
        .map(|(k, v)| (k.as_str(), v))
        .collect();
    push_kv_rows(&rest, ansi, lines);
}

fn format_command_object(
    map: &BTreeMap<String, Json>,
    cmd_key: &str,
    cmd_str: &str,
    ansi: bool,
) -> (String, Vec<String>) {
    let mut meta_parts = Vec::new();
    let mut consumed = vec![cmd_key];

    for cwd_key in ["cwd", "workdir", "directory"] {
        if let Some(Json::String(dir)) = map.get(cwd_key)
            && !dir.trim().is_empty()
        {
            let clean_dir = sanitize_inline(dir.trim());
            meta_parts.push(crate::registry::shorten_home(&clean_dir));
            consumed.push(cwd_key);
            break;
        }
    }
    if let Some(secs) = map
        .get("timeout_sec")
        .or_else(|| map.get("timeout"))
        .and_then(json_as_i64)
    {
        meta_parts.push(format!("{secs}s"));
        consumed.push("timeout_sec");
        consumed.push("timeout");
    } else if let Some(ms) = map.get("timeout_ms").and_then(json_as_i64) {
        meta_parts.push(format!("{ms}ms"));
        consumed.push("timeout_ms");
    }
    for flag_key in ["offline", "background", "sudo"] {
        if map.get(flag_key) == Some(&Json::Bool(true)) {
            meta_parts.push(flag_key.to_owned());
            consumed.push(flag_key);
        }
    }

    let mut header_suffix = String::new();
    if !meta_parts.is_empty() {
        header_suffix.push(' ');
        push_ansi(&mut header_suffix, ansi, "\x1b[2m", &meta_parts.join(" · "));
    }

    let mut lines = Vec::new();
    let cmd_lines: Vec<&str> = cmd_str.trim().lines().collect();
    let shown_cmd = cmd_lines.len().min(FMT_MAX_CMD_LINES);
    for (idx, raw_line) in cmd_lines.iter().take(shown_cmd).enumerate() {
        let mut row = String::new();
        if idx == 0 {
            push_ansi(&mut row, ansi, "\x1b[36m", "$");
            row.push(' ');
        } else {
            row.push_str("  ");
        }
        let clean = sanitize_single_line(raw_line, FMT_MAX_STR_CHARS);
        push_ansi(&mut row, ansi, "\x1b[32m", &clean);
        lines.push(row);
    }
    if cmd_lines.len() > shown_cmd {
        push_omitted_note(&mut lines, ansi, cmd_lines.len() - shown_cmd, "more lines");
    }
    push_remaining_kv(map, &consumed, ansi, &mut lines);

    (header_suffix, lines)
}

fn format_file_object(
    map: &BTreeMap<String, Json>,
    path_key: &str,
    path_str: &str,
    ansi: bool,
) -> (String, Vec<String>) {
    let mut consumed = vec![path_key];
    let clean_path = sanitize_inline(path_str.trim());
    let short_path = crate::registry::shorten_home(&clean_path);
    let mut header_suffix = format!(" {short_path}");

    let start_line = map
        .get("start_line")
        .or_else(|| map.get("line"))
        .or_else(|| map.get("offset"))
        .and_then(json_as_i64);
    let end_line = map.get("end_line").and_then(json_as_i64);
    let limit_lines = map.get("limit").and_then(json_as_i64);

    if let Some(s) = start_line {
        consumed.extend(["start_line", "end_line", "line", "limit", "offset"]);
        let range = if let Some(e) = end_line {
            format!(" L{s}–{e}")
        } else if let Some(lim) = limit_lines.filter(|&n| n > 0) {
            format!(" L{s}–{}", s.saturating_add(lim).saturating_sub(1))
        } else {
            format!(" L{s}")
        };
        push_ansi(&mut header_suffix, ansi, "\x1b[2m", &range);
    }

    let mut lines = Vec::new();
    for (old_k, new_k) in [("old_text", "new_text"), ("old_string", "new_string")] {
        if let (Some(Json::String(old_s)), Some(Json::String(new_s))) =
            (map.get(old_k), map.get(new_k))
        {
            consumed.push(old_k);
            consumed.push(new_k);
            let old_snip = sanitize_single_line(old_s, 140);
            let new_snip = sanitize_single_line(new_s, 140);
            let mut del = String::new();
            push_ansi(&mut del, ansi, "\x1b[31m", &format!("- {old_snip}"));
            lines.push(del);
            let mut add = String::new();
            push_ansi(&mut add, ansi, "\x1b[32m", &format!("+ {new_snip}"));
            lines.push(add);
        }
    }

    push_remaining_kv(map, &consumed, ansi, &mut lines);

    (header_suffix, lines)
}

/// 将 `tool_call.rawInput` 按语义格式化为极简结构化终端展示（去除原始 JSON `{}` 与引号噪音）：
/// - 命令类对象（`command`/`cmd`/`script`）：头部附带目录/超时标签，正文渲染为 `│ $ cmd`；
/// - 文件类对象（`file_path`/`path`）：头部渲染为 `path L1–160`，含替换文本时附带 `-`/`+` 差异预览；
/// - 通用 JSON 对象/数组：正文渲染为对齐的 `key  value` 键值表，自动截断超长文本与行数。
pub(super) fn format_tool_input_block(raw: &Json, ansi: bool) -> String {
    let mut parsed = None;
    let val = unwrap_json_input(raw, &mut parsed);

    let (header_suffix, lines) = match val {
        Json::Null => return String::new(),
        Json::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return String::new();
            }
            let mut out = String::from(" ");
            push_ansi(&mut out, ansi, "\x1b[32m", &sanitize_single_line(trimmed, 160));
            return out;
        }
        Json::Object(map) if map.is_empty() => return String::new(),
        Json::Array(items) if items.is_empty() => return String::new(),
        Json::Object(map) => {
            if let Some((cmd_key, cmd_str)) = ["command", "cmd", "script"]
                .into_iter()
                .find_map(|k| match map.get(k) {
                    Some(Json::String(s)) if !s.trim().is_empty() => Some((k, s.as_str())),
                    _ => None,
                })
            {
                format_command_object(map, cmd_key, cmd_str, ansi)
            } else if let Some((path_key, path_str)) = ["file_path", "path"]
                .into_iter()
                .find_map(|k| match map.get(k) {
                    Some(Json::String(s)) if !s.trim().is_empty() => Some((k, s.as_str())),
                    _ => None,
                })
            {
                format_file_object(map, path_key, path_str, ansi)
            } else {
                let mut rows = Vec::new();
                push_remaining_kv(map, &[], ansi, &mut rows);
                (String::new(), rows)
            }
        }
        Json::Array(items) => {
            let mut rows = Vec::new();
            let shown = items.len().min(FMT_MAX_ITEMS);
            for item in items.iter().take(shown) {
                rows.push(format_scalar_value(item, ansi));
            }
            if items.len() > shown {
                push_omitted_note(&mut rows, ansi, items.len() - shown, "more");
            }
            (String::new(), rows)
        }
        other => (format!(" {}", format_scalar_value(other, ansi)), Vec::new()),
    };

    let mut out = header_suffix;
    if !lines.is_empty() {
        let gutter = if ansi { "\n  \x1b[2m│\x1b[0m " } else { "\n  │ " };
        if lines.len() <= FMT_MAX_LINES {
            for line in &lines {
                out.push_str(gutter);
                out.push_str(line);
            }
        } else {
            for line in &lines[..FMT_MAX_LINES - 1] {
                out.push_str(gutter);
                out.push_str(line);
            }
            let omitted = lines.len() - (FMT_MAX_LINES - 1);
            out.push_str(gutter);
            let note = format!("... (+{omitted} more lines)");
            push_ansi(&mut out, ansi, "\x1b[2m", &note);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_input_block_formats_command_file_diff_and_kv_semantically() {
        assert_eq!(format_tool_input_block(&Json::Null, false), "");
        assert_eq!(
            format_tool_input_block(&Json::parse("{}").unwrap(), false),
            ""
        );

        let cmd = Json::parse(r#"{"command":"cargo test","cwd":"/tmp","timeout_sec":30}"#).unwrap();
        assert_eq!(summarize_tool_input_plain(&cmd, 80), "cargo test");
        let cmd_out = format_tool_input_block(&cmd, false);
        assert!(cmd_out.starts_with(" /tmp · 30s\n  │ $ cargo test"));
        assert!(!cmd_out.contains('{'));

        let file = Json::parse(r#"{"path":"src/main.rs","line":1,"limit":100}"#).unwrap();
        assert_eq!(format_tool_input_block(&file, false), " src/main.rs L1–100");

        let edit = Json::parse(r#"{"path":"a.rs","old_text":"foo","new_text":"bar"}"#).unwrap();
        let edit_out = format_tool_input_block(&edit, false);
        assert!(edit_out.contains(" a.rs\n  │ - foo\n  │ + bar"));

        let kv = Json::String(r#"{"query":"dsh_tty","max_matches":50,"ignore_case":true}"#.to_owned());
        let kv_out = format_tool_input_block(&kv, false);
        assert!(kv_out.contains("  │ query        dsh_tty"));
        assert!(kv_out.contains("  │ max_matches  50"));
        assert!(kv_out.contains("  │ ignore_case  true"));
        assert!(!kv_out.contains('"'));
    }

    #[test]
    fn tool_input_block_strips_terminal_controls_from_agent_fields() {
        let raw = Json::parse(
            r#"{"command":"echo hi","cwd":"/tmp/\u001b]0;evil\u0007","\u001b[31mkey":"v\u009b2J"}"#,
        )
        .unwrap();
        let out = format_tool_input_block(&raw, false);
        assert!(
            !out.chars().any(|ch| ch.is_control() && ch != '\n'),
            "controls leaked: {out:?}"
        );
        assert!(out.contains("/tmp/]0;evil"));

        let path = Json::parse(r#"{"path":"a\u001b]52;c;eA==\u0007.rs"}"#).unwrap();
        let out = format_tool_input_block(&path, false);
        assert!(
            !out.chars().any(|ch| ch.is_control() && ch != '\n'),
            "controls leaked: {out:?}"
        );

        let diff = Json::parse(
            r#"{"path":"a.rs","old_text":"x\u001b[31my","new_text":"z\u009b"}"#,
        )
        .unwrap();
        let out = format_tool_input_block(&diff, false);
        assert!(
            !out.chars().any(|ch| ch.is_control() && ch != '\n'),
            "controls leaked: {out:?}"
        );

        // 有意生成的 ANSI 样式不受影响。
        let styled = format_tool_input_block(&diff, true);
        assert!(styled.contains("\x1b["));
        assert!(!styled.contains("\x1b]"));
    }
}
