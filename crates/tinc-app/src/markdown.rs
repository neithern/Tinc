//! 基于上游 `winc-preview::markdown`（经由 `shims/winc-preview` 零拷贝挂载）的终端 Markdown 渲染模块。
//!
//! 完整复用 Winc 的 `CommonMark` + GFM 解析器（表格、任务列表、删除线、脚注、`> [!NOTE]` 提示块、
//! 自动链接、emoji 短码、`==高亮==`、CJK 强调修正、内联 HTML 及 `SourceMap`），同时服务两处场景：
//! 1. [`StreamAnsiRenderer`]：供 `tinc dsh-tty`（含交互模式与 `--once`）在 TTY 下将流式 Markdown
//!    渲染为 ANSI 样式、Unicode 框线对齐表格、任务勾选框、GFM 提示块与 OSC 8 可点击超链接；
//! 2. [`style_terminal_line`]：供 Tinc 终端视图层对「行内 `?` Agent 快捷指令」产出的纯文本
//!    OSC 133 命令块做无侵入的列对齐高亮（绝不修改 `line.text` 字符与列宽，不覆盖原生 ANSI 配色）。

use std::io::{self, BufRead, IsTerminal, Write};
use std::process::ExitCode;

use winc_core::text::fence::{info_at, language_in_info};
use winc_preview::markdown::{self, Alert, Align, Block, IMAGE_MARK, Inline, Style as MdStyle};
use winc_pty::protocol::{Attrs, Color as TermColor, Line, Run, Style, Underline};
use winc_pty::width::cells;

/// 内联解析使用的 ASCII 段落前缀（避免把剥离后的行内文本误判为标题/列表/缩进代码块）。
const INLINE_PREFIX: &str = "a ";
const INLINE_PREFIX_LEN: usize = INLINE_PREFIX.len();

fn parse_alert_kind(tag: &str) -> Option<Alert> {
    if tag.eq_ignore_ascii_case("[!NOTE]") {
        Some(Alert::Note)
    } else if tag.eq_ignore_ascii_case("[!TIP]") {
        Some(Alert::Tip)
    } else if tag.eq_ignore_ascii_case("[!IMPORTANT]") {
        Some(Alert::Important)
    } else if tag.eq_ignore_ascii_case("[!WARNING]") {
        Some(Alert::Warning)
    } else if tag.eq_ignore_ascii_case("[!CAUTION]") {
        Some(Alert::Caution)
    } else {
        None
    }
}

const fn alert_ansi_color(kind: Alert) -> &'static str {
    match kind {
        Alert::Note => "\x1b[34m",
        Alert::Tip => "\x1b[32m",
        Alert::Important => "\x1b[35m",
        Alert::Warning => "\x1b[33m",
        Alert::Caution => "\x1b[31m",
    }
}

const fn alert_ansi_badge(kind: Alert) -> &'static str {
    match kind {
        Alert::Note => "\x1b[1;34mℹ Note\x1b[0m",
        Alert::Tip => "\x1b[1;32m✦ Tip\x1b[0m",
        Alert::Important => "\x1b[1;35m★ Important\x1b[0m",
        Alert::Warning => "\x1b[1;33m▲ Warning\x1b[0m",
        Alert::Caution => "\x1b[1;31m✖ Caution\x1b[0m",
    }
}

const fn alert_term_color(kind: Alert) -> TermColor {
    match kind {
        Alert::Note => TermColor::Indexed(4),
        Alert::Tip => TermColor::Indexed(2),
        Alert::Important => TermColor::Indexed(5),
        Alert::Warning => TermColor::Indexed(3),
        Alert::Caution => TermColor::Indexed(1),
    }
}

/// 列表项中的任务勾选框（`[ ]` / `[x]` / `[X]`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TaskMarker {
    checked: bool,
    box_start: usize,
    box_end: usize,
    body_start: usize,
}

/// 多行 Markdown 块级解析状态（追踪围栏代码块与多行 GFM 提示块）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MdBlockState {
    in_code_fence: bool,
    fence_char: u8,
    fence_len: usize,
    active_alert: Option<Alert>,
}

/// 单行 Markdown 块级分类结果（保留原始切片与字节偏移，供 ANSI 输出与终端列着色共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MdLineKind<'a> {
    /// 围栏代码块起始行（如 ```` ```rust ````）。
    FenceStart { lang: &'a str },
    /// 围栏代码块结束行。
    FenceEnd,
    /// 围栏代码块正文行。
    CodeLine(&'a str),
    /// 标题行（`level` 1..=6，`prefix_bytes` 为 `# ` 前缀长度）。
    Heading {
        level: u8,
        prefix_bytes: usize,
        text: &'a str,
    },
    /// 水平分割线（`---` / `***` / `___`）。
    Rule,
    /// 引用行（支持多级 `> > ...` 与 GFM `> [!NOTE]` 提示块）。
    Blockquote {
        depth: usize,
        prefix_bytes: usize,
        alert: Option<Alert>,
        alert_marker_end: Option<usize>,
        text: &'a str,
    },
    /// 无序/有序列表项（含可选 GFM 任务列表勾选框）。
    ListItem {
        indent_bytes: usize,
        marker_end_bytes: usize,
        marker: &'a str,
        task: Option<TaskMarker>,
        text: &'a str,
    },
    /// GFM 表格分隔行（如 `| --- | :---: | ---: |`）。
    TableSeparator,
    /// GFM 表格行（以 `|` 开头的管道行）。
    TableRow(&'a str),
    /// 普通正文行。
    Paragraph(&'a str),
}

impl MdBlockState {
    /// 当前是否正处于围栏代码块内部。
    #[inline]
    pub(crate) const fn in_code_fence(&self) -> bool {
        self.in_code_fence
    }

    /// 分类单行 Markdown 并推进围栏代码块与 GFM 提示块状态。
    pub(crate) fn classify_line<'a>(&mut self, line: &'a str) -> MdLineKind<'a> {
        let trimmed_start = line.trim_start_matches(' ');
        let leading_spaces = line.len() - trimmed_start.len();

        if let Some(info) = info_at(line) {
            let ch = line.as_bytes()[leading_spaces];
            let len = info.start - leading_spaces;
            let rest = &line[info];
            if !self.in_code_fence {
                self.in_code_fence = true;
                self.fence_char = ch;
                self.fence_len = len;
                self.active_alert = None;
                return MdLineKind::FenceStart {
                    lang: language_in_info(rest).map_or("", |r| &rest[r]),
                };
            }
            if ch == self.fence_char && len >= self.fence_len && rest.trim().is_empty() {
                self.in_code_fence = false;
                self.fence_char = 0;
                self.fence_len = 0;
                return MdLineKind::FenceEnd;
            }
        }

        if self.in_code_fence {
            return MdLineKind::CodeLine(line);
        }

        if leading_spaces <= 3
            && let Some((depth, prefix_bytes)) = parse_blockquote_prefix(line)
        {
            let rest = &line[prefix_bytes..];
            if depth == 1
                && let Some((kind, marker_len, body_off)) = parse_alert_marker(rest)
            {
                self.active_alert = Some(kind);
                return MdLineKind::Blockquote {
                    depth,
                    prefix_bytes,
                    alert: Some(kind),
                    alert_marker_end: Some(prefix_bytes + marker_len),
                    text: &rest[body_off..],
                };
            }
            return MdLineKind::Blockquote {
                depth,
                prefix_bytes,
                alert: self.active_alert,
                alert_marker_end: None,
                text: rest,
            };
        }
        self.active_alert = None;

        if leading_spaces <= 3 {
            let hashes = trimmed_start.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) && trimmed_start.as_bytes().get(hashes) == Some(&b' ') {
                let prefix_bytes = leading_spaces + hashes + 1;
                return MdLineKind::Heading {
                    level: hashes as u8,
                    prefix_bytes,
                    text: &line[prefix_bytes..],
                };
            }
            if is_horizontal_rule(trimmed_start) {
                return MdLineKind::Rule;
            }
            if is_table_separator(trimmed_start) {
                return MdLineKind::TableSeparator;
            }
            if trimmed_start.starts_with('|') && trimmed_start[1..].contains('|') {
                return MdLineKind::TableRow(line);
            }
        }

        if let Some(marker_len) = parse_list_marker(trimmed_start) {
            let marker_end = leading_spaces + marker_len + 1;
            let (task, body) = parse_task_marker(line, marker_end);
            return MdLineKind::ListItem {
                indent_bytes: leading_spaces,
                marker_end_bytes: marker_end,
                marker: &line[leading_spaces..leading_spaces + marker_len],
                task,
                text: body,
            };
        }

        MdLineKind::Paragraph(line)
    }
}

fn parse_blockquote_prefix(line: &str) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    loop {
        let mut spaces = 0usize;
        while i + spaces < bytes.len() && bytes[i + spaces] == b' ' && spaces < 3 {
            spaces += 1;
        }
        if bytes.get(i + spaces) == Some(&b'>') {
            depth += 1;
            i += spaces + 1;
            if bytes.get(i) == Some(&b' ') {
                i += 1;
            }
        } else {
            break;
        }
    }
    (depth > 0).then_some((depth, i))
}

fn parse_alert_marker(rest: &str) -> Option<(Alert, usize, usize)> {
    if !rest.starts_with("[!") {
        return None;
    }
    let close = rest.find(']')?;
    let kind = parse_alert_kind(&rest[..=close])?;
    let after = &rest[close + 1..];
    if after.is_empty() {
        return Some((kind, close + 1, close + 1));
    }
    if after.starts_with(' ') || after.starts_with('\t') {
        let body_off = close + 1 + after.len() - after.trim_start().len();
        return Some((kind, close + 1, body_off));
    }
    None
}

fn parse_task_marker(line: &str, marker_end: usize) -> (Option<TaskMarker>, &str) {
    if let Some((box_start, checked)) = markdown::enter::task_box(line)
        && box_start == marker_end
        && box_start + 3 <= line.len()
    {
        let box_end = box_start + 3;
        let body_start = if line.as_bytes().get(box_end) == Some(&b' ') {
            box_end + 1
        } else {
            box_end
        };
        return (
            Some(TaskMarker {
                checked,
                box_start,
                box_end,
                body_start,
            }),
            &line[body_start..],
        );
    }
    (None, &line[marker_end..])
}

fn is_horizontal_rule(s: &str) -> bool {
    let trimmed = s.trim_end();
    let Some(&ch) = trimmed.as_bytes().first() else {
        return false;
    };
    if !matches!(ch, b'-' | b'*' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for &b in trimmed.as_bytes() {
        if b == ch {
            count += 1;
        } else if b != b' ' {
            return false;
        }
    }
    count >= 3
}

/// 判断一行是否为 GFM 表格分隔行（直接复用上游 `winc_preview::markdown::cells::is_delimiter`，要求含 `|` 排除 `---` 分割线）。
fn is_table_separator(s: &str) -> bool {
    s.contains('|') && markdown::cells::is_delimiter(s)
}

/// 识别无序（`- ` / `* ` / `+ `）或有序（`1. ` / `12) `）列表标记，返回不含尾随空格的标记字节长度。
fn parse_list_marker(trimmed: &str) -> Option<usize> {
    let bytes = trimmed.as_bytes();
    if matches!(bytes.first(), Some(b'-' | b'*' | b'+')) && bytes.get(1) == Some(&b' ') {
        return Some(1);
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && matches!(bytes.get(digits), Some(b'.' | b')'))
        && bytes.get(digits + 1) == Some(&b' ')
    {
        return Some(digits + 1);
    }
    None
}

/// 判断一行是否可能属于 GFM 表格（供 `StreamAnsiRenderer` 缓冲多行表格用）。
fn is_table_candidate_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_table_separator(trimmed) {
        return true;
    }
    if trimmed.starts_with('|') && trimmed[1..].contains('|') {
        return true;
    }
    if trimmed.starts_with(['#', '>', '`', '~']) || markdown::enter::has_list_marker(trimmed) {
        return false;
    }
    trimmed.contains('|')
}

/// 使用上游 `winc_preview::markdown::parse` 解析单行正文为带 `SourceMap` 的 [`Inline`]。
fn parse_winc_inline(body: &str) -> Option<Inline> {
    if body.is_empty() {
        return None;
    }
    let mut prefixed = String::with_capacity(INLINE_PREFIX_LEN + body.len());
    prefixed.push_str(INLINE_PREFIX);
    prefixed.push_str(body);
    let doc = markdown::parse(&prefixed);
    doc.blocks.into_iter().find_map(|block| match block {
        Block::Paragraph(inline) => Some(inline),
        _ => None,
    })
}

fn display_width(text: &str) -> usize {
    cells(text).map(|(_, w)| w).sum()
}

fn is_safe_link_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.bytes().any(|b| b <= b' ' || b == 0x7f)
}

/// 供 `tinc dsh-tty` 使用的流式 Markdown → ANSI（+ OSC 8 超链接 + Unicode 框线表格）渲染器。
#[derive(Default)]
pub(crate) struct StreamAnsiRenderer {
    state: MdBlockState,
    pending: String,
    table_buf: Vec<String>,
}

impl StreamAnsiRenderer {
    /// 喂入一段流式文本，返回所有已完整换行并渲染好的 ANSI 字符串。
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        self.push_inner(chunk, None).0
    }

    /// 喂入一段流式文本并为一级/二级标题（`#` / `##`）自动切分独立的 `OSC 133` 可折叠章节块，
    /// 返回 `(rendered, opened_heading)`；`block_open` 与外层 `OSC 133` 区块状态保持同步。
    pub(crate) fn push_with_osc133_headings(
        &mut self,
        chunk: &str,
        block_open: &mut bool,
    ) -> (String, bool) {
        self.push_inner(chunk, Some(block_open))
    }

    fn push_inner(&mut self, chunk: &str, mut osc133_open: Option<&mut bool>) -> (String, bool) {
        self.pending.push_str(chunk);
        let mut out = String::new();
        let mut opened_heading = false;
        while let Some(nl) = self.pending.find('\n') {
            let line = self.pending[..nl].trim_end_matches('\r').to_owned();
            self.pending.drain(..=nl);
            if self.process_complete_line(line, &mut out, osc133_open.as_deref_mut()) {
                opened_heading = true;
            }
        }
        (out, opened_heading)
    }

    /// 刷新尾部尚未换行的残余文本与缓冲中的表格，并按需重置块级状态（回合结束/切换输出模式时调用）。
    pub(crate) fn flush(&mut self, reset_state: bool) -> String {
        let mut out = String::new();
        if !self.pending.is_empty() {
            let tail = std::mem::take(&mut self.pending);
            let trimmed = tail.trim_end_matches('\r');
            if !self.table_buf.is_empty()
                && !self.state.in_code_fence()
                && is_table_candidate_line(trimmed)
            {
                self.table_buf.push(trimmed.to_owned());
                self.flush_table_buf(&mut out);
            } else {
                self.flush_table_buf(&mut out);
                render_ansi_line(&mut self.state, trimmed, &mut out, None);
            }
        } else {
            self.flush_table_buf(&mut out);
        }
        if reset_state {
            self.state = MdBlockState::default();
        }
        out
    }

    fn process_complete_line(
        &mut self,
        line: String,
        out: &mut String,
        osc133_open: Option<&mut bool>,
    ) -> bool {
        if !self.state.in_code_fence() && is_table_candidate_line(&line) {
            self.table_buf.push(line);
            if self.table_buf.len() == 2 && !is_table_separator(&self.table_buf[1]) {
                let first = self.table_buf.remove(0);
                render_ansi_line(&mut self.state, &first, out, None);
                out.push('\n');
            }
            return false;
        }
        self.flush_table_buf(out);
        let opened = render_ansi_line(&mut self.state, &line, out, osc133_open);
        if !opened {
            out.push('\n');
        }
        opened
    }

    fn flush_table_buf(&mut self, out: &mut String) {
        if self.table_buf.is_empty() {
            return;
        }
        let lines = std::mem::take(&mut self.table_buf);
        if lines.len() >= 2 && lines.iter().any(|l| is_table_separator(l)) {
            let joined = lines.join("\n");
            if render_gfm_table_ansi(&joined, out) {
                return;
            }
        }
        for line in &lines {
            render_ansi_line(&mut self.state, line, out, None);
            out.push('\n');
        }
    }
}

/// 渲染单行 Markdown；当 `osc133_open` 开启且命中 `#`/`##` 标题时，已自带 `\n\x1b]133;C\x07` 并返回 `true`。
fn render_ansi_line(
    state: &mut MdBlockState,
    line: &str,
    out: &mut String,
    osc133_open: Option<&mut bool>,
) -> bool {
    match state.classify_line(line) {
        MdLineKind::FenceStart { lang } => {
            if lang.is_empty() {
                out.push_str("\x1b[2m────────────\x1b[0m");
            } else {
                out.push_str("\x1b[2m─── ");
                out.push_str(lang);
                out.push_str(" ───\x1b[0m");
            }
        }
        MdLineKind::FenceEnd => {
            out.push_str("\x1b[2m────────────\x1b[0m");
        }
        MdLineKind::CodeLine(code) => {
            out.push_str("\x1b[36m");
            out.push_str(code);
            out.push_str("\x1b[0m");
        }
        MdLineKind::Heading { level, text, .. } => {
            let color = if level <= 2 { "\x1b[1;36m" } else { "\x1b[1;34m" };
            let wrap_osc133 = level <= 2
                && match osc133_open {
                    Some(open) => {
                        if *open {
                            out.push_str("\x1b]133;D;0\x07");
                        }
                        out.push_str("\x1b]133;A\x07");
                        *open = true;
                        true
                    }
                    None => false,
                };
            out.push_str(color);
            render_inline_ansi(text, color, out);
            out.push_str("\x1b[0m");
            if wrap_osc133 {
                out.push_str("\x1b]133;B\x07\n\x1b]133;C\x07");
                return true;
            }
        }
        MdLineKind::Rule => {
            out.push_str("\x1b[2m────────────────────────\x1b[0m");
        }
        MdLineKind::Blockquote {
            depth,
            alert,
            alert_marker_end,
            text,
            ..
        } => {
            let bar_color = alert.map_or("\x1b[2m", alert_ansi_color);
            for _ in 0..depth {
                out.push_str(bar_color);
                out.push_str("│ \x1b[0m");
            }
            if let (Some(kind), Some(_)) = (alert, alert_marker_end) {
                out.push_str(alert_ansi_badge(kind));
                if !text.is_empty() {
                    out.push(' ');
                    render_inline_ansi(text, "", out);
                }
            } else if alert.is_some() {
                render_inline_ansi(text, "", out);
            } else {
                let base = "\x1b[3m";
                out.push_str(base);
                render_inline_ansi(text, base, out);
                out.push_str("\x1b[0m");
            }
        }
        MdLineKind::ListItem {
            indent_bytes,
            marker,
            task,
            text,
            ..
        } => {
            for _ in 0..indent_bytes {
                out.push(' ');
            }
            if let Some(t) = task {
                if t.checked {
                    out.push_str("\x1b[32m☑\x1b[0m ");
                } else {
                    out.push_str("\x1b[2m☐\x1b[0m ");
                }
            } else if marker.ends_with('.') || marker.ends_with(')') {
                out.push_str("\x1b[36m");
                out.push_str(marker);
                out.push_str("\x1b[0m ");
            } else if indent_bytes >= 2 {
                out.push_str("\x1b[36m◦\x1b[0m ");
            } else {
                out.push_str("\x1b[36m•\x1b[0m ");
            }
            render_inline_ansi(text, "", out);
        }
        MdLineKind::TableSeparator => {
            out.push_str("\x1b[2m");
            out.push_str(line);
            out.push_str("\x1b[0m");
        }
        MdLineKind::TableRow(text) | MdLineKind::Paragraph(text) => {
            render_inline_ansi(text, "", out);
        }
    }
    false
}

/// 直接复用上游 `winc_preview::markdown::parse` 解析 GFM 表格块并渲染为 Unicode 框线对齐表格。
fn render_gfm_table_ansi(source: &str, out: &mut String) -> bool {
    let doc = markdown::parse(source);
    let Some((alignments, rows, has_header)) = doc.blocks.into_iter().find_map(|b| match b {
        Block::Table(aligns, rows, has_header) => Some((aligns, rows, has_header)),
        _ => None,
    }) else {
        return false;
    };
    if rows.is_empty() {
        return false;
    }

    let col_count = alignments
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if col_count == 0 {
        return false;
    }

    let mut rendered_rows: Vec<Vec<(String, usize)>> = Vec::with_capacity(rows.len());
    let mut widths = vec![3usize; col_count];
    for (row_idx, row) in rows.iter().enumerate() {
        let is_head = has_header && row_idx == 0;
        let base = if is_head { "\x1b[1;36m" } else { "" };
        let mut rendered_cells = Vec::with_capacity(row.len());
        for (col_idx, cell) in row.iter().enumerate() {
            let mut buf = String::new();
            if !base.is_empty() {
                buf.push_str(base);
            }
            let w = render_winc_inline_ansi(cell, 0, base, &mut buf);
            if !base.is_empty() {
                buf.push_str("\x1b[0m");
            }
            if col_idx < col_count {
                widths[col_idx] = widths[col_idx].max(w);
            }
            rendered_cells.push((buf, w));
        }
        rendered_rows.push(rendered_cells);
    }

    let write_border = |out: &mut String, left: char, mid: char, right: char| {
        out.push_str("\x1b[2m");
        out.push(left);
        for (i, &w) in widths.iter().enumerate() {
            if i > 0 {
                out.push(mid);
            }
            for _ in 0..(w + 2) {
                out.push('─');
            }
        }
        out.push(right);
        out.push_str("\x1b[0m\n");
    };

    let write_row = |out: &mut String, row: &[(String, usize)]| {
        out.push_str("\x1b[2m│\x1b[0m");
        for (i, &col_w) in widths.iter().enumerate() {
            let (styled, w) = row.get(i).map_or(("", 0), |(s, w)| (s.as_str(), *w));
            let pad = col_w.saturating_sub(w);
            let align = alignments.get(i).copied().unwrap_or(Align::None);
            let (left_pad, right_pad) = match align {
                Align::Right => (pad, 0),
                Align::Center => (pad / 2, pad - pad / 2),
                Align::Left | Align::None => (0, pad),
            };
            out.push(' ');
            for _ in 0..left_pad {
                out.push(' ');
            }
            out.push_str(styled);
            for _ in 0..right_pad {
                out.push(' ');
            }
            out.push_str(" \x1b[2m│\x1b[0m");
        }
        out.push('\n');
    };

    write_border(out, '┌', '┬', '┐');
    for (row_idx, row) in rendered_rows.iter().enumerate() {
        write_row(out, row);
        if has_header && row_idx == 0 && rendered_rows.len() > 1 {
            write_border(out, '├', '┼', '┤');
        }
    }
    write_border(out, '└', '┴', '┘');
    true
}

fn render_inline_ansi(text: &str, base_sgr: &str, out: &mut String) {
    if let Some(inline) = parse_winc_inline(text) {
        let _ = render_winc_inline_ansi(&inline, INLINE_PREFIX_LEN, base_sgr, out);
    } else {
        out.push_str(text);
    }
}

/// 将上游 `winc_preview::markdown::Inline` 的扁平样式段渲染为 ANSI + OSC 8，返回可见显示列宽。
fn render_winc_inline_ansi(
    inline: &Inline,
    skip_bytes: usize,
    base_sgr: &str,
    out: &mut String,
) -> usize {
    let mut width = 0usize;
    let mut img_idx = 0usize;

    for (range, style) in inline.runs() {
        if range.end <= skip_bytes {
            img_idx += inline.text[range].matches(IMAGE_MARK).count();
            continue;
        }
        let start = range.start.max(skip_bytes);
        if start > range.start {
            img_idx += inline.text[range.start..start].matches(IMAGE_MARK).count();
        }
        let slice = &inline.text[start..range.end];
        if slice.is_empty() {
            continue;
        }

        let link_url = (style.link > 0)
            .then(|| inline.links.get(usize::from(style.link - 1)).map(String::as_str))
            .flatten()
            .filter(|url| is_safe_link_url(url));

        let is_plain = style.flags == 0
            && link_url.is_none()
            && style.color == 0
            && style.background == 0;

        if let Some(url) = link_url {
            out.push_str("\x1b]8;;");
            out.push_str(url);
            out.push('\x07');
        }

        let mut sgr_applied = false;
        if !is_plain {
            let mut codes: Vec<&str> = Vec::new();
            if style.has(MdStyle::STRONG) {
                codes.push("1");
            }
            if style.has(MdStyle::EMPHASIS) {
                codes.push("3");
            }
            if style.has(MdStyle::UNDERLINE) || link_url.is_some() {
                codes.push("4");
            }
            if style.has(MdStyle::STRIKE) {
                codes.push("9");
            }
            if style.has(MdStyle::NOTE) {
                codes.push("2");
            }
            if style.has(MdStyle::MARK) {
                codes.push("43");
                codes.push("30");
            } else if style.has(MdStyle::CODE) || style.has(MdStyle::MATH) {
                codes.push("36");
            } else if link_url.is_some() {
                codes.push("34");
            }
            if !codes.is_empty() {
                out.push_str("\x1b[");
                for (i, code) in codes.iter().enumerate() {
                    if i > 0 {
                        out.push(';');
                    }
                    out.push_str(code);
                }
                out.push('m');
                sgr_applied = true;
            }
            if style.color > 0
                && let Some(&[r, g, b, _]) = inline.colors.get(usize::from(style.color - 1))
            {
                use std::fmt::Write;
                let _ = write!(out, "\x1b[38;2;{r};{g};{b}m");
                sgr_applied = true;
            }
            if style.background > 0
                && let Some(&[r, g, b, _]) = inline.colors.get(usize::from(style.background - 1))
            {
                use std::fmt::Write;
                let _ = write!(out, "\x1b[48;2;{r};{g};{b}m");
                sgr_applied = true;
            }
        }

        if slice.contains(IMAGE_MARK) {
            for ch in slice.chars() {
                if ch == IMAGE_MARK {
                    if let Some(img) = inline.images.get(img_idx)
                        && !img.alt.is_empty()
                    {
                        out.push_str(&img.alt);
                        width += display_width(&img.alt);
                    }
                    img_idx += 1;
                } else {
                    out.push(ch);
                    let mut b = [0u8; 4];
                    width += display_width(ch.encode_utf8(&mut b));
                }
            }
        } else if style.has(MdStyle::NOTE) {
            out.push('[');
            out.push_str(slice);
            out.push(']');
            width += 2 + display_width(slice);
        } else if style.has(MdStyle::MATH) {
            // 保留 `$` 定界符，避免终端输出中的 `$HOME/$USER` 或 `$10-$20` 被误吞美元符号。
            out.push('$');
            out.push_str(slice);
            out.push('$');
            width += 2 + display_width(slice);
        } else {
            out.push_str(slice);
            width += display_width(slice);
        }

        if link_url.is_some() {
            out.push_str("\x1b]8;;\x07");
        }
        if sgr_applied {
            out.push_str("\x1b[0m");
            if !base_sgr.is_empty() {
                out.push_str(base_sgr);
            }
        }
    }

    width
}

fn is_plain_unstyled(line: &Line) -> bool {
    let default = Style::default();
    line.runs.iter().all(|r| r.style == default)
}

fn style_with(fg: TermColor, attr_bits: u16, underline: Underline) -> Style {
    let mut attrs = Attrs(attr_bits);
    if underline != Underline::None {
        attrs.set_underline(underline);
    }
    Style {
        fg,
        bg: TermColor::Default,
        underline_color: TermColor::Default,
        attrs,
        link: 0,
    }
}

/// 供 Tinc 终端渲染层使用：对行内 `?` Agent 命令块中的无样式纯文本行进行轻量 Markdown 着色。
///
/// - 若该行已带有原生 ANSI 样式（如 `tinc dsh-tty` / `opencode` 自身输出），返回 `None` 原样保留；
/// - `is_continuation` 为真时表示该行是上一行软折行（`wrapped`）的续行，不触发新的块级语法识别（避免误判标题/列表/围栏）；
/// - 绝不修改 `line.text` 字符内容与列宽，确保选区、复制、查找高亮与链接提示 100% 像素对齐。
pub(crate) fn style_terminal_line(
    line: &Line,
    state: &mut MdBlockState,
    is_continuation: bool,
) -> Option<Line> {
    if !is_plain_unstyled(line) {
        return None;
    }
    let text = line.text.as_str();
    if text.trim().is_empty() {
        return None;
    }

    let kind = if is_continuation {
        if state.in_code_fence() {
            MdLineKind::CodeLine(text)
        } else {
            MdLineKind::Paragraph(text)
        }
    } else {
        state.classify_line(text)
    };

    let dim = style_with(TermColor::Default, Attrs::DIM, Underline::None);
    let code_style = style_with(TermColor::Indexed(6), 0, Underline::None);
    let heading_style = |level: u8| {
        let fg = if level <= 2 {
            TermColor::Indexed(6)
        } else {
            TermColor::Indexed(4)
        };
        style_with(fg, Attrs::BOLD, Underline::None)
    };

    let mut styles: Vec<Option<Style>> = vec![None; text.len()];
    let styled_any = match kind {
        MdLineKind::FenceStart { .. }
        | MdLineKind::FenceEnd
        | MdLineKind::Rule
        | MdLineKind::TableSeparator => {
            fill_range(&mut styles, 0, text.len(), dim);
            true
        }
        MdLineKind::CodeLine(_) => {
            fill_range(&mut styles, 0, text.len(), code_style);
            true
        }
        MdLineKind::Heading {
            level,
            prefix_bytes,
            text: body,
        } => {
            fill_range(&mut styles, 0, prefix_bytes, dim);
            let _ = apply_inline_byte_styles(body, prefix_bytes, heading_style(level), &mut styles);
            true
        }
        MdLineKind::Blockquote {
            prefix_bytes,
            alert,
            alert_marker_end,
            text: body,
            ..
        } => {
            let prefix_style = alert.map_or(dim, |kind| {
                style_with(alert_term_color(kind), 0, Underline::None)
            });
            fill_range(&mut styles, 0, prefix_bytes, prefix_style);
            if let (Some(kind), Some(marker_end)) = (alert, alert_marker_end) {
                let badge_style = style_with(alert_term_color(kind), Attrs::BOLD, Underline::None);
                fill_range(&mut styles, prefix_bytes, marker_end, badge_style);
                let body_offset = text.len().saturating_sub(body.len());
                let _ = apply_inline_byte_styles(body, body_offset, Style::default(), &mut styles);
            } else {
                let base = if alert.is_some() {
                    Style::default()
                } else {
                    style_with(TermColor::Default, Attrs::ITALIC, Underline::None)
                };
                let _ = apply_inline_byte_styles(body, prefix_bytes, base, &mut styles);
            }
            true
        }
        MdLineKind::ListItem {
            indent_bytes,
            marker_end_bytes,
            task,
            text: body,
            ..
        } => {
            let marker_style = style_with(TermColor::Indexed(6), Attrs::BOLD, Underline::None);
            fill_range(&mut styles, indent_bytes, marker_end_bytes, marker_style);
            let body_offset = if let Some(t) = task {
                let box_style = if t.checked {
                    style_with(TermColor::Indexed(2), Attrs::BOLD, Underline::None)
                } else {
                    dim
                };
                fill_range(&mut styles, t.box_start, t.box_end, box_style);
                t.body_start
            } else {
                marker_end_bytes
            };
            let _ = apply_inline_byte_styles(body, body_offset, Style::default(), &mut styles);
            true
        }
        MdLineKind::TableRow(row) => {
            let mut seg_start = 0usize;
            for idx in table_pipe_positions(row) {
                if idx > seg_start {
                    let _ = apply_inline_byte_styles(
                        &row[seg_start..idx],
                        seg_start,
                        Style::default(),
                        &mut styles,
                    );
                }
                fill_range(&mut styles, idx, idx + 1, dim);
                seg_start = idx + 1;
            }
            if seg_start < row.len() {
                let _ = apply_inline_byte_styles(
                    &row[seg_start..],
                    seg_start,
                    Style::default(),
                    &mut styles,
                );
            }
            true
        }
        MdLineKind::Paragraph(body) => {
            apply_inline_byte_styles(body, 0, Style::default(), &mut styles)
        }
    };

    if !styled_any {
        return None;
    }

    let runs = byte_style_map_to_runs(text, &styles);
    if runs.is_empty() {
        return None;
    }
    Some(Line {
        text: line.text.clone(),
        runs,
        wrapped: line.wrapped,
        marks: line.marks,
    })
}

/// 找出表格行中属于单元格边框的 `|` 字节位置（忽略 `\|` 转义与反引号行内代码内部的 `|`）。
fn table_pipe_positions(row: &str) -> Vec<usize> {
    let bytes = row.as_bytes();
    let mut pipes = Vec::new();
    let mut i = 0usize;
    let mut code_ticks = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && code_ticks == 0 && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'`' {
            let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
            if code_ticks == 0 {
                code_ticks = run;
            } else if run == code_ticks {
                code_ticks = 0;
            }
            i += run;
            continue;
        }
        if b == b'|' && code_ticks == 0 {
            pipes.push(i);
        }
        i += 1;
    }
    pipes
}

fn fill_range(styles: &mut [Option<Style>], start: usize, end: usize, style: Style) {
    let from = start.min(styles.len());
    let to = end.min(styles.len());
    for slot in &mut styles[from..to] {
        *slot = Some(style);
    }
}

fn map_md_style_to_term(md: MdStyle, inline: &Inline, base: Style) -> Style {
    if md.has(MdStyle::CODE) || md.has(MdStyle::MATH) {
        let mut s = style_with(TermColor::Indexed(6), 0, Underline::None);
        if md.has(MdStyle::STRIKE) {
            s.attrs.set(Attrs::STRIKE, true);
        }
        return s;
    }
    let mut s = base;
    if md.link > 0 {
        s.fg = TermColor::Indexed(4);
        s.attrs.set_underline(Underline::Single);
    }
    if md.has(MdStyle::STRONG) {
        s.attrs.set(Attrs::BOLD, true);
    }
    if md.has(MdStyle::EMPHASIS) {
        s.attrs.set(Attrs::ITALIC, true);
    }
    if md.has(MdStyle::STRIKE) {
        s.attrs.set(Attrs::STRIKE, true);
    }
    if md.has(MdStyle::UNDERLINE) {
        s.attrs.set_underline(Underline::Single);
    }
    if md.has(MdStyle::MARK) {
        s.bg = TermColor::Indexed(3);
        s.fg = TermColor::Indexed(0);
    }
    if md.has(MdStyle::NOTE) {
        s.attrs.set(Attrs::DIM, true);
    }
    if md.color > 0
        && let Some(&[r, g, b, _]) = inline.colors.get(usize::from(md.color - 1))
    {
        s.fg = TermColor::Rgb(r, g, b);
    }
    if md.background > 0
        && let Some(&[r, g, b, _]) = inline.colors.get(usize::from(md.background - 1))
    {
        s.bg = TermColor::Rgb(r, g, b);
    }
    s
}

/// 复用上游 `winc_preview::markdown` 的 [`Inline`] 与 `SourceMap`，在不改变原字符的前提下为正文着色。
fn apply_inline_byte_styles(
    body: &str,
    offset: usize,
    base: Style,
    styles: &mut [Option<Style>],
) -> bool {
    if body.is_empty() {
        return false;
    }
    if base != Style::default() {
        fill_range(styles, offset, offset + body.len(), base);
    }
    let Some(inline) = parse_winc_inline(body) else {
        return base != Style::default();
    };

    let dim = style_with(TermColor::Default, Attrs::DIM, Underline::None);
    let mut mapped = vec![false; body.len()];
    let mut has_md = !inline.images.is_empty();

    for (range, md_style) in inline.runs() {
        if range.end <= INLINE_PREFIX_LEN {
            continue;
        }
        let styled_run = md_style.flags != 0
            || md_style.link != 0
            || md_style.color != 0
            || md_style.background != 0;
        if styled_run {
            has_md = true;
        }
        let term_style = map_md_style_to_term(md_style, &inline, base);
        let start = range.start.max(INLINE_PREFIX_LEN);
        for (rel_i, ch) in inline.text[start..range.end].char_indices() {
            if ch == IMAGE_MARK {
                continue;
            }
            let at = start + rel_i;
            let Some(src_prefixed) = inline.char_source_of(at) else {
                continue;
            };
            if src_prefixed < INLINE_PREFIX_LEN {
                continue;
            }
            let src = src_prefixed - INLINE_PREFIX_LEN;
            let ch_len = ch.len_utf8();
            if src + ch_len <= body.len()
                && body.is_char_boundary(src)
                && body[src..].starts_with(ch)
            {
                mapped[src..src + ch_len].fill(true);
                if term_style != Style::default() {
                    fill_range(styles, offset + src, offset + src + ch_len, term_style);
                }
            } else if body.as_bytes().get(src) == Some(&b':')
                && let Some(rel_end) = body[src + 1..].find(':')
                && rel_end > 0
                && body[src + 1..src + 1 + rel_end]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
            {
                // 上游把 `:rocket:` 替换成了 Unicode emoji（原文字节不相同），将其视为正文而非语法定界符。
                let end = src + 1 + rel_end + 1;
                mapped[src..end].fill(true);
                if term_style != Style::default() {
                    fill_range(styles, offset + src, offset + end, term_style);
                }
            }
        }
    }

    if has_md {
        for (i, &is_mapped) in mapped.iter().enumerate() {
            if !is_mapped && let Some(slot) = styles.get_mut(offset + i) {
                *slot = Some(dim);
            }
        }
    }

    has_md || base != Style::default()
}

/// 将逐字节样式表映射为以显示列号 `start` 递增的 [`Run`] 列表（精准处理 CJK 宽字符）。
fn byte_style_map_to_runs(text: &str, styles: &[Option<Style>]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut push_run = |col: u16, style: Style| {
        if let Some(last) = runs.last_mut() {
            if last.start == col {
                last.style = style;
                return;
            }
            if last.style == style {
                return;
            }
        }
        runs.push(Run { start: col, style });
    };

    let default = Style::default();
    let mut byte_idx = 0usize;
    let mut col = 0u16;

    push_run(0, default);
    for (ch, width) in cells(text) {
        let style = styles.get(byte_idx).copied().flatten().unwrap_or(default);
        push_run(col, style);
        byte_idx += ch.len_utf8();
        col = col.saturating_add(width as u16);
    }
    runs
}

/// 自动探测流上限：前 12 个非空行或 2 KiB 内仍未命中足够 Markdown 信号则原样透传，避免长流卡顿。
const AUTO_DETECT_MAX_NONEMPTY_LINES: usize = 12;
const AUTO_DETECT_MAX_BYTES: usize = 2048;

enum AutoMode {
    Undecided {
        buf: Vec<String>,
        buf_bytes: usize,
        nonempty_lines: usize,
        seen_nonempty: bool,
        score: u8,
    },
    Passthrough,
    Markdown(StreamAnsiRenderer),
}

/// 带自动格式探测的流式 Markdown 渲染器（供 `tinc md-render` 使用）。
///
/// - 检测到原生 ANSI 转义（`\x1b`）、JSON 对象/数组开头或 `diff --git` 立即原样透传；
/// - 命中强 Markdown 结构（围栏代码块、标题、GFM 表格分隔行、提示块、任务列表）或累计 ≥2 处
///   列表/引用/分割线/行内 Markdown 语法后，立即切换为 [`StreamAnsiRenderer`] 流式渲染；
/// - 若短回复在 EOF 时仍未满阈值但命中 ≥1 处 Markdown 语法（如单行 ``Run `cargo test`.``），
///   同样按 Markdown 渲染，纯文本则原样透传。
pub(crate) struct AutoMarkdownStream {
    mode: AutoMode,
    pending: String,
}

impl Default for AutoMarkdownStream {
    fn default() -> Self {
        Self::new(false)
    }
}

impl AutoMarkdownStream {
    /// 创建流式探测渲染器；`force_markdown` 为真时跳过探测直接按 Markdown 渲染。
    pub(crate) fn new(force_markdown: bool) -> Self {
        Self {
            mode: if force_markdown {
                AutoMode::Markdown(StreamAnsiRenderer::default())
            } else {
                AutoMode::Undecided {
                    buf: Vec::new(),
                    buf_bytes: 0,
                    nonempty_lines: 0,
                    seen_nonempty: false,
                    score: 0,
                }
            },
            pending: String::new(),
        }
    }

    /// 喂入一段原始文本，返回当前可立即输出的字节串。
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        match &mut self.mode {
            AutoMode::Passthrough => return chunk.to_owned(),
            AutoMode::Markdown(r) => return r.push(chunk),
            AutoMode::Undecided { .. } => {}
        }

        // 若本块包含 ANSI 转义字节，立刻冲刷已有缓冲并切换为原样透传。
        if chunk.as_bytes().contains(&0x1B) {
            let mut out = self.switch_to_passthrough();
            out.push_str(chunk);
            return out;
        }

        self.pending.push_str(chunk);
        let mut out = String::new();
        while let Some(nl) = self.pending.find('\n') {
            let raw_line = self.pending[..=nl].to_owned();
            self.pending.drain(..=nl);
            self.feed_complete_line(raw_line, &mut out);
            if !matches!(self.mode, AutoMode::Undecided { .. }) {
                if !self.pending.is_empty() {
                    let rest = std::mem::take(&mut self.pending);
                    match &mut self.mode {
                        AutoMode::Passthrough => out.push_str(&rest),
                        AutoMode::Markdown(r) => out.push_str(&r.push(&rest)),
                        AutoMode::Undecided { .. } => unreachable!(),
                    }
                }
                break;
            }
        }
        // 单行超长输出（如无换行的压缩 JSON/大文本）超过缓冲上限时立刻原样透传，避免无界内存增长。
        if matches!(self.mode, AutoMode::Undecided { .. })
            && self.pending.len() >= AUTO_DETECT_MAX_BYTES
        {
            out.push_str(&self.switch_to_passthrough());
        }
        out
    }

    /// EOF 时冲刷全部缓冲内容。
    pub(crate) fn flush(&mut self) -> String {
        match &mut self.mode {
            AutoMode::Passthrough => std::mem::take(&mut self.pending),
            AutoMode::Markdown(r) => r.flush(true),
            AutoMode::Undecided { .. } => {
                if !self.pending.is_empty() {
                    let tail = std::mem::take(&mut self.pending);
                    let mut out = String::new();
                    self.feed_complete_line(tail, &mut out);
                    if !matches!(self.mode, AutoMode::Undecided { .. }) {
                        if let AutoMode::Markdown(r) = &mut self.mode {
                            out.push_str(&r.flush(true));
                        }
                        return out;
                    }
                }
                let score = match &self.mode {
                    AutoMode::Undecided { score, .. } => *score,
                    _ => 0,
                };
                if score >= 1 {
                    let mut out = self.switch_to_markdown();
                    if let AutoMode::Markdown(r) = &mut self.mode {
                        out.push_str(&r.flush(true));
                    }
                    out
                } else {
                    self.switch_to_passthrough()
                }
            }
        }
    }

    fn feed_complete_line(&mut self, raw_line: String, out: &mut String) {
        let trimmed_line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = trimmed_line.trim();
        let is_nonempty = !trimmed.is_empty();

        let (decision, add_score) = {
            let AutoMode::Undecided {
                seen_nonempty, ..
            } = &self.mode
            else {
                return;
            };
            if is_nonempty && !*seen_nonempty && looks_like_non_markdown_start(trimmed) {
                (-1i8, 0u8)
            } else if is_nonempty {
                (0i8, markdown_line_score(trimmed_line))
            } else {
                (0i8, 0u8)
            }
        };

        if let AutoMode::Undecided {
            buf,
            buf_bytes,
            nonempty_lines,
            seen_nonempty,
            score,
        } = &mut self.mode
        {
            *buf_bytes += raw_line.len();
            buf.push(raw_line);
            if is_nonempty {
                *seen_nonempty = true;
                *nonempty_lines += 1;
            }
            *score = score.saturating_add(add_score);

            if decision < 0 {
                out.push_str(&self.switch_to_passthrough());
            } else if *score >= 2 {
                out.push_str(&self.switch_to_markdown());
            } else if *nonempty_lines >= AUTO_DETECT_MAX_NONEMPTY_LINES
                || *buf_bytes >= AUTO_DETECT_MAX_BYTES
            {
                out.push_str(&self.switch_to_passthrough());
            }
        }
    }

    fn switch_to_passthrough(&mut self) -> String {
        let prev = std::mem::replace(&mut self.mode, AutoMode::Passthrough);
        let mut out = String::new();
        if let AutoMode::Undecided { buf, .. } = prev {
            for line in buf {
                out.push_str(&line);
            }
        }
        if !self.pending.is_empty() {
            out.push_str(&std::mem::take(&mut self.pending));
        }
        out
    }

    fn switch_to_markdown(&mut self) -> String {
        let prev = std::mem::replace(
            &mut self.mode,
            AutoMode::Markdown(StreamAnsiRenderer::default()),
        );
        let mut out = String::new();
        if let (AutoMode::Undecided { buf, .. }, AutoMode::Markdown(r)) = (prev, &mut self.mode) {
            for line in buf {
                out.push_str(&r.push(&line));
            }
        }
        out
    }
}

/// 识别首行即明确属于非 Markdown 的机器格式（JSON 对象/数组、unified diff）。
fn looks_like_non_markdown_start(trimmed: &str) -> bool {
    if trimmed.starts_with('{')
        || trimmed.starts_with("diff --git ")
        || trimmed.starts_with("--- a/")
    {
        return true;
    }
    // 仅把真正的 JSON 数组（如 `[`、`[{`、`["`、`[]`、`[1`、`[true`）视为非 Markdown，
    // 避免把 `[INFO] **Summary**` 或 `[Note]` 等常见前缀误判为 JSON。
    if let Some(after_bracket) = trimmed.strip_prefix('[') {
        let next = after_bracket.trim_start();
        return next.is_empty()
            || next.starts_with(['{', '[', '"', ']', '-'])
            || next.as_bytes().first().is_some_and(u8::is_ascii_digit)
            || next.starts_with("true")
            || next.starts_with("false")
            || next.starts_with("null");
    }
    false
}

/// 为单行计算 Markdown 信号分值（2 = 强块级结构，1 = 弱块级或行内语法，0 = 普通文本）。
fn markdown_line_score(line: &str) -> u8 {
    let mut probe = MdBlockState::default();
    match probe.classify_line(line) {
        MdLineKind::FenceStart { .. }
        | MdLineKind::Heading { .. }
        | MdLineKind::TableSeparator => 2,
        MdLineKind::Blockquote { alert: Some(_), .. } => 2,
        MdLineKind::ListItem { task: Some(_), .. } => 2,
        MdLineKind::Blockquote { text, .. } | MdLineKind::ListItem { text, .. } => {
            1 + u8::from(has_explicit_inline_markdown(text))
        }
        MdLineKind::Rule => 1,
        MdLineKind::FenceEnd | MdLineKind::CodeLine(_) => 0,
        MdLineKind::TableRow(body) | MdLineKind::Paragraph(body) => {
            u8::from(has_explicit_inline_markdown(body))
        }
    }
}

/// 判断行内是否存在显式 Markdown 语法（排除裸 URL 自动链接，防止普通日志误判）。
fn has_explicit_inline_markdown(body: &str) -> bool {
    let Some(inline) = parse_winc_inline(body) else {
        return false;
    };
    if !inline.images.is_empty() {
        return true;
    }
    let has_explicit_link_syntax = body.contains("](");
    inline.runs().any(|(range, style)| {
        if range.end <= INLINE_PREFIX_LEN {
            return false;
        }
        let non_link_md = style.has(MdStyle::STRONG)
            || style.has(MdStyle::EMPHASIS)
            || style.has(MdStyle::CODE)
            || style.has(MdStyle::STRIKE)
            || style.has(MdStyle::MARK)
            || style.has(MdStyle::UNDERLINE);
        non_link_md || (style.link > 0 && has_explicit_link_syntax)
    })
}

fn write_stdout_or_exit(writer: &mut impl Write, text: &str) -> Option<ExitCode> {
    if text.is_empty() {
        return None;
    }
    if let Err(err) = writer.write_all(text.as_bytes()) {
        return Some(if err.kind() == io::ErrorKind::BrokenPipe {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    let _ = writer.flush();
    None
}

/// 运行 `tinc md-render [--auto | --force]` 子命令：从 stdin 流式读取文本并按自动探测或强制模式渲染到 stdout。
pub(crate) fn run_md_render_cli(args: &[String]) -> ExitCode {
    let mut force = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "tinc md-render — Stream Markdown from stdin to ANSI terminal output\n\n\
                     Usage:\n  tinc md-render [--auto | --force]\n\n\
                     Options:\n  \
                       --auto    Auto-detect Markdown vs ANSI/JSON/plain text (default; passthrough if stdout is not a TTY)\n  \
                       --force   Force Markdown rendering even when stdout is not a TTY"
                );
                return ExitCode::SUCCESS;
            }
            "--force" => force = true,
            "--auto" => force = false,
            other => {
                eprintln!("tinc md-render: unknown option: {other}");
                return ExitCode::FAILURE;
            }
        }
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let stdout_is_tty = stdout.is_terminal();

    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    // 非 TTY 且未指定 --force：零开销原样透传（保护重定向/二次管道）。
    if !stdout_is_tty && !force {
        if let Err(err) = io::copy(&mut reader, &mut writer)
            && err.kind() != io::ErrorKind::BrokenPipe
        {
            return ExitCode::FAILURE;
        }
        let _ = writer.flush();
        return ExitCode::SUCCESS;
    }

    let mut stream = AutoMarkdownStream::new(force);
    let mut line_buf = Vec::new();
    loop {
        line_buf.clear();
        match reader.read_until(b'\n', &mut line_buf) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&line_buf);
                let out = stream.push(&text);
                if let Some(code) = write_stdout_or_exit(&mut writer, &out) {
                    return code;
                }
            }
            Err(_) => return ExitCode::FAILURE,
        }
    }

    let tail = stream.flush();
    write_stdout_or_exit(&mut writer, &tail).unwrap_or(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_pty::protocol::Marks;

    #[test]
    fn stream_ansi_renderer_formats_blocks_inline_and_osc8_links() {
        let mut r = StreamAnsiRenderer::default();
        let out = r.push(
            "## 标题\n- 使用 **粗体** 和 `cargo test` 以及 [Tinc](https://example.com)\n```rust\nlet x = **not_bold**;\n```\n",
        );
        assert!(out.contains("\x1b[1;36m标题\x1b[0m"));
        assert!(
            out.contains("\x1b[36m•\x1b[0m 使用 \x1b[1m粗体\x1b[0m 和 \x1b[36mcargo test\x1b[0m")
        );
        assert!(
            out.contains("\x1b]8;;https://example.com\x07\x1b[4;34mTinc\x1b]8;;\x07\x1b[0m")
        );
        // 代码块内部不做行内 `**` 解析
        assert!(out.contains("\x1b[36mlet x = **not_bold**;\x1b[0m"));

        // 标题内嵌行内代码后应恢复标题样式，不丢失外层颜色/粗体
        let mut h = StreamAnsiRenderer::default();
        let h_out = h.push("### Fix `foo` bug\n");
        assert!(h_out.contains("\x1b[1;34mFix \x1b[36mfoo\x1b[0m\x1b[1;34m bug\x1b[0m"));
    }

    #[test]
    fn stream_ansi_renderer_emits_osc133_for_h1_h2_headings_only() {
        let mut r = StreamAnsiRenderer::default();
        let mut block_open = true;
        let (out, opened) = r.push_with_osc133_headings(
            "## 第一节\n### 子标题\n正文\n```sh\n# code comment\n```\n# 第二节\n", &mut block_open,
        );
        assert!(opened);
        assert!(block_open);
        assert!(out.starts_with("\x1b]133;D;0\x07\x1b]133;A\x07\x1b[1;36m第一节\x1b[0m\x1b]133;B\x07\n\x1b]133;C\x07"));
        // 三级标题和代码块内的 `#` 注释不切分 OSC 133 区块
        assert_eq!(out.matches("\x1b]133;A\x07").count(), 2);
        assert_eq!(out.matches("\x1b]133;D;0\x07").count(), 2);
        assert!(out.contains("\x1b[1;34m子标题\x1b[0m"));
        assert!(out.contains("\x1b[36m# code comment\x1b[0m"));
    }

    #[test]
    fn stream_ansi_renderer_handles_winc_gfm_tables_tasks_alerts_emoji_and_cjk_emphasis() {
        let mut r = StreamAnsiRenderer::default();
        let md = concat!(
            "| 名称 | 状态 |\n",
            "| :--- | ---: |\n",
            "| **Tinc** | `OK` |\n",
            "\n",
            "- [x] 已完成任务 :rocket:\n",
            "- [ ] 待办任务 ==高亮==\n",
            "> [!WARNING]\n",
            "> 请注意 ***粗斜体*** 与 **中文（括号）** 文本\n",
        );
        let mut out = r.push(md);
        out.push_str(&r.flush(true));

        // Unicode 框线表格与对齐
        assert!(out.contains("┌"));
        assert!(out.contains("├"));
        assert!(out.contains("└"));
        assert!(out.contains("\x1b[1;36m名称\x1b[0m"));
        assert!(out.contains("\x1b[1mTinc\x1b[0m"));
        assert!(out.contains("\x1b[36mOK\x1b[0m"));

        // 任务列表、emoji 短码与 ==高亮==（由上游 winc-preview::markdown 提供）
        assert!(out.contains("\x1b[32m☑\x1b[0m 已完成任务 🚀"));
        assert!(out.contains("\x1b[2m☐\x1b[0m 待办任务 \x1b[43;30m高亮\x1b[0m"));

        // GFM 提示块、嵌套粗斜体与 Winc CJK 强调修正
        assert!(out.contains("▲ Warning"));
        assert!(out.contains("\x1b[1;3m粗斜体\x1b[0m"));
        assert!(out.contains("\x1b[1m中文（括号）\x1b[0m"));

        // 普通含管道符的命令行不会被误吞为表格
        let mut pipe_r = StreamAnsiRenderer::default();
        let pipe_out = pipe_r.push("ps aux | grep tinc\nnext line\n");
        assert!(pipe_out.contains("ps aux | grep tinc"));
        assert!(!pipe_out.contains("┌"));

        // 紧跟在表格后的列表项（即使包含 `|`）不会被误吞进表格
        let mut list_after_tbl = StreamAnsiRenderer::default();
        let lat_out = list_after_tbl.push(
            "| A | B |\n| --- | --- |\n| 1 | 2 |\n- run `ls | grep foo`\n",
        );
        assert!(lat_out.contains("└"));
        assert!(lat_out.contains("\x1b[36m•\x1b[0m run \x1b[36mls | grep foo\x1b[0m"));

        // `$HOME/$USER` 与 HTML 背景色均应完整保留（不吞掉 `$` 符号）
        let mut special = StreamAnsiRenderer::default();
        let sp_out = special.push(
            "path $HOME/$USER and <span style=\"background: #336699\">bg</span>\n",
        );
        assert!(sp_out.contains("$HOME/$\x1b[0mUSER"));
        assert!(sp_out.contains("\x1b[48;2;51;102;153mbg\x1b[0m"));
    }

    #[test]
    fn style_terminal_line_maps_cjk_columns_and_preserves_native_ansi() {
        let mut state = MdBlockState::default();
        let plain = Line {
            text: "中文 `code` 文本".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled = style_terminal_line(&plain, &mut state, false).expect("should style markdown");
        assert_eq!(styled.text, plain.text);
        // "中文 " 占 5 列（2+2+1），第 5 列为反引号（DIM），第 6 列为 `code`（Indexed(6)）
        assert!(
            styled
                .runs
                .iter()
                .any(|r| r.start == 5 && r.style.attrs.has(Attrs::DIM))
        );
        assert!(
            styled
                .runs
                .iter()
                .any(|r| r.start == 6 && r.style.fg == TermColor::Indexed(6))
        );

        // 软折行续行不触发块级标题/列表误判
        let wrapped_cont = Line {
            text: "# not a heading".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        assert!(style_terminal_line(&wrapped_cont, &mut state, true).is_none());

        // 已有原生 ANSI 样式的行直接跳过（返回 None）
        let native_ansi = Line {
            text: "## already colored".to_owned(),
            runs: vec![Run {
                start: 0,
                style: style_with(TermColor::Indexed(2), 0, Underline::None),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        assert!(style_terminal_line(&native_ansi, &mut state, false).is_none());
    }

    #[test]
    fn style_terminal_line_supports_tasks_alerts_tables_and_nested_emphasis() {
        let mut state = MdBlockState::default();

        // 任务列表 `[x]` 绿色加粗
        let task = Line {
            text: "- [x] **bold** task".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled_task = style_terminal_line(&task, &mut state, false).expect("task styled");
        assert_eq!(styled_task.text, task.text);
        assert!(
            styled_task
                .runs
                .iter()
                .any(|r| r.start == 2 && r.style.fg == TermColor::Indexed(2))
        );

        // GFM 提示块 `[!NOTE]` 蓝色加粗
        let alert = Line {
            text: "> [!NOTE] important".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled_alert = style_terminal_line(&alert, &mut state, false).expect("alert styled");
        assert_eq!(styled_alert.text, alert.text);
        assert!(styled_alert.runs.iter().any(|r| {
            r.start == 2 && r.style.fg == TermColor::Indexed(4) && r.style.attrs.has(Attrs::BOLD)
        }));

        // 表格行淡化 `|` 并高亮单元格内行内代码
        let row = Line {
            text: "| Name | `ok` |".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled_row = style_terminal_line(&row, &mut state, false).expect("table row styled");
        assert_eq!(styled_row.text, row.text);
        assert!(
            styled_row
                .runs
                .iter()
                .any(|r| r.start == 0 && r.style.attrs.has(Attrs::DIM))
        );
        assert!(
            styled_row
                .runs
                .iter()
                .any(|r| r.start == 10 && r.style.fg == TermColor::Indexed(6))
        );

        // 表格行单元格内含 `|` 的行内代码不会被误切分
        let code_pipe_row = Line {
            text: "| Cmd | `a | b` |".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled_cp =
            style_terminal_line(&code_pipe_row, &mut state, false).expect("code pipe row styled");
        assert!(
            styled_cp
                .runs
                .iter()
                .any(|r| r.start == 9 && r.style.fg == TermColor::Indexed(6))
        );

        // `**bold** :rocket:` 中的 emoji 短码不会被误标为 DIM 语法定界符
        let emoji_line = Line {
            text: "**bold** :rocket:".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled_emoji =
            style_terminal_line(&emoji_line, &mut state, false).expect("emoji line styled");
        assert!(
            !styled_emoji
                .runs
                .iter()
                .any(|r| r.start >= 9 && r.style.attrs.has(Attrs::DIM))
        );

        // 嵌套粗斜体 `***mix***` 同时拥有 BOLD 与 ITALIC
        let nested = Line {
            text: "***mix***".to_owned(),
            runs: vec![Run {
                start: 0,
                style: Style::default(),
            }],
            wrapped: false,
            marks: Marks::default(),
        };
        let styled_nested = style_terminal_line(&nested, &mut state, false).expect("nested styled");
        assert!(styled_nested.runs.iter().any(|r| {
            r.start == 3 && r.style.attrs.has(Attrs::BOLD) && r.style.attrs.has(Attrs::ITALIC)
        }));
    }

    #[test]
    fn auto_markdown_stream_detects_markdown_and_passes_through_ansi_json_and_plain() {
        // 1. 强 Markdown（标题 + 表格）首行即进入渲染模式
        let mut md = AutoMarkdownStream::default();
        let out = md.push("## Summary\n| A | B |\n| --- | --- |\n| 1 | 2 |\n");
        let tail = md.flush();
        let full = format!("{out}{tail}");
        assert!(full.contains("\x1b[1;36mSummary\x1b[0m"));
        assert!(full.contains("┌"));

        // 2. 单行短回复含行内代码：EOF 时触发渲染
        let mut short = AutoMarkdownStream::default();
        let s1 = short.push("Run `cargo test` now.\n");
        let s2 = short.flush();
        let s_full = format!("{s1}{s2}");
        assert!(s_full.contains("\x1b[36mcargo test\x1b[0m"));

        // 3. 原生 ANSI 彩色输出立即原样透传，不做二次解析
        let mut ansi = AutoMarkdownStream::default();
        let raw_ansi = "\x1b[32m## already colored\x1b[0m\n";
        let a_out = format!("{}{}", ansi.push(raw_ansi), ansi.flush());
        assert_eq!(a_out, raw_ansi);

        // 4. JSON 输出原样透传
        let mut json = AutoMarkdownStream::default();
        let raw_json = "{\"status\": \"ok\", \"msg\": \"**not_bold**\"}\n";
        let j_out = format!("{}{}", json.push(raw_json), json.flush());
        assert_eq!(j_out, raw_json);

        // 5. 纯文本日志（含裸 URL）原样透传，不误判为 Markdown
        let mut plain = AutoMarkdownStream::default();
        let raw_plain = "2026-12-19 INFO connected to https://example.com\n";
        let p_out = format!("{}{}", plain.push(raw_plain), plain.flush());
        assert_eq!(p_out, raw_plain);

        // 6. `[INFO] **Summary**` 不应被误判为 JSON 数组，应正常渲染 Markdown
        let mut bracket_md = AutoMarkdownStream::default();
        let bm_out = format!(
            "{}{}",
            bracket_md.push("[INFO] **Summary** with `code`\n"),
            bracket_md.flush()
        );
        assert!(bm_out.contains("\x1b[1mSummary\x1b[0m"));

        // 7. 含行内语法的列表项首行即达阈值立刻流式输出（无需等待后续行）
        let mut list_md = AutoMarkdownStream::default();
        let lm_out = list_md.push("- **重点**：运行 `cargo test`\n");
        assert!(lm_out.contains("\x1b[36m•\x1b[0m \x1b[1m重点\x1b[0m"));

        // 8. 无换行的超长单行输入超过上限时立即透传，避免无界缓冲
        let mut huge = AutoMarkdownStream::default();
        let huge_line = "x".repeat(AUTO_DETECT_MAX_BYTES + 16);
        let h_out = huge.push(&huge_line);
        assert_eq!(h_out, huge_line);
    }
}
