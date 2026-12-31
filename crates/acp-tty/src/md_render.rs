//! 基于内化 `crates/acp-tty/src/upstream/markdown` 的终端 Markdown 渲染模块。
//!
//! 完整复用 Winc 的 `CommonMark` + GFM 解析器（表格、任务列表、删除线、脚注、`> [!NOTE]` 提示块、
//! 自动链接、emoji 短码、`==高亮==`、CJK 强调修正、内联 HTML 及 `SourceMap`），同时服务两处场景：
//! 1. [`StreamAnsiRenderer`]：供 `acp-tty`（含交互模式与 `--once`）在 TTY 下将流式 Markdown
//!    渲染为 ANSI 样式、Unicode 框线对齐表格、任务勾选框、GFM 提示块与 OSC 8 可点击超链接；
//! 2. [`style_terminal_line`]：供 Tinc 终端视图层对「行内 `?` Agent 快捷指令」产出的纯文本
//!    OSC 133 命令块做无侵入的列对齐高亮（绝不修改 `line.text` 字符与列宽，不覆盖原生 ANSI 配色）。

use std::io::{self, BufRead, IsTerminal, Write};
use std::process::ExitCode;

use winc_core::text::fence::{info_at, language_in_info};
use crate::upstream_md::markdown::{self, Alert, Align, Block, IMAGE_MARK, Inline, Style as MdStyle};
use winc_pty::width::cells;

/// 内联解析使用的 ASCII 段落前缀（避免把剥离后的行内文本误判为标题/列表/缩进代码块）。
const INLINE_PREFIX: &str = "a ";
const INLINE_PREFIX_LEN: usize = INLINE_PREFIX.len();

/// GFM 表格宽度限制策略（单元格过长时自动换行，不破坏框线对齐）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TableWidthMode {
    /// 自动查询当前终端列宽；非 TTY 回退 72 列。
    #[default]
    Auto,
    /// 固定可用终端列宽；`0` 等价于不限制。
    Fixed(usize),
    /// 不限制表格宽度（保留自然列宽）。
    Unlimited,
}

impl TableWidthMode {
    fn max_width(self) -> Option<usize> {
        match self {
            Self::Auto => Some(crate::osc::terminal_cols()),
            Self::Fixed(0) | Self::Unlimited => None,
            Self::Fixed(cols) => Some(cols),
        }
    }
}

const TABLE_COL_MIN_WIDTH: usize = 2;
const TABLE_COL_DEFAULT_WIDTH: usize = 3;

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

/// 供 `acp-tty` 使用的流式 Markdown → ANSI（+ OSC 8 超链接 + Unicode 框线表格）渲染器。
#[derive(Default)]
pub(crate) struct StreamAnsiRenderer {
    state: MdBlockState,
    pending: String,
    table_buf: Vec<String>,
    table_width: TableWidthMode,
}

impl StreamAnsiRenderer {
    /// 使用指定的表格宽度策略创建渲染器。
    pub(crate) fn with_table_width(table_width: TableWidthMode) -> Self {
        Self {
            table_width,
            ..Self::default()
        }
    }

    /// 喂入一段流式文本，返回所有已完整换行并渲染好的 ANSI 字符串。
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut out = String::new();
        while let Some(nl) = self.pending.find('\n') {
            let line = self.pending[..nl].trim_end_matches('\r').to_owned();
            self.pending.drain(..=nl);
            self.process_complete_line(line, &mut out);
        }
        out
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
                render_ansi_line(&mut self.state, trimmed, &mut out);
            }
        } else {
            self.flush_table_buf(&mut out);
        }
        if reset_state {
            self.state = MdBlockState::default();
        }
        out
    }

    fn process_complete_line(&mut self, line: String, out: &mut String) {
        if !self.state.in_code_fence() && is_table_candidate_line(&line) {
            self.table_buf.push(line);
            if self.table_buf.len() == 2 && !is_table_separator(&self.table_buf[1]) {
                let first = self.table_buf.remove(0);
                render_ansi_line(&mut self.state, &first, out);
                out.push('\n');
            }
            return;
        }
        self.flush_table_buf(out);
        render_ansi_line(&mut self.state, &line, out);
        out.push('\n');
    }

    fn flush_table_buf(&mut self, out: &mut String) {
        if self.table_buf.is_empty() {
            return;
        }
        let lines = std::mem::take(&mut self.table_buf);
        if lines.len() >= 2 && lines.iter().any(|l| is_table_separator(l)) {
            let joined = lines.join("\n");
            if render_gfm_table_ansi(&joined, out, self.table_width) {
                return;
            }
        }
        for line in &lines {
            render_ansi_line(&mut self.state, line, out);
            out.push('\n');
        }
    }
}

/// 渲染单行 Markdown。
fn render_ansi_line(state: &mut MdBlockState, line: &str, out: &mut String) {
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
            out.push_str(color);
            render_inline_ansi(text, color, out);
            out.push_str("\x1b[0m");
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
}

/// 表格单元格中一行渲染结果：带 ANSI/OSC 8 样式文本与可见显示列宽。
struct TableCellLine {
    text: String,
    width: usize,
}

/// 单元格多行换行构造器：按列宽逐字符折行，并保持每行独立闭合 ANSI/OSC 8 与表头底色。
struct TableCellBuilder<'a> {
    base_sgr: &'a str,
    max_width: usize,
    lines: Vec<TableCellLine>,
}

impl<'a> TableCellBuilder<'a> {
    fn new(base_sgr: &'a str, max_width: usize) -> Self {
        let mut this = Self {
            base_sgr,
            max_width: max_width.max(1),
            lines: Vec::new(),
        };
        this.new_line();
        this
    }

    fn new_line(&mut self) {
        let mut text = String::new();
        if !self.base_sgr.is_empty() {
            text.push_str(self.base_sgr);
        }
        self.lines.push(TableCellLine { text, width: 0 });
    }

    fn current_width(&self) -> usize {
        self.lines.last().map_or(0, |line| line.width)
    }

    fn append_inline(&mut self, inline: &Inline, skip_bytes: usize) {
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
            if slice.contains(IMAGE_MARK) {
                let mut replaced = String::new();
                for ch in slice.chars() {
                    if ch == IMAGE_MARK {
                        if let Some(img) = inline.images.get(img_idx)
                            && !img.alt.is_empty()
                        {
                            replaced.push_str(&img.alt);
                        }
                        img_idx += 1;
                    } else {
                        replaced.push(ch);
                    }
                }
                if !replaced.is_empty() {
                    self.append_styled(&replaced, inline, style);
                }
            } else if style.has(MdStyle::NOTE) {
                let mut decorated = String::with_capacity(slice.len() + 2);
                decorated.push('[');
                decorated.push_str(slice);
                decorated.push(']');
                self.append_styled(&decorated, inline, style);
            } else if style.has(MdStyle::MATH) {
                let mut decorated = String::with_capacity(slice.len() + 2);
                decorated.push('$');
                decorated.push_str(slice);
                decorated.push('$');
                self.append_styled(&decorated, inline, style);
            } else {
                self.append_styled(slice, inline, style);
            }
        }
    }

    fn append_styled(&mut self, text: &str, inline: &Inline, style: MdStyle) {
        // Markdown 表格单元格里的 `<br>` 会变成 `Inline::text` 中的硬换行 `\n`，
        // 必须在这里强制换行，不能把控制字符写进框线行。
        let mut rest = text;
        while let Some(nl) = rest.find('\n') {
            let part = &rest[..nl];
            if !part.is_empty() {
                self.append_styled_inline(part, inline, style);
            }
            self.new_line();
            rest = &rest[nl + 1..];
        }
        if !rest.is_empty() {
            self.append_styled_inline(rest, inline, style);
        }
    }

    fn append_styled_inline(&mut self, text: &str, inline: &Inline, style: MdStyle) {
        let mut rest = text;
        while !rest.is_empty() {
            let remaining = self.max_width.saturating_sub(self.current_width());
            if remaining == 0 {
                self.new_line();
                continue;
            }
            let (end, width) = split_by_display_width(rest, remaining);
            if end == 0 {
                if self.current_width() > 0 {
                    self.new_line();
                    continue;
                }
                let first_len = rest.chars().next().map_or(rest.len(), char::len_utf8);
                let chunk = &rest[..first_len];
                let width = display_width(chunk);
                self.push_chunk(chunk, inline, style, width);
                rest = &rest[first_len..];
                if !rest.is_empty() {
                    self.new_line();
                }
                continue;
            }
            let chunk = &rest[..end];
            self.push_chunk(chunk, inline, style, width);
            rest = &rest[end..];
            if !rest.is_empty() && self.current_width() >= self.max_width {
                self.new_line();
            }
        }
    }

    fn push_chunk(&mut self, chunk: &str, inline: &Inline, style: MdStyle, width: usize) {
        let base_sgr = self.base_sgr;
        if let Some(line) = self.lines.last_mut() {
            write_styled_chunk(&mut line.text, chunk, inline, style, base_sgr);
            line.width += width;
        }
    }

    fn finish(mut self) -> Vec<TableCellLine> {
        if self.lines.is_empty() {
            self.new_line();
        }
        if !self.base_sgr.is_empty() {
            for line in &mut self.lines {
                line.text.push_str("\x1b[0m");
            }
        }
        self.lines
    }
}

/// 把文本按可见显示列宽切分为尽量填满 `max_width` 的一段，返回（字节边界，显示宽度）。
fn split_by_display_width(text: &str, max_width: usize) -> (usize, usize) {
    if max_width == 0 {
        return (0, 0);
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for (ch, w) in cells(text) {
        if w > 0 && used + w > max_width {
            break;
        }
        used += w;
        end += ch.len_utf8();
    }
    (end, used)
}

/// 把一段文本的显示宽度累计到当前行，并把超过硬换行 `\n` 的部分按新行重新计数。
fn add_inline_text_width(text: &str, current: &mut usize, max: &mut usize) {
    let mut parts = text.split('\n');
    if let Some(first) = parts.next() {
        *current += display_width(first);
    }
    for part in parts {
        *max = (*max).max(*current);
        *current = display_width(part);
    }
}

/// 计算单列自然宽度（所有行中该列单元格的最大可见宽度，含 `<br>` 硬换行）。
fn inline_display_width(inline: &Inline, skip_bytes: usize) -> usize {
    let mut current = 0usize;
    let mut max = 0usize;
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
        if slice.contains(IMAGE_MARK) {
            for ch in slice.chars() {
                if ch == IMAGE_MARK {
                    if let Some(img) = inline.images.get(img_idx)
                        && !img.alt.is_empty()
                    {
                        add_inline_text_width(&img.alt, &mut current, &mut max);
                    }
                    img_idx += 1;
                } else {
                    let mut b = [0u8; 4];
                    let encoded = ch.encode_utf8(&mut b);
                    if ch == '\n' {
                        max = max.max(current);
                        current = 0;
                    } else {
                        current += display_width(encoded);
                    }
                }
            }
        } else if style.has(MdStyle::NOTE) || style.has(MdStyle::MATH) {
            let mut decorated = String::with_capacity(slice.len() + 2);
            decorated.push(if style.has(MdStyle::NOTE) { '[' } else { '$' });
            decorated.push_str(slice);
            decorated.push(if style.has(MdStyle::NOTE) { ']' } else { '$' });
            add_inline_text_width(&decorated, &mut current, &mut max);
        } else {
            add_inline_text_width(slice, &mut current, &mut max);
        }
    }
    max.max(current)
}

/// 根据终端最大宽度分配各列宽度：优先保留窄列自然宽度，仅收缩长列；
/// 放不下最小列宽时返回 `None`，让调用方退化为普通文本行。
fn allocate_table_widths(natural: &[usize], max_width: Option<usize>) -> Option<Vec<usize>> {
    let col_count = natural.len();
    let Some(limit) = max_width else {
        return Some(natural.to_vec());
    };
    let overhead = col_count.checked_mul(3)?.checked_add(1)?;
    let budget = limit.saturating_sub(overhead);
    if budget < col_count.checked_mul(TABLE_COL_MIN_WIDTH)? {
        return None;
    }
    if natural.iter().sum::<usize>() <= budget {
        return Some(natural.to_vec());
    }

    let mut widths = vec![TABLE_COL_MIN_WIDTH; col_count];
    let mut remaining = budget - TABLE_COL_MIN_WIDTH * col_count;
    let demands: Vec<usize> = natural
        .iter()
        .map(|&w| w.saturating_sub(TABLE_COL_MIN_WIDTH))
        .collect();
    let mut order: Vec<usize> = (0..col_count).collect();
    order.sort_by_key(|&i| (demands[i], i));
    for (pos, &i) in order.iter().enumerate() {
        let active = col_count - pos;
        let share = remaining / active;
        if demands[i] <= share {
            widths[i] += demands[i];
            remaining -= demands[i];
        } else {
            for &j in &order[pos..] {
                widths[j] += share;
            }
            let leftover = remaining - share * active;
            for &j in order[pos..].iter().take(leftover) {
                widths[j] += 1;
            }
            break;
        }
    }
    Some(widths)
}

/// 直接复用上游 `winc_preview::markdown::parse` 解析 GFM 表格块并渲染为 Unicode 框线对齐表格。
///
/// 当指定最大宽度时，按列宽对单元格内容多行换行，保持框线与 ANSI 样式连续。
fn render_gfm_table_ansi(source: &str, out: &mut String, width_mode: TableWidthMode) -> bool {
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

    let mut natural = vec![TABLE_COL_DEFAULT_WIDTH; col_count];
    for row in &rows {
        for (col_idx, cell) in row.iter().enumerate() {
            if col_idx < col_count {
                natural[col_idx] = natural[col_idx].max(inline_display_width(cell, 0));
            }
        }
    }
    let Some(widths) = allocate_table_widths(&natural, width_mode.max_width()) else {
        return false;
    };

    let mut rendered_rows: Vec<Vec<Vec<TableCellLine>>> = Vec::with_capacity(rows.len());
    for (row_idx, row) in rows.iter().enumerate() {
        let is_head = has_header && row_idx == 0;
        let base = if is_head { "\x1b[1;36m" } else { "" };
        let mut rendered_cells = Vec::with_capacity(row.len());
        for (col_idx, cell) in row.iter().enumerate() {
            let col_w = widths.get(col_idx).copied().unwrap_or(TABLE_COL_DEFAULT_WIDTH);
            let mut builder = TableCellBuilder::new(base, col_w);
            builder.append_inline(cell, 0);
            rendered_cells.push(builder.finish());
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

    let write_row = |out: &mut String, row: &[Vec<TableCellLine>]| {
        let row_height = row.iter().map(Vec::len).max().unwrap_or(0).max(1);
        for line_idx in 0..row_height {
            out.push_str("\x1b[2m│\x1b[0m");
            for (i, &col_w) in widths.iter().enumerate() {
                let (styled, w) = row
                    .get(i)
                    .and_then(|lines| lines.get(line_idx))
                    .map_or(("", 0), |line| (line.text.as_str(), line.width));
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
        }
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

fn style_link_url(inline: &Inline, style: MdStyle) -> Option<&str> {
    (style.link > 0)
        .then(|| inline.links.get(usize::from(style.link - 1)).map(String::as_str))
        .flatten()
        .filter(|url| is_safe_link_url(url))
}

/// 写入一段样式的链接打开与 SGR 起始序列，返回是否应用了 SGR。
fn open_inline_style(
    out: &mut String,
    inline: &Inline,
    style: MdStyle,
    link_url: Option<&str>,
) -> bool {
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
            use std::fmt::Write as _;
            let _ = write!(out, "\x1b[38;2;{r};{g};{b}m");
            sgr_applied = true;
        }
        if style.background > 0
            && let Some(&[r, g, b, _]) = inline.colors.get(usize::from(style.background - 1))
        {
            use std::fmt::Write as _;
            let _ = write!(out, "\x1b[48;2;{r};{g};{b}m");
            sgr_applied = true;
        }
    }
    sgr_applied
}

fn close_inline_style(
    out: &mut String,
    link_url: Option<&str>,
    sgr_applied: bool,
    base_sgr: &str,
) {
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

fn write_styled_chunk(
    out: &mut String,
    text: &str,
    inline: &Inline,
    style: MdStyle,
    base_sgr: &str,
) {
    let link_url = style_link_url(inline, style);
    let sgr_applied = open_inline_style(out, inline, style, link_url);
    out.push_str(text);
    close_inline_style(out, link_url, sgr_applied, base_sgr);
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

        let link_url = style_link_url(inline, style);
        let sgr_applied = open_inline_style(out, inline, style, link_url);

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

        close_inline_style(out, link_url, sgr_applied, base_sgr);
    }

    width
}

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

/// 带自动格式探测的流式 Markdown 渲染器（供 `acp-tty md-render` 使用）。
///
/// - 检测到原生 ANSI 转义（`\x1b`）、JSON 对象/数组开头或 `diff --git` 立即原样透传；
/// - 命中强 Markdown 结构（围栏代码块、标题、GFM 表格分隔行、提示块、任务列表）或累计 ≥2 处
///   列表/引用/分割线/行内 Markdown 语法后，立即切换为 [`StreamAnsiRenderer`] 流式渲染；
/// - 若短回复在 EOF 时仍未满阈值但命中 ≥1 处 Markdown 语法（如单行 ``Run `cargo test`.``），
///   同样按 Markdown 渲染，纯文本则原样透传。
pub(crate) struct AutoMarkdownStream {
    mode: AutoMode,
    pending: String,
    table_width: TableWidthMode,
}

impl Default for AutoMarkdownStream {
    fn default() -> Self {
        Self::with_table_width(false, TableWidthMode::Auto)
    }
}

impl AutoMarkdownStream {
    /// 使用指定表格宽度策略创建流式探测渲染器。
    pub(crate) fn with_table_width(
        force_markdown: bool,
        table_width: TableWidthMode,
    ) -> Self {
        Self {
            mode: if force_markdown {
                AutoMode::Markdown(StreamAnsiRenderer::with_table_width(table_width))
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
            table_width,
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
        let table_width = self.table_width;
        let prev = std::mem::replace(
            &mut self.mode,
            AutoMode::Markdown(StreamAnsiRenderer::with_table_width(table_width)),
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

fn parse_table_width(value: &str) -> Option<TableWidthMode> {
    if value.eq_ignore_ascii_case("auto") {
        return Some(TableWidthMode::Auto);
    }
    let cols = value.parse::<usize>().ok()?;
    Some(if cols == 0 {
        TableWidthMode::Unlimited
    } else {
        TableWidthMode::Fixed(cols)
    })
}

/// 运行 `acp-tty md-render [--auto | --force] [--tty] [--width <auto|N>]` 子命令：
/// 从 stdin 流式读取文本并按自动探测或强制模式渲染到 stdout。
pub(crate) fn run_md_render_cli(args: &[String]) -> ExitCode {
    let mut force = false;
    let mut treat_as_tty = false;
    let mut width_override = None;
    let mut i = 0usize;
    while let Some(arg) = args.get(i).map(String::as_str) {
        match arg {
            "-h" | "--help" => {
                println!(
                    "acp-tty md-render — Stream Markdown from stdin to ANSI terminal output\n\n\
                     Usage:\n  acp-tty md-render [--auto | --tty | --force] [--width <auto|N>]\n\n\
                     Options:\n  \
                       --auto    Auto-detect Markdown vs ANSI/JSON/plain text (default; passthrough if stdout is not a TTY)\n  \
                       --tty     Auto-detect Markdown even when stdout is piped (used by tinc-pty remote filter)\n  \
                       --force   Force Markdown rendering even when stdout is not a TTY\n  \
                       --width   Table width in columns: auto, N, or 0 for unlimited (default: auto on TTY)"
                );
                return ExitCode::SUCCESS;
            }
            "--force" => force = true,
            "--tty" => treat_as_tty = true,
            "--auto" => force = false,
            "--width" => {
                let Some(value) = args.get(i + 1).map(String::as_str) else {
                    eprintln!("acp-tty md-render: --width requires a value");
                    return ExitCode::FAILURE;
                };
                let Some(mode) = parse_table_width(value) else {
                    eprintln!("acp-tty md-render: invalid --width value: {value}");
                    return ExitCode::FAILURE;
                };
                width_override = Some(mode);
                i += 1;
            }
            other => {
                if let Some(value) = other.strip_prefix("--width=") {
                    let Some(mode) = parse_table_width(value) else {
                        eprintln!("acp-tty md-render: invalid --width value: {value}");
                        return ExitCode::FAILURE;
                    };
                    width_override = Some(mode);
                } else {
                    eprintln!("acp-tty md-render: unknown option: {other}");
                    return ExitCode::FAILURE;
                }
            }
        }
        i += 1;
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let stdout_is_terminal = stdout.is_terminal();
    let stdout_is_tty = treat_as_tty || stdout_is_terminal;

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

    let table_width = width_override.unwrap_or(if stdout_is_terminal || treat_as_tty {
        TableWidthMode::Auto
    } else {
        TableWidthMode::Unlimited
    });
    let mut stream = AutoMarkdownStream::with_table_width(force, table_width);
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
    fn gfm_table_wraps_cells_to_width_and_preserves_styles_and_links() {
        let md = concat!(
            "| 项目 | 说明 |\n",
            "| :--- | :--- |\n",
            "| **Tinc** | 这是一个很长的中文说明 with `cargo test` and [link](https://example.com) end |\n",
        );
        let mut r = StreamAnsiRenderer::with_table_width(TableWidthMode::Fixed(42));
        let mut out = r.push(md);
        out.push_str(&r.flush(true));

        assert!(out.contains('┌') && out.contains('├') && out.contains('└'));
        assert!(out.lines().count() > 5, "expected wrapped table:\n{out}");
        for line in out.lines() {
            let plain = winc_pty::strip_ansi(line);
            let width = display_width(&plain);
            assert!(width <= 42, "line width {width} > 42: {line:?}\n{out}");
        }
        let open_links = out.matches("\x1b]8;;https://example.com\x07").count();
        let close_links = out.matches("\x1b]8;;\x07").count();
        assert!(open_links > 0, "missing link open in:\n{out}");
        assert_eq!(open_links, close_links, "unbalanced OSC 8 in:\n{out}");
        assert!(out.contains("\x1b[1mTinc\x1b[0m"), "lost bold style in:\n{out}");
        assert!(out.contains("\x1b[36m"), "lost code style in:\n{out}");
        let plain = winc_pty::strip_ansi(&out);
        assert!(plain.contains("Tinc"));
        assert!(plain.contains("中文说明"));
    }

    #[test]
    fn table_cell_wrap_preserves_cjk_width_and_closes_each_line_style() {
        let doc = markdown::parse("| 中文ab |\n| --- |");
        let Some((_, rows, _)) = doc.blocks.into_iter().find_map(|b| match b {
            Block::Table(a, r, h) => Some((a, r, h)),
            _ => None,
        }) else {
            panic!("expected table");
        };
        let cell = &rows[0][0];
        let mut builder = TableCellBuilder::new("", 4);
        builder.append_inline(cell, 0);
        let lines = builder.finish();
        assert_eq!(lines.iter().map(|l| l.width).collect::<Vec<_>>(), vec![4, 2]);
        for line in &lines {
            assert!(line.width <= 4);
            assert_eq!(display_width(&winc_pty::strip_ansi(&line.text)), line.width);
        }
        let joined: String = lines
            .iter()
            .map(|l| winc_pty::strip_ansi(&l.text).into_owned())
            .collect();
        assert_eq!(joined, "中文ab");

        // 表头 base_sgr 每行都应重新打开并在行尾关闭
        let mut header = TableCellBuilder::new("\x1b[1;36m", 2);
        header.append_inline(cell, 0);
        let header_lines = header.finish();
        assert_eq!(header_lines.len(), 3);
        for line in &header_lines {
            assert!(line.text.starts_with("\x1b[1;36m"), "line={:?}", line.text);
            assert!(line.text.ends_with("\x1b[0m"), "line={:?}", line.text);
            assert!(line.width <= 2);
        }
    }

    #[test]
    fn gfm_table_cell_hard_break_uses_multiline_row() {
        let md = "| A | B |\n| --- | --- |\n| x<br>y | z |\n";
        let mut r = StreamAnsiRenderer::with_table_width(TableWidthMode::Fixed(40));
        let mut out = r.push(md);
        out.push_str(&r.flush(true));
        assert_eq!(out.lines().count(), 6, "header + two body lines: {out}");
        assert!(out.contains('┌') && out.contains('└'));
        for line in out.lines() {
            assert!(!winc_pty::strip_ansi(line).is_empty());
            let width = display_width(&winc_pty::strip_ansi(line));
            assert!(width <= 40, "line width {width}: {line:?}");
        }
        let plain = winc_pty::strip_ansi(&out);
        assert!(plain.contains(" x "), "out={out}");
        assert!(plain.contains(" y "), "out={out}");
        // 每一条物理行只能是框线或单元格行，硬换行已被转化为多行单元格。
        assert!(out.lines().all(|line| line.starts_with("\x1b[2m│") || line.starts_with("\x1b[2m┌") || line.starts_with("\x1b[2m├") || line.starts_with("\x1b[2m└")));
    }

    #[test]
    fn gfm_table_falls_back_when_width_cannot_fit_minimum_columns() {
        let md = "| A | B | C | D | E | F |\n| --- | --- | --- | --- | --- | --- |\n| 1 | 2 | 3 | 4 | 5 | 6 |\n";
        let mut r = StreamAnsiRenderer::with_table_width(TableWidthMode::Fixed(20));
        let mut out = r.push(md);
        out.push_str(&r.flush(true));
        assert!(!out.contains('┌'), "must not draw misaligned box:\n{out}");
        assert!(out.contains("| A | B | C | D | E | F |"), "out={out}");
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
