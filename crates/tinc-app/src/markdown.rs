//! 轻量零依赖流式 Markdown 解析与终端着色模块。
//!
//! 同时服务两处场景并共享同一套块级/行内识别逻辑：
//! 1. [`StreamAnsiRenderer`]：供 `tinc dsh-tty`（含交互模式与 `--once`）在 TTY 下将流式 Markdown
//!    实时渲染为标准 ANSI 样式与 OSC 8 可点击超链接；
//! 2. [`style_terminal_line`]：供 Tinc 终端视图层对「行内 `?` Agent 快捷指令」产出的纯文本
//!    OSC 133 命令块做无侵入的列对齐高亮（不改 `line.text` 字符与列宽，不覆盖原生 ANSI 配色）。

use winc_pty::protocol::{Attrs, Color as TermColor, Line, Run, Style, Underline};
use winc_pty::width::cells;

/// 多行 Markdown 块级解析状态（追踪围栏代码块）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MdBlockState {
    in_code_fence: bool,
    fence_char: u8,
    fence_len: usize,
}

/// 单行 Markdown 块级分类结果（均保留原始切片与前缀字节偏移，供 ANSI 输出与终端列着色共用）。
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
    /// 引用行（`> ...`）。
    Blockquote { prefix_bytes: usize, text: &'a str },
    /// 无序/有序列表项。
    ListItem {
        indent_bytes: usize,
        marker_end_bytes: usize,
        marker: &'a str,
        text: &'a str,
    },
    /// 普通正文行。
    Paragraph(&'a str),
}

impl MdBlockState {
    /// 当前是否正处于围栏代码块内部。
    #[inline]
    pub(crate) const fn in_code_fence(&self) -> bool {
        self.in_code_fence
    }

    /// 分类单行 Markdown 并推进围栏代码块状态。
    pub(crate) fn classify_line<'a>(&mut self, line: &'a str) -> MdLineKind<'a> {
        let trimmed_start = line.trim_start_matches(' ');
        let leading_spaces = line.len() - trimmed_start.len();

        if let Some((ch, len, rest)) = parse_fence(trimmed_start) {
            if !self.in_code_fence && leading_spaces <= 3 {
                self.in_code_fence = true;
                self.fence_char = ch;
                self.fence_len = len;
                return MdLineKind::FenceStart { lang: rest.trim() };
            }
            if self.in_code_fence
                && ch == self.fence_char
                && len >= self.fence_len
                && rest.trim().is_empty()
            {
                self.in_code_fence = false;
                self.fence_char = 0;
                self.fence_len = 0;
                return MdLineKind::FenceEnd;
            }
        }

        if self.in_code_fence {
            return MdLineKind::CodeLine(line);
        }

        if leading_spaces <= 3 {
            // 标题：`#`..`######` 后跟空格
            let hashes = trimmed_start.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) && trimmed_start.as_bytes().get(hashes) == Some(&b' ') {
                let prefix_bytes = leading_spaces + hashes + 1;
                return MdLineKind::Heading {
                    level: hashes as u8,
                    prefix_bytes,
                    text: &line[prefix_bytes..],
                };
            }

            // 水平分割线
            if is_horizontal_rule(trimmed_start) {
                return MdLineKind::Rule;
            }

            // 引用块
            if let Some(after_gt) = trimmed_start.strip_prefix('>') {
                let extra_space = usize::from(after_gt.starts_with(' '));
                let prefix_bytes = leading_spaces + 1 + extra_space;
                return MdLineKind::Blockquote {
                    prefix_bytes,
                    text: &line[prefix_bytes..],
                };
            }
        }

        // 无序列表 `- ` / `* ` / `+ `
        if let Some(first) = trimmed_start.as_bytes().first().copied()
            && matches!(first, b'-' | b'*' | b'+')
            && trimmed_start.as_bytes().get(1) == Some(&b' ')
        {
            let marker_end = leading_spaces + 2;
            return MdLineKind::ListItem {
                indent_bytes: leading_spaces,
                marker_end_bytes: marker_end,
                marker: &line[leading_spaces..leading_spaces + 1],
                text: &line[marker_end..],
            };
        }

        // 有序列表 `1. ` / `12. `
        let digits = trimmed_start
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if (1..=4).contains(&digits)
            && trimmed_start.as_bytes().get(digits) == Some(&b'.')
            && trimmed_start.as_bytes().get(digits + 1) == Some(&b' ')
        {
            let marker_end = leading_spaces + digits + 2;
            return MdLineKind::ListItem {
                indent_bytes: leading_spaces,
                marker_end_bytes: marker_end,
                marker: &line[leading_spaces..leading_spaces + digits + 1],
                text: &line[marker_end..],
            };
        }

        MdLineKind::Paragraph(line)
    }
}

fn parse_fence(s: &str) -> Option<(u8, usize, &str)> {
    let first = *s.as_bytes().first()?;
    if !matches!(first, b'`' | b'~') {
        return None;
    }
    let len = s.bytes().take_while(|&b| b == first).count();
    if len < 3 {
        return None;
    }
    let rest = &s[len..];
    // 反引号围栏的 info string 不能再包含反引号（避免误判行内代码 ```` ```foo``` ````）
    if first == b'`' && rest.as_bytes().contains(&b'`') {
        return None;
    }
    Some((first, len, rest))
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

/// 行内 Markdown 语义片段类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineKind {
    Plain,
    Bold,
    Italic,
    Code,
    Strike,
    Link,
}

/// 行内解析出的单个片段（记录原始切片字节范围与内容切片）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InlineSpan<'a> {
    pub kind: InlineKind,
    /// 整个语法片段（含外侧标记符号）在输入字符串中的字节范围。
    pub full_start: usize,
    pub full_end: usize,
    /// 可见正文在输入字符串中的字节范围。
    pub content_start: usize,
    pub content_end: usize,
    /// `Link` 时的目标 URL。
    pub url: Option<&'a str>,
}

/// 解析一行正文中的行内 Markdown 片段（支持 `` `code` ``、`**bold**`、`*italic*`、`~~strike~~`、`[text](url)`）。
pub(crate) fn parse_inline_spans(text: &str) -> Vec<InlineSpan<'_>> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut plain_start = 0usize;
    let mut i = 0usize;

    let flush_plain = |spans: &mut Vec<InlineSpan<'_>>, start: usize, end: usize| {
        if end > start {
            spans.push(InlineSpan {
                kind: InlineKind::Plain,
                full_start: start,
                full_end: end,
                content_start: start,
                content_end: end,
                url: None,
            });
        }
    };

    while i < len {
        // 1. 行内代码 `` `...` ``
        if bytes[i] == b'`'
            && let Some(rel_end) = text[i + 1..].find('`')
            && rel_end > 0
        {
            flush_plain(&mut spans, plain_start, i);
            let content_start = i + 1;
            let content_end = content_start + rel_end;
            let full_end = content_end + 1;
            spans.push(InlineSpan {
                kind: InlineKind::Code,
                full_start: i,
                full_end,
                content_start,
                content_end,
                url: None,
            });
            i = full_end;
            plain_start = i;
            continue;
        }

        // 2. 粗体 `**...**`
        if i + 2 < len
            && bytes[i] == b'*'
            && bytes[i + 1] == b'*'
            && bytes[i + 2] != b' '
            && let Some(rel_end) = text[i + 2..].find("**")
            && rel_end > 0
        {
            flush_plain(&mut spans, plain_start, i);
            let content_start = i + 2;
            let content_end = content_start + rel_end;
            let full_end = content_end + 2;
            spans.push(InlineSpan {
                kind: InlineKind::Bold,
                full_start: i,
                full_end,
                content_start,
                content_end,
                url: None,
            });
            i = full_end;
            plain_start = i;
            continue;
        }

        // 3. 删除线 `~~...~~`
        if i + 2 < len
            && bytes[i] == b'~'
            && bytes[i + 1] == b'~'
            && bytes[i + 2] != b' '
            && let Some(rel_end) = text[i + 2..].find("~~")
            && rel_end > 0
        {
            flush_plain(&mut spans, plain_start, i);
            let content_start = i + 2;
            let content_end = content_start + rel_end;
            let full_end = content_end + 2;
            spans.push(InlineSpan {
                kind: InlineKind::Strike,
                full_start: i,
                full_end,
                content_start,
                content_end,
                url: None,
            });
            i = full_end;
            plain_start = i;
            continue;
        }

        // 4. 斜体 `*...*`（排除 `**`、未闭合 `**` 的第二个 `*` 以及两侧带空格的乘号）
        if i + 1 < len
            && bytes[i] == b'*'
            && (i == 0 || bytes[i - 1] != b'*')
            && bytes[i + 1] != b'*'
            && bytes[i + 1] != b' '
            && let Some(rel_end) = text[i + 1..].find('*')
            && rel_end > 0
            && bytes[i + 1 + rel_end - 1] != b' '
        {
            flush_plain(&mut spans, plain_start, i);
            let content_start = i + 1;
            let content_end = content_start + rel_end;
            let full_end = content_end + 1;
            spans.push(InlineSpan {
                kind: InlineKind::Italic,
                full_start: i,
                full_end,
                content_start,
                content_end,
                url: None,
            });
            i = full_end;
            plain_start = i;
            continue;
        }

        // 5. 链接 `[text](https://...)`（label 内部不允许嵌套 `[` 或 `]`，避免吞掉前置 `[INFO]` 等方括号）
        if bytes[i] == b'['
            && let Some(rel_close) = text[i + 1..].find("](")
            && rel_close > 0
        {
            let content_start = i + 1;
            let content_end = content_start + rel_close;
            let label = &text[content_start..content_end];
            let url_start = content_end + 2;
            if !label.contains(['[', ']'])
                && let Some(rel_paren) = text[url_start..].find(')')
            {
                let url = &text[url_start..url_start + rel_paren];
                if (url.starts_with("https://") || url.starts_with("http://"))
                    && !url.bytes().any(|b| b <= b' ' || b == 0x7f)
                {
                    flush_plain(&mut spans, plain_start, i);
                    let full_end = url_start + rel_paren + 1;
                    spans.push(InlineSpan {
                        kind: InlineKind::Link,
                        full_start: i,
                        full_end,
                        content_start,
                        content_end,
                        url: Some(url),
                    });
                    i = full_end;
                    plain_start = i;
                    continue;
                }
            }
        }

        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    flush_plain(&mut spans, plain_start, len);
    spans
}

/// 供 `tinc dsh-tty` 使用的流式 Markdown → ANSI（+ OSC 8 超链接）渲染器。
#[derive(Default)]
pub(crate) struct StreamAnsiRenderer {
    state: MdBlockState,
    pending: String,
}

impl StreamAnsiRenderer {
    /// 喂入一段流式文本，返回所有已完整换行并渲染好的 ANSI 字符串。
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut out = String::new();
        while let Some(nl) = self.pending.find('\n') {
            let line = self.pending[..nl].trim_end_matches('\r');
            render_ansi_line(&mut self.state, line, &mut out);
            out.push('\n');
            self.pending.drain(..=nl);
        }
        out
    }

    /// 刷新尾部尚未换行的残余文本，并按需重置代码块状态（回合结束/切换输出模式时调用）。
    pub(crate) fn flush(&mut self, reset_state: bool) -> String {
        let mut out = String::new();
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            let trimmed = line.trim_end_matches('\r');
            render_ansi_line(&mut self.state, trimmed, &mut out);
        }
        if reset_state {
            self.state = MdBlockState::default();
        }
        out
    }
}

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
            MdLineKind::Blockquote { text, .. } => {
                let base = "\x1b[3m";
                out.push_str("\x1b[2m│ \x1b[0m");
                out.push_str(base);
                render_inline_ansi(text, base, out);
                out.push_str("\x1b[0m");
            }
            MdLineKind::ListItem {
                indent_bytes,
                marker,
                text,
                ..
            } => {
                for _ in 0..indent_bytes {
                    out.push(' ');
                }
                if marker.ends_with('.') {
                    out.push_str("\x1b[36m");
                    out.push_str(marker);
                    out.push_str("\x1b[0m ");
                } else {
                    out.push_str("\x1b[36m•\x1b[0m ");
                }
                render_inline_ansi(text, "", out);
            }
            MdLineKind::Paragraph(text) => {
                render_inline_ansi(text, "", out);
            }
        }
}

fn render_inline_ansi(text: &str, base_sgr: &str, out: &mut String) {
    let restore = |out: &mut String, reset: &str| {
        if base_sgr.is_empty() {
            out.push_str(reset);
        } else {
            out.push_str("\x1b[0m");
            out.push_str(base_sgr);
        }
    };
    for span in parse_inline_spans(text) {
        let content = &text[span.content_start..span.content_end];
        match span.kind {
            InlineKind::Plain => out.push_str(content),
            InlineKind::Bold => {
                out.push_str("\x1b[1m");
                out.push_str(content);
                restore(out, "\x1b[22m");
            }
            InlineKind::Italic => {
                out.push_str("\x1b[3m");
                out.push_str(content);
                restore(out, "\x1b[23m");
            }
            InlineKind::Code => {
                out.push_str("\x1b[36m");
                out.push_str(content);
                restore(out, "\x1b[39m");
            }
            InlineKind::Strike => {
                out.push_str("\x1b[9m");
                out.push_str(content);
                restore(out, "\x1b[29m");
            }
            InlineKind::Link => {
                if let Some(url) = span.url {
                    out.push_str("\x1b]8;;");
                    out.push_str(url);
                    out.push_str("\x07\x1b[4;34m");
                    out.push_str(content);
                    out.push_str("\x1b]8;;\x07");
                    restore(out, "\x1b[24;39m");
                } else {
                    out.push_str(content);
                }
            }
        }
    }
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

    // 按字节区间收集样式，最后映射为 `winc_pty` 所需的显示列号 `Run` 列表。
    let mut byte_styles: Vec<(usize, usize, Style)> = Vec::new();
    match kind {
        MdLineKind::FenceStart { .. } | MdLineKind::FenceEnd | MdLineKind::Rule => {
            byte_styles.push((0, text.len(), dim));
        }
        MdLineKind::CodeLine(_) => {
            byte_styles.push((0, text.len(), code_style));
        }
        MdLineKind::Heading {
            level,
            prefix_bytes,
            text: body,
        } => {
            byte_styles.push((0, prefix_bytes, dim));
            push_inline_byte_styles(body, prefix_bytes, heading_style(level), &mut byte_styles);
        }
        MdLineKind::Blockquote {
            prefix_bytes,
            text: body,
        } => {
            byte_styles.push((0, prefix_bytes, dim));
            let base = style_with(TermColor::Default, Attrs::ITALIC, Underline::None);
            push_inline_byte_styles(body, prefix_bytes, base, &mut byte_styles);
        }
        MdLineKind::ListItem {
            indent_bytes,
            marker_end_bytes,
            text: body,
            ..
        } => {
            let marker_style = style_with(TermColor::Indexed(6), Attrs::BOLD, Underline::None);
            byte_styles.push((indent_bytes, marker_end_bytes, marker_style));
            push_inline_byte_styles(body, marker_end_bytes, Style::default(), &mut byte_styles);
        }
        MdLineKind::Paragraph(body) => {
            let spans = parse_inline_spans(body);
            if spans.iter().all(|s| s.kind == InlineKind::Plain) {
                return None;
            }
            push_inline_spans_byte_styles(&spans, 0, Style::default(), &mut byte_styles);
        }
    }

    let runs = byte_styles_to_runs(text, &byte_styles);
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

fn push_inline_byte_styles(
    body: &str,
    offset: usize,
    base: Style,
    out: &mut Vec<(usize, usize, Style)>,
) {
    let spans = parse_inline_spans(body);
    push_inline_spans_byte_styles(&spans, offset, base, out);
}

fn push_inline_spans_byte_styles(
    spans: &[InlineSpan<'_>],
    offset: usize,
    base: Style,
    out: &mut Vec<(usize, usize, Style)>,
) {
    let dim = style_with(TermColor::Default, Attrs::DIM, Underline::None);
    for span in spans {
        let fs = offset + span.full_start;
        let fe = offset + span.full_end;
        let cs = offset + span.content_start;
        let ce = offset + span.content_end;
        if span.kind == InlineKind::Plain {
            if base != Style::default() && ce > cs {
                out.push((cs, ce, base));
            }
            continue;
        }
        let content_style = match span.kind {
            InlineKind::Bold => {
                let mut s = base;
                s.attrs.set(Attrs::BOLD, true);
                s
            }
            InlineKind::Italic => {
                let mut s = base;
                s.attrs.set(Attrs::ITALIC, true);
                s
            }
            InlineKind::Strike => {
                let mut s = base;
                s.attrs.set(Attrs::STRIKE, true);
                s
            }
            InlineKind::Code => style_with(TermColor::Indexed(6), 0, Underline::None),
            InlineKind::Link => style_with(TermColor::Indexed(4), 0, Underline::Single),
            InlineKind::Plain => unreachable!(),
        };
        if cs > fs {
            out.push((fs, cs, dim));
        }
        out.push((cs, ce, content_style));
        if fe > ce {
            out.push((ce, fe, dim));
        }
    }
}

/// 将有序非重叠的字节样式区间转换为以显示列号 `start` 递增的 [`Run`] 列表。
fn byte_styles_to_runs(text: &str, byte_styles: &[(usize, usize, Style)]) -> Vec<Run> {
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
    let mut style_idx = 0usize;

    push_run(0, default);
    for (ch, width) in cells(text) {
        while style_idx < byte_styles.len() && byte_styles[style_idx].1 <= byte_idx {
            style_idx += 1;
        }
        let style = if style_idx < byte_styles.len() && byte_idx >= byte_styles[style_idx].0 {
            byte_styles[style_idx].2
        } else {
            default
        };
        push_run(col, style);
        byte_idx += ch.len_utf8();
        col = col.saturating_add(width as u16);
    }
    runs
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
        assert!(out.contains("\x1b[36m•\x1b[0m 使用 \x1b[1m粗体\x1b[22m 和 \x1b[36mcargo test\x1b[39m"));
        assert!(out.contains("\x1b]8;;https://example.com\x07\x1b[4;34mTinc\x1b]8;;\x07\x1b[24;39m"));
        // 代码块内部不做行内 `**` 解析
        assert!(out.contains("\x1b[36mlet x = **not_bold**;\x1b[0m"));
        // 未闭合的 `**` 不会把第二个 `*` 误判为斜体起点
        let spans = parse_inline_spans("**unclosed and *italic*");
        assert!(spans.iter().any(|s| s.kind == InlineKind::Italic && &"**unclosed and *italic*"[s.content_start..s.content_end] == "italic"));
        // 前置普通 `[INFO]` 不会被后续 `[Tinc](url)` 跨段误吞
        let link_spans = parse_inline_spans("[INFO] see [Tinc](https://example.com)");
        assert!(link_spans.iter().any(|s| s.kind == InlineKind::Link && &"[INFO] see [Tinc](https://example.com)"[s.content_start..s.content_end] == "Tinc"));
        // 标题内嵌行内代码后应恢复标题样式，不丢失外层颜色/粗体
        let mut h = StreamAnsiRenderer::default();
        let h_out = h.push("### Fix `foo` bug\n");
        assert!(h_out.contains("\x1b[1;34mFix \x1b[36mfoo\x1b[0m\x1b[1;34m bug\x1b[0m"));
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
        assert!(styled
            .runs
            .iter()
            .any(|r| r.start == 5 && r.style.attrs.has(Attrs::DIM)));
        assert!(styled
            .runs
            .iter()
            .any(|r| r.start == 6 && r.style.fg == TermColor::Indexed(6)));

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
}
