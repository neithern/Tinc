//! `config.json` 权威合并落盘与 JSONC 局部替换引擎（从 `prefs.rs` 拆出；Tinc 偏好按 key 惰性迁出旧版 `"tinc"` 子节到根字段）。

use super::TincPrefs;
use crate::app::SharedConfig;

#[cfg(test)]
pub(super) fn read_existing_config(path: &std::path::Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err),
    }
}

/// 外壳权威设置的待落盘快照：`Config` 与 `TincPrefs` 必须来自同一个已接受修订。
struct CanonicalSnapshot {
    path: std::path::PathBuf,
    rev: u64,
    config: SharedConfig,
    prefs: TincPrefs,
}

/// 进程内唯一的外壳配置写入协调器：合并最新待写快照、维护 `Config` 增量基线并记录已写修订。
struct CanonicalAuthority {
    pending: Option<CanonicalSnapshot>,
    scheduled: bool,
    base: Option<(std::path::PathBuf, SharedConfig)>,
    last_written: Option<(std::path::PathBuf, u64)>,
}

static CANONICAL_AUTHORITY: std::sync::Mutex<CanonicalAuthority> =
    std::sync::Mutex::new(CanonicalAuthority {
        pending: None,
        scheduled: false,
        base: None,
        last_written: None,
    });

fn canonical_authority() -> std::sync::MutexGuard<'static, CanonicalAuthority> {
    CANONICAL_AUTHORITY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 记录外壳最新已接受修订的权威配置快照；若尚未排队则投递到单写者线程。
///
/// 多次快速变更只保留最新待写快照（并按修订号跳过已写版本），由单写者线程串行原子落盘。
/// `base_config_if_first` 仅在该路径尚无 `Config` 增量基线时采用（通常是本次合并前的权威配置），
/// 之后始终以最近一次成功落盘的内容为基线，保留未改字段与未知键。
pub(crate) fn schedule_canonical_save(
    path: std::path::PathBuf,
    config: SharedConfig,
    base_config_if_first: SharedConfig,
    prefs: TincPrefs,
    rev: u64,
) {
    let enqueue = {
        let mut authority = canonical_authority();
        if authority
            .last_written
            .as_ref()
            .is_some_and(|(written_path, written_rev)| *written_path == path && rev <= *written_rev)
        {
            return;
        }
        if !authority
            .base
            .as_ref()
            .is_some_and(|(base_path, _)| *base_path == path)
        {
            authority.base = Some((path.clone(), base_config_if_first));
        }
        authority.pending = Some(CanonicalSnapshot {
            path,
            rev,
            config,
            prefs,
        });
        if authority.scheduled {
            false
        } else {
            authority.scheduled = true;
            true
        }
    };
    if enqueue {
        crate::paths::enqueue_write_task(drain_canonical_authority);
    }
}

/// 单写者线程上的排空任务：总是写入当时最新的权威快照，期间到达的更新继续合并到下一轮。
fn drain_canonical_authority() {
    loop {
        let snapshot = { canonical_authority().pending.take() };
        let Some(snapshot) = snapshot else {
            let mut authority = canonical_authority();
            if authority.pending.is_none() {
                authority.scheduled = false;
                break;
            }
            continue;
        };
        let base = canonical_authority()
            .base
            .as_ref()
            .filter(|(base_path, _)| *base_path == snapshot.path)
            .map(|(_, config)| config.clone())
            .unwrap_or_default();
        match write_canonical_config(
            &snapshot.path,
            &snapshot.config,
            &base,
            &snapshot.prefs,
        ) {
            Ok(saved) => {
                let mut authority = canonical_authority();
                authority.base = Some((snapshot.path.clone(), SharedConfig::new(saved)));
                authority.last_written = Some((snapshot.path, snapshot.rev));
            }
            Err(err) => {
                eprintln!("tinc: failed to persist canonical settings: {err}");
                // 保留快照供下次变更/显式 flush 重试（不覆盖写入期间刚到的最新快照）。
                let mut authority = canonical_authority();
                if authority.pending.is_none() {
                    authority.pending = Some(snapshot);
                }
                authority.scheduled = false;
                break;
            }
        }
    }
}

/// 排空外壳权威配置的待写快照并等待单写者队列落盘完成（用于关窗/退出/打开配置文件前）。
pub(crate) fn flush_canonical_save() {
    // 允许一次立即重试：写入失败时 drain 会把快照留在 pending 中，退出路径再排空一次。
    for _ in 0..2 {
        let enqueue = {
            let mut authority = canonical_authority();
            if authority.pending.is_some() && !authority.scheduled {
                authority.scheduled = true;
                true
            } else {
                false
            }
        };
        if enqueue {
            crate::paths::enqueue_write_task(drain_canonical_authority);
        }
        crate::paths::flush_async_writes();
        if canonical_authority().pending.is_none() {
            break;
        }
    }
}

/// 将权威 `Config` / `TincPrefs` 作为同一份快照一次性原子写入 `config.json`。
///
/// - `Config` 部分沿用 `Config::save_to` 的增量字段语义：只覆盖相对 `base_config` 改动过的字段，
///   未改字段保留磁盘内容（含未知键）；`base_config` 必须是上次成功落盘的配置。
/// - Tinc 偏好只对相对旧文件发生变化的 key 写根字段，并移除旧版 `"tinc"` 中同名 key；未改字段保持原处。
/// - 最终只做一次 `write_atomic` 替换真正的 `config.json`，避免进程内或崩溃窗口看到半新文件。
///
/// 返回写入后文件对应的 `Config`，供下一次写入作为增量基线。
pub(crate) fn write_canonical_config(
    path: &std::path::Path,
    config: &winc_config::Config,
    base_config: &winc_config::Config,
    prefs: &TincPrefs,
) -> std::io::Result<winc_config::Config> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let old = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let private = file_is_private(path);
    if config == base_config && !old.trim().is_empty() {
        // 只有 prefs 变化时保留原文件文本（含注释、未知键与未改的 Config 节），只更新 Tinc 根字段；
        // 避免每次改偏好都走 Config 全量 render 而丢掉用户注释。
        let final_text = merge_tinc_root(&old, prefs).unwrap_or_else(|| old.clone());
        let final_text = if final_text.trim().is_empty() {
            "{}\n".to_owned()
        } else {
            final_text
        };
        if old.is_empty() || final_text != old {
            crate::paths::write_atomic(path, &final_text, private)?;
        }
        return Ok(base_config.clone());
    }
    let mut temp = None;
    for _ in 0..32 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate =
            std::env::temp_dir().join(format!("tinc-config-{}-{seq}.json", std::process::id()));
        match write_private_temp(&candidate, &old) {
            Ok(()) => {
                temp = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    let Some(temp) = temp else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate a temporary config file",
        ));
    };
    // 空/缺失文件没有可保留的旧 Config 内容：以默认配置为基线渲染，避免 `self == base` 的字段被当成
    // “未改且原文件无值”而遗漏。
    let save_base = if old.trim().is_empty() {
        winc_config::Config::default()
    } else {
        base_config.clone()
    };
    let result = (|| -> std::io::Result<winc_config::Config> {
        let saved = config.save_to(&temp, &save_base)?;
        let rendered = std::fs::read_to_string(&temp)?;
        let private = private || file_is_private(&temp);
        // 临时文件位于系统临时目录，Config::save_to 的原文件备份也落在那里；需要时把真实路径旁的
        // config.json.bak 补回，保持注释/损坏文件被整份重写前的备份语义。
        if saved.backup.is_some() {
            crate::paths::write_atomic(&path.with_extension("json.bak"), &old, private)?;
        }
        let final_text = match merge_tinc_root(&rendered, prefs) {
            Some(text) => text,
            None => rendered,
        };
        crate::paths::write_atomic(path, &final_text, private)?;
        Ok(saved.config)
    })();
    let _ = std::fs::remove_file(&temp);
    let _ = std::fs::remove_file(temp.with_extension("json.bak"));
    result
}

/// 以 0600 权限新建临时配置文件并写入原内容（Unix；其他平台退回普通写）。
fn write_private_temp(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(content.as_bytes())?;
        file.sync_data()
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

#[cfg(unix)]
pub(super) fn file_is_private(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| (m.permissions().mode() & 0o077) == 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
pub(super) fn file_is_private(_path: &std::path::Path) -> bool {
    false
}

/// 将 `prefs` 的变化字段合并到现有 `config.json`（支持 JSONC 注释与尾逗号）：
/// - 只按 key 比较旧文件解析出的 `TincPrefs` 与当前 `prefs` 的稀疏字段；
/// - 根字段优先，旧版 `"tinc"` 子对象作为回退；修改/删除某 key 时同步从 `"tinc"` 中移除同名 key；
/// - 未改动的 `"tinc"` 字段原地保留（惰性迁移），不批量搬移；
/// - 保留 Winc 配置节、注释和未知键。若无需改动（或非空但语法损坏）返回 `None`。
pub(crate) fn merge_tinc_root(existing: &str, prefs: &TincPrefs) -> Option<String> {
    let new_raw = prefs.to_json_string();
    let new_json = parse_jsonc(&new_raw)?;
    let new_map = new_json.as_object()?;
    let trimmed_existing = existing.trim();
    if trimmed_existing.is_empty() {
        if new_map.is_empty() {
            return None;
        }
        let mut out = new_raw.trim().to_owned();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        return Some(out);
    }
    // 现有文件非空但无法解析为合法 JSON 对象（例如用户手改语法出错）时，拒绝覆写以保护原文件。
    parse_jsonc(existing)?.as_object()?;

    let old_prefs = TincPrefs::from_config_json_str(existing);
    let old_raw = old_prefs.to_json_string();
    let old_json = parse_jsonc(&old_raw)?;
    let old_map = old_json.as_object()?;
    let keys: std::collections::BTreeSet<&str> = old_map
        .keys()
        .chain(new_map.keys())
        .map(String::as_str)
        .collect();
    let mut out = existing.to_owned();
    let mut changed = false;
    for key in keys {
        let old_value = old_map.get(key);
        let new_value = new_map.get(key);
        if old_value == new_value {
            continue;
        }
        changed = true;
        if let Some(value) = new_value {
            set_root_field(&mut out, key, value)?;
        } else {
            remove_root_key(&mut out, key);
        }
        remove_tinc_key(&mut out, key);
    }
    changed.then_some(out)
}

/// 在根对象上写入（更新或插入）一个 Tinc 字段。
fn set_root_field(text: &mut String, key: &str, value: &winc_config::Json) -> Option<()> {
    let open = find_root_open_brace(text)?;
    let close = find_root_close_brace(text)?;
    if let Some(span) = find_key_span_in_object(text, open, close, key) {
        text.replace_range(span.val_start..span.val_end, &value.write(1));
        return Some(());
    }
    insert_root_field(text, key, value)
}

/// 在根对象闭合 `}` 前插入一个字段（字段行缩进 2 空格，值按缩进 1 层排版）。
fn insert_root_field(text: &mut String, key: &str, value: &winc_config::Json) -> Option<()> {
    let open = find_root_open_brace(text)?;
    let close = find_root_close_brace(text)?;
    let quoted_key = winc_config::Json::String(key.to_owned()).compact();
    let field = format!("  {quoted_key}: {}", value.write(1));
    let inner_existing = &text[open + 1..close];
    let mut result = String::with_capacity(text.len() + field.len() + 8);
    if !has_non_comment_content(inner_existing) {
        result.push_str(&text[..=open]);
        if inner_existing.contains('/') {
            result.push_str(inner_existing);
            if !result.ends_with('\n') {
                result.push('\n');
            }
        } else {
            result.push('\n');
        }
        result.push_str(&field);
        result.push('\n');
        result.push_str(&text[close..]);
    } else {
        let last_tok = last_non_trivia_byte(text, open + 1, close)?;
        result.push_str(&text[..=last_tok]);
        let bytes = text.as_bytes();
        let after = skip_trivia(bytes, last_tok + 1);
        let has_comma = bytes[last_tok] == b',' || bytes.get(after) == Some(&b',');
        if !has_comma {
            result.push(',');
        }
        result.push_str(&text[last_tok + 1..close]);
        if !result.ends_with('\n') {
            result.push('\n');
        }
        result.push_str(&field);
        result.push('\n');
        result.push_str(&text[close..]);
    }
    *text = result;
    Some(())
}

/// 从根对象移除指定 key（含重复项）。
fn remove_root_key(text: &mut String, key: &str) -> bool {
    let mut removed = false;
    while let Some(open) = find_root_open_brace(text) {
        let Some(close) = find_root_close_brace(text) else {
            break;
        };
        let Some(span) = find_key_span_in_object(text, open, close, key) else {
            break;
        };
        let (cut_start, cut_end) =
            expand_removal_span(text, open, span.key_start, span.val_end);
        text.replace_range(cut_start..cut_end, "");
        removed = true;
    }
    removed
}

/// 从旧版 `"tinc"` 子对象中移除指定 key；若子对象因此变空，移除整个 `"tinc"` 节。
fn remove_tinc_key(text: &mut String, key: &str) -> bool {
    let mut removed = false;
    while let Some(open) = find_root_open_brace(text) {
        let Some(close) = find_root_close_brace(text) else {
            break;
        };
        let Some(tinc_span) = find_key_span_in_object(text, open, close, "tinc") else {
            break;
        };
        if text.as_bytes().get(tinc_span.val_start) != Some(&b'{') {
            break;
        }
        let tinc_open = tinc_span.val_start;
        if text.as_bytes().get(tinc_span.val_end.wrapping_sub(1)) != Some(&b'}') {
            break;
        }
        let tinc_close = tinc_span.val_end - 1;
        if let Some(span) = find_key_span_in_object(text, tinc_open, tinc_close, key) {
            let (cut_start, cut_end) =
                expand_removal_span(text, tinc_open, span.key_start, span.val_end);
            text.replace_range(cut_start..cut_end, "");
            removed = true;
            continue;
        }
        if !has_non_comment_content(&text[tinc_open + 1..tinc_close]) {
            let (cut_start, cut_end) =
                expand_removal_span(text, open, tinc_span.key_start, tinc_span.val_end);
            text.replace_range(cut_start..cut_end, "");
            removed = true;
        }
        break;
    }
    removed
}

/// 解析 JSONC（允许 `//`、`/* */` 注释与 `}` / `]` 前尾逗号），供 `config.json` 读写复用。
pub(crate) fn parse_jsonc(text: &str) -> Option<winc_config::Json> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut cleaned = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'"' => {
                let end = skip_string(bytes, i)?;
                cleaned.push_str(&text[i..end]);
                i = end;
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'/' => {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                if i + 1 >= n {
                    return None;
                }
                i += 2;
            }
            b',' => {
                let next = skip_trivia(bytes, i + 1);
                if matches!(bytes.get(next), Some(b'}' | b']')) {
                    i += 1;
                } else {
                    cleaned.push(',');
                    i += 1;
                }
            }
            _ => {
                let start = i;
                i += 1;
                while i < n && !matches!(bytes[i], b'"' | b'/' | b',') {
                    i += 1;
                }
                cleaned.push_str(&text[start..i]);
            }
        }
    }
    winc_config::Json::parse(&cleaned)
}

struct KeySpan {
    key_start: usize,
    val_start: usize,
    val_end: usize,
}

fn skip_trivia(bytes: &[u8], mut i: usize) -> usize {
    let n = bytes.len();
    while i < n {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if i + 1 < n && bytes[i + 1] == b'/' => {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            _ => break,
        }
    }
    i
}

fn skip_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn skip_value(bytes: &[u8], start: usize) -> Option<usize> {
    let i = skip_trivia(bytes, start);
    let b = *bytes.get(i)?;
    match b {
        b'"' => skip_string(bytes, i),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut j = i;
            while j < bytes.len() {
                match bytes[j] {
                    b'"' => j = skip_string(bytes, j)?,
                    b'/' if j + 1 < bytes.len() && bytes[j + 1] == b'/' => {
                        j += 2;
                        while j < bytes.len() && bytes[j] != b'\n' {
                            j += 1;
                        }
                    }
                    b'/' if j + 1 < bytes.len() && bytes[j + 1] == b'*' => {
                        j += 2;
                        while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                            j += 1;
                        }
                        j = (j + 2).min(bytes.len());
                    }
                    b'{' | b'[' => {
                        depth += 1;
                        j += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        j += 1;
                        if depth == 0 {
                            return Some(j);
                        }
                    }
                    _ => j += 1,
                }
            }
            None
        }
        _ => {
            let mut j = i;
            while j < bytes.len()
                && !matches!(
                    bytes[j],
                    b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' | b'/'
                )
            {
                j += 1;
            }
            (j > i).then_some(j)
        }
    }
}

fn find_root_open_brace(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let i = skip_trivia(bytes, 0);
    (bytes.get(i) == Some(&b'{')).then_some(i)
}

fn find_root_close_brace(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let open = find_root_open_brace(text)?;
    let end = skip_value(bytes, open)?;
    (end > open && bytes.get(end - 1) == Some(&b'}')).then_some(end - 1)
}

fn find_key_span_in_object(
    text: &str,
    open: usize,
    close: usize,
    target: &str,
) -> Option<KeySpan> {
    let bytes = text.as_bytes();
    let mut i = open + 1;
    loop {
        i = skip_trivia(bytes, i);
        if i >= close || bytes[i] == b'}' {
            return None;
        }
        if bytes[i] == b',' {
            i += 1;
            continue;
        }
        let key_start = i;
        let key_end = skip_string(bytes, key_start)?;
        let key_raw = &text[key_start + 1..key_end - 1];
        let colon = skip_trivia(bytes, key_end);
        if bytes.get(colon) != Some(&b':') {
            return None;
        }
        let val_start = skip_trivia(bytes, colon + 1);
        let val_end = skip_value(bytes, val_start)?;
        if key_raw == target {
            return Some(KeySpan {
                key_start,
                val_start,
                val_end,
            });
        }
        i = val_end;
    }
}

fn has_non_comment_content(slice: &str) -> bool {
    let bytes = slice.as_bytes();
    skip_trivia(bytes, 0) < bytes.len()
}

fn last_non_trivia_byte(text: &str, start: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut last = None;
    while i < end {
        let next = skip_trivia(bytes, i);
        if next >= end {
            break;
        }
        if bytes[next] == b'"' {
            let s_end = skip_string(bytes, next)?;
            last = Some(s_end - 1);
            i = s_end;
        } else {
            last = Some(next);
            i = next + 1;
        }
    }
    last
}

fn expand_removal_span(
    text: &str,
    object_open: usize,
    key_start: usize,
    val_end: usize,
) -> (usize, usize) {
    let bytes = text.as_bytes();
    let after = skip_trivia(bytes, val_end);
    // 优先吞掉后置逗号与行尾换行
    if bytes.get(after) == Some(&b',') {
        let mut cut_start = key_start;
        while cut_start > 0 && matches!(bytes[cut_start - 1], b' ' | b'\t') {
            cut_start -= 1;
        }
        let mut cut_end = after + 1;
        if bytes.get(cut_end) == Some(&b'\r') {
            cut_end += 1;
        }
        if bytes.get(cut_end) == Some(&b'\n') {
            cut_end += 1;
        }
        return (cut_start, cut_end);
    }
    // 否则为末项：若前一项逗号与本行之间无注释，则一并移除前置逗号并保留行尾换行
    let mut cut_start = key_start;
    while cut_start > 0 && matches!(bytes[cut_start - 1], b' ' | b'\t') {
        cut_start -= 1;
    }
    if let Some(prev_pos) = last_non_trivia_byte(text, object_open + 1, cut_start)
        && bytes[prev_pos] == b','
        && bytes[prev_pos + 1..cut_start]
            .iter()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        return (prev_pos, val_end);
    }
    let mut cut_end = val_end;
    if bytes.get(cut_end) == Some(&b'\r') {
        cut_end += 1;
    }
    if bytes.get(cut_end) == Some(&b'\n') {
        cut_end += 1;
    }
    (cut_start, cut_end)
}

#[cfg(test)]
mod canonical_tests {
    use super::super::LocalKeepAlive;
    use super::{
        TincPrefs, flush_canonical_save, schedule_canonical_save,
        write_canonical_config,
    };
    use crate::app::SharedConfig;
    use winc_config::Config;

    #[test]
    fn write_canonical_config_merges_config_and_prefs_in_one_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let base = Config::default();
        let mut config = base.clone();
        config.ui_zoom = Some(110);
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;
        prefs.local_keep_alive = LocalKeepAlive::All;

        let saved = write_canonical_config(&path, &config, &base, &prefs).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&text);
        assert_eq!(parsed.ui_zoom, Some(110));
        assert_eq!(saved.ui_zoom, Some(110));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);

        // 模拟外部编辑给未改动的字段/未知顶层键：下一次增量写入仍保留它，并同时更新 prefs。
        let body = text.trim_end();
        let close = body.rfind('}').unwrap();
        let insert_at = body[..close].trim_end().len();
        let edited = format!(
            "{},\n  \"unknownKey\": true\n{}",
            &body[..insert_at],
            &body[close..]
        );
        std::fs::write(&path, edited).unwrap();

        let mut config2 = saved.clone();
        config2.terminal_size = Some(15.0);
        let mut prefs2 = prefs.clone();
        prefs2.quick_terminal_width = 80;
        prefs2.local_keep_alive = LocalKeepAlive::BusyOnly;
        let saved2 = write_canonical_config(&path, &config2, &saved, &prefs2).unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        let (parsed2, _) = Config::parse(&text2);
        assert_eq!(parsed2.ui_zoom, Some(110));
        assert_eq!(parsed2.terminal_size, Some(15.0));
        assert_eq!(saved2.terminal_size, Some(15.0));
        assert_eq!(TincPrefs::from_config_json_str(&text2), prefs2);
        assert!(text2.contains("\"unknownKey\": true"));
    }

    #[test]
    fn scheduled_canonical_save_coalesces_latest_revision_and_can_clear_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let base = Config::default();
        let mut config = base.clone();
        config.ui_zoom = Some(110);
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;

        schedule_canonical_save(
            path.clone(),
            SharedConfig::new(config.clone()),
            SharedConfig::new(base.clone()),
            prefs.clone(),
            1,
        );
        config.terminal_size = Some(15.0);
        prefs.quick_terminal_width = 80;
        schedule_canonical_save(
            path.clone(),
            SharedConfig::new(config),
            SharedConfig::new(base.clone()),
            prefs.clone(),
            2,
        );
        flush_canonical_save();

        let text = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&text);
        assert_eq!(parsed.ui_zoom, Some(110));
        assert_eq!(parsed.terminal_size, Some(15.0));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);

        // 相对已落盘基线恢复默认：字段应从文件中删除，旧 tinc 节也一并移除（不再残留旧值）。
        schedule_canonical_save(
            path.clone(),
            SharedConfig::new(Config::default()),
            SharedConfig::new(base),
            TincPrefs::default(),
            3,
        );
        flush_canonical_save();
        let cleared = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&cleared);
        assert_eq!(parsed.ui_zoom, None);
        assert_eq!(parsed.terminal_size, None);
        assert!(!cleared.contains("\"tinc\""));
        assert_eq!(TincPrefs::from_config_json_str(&cleared), TincPrefs::default());
    }

    #[test]
    fn prefs_only_canonical_write_preserves_existing_config_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let existing = "{\n  // user comment\n  \"terminal\": { \"size\": 14.0 }\n}\n";
        std::fs::write(&path, existing).unwrap();
        let base = Config::parse(existing).0;
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;

        let returned = write_canonical_config(&path, &base, &base, &prefs).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// user comment"));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);
        assert_eq!(returned.terminal_size, Some(14.0));
    }

    #[test]
    fn prefs_only_write_with_missing_file_keeps_non_default_config_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut base = Config::default();
        base.ui_zoom = Some(110);
        let config = base.clone();
        let mut prefs = TincPrefs::default();
        prefs.window_opacity = 90;

        write_canonical_config(&path, &config, &base, &prefs).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let (parsed, _) = Config::parse(&text);
        assert_eq!(parsed.ui_zoom, Some(110));
        assert_eq!(TincPrefs::from_config_json_str(&text), prefs);
    }
}
