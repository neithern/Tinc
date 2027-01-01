//! PTY 原始输出流中的 Markdown 旁路过滤器（OSC 7502 定界）。
//!
//! - 常规流量零开销直通；
//! - 遇到 `OSC 7502;md=start` 后，将后续文本交给进程内 `tinc-md` 流式渲染；
//! - 遇到 `OSC 7502;md=end`、替代屏幕进入或会话结束时收尾；
//! - 输出统一做了 `\n → \r\n` 规范化，避免终端表格/行首错位。

use tinc_md::{AutoMarkdownStream, TableWidthMode};

/// 远端/本地 `acp-tty` 或行内 Agent 输出进入 Markdown 过滤的起始标记。
pub const START_MARKER: &[u8] = b"\x1b]7502;md=start\x07";
/// 结束标记。
pub const END_MARKER: &[u8] = b"\x1b]7502;md=end\x07";
const ALT_SCREEN_ENTER: &[u8] = b"\x1b[?1049h";
const OSC133_PROMPT: &[u8] = b"\x1b]133;A";
const OSC133_DONE: &[u8] = b"\x1b]133;D";
const MAX_FILTER_PENDING_BYTES: usize = 4 << 20;

pub struct MdFilter {
    active: bool,
    pending: Vec<u8>,
    pending_text: Vec<u8>,
    renderer: Option<AutoMarkdownStream>,
    table_width: TableWidthMode,
    last_was_cr: bool,
}

impl Default for MdFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl MdFilter {
    /// 创建使用默认表格宽度的过滤器。
    pub const fn new() -> Self {
        Self {
            active: false,
            pending: Vec::new(),
            pending_text: Vec::new(),
            renderer: None,
            table_width: TableWidthMode::Fixed(72),
            last_was_cr: false,
        }
    }

    /// 同步终端列宽（resize 时调用；后续新 Markdown 块生效）。
    pub fn set_cols(&mut self, cols: u16) {
        let cols = usize::from(cols.max(20));
        self.table_width = TableWidthMode::Fixed(cols);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.set_table_width(self.table_width);
        }
    }

    /// 当前是否处于 Markdown 过滤态。
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 喂入 PTY 原始字节；通过 `sink` 输出最终要写入终端的字节（可能多次调用）。
    pub fn feed(&mut self, bytes: &[u8], sink: &mut impl FnMut(&[u8])) {
        if bytes.is_empty() {
            return;
        }
        if !self.active {
            // 常规流量快路径：没有 ESC 直接透传。
            if !self.pending.is_empty() {
                self.pending.extend_from_slice(bytes);
                self.scan_inactive(sink);
            } else if !bytes.contains(&0x1b) {
                sink(bytes);
            } else {
                self.pending.extend_from_slice(bytes);
                self.scan_inactive(sink);
            }
            return;
        }
        self.feed_active(bytes, sink);
    }

    fn scan_inactive(&mut self, sink: &mut impl FnMut(&[u8])) {
        while let Some(pos) = find_subslice(&self.pending, START_MARKER) {
            if pos > 0 {
                sink(&self.pending[..pos]);
            }
            self.pending.drain(..pos + START_MARKER.len());
            self.begin_active();
            self.scan_active_pending(sink);
        }
        // 保留可能跨 read 截断的起始标记前缀。
        let keep = trailing_marker_prefix_len(&self.pending, &[START_MARKER]);
        let emit = self.pending.len().saturating_sub(keep);
        if emit > 0 {
            sink(&self.pending[..emit]);
            self.pending.drain(..emit);
        }
    }

    fn begin_active(&mut self) {
        self.active = true;
        self.renderer = Some(AutoMarkdownStream::with_table_width(
            false,
            self.table_width,
        ));
        self.pending_text.clear();
        self.last_was_cr = false;
    }

    fn feed_active(&mut self, bytes: &[u8], sink: &mut impl FnMut(&[u8])) {
        self.pending.extend_from_slice(bytes);
        self.scan_active_pending(sink);
    }

    fn scan_active_pending(&mut self, sink: &mut impl FnMut(&[u8])) {
            let mut stop: Option<(usize, bool)> = None;
            for (marker, consumes) in [
                (END_MARKER, true),
                (ALT_SCREEN_ENTER, false),
                (OSC133_PROMPT, false),
                (OSC133_DONE, false),
            ] {
                if let Some(pos) = find_subslice(&self.pending, marker)
                    && stop.is_none_or(|(best, _)| pos < best)
                {
                    stop = Some((pos, consumes));
                }
            }
            if let Some((pos, consume_marker)) = stop {
                if pos > 0 {
                    let chunk = std::mem::take(&mut self.pending);
                    let before = &chunk[..pos];
                    self.push_text_bytes(before, sink);
                    self.pending = chunk[pos..].to_vec();
                }
                self.end_active(sink);
                if consume_marker {
                    let drop_len = END_MARKER.len();
                    self.pending.drain(..drop_len);
                }
                self.scan_inactive(sink);
                return;
            }
            let keep = trailing_marker_prefix_len(
                &self.pending,
                &[END_MARKER, ALT_SCREEN_ENTER, OSC133_PROMPT, OSC133_DONE],
            );
            let emit = self.pending.len().saturating_sub(keep);
            if emit > 0 {
                let chunk = std::mem::take(&mut self.pending);
                self.push_text_bytes(&chunk[..emit], sink);
                self.pending = chunk[emit..].to_vec();
            }
    }
    fn push_text_bytes(&mut self, bytes: &[u8], sink: &mut impl FnMut(&[u8])) {
        if bytes.is_empty() {
            return;
        }
        if self.pending_text.len().saturating_add(bytes.len()) > MAX_FILTER_PENDING_BYTES {
            // 防御异常输入：直接跳过渲染，按原样输出剩余内容。
            self.pending_text.extend_from_slice(bytes);
            let all = std::mem::take(&mut self.pending_text);
            self.renderer = None;
            self.active = false;
            let mut passthrough = all;
            sink(&passthrough);
            passthrough.clear();
            return;
        }
        self.pending_text.extend_from_slice(bytes);
        let (text, consumed) = {
            let rest = &self.pending_text;
            match std::str::from_utf8(rest) {
                Ok(valid) => (valid.to_owned(), rest.len()),
                Err(err) => {
                    let valid_len = err.valid_up_to();
                    if valid_len > 0 {
                        (
                            String::from_utf8_lossy(&rest[..valid_len]).into_owned(),
                            valid_len,
                        )
                    } else if err.error_len().is_some() {
                        ("\u{FFFD}".to_owned(), 1)
                    } else {
                        (String::new(), 0)
                    }
                }
            }
        };
        if consumed > 0 {
            self.pending_text.drain(..consumed);
        }
        if !text.is_empty() {
            let out = match self.renderer.as_mut() {
                Some(r) => r.push(&text),
                None => text,
            };
            self.emit_rendered(out.as_bytes(), sink);
        }
    }

    fn end_active(&mut self, sink: &mut impl FnMut(&[u8])) {
        if !self.active {
            return;
        }
        if !self.pending_text.is_empty() {
            let tail = String::from_utf8_lossy(&self.pending_text).into_owned();
            self.pending_text.clear();
            if let Some(r) = self.renderer.as_mut() {
                let out = format!("{}{}", r.push(&tail), r.flush());
                self.emit_rendered(out.as_bytes(), sink);
            }
        } else if let Some(r) = self.renderer.as_mut() {
            let out = r.flush();
            self.emit_rendered(out.as_bytes(), sink);
        }
        self.renderer = None;
        self.active = false;
    }

    fn emit_rendered(&mut self, bytes: &[u8], sink: &mut impl FnMut(&[u8])) {
        if bytes.is_empty() {
            return;
        }
        let mut out = Vec::with_capacity(bytes.len() + 16);
        for &b in bytes {
            if b == b'\n' && !self.last_was_cr {
                out.push(b'\r');
            }
            out.push(b);
            self.last_was_cr = b == b'\r';
        }
        sink(&out);
    }

    /// 会话 EOF/收尾时强制结束当前过滤块并输出尾部。
    pub fn finish(&mut self, sink: &mut impl FnMut(&[u8])) {
        if self.active {
            if !self.pending.is_empty() {
                let rem = std::mem::take(&mut self.pending);
                self.push_text_bytes(&rem, sink);
            }
            self.end_active(sink);
        } else if !self.pending.is_empty() {
            let rem = std::mem::take(&mut self.pending);
            sink(&rem);
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    if haystack.len() < needle.len() {
        return None;
    }
    let last_start = haystack.len() - needle.len();
    let mut i = 0usize;
    while i <= last_start {
        let rel = haystack[i..=last_start].iter().position(|&b| b == first)?;
        let pos = i + rel;
        if &haystack[pos + 1..pos + needle.len()] == rest {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}

fn trailing_marker_prefix_len(buf: &[u8], markers: &[&[u8]]) -> usize {
    let mut keep = 0usize;
    for &marker in markers {
        let max_len = (marker.len().saturating_sub(1)).min(buf.len());
        for len in (1..=max_len).rev() {
            if buf.ends_with(&marker[..len]) {
                keep = keep.max(len);
                break;
            }
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_plain_and_split_markers() {
        let mut f = MdFilter::new();
        let mut out = Vec::new();
        let src = b"hello \x1b]7502;md=start\x07# Hi\x1b]7502;md=end\x07 world";
        for chunk in [&src[..11], &src[11..25], &src[25..31], &src[31..]] {
            f.feed(chunk, &mut |b| out.extend_from_slice(b));
        }
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("hello "));
        assert!(text.contains("world"));
        assert!(text.contains("Hi"));
        assert!(!text.contains("7502"));
    }

    #[test]
    fn safety_exits_on_shell_prompt_after_interrupted_command() {
        let mut f = MdFilter::new();
        let mut out = Vec::new();
        f.feed(b"\x1b]7502;md=start\x07partial", &mut |b| out.extend_from_slice(b));
        assert!(f.is_active());
        f.feed(b"\x1b]133;A\x07\x1b]133;B\x07prompt", &mut |b| out.extend_from_slice(b));
        assert!(!f.is_active());
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("prompt"));
    }

    #[test]
    fn renders_heading_inside_markers() {
        let mut f = MdFilter::new();
        let mut out = Vec::new();
        f.feed(b"\x1b]7502;md=start\x07# Title\nbody\n\x1b]7502;md=end\x07", &mut |b| {
            out.extend_from_slice(b)
        });
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("Title"));
        assert!(!text.contains("# Title"));
        assert!(!text.contains("\x1b]7502"));
    }
}
