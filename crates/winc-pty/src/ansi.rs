//! 将 `winc-pty` 协议帧（[`Line`]、[`Frame`]、[`Modes`]、[`Cursor`]）编码为标准 ANSI 字节流。
//!
//! 同时供桌面端 `tinc capture --ansi` 与 `tinc-web` Headless 网关复用：
//! 服务端 `winc_pty::Terminal` 作为唯一 VT 解析真相源，本模块负责将网格快照与增量帧还原为
//! 兼容 `xterm.js` 等标准终端渲染器的紧凑 ANSI 序列。

use std::fmt::Write as _;

use crate::protocol::{Attrs, Color, Cursor, CursorShape, Frame, Line, Modes, Style, Underline};

/// 将单行终端内容及其样式段重建为携带 ANSI SGR 转义序列的文本。
pub fn line_to_ansi(line: &Line) -> String {
    let mut out = String::with_capacity(line.text.len() + 32);
    write_line_ansi(&mut out, line);
    out
}

/// 将单行终端内容及其样式段追加写入目标字符串缓冲（零额外外层分配）。
pub fn write_line_ansi(out: &mut String, line: &Line) {
    let text = line.trimmed();
    if text.is_empty()
        || line.runs.is_empty()
        || line.runs.iter().all(|r| r.style == Style::default())
    {
        out.push_str(text);
        return;
    }

    let mut col = 0usize;
    let mut run_idx = 0usize;
    let mut active = Style::default();
    for (ch, w) in crate::width::cells(text) {
        while run_idx + 1 < line.runs.len() && usize::from(line.runs[run_idx + 1].start) <= col {
            run_idx += 1;
        }
        let style = if usize::from(line.runs[run_idx].start) <= col {
            line.runs[run_idx].style
        } else {
            Style::default()
        };
        if style != active {
            push_sgr(out, style);
            active = style;
        }
        out.push(ch);
        col += w;
    }
    if active != Style::default() {
        out.push_str("\x1b[0m");
    }
}

fn push_color(params: &mut Vec<String>, c: Color, is_fg: bool) {
    match c {
        Color::Default => {}
        Color::Indexed(n) if n < 8 => {
            params.push(((if is_fg { 30 } else { 40 }) + n).to_string());
        }
        Color::Indexed(n) if n < 16 => {
            params.push(((if is_fg { 90 } else { 100 }) + (n - 8)).to_string());
        }
        Color::Indexed(n) => {
            params.push(if is_fg {
                format!("38;5;{n}")
            } else {
                format!("48;5;{n}")
            });
        }
        Color::Rgb(r, g, b) => {
            params.push(if is_fg {
                format!("38;2;{r};{g};{b}")
            } else {
                format!("48;2;{r};{g};{b}")
            });
        }
    }
}

fn push_sgr(out: &mut String, style: Style) {
    if style == Style::default() {
        out.push_str("\x1b[0m");
        return;
    }
    let mut params: Vec<String> = vec!["0".to_owned()];
    if style.attrs.has(Attrs::BOLD) {
        params.push("1".to_owned());
    }
    if style.attrs.has(Attrs::DIM) {
        params.push("2".to_owned());
    }
    if style.attrs.has(Attrs::ITALIC) {
        params.push("3".to_owned());
    }
    match style.attrs.underline() {
        Underline::None => {}
        Underline::Single => params.push("4".to_owned()),
        Underline::Double => params.push("4:2".to_owned()),
        Underline::Curly => params.push("4:3".to_owned()),
        Underline::Dotted => params.push("4:4".to_owned()),
        Underline::Dashed => params.push("4:5".to_owned()),
    }
    if style.attrs.has(Attrs::BLINK) {
        params.push("5".to_owned());
    }
    if style.attrs.has(Attrs::INVERSE) {
        params.push("7".to_owned());
    }
    if style.attrs.has(Attrs::HIDDEN) {
        params.push("8".to_owned());
    }
    if style.attrs.has(Attrs::STRIKE) {
        params.push("9".to_owned());
    }
    push_color(&mut params, style.fg, true);
    push_color(&mut params, style.bg, false);
    let _ = write!(out, "\x1b[{}m", params.join(";"));
}

/// 增量 `Frame -> ANSI` 编码器：跟踪上一帧的终端模式与光标，将 `History` 和 `Frame`
/// 编码为紧凑标准 ANSI 序列（支持全屏重连快照、增量脏行与滚屏推入回滚缓冲区）。
#[derive(Debug, Default, Clone)]
pub struct FrameAnsiEncoder {
    last_modes: Modes,
    last_cursor_shape: Option<(Option<CursorShape>, Option<bool>)>,
    last_cursor_visible: Option<bool>,
}

impl FrameAnsiEncoder {
    /// 创建全新的增量编码器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 生成连接初始化 / 断线重连时的全量 ANSI 快照（可选前置回滚历史 + 当前整屏 + 光标与模式）。
    pub fn encode_snapshot(
        &mut self,
        history: &[Line],
        screen: &[Line],
        cursor: Cursor,
        modes: Modes,
    ) -> Vec<u8> {
        self.last_modes = Modes::default();
        self.last_cursor_shape = None;
        self.last_cursor_visible = None;

        let mut out = String::with_capacity(
            (history.len() + screen.len()).saturating_mul(64) + 128,
        );
        // 重置终端至干净主屏并隐藏光标防闪烁。
        out.push_str("\x1b[?25l\x1b[0m\x1b[?1049l\x1b[2J\x1b[3J\x1b[H");

        if !history.is_empty() {
            for line in history {
                write_line_ansi(&mut out, line);
                out.push_str("\x1b[K\r\n");
            }
        }

        if modes.has(Modes::ALT_SCREEN) {
            out.push_str("\x1b[?1049h\x1b[2J\x1b[H");
            for (idx, line) in screen.iter().enumerate() {
                let _ = write!(out, "\x1b[{};1H\x1b[0m", idx + 1);
                write_line_ansi(&mut out, line);
                out.push_str("\x1b[K");
            }
        } else if !history.is_empty() {
            // 主屏带历史时按自然行序写入，使历史行无损滚入 scrollback，当前屏恰好落在视口 1..=rows。
            for (idx, line) in screen.iter().enumerate() {
                out.push_str("\x1b[0m");
                write_line_ansi(&mut out, line);
                out.push_str("\x1b[K");
                if idx + 1 < screen.len() {
                    out.push_str("\r\n");
                }
            }
        } else {
            for (idx, line) in screen.iter().enumerate() {
                let _ = write!(out, "\x1b[{};1H\x1b[0m", idx + 1);
                write_line_ansi(&mut out, line);
                out.push_str("\x1b[K");
            }
        }

        self.write_modes_diff(&mut out, modes);
        self.write_cursor(&mut out, cursor);
        out.into_bytes()
    }

    /// 将单帧增量 [`Frame`] 编码为 ANSI 字节流。
    pub fn encode_frame(&mut self, frame: &Frame) -> Vec<u8> {
        let mut out = String::with_capacity(frame.lines.len().saturating_mul(64) + 96);

        let was_alt = self.last_modes.has(Modes::ALT_SCREEN);
        let is_alt = frame.modes.has(Modes::ALT_SCREEN);

        // 先隐藏光标，避免整屏刷新或滚屏期间光标残影。
        out.push_str("\x1b[?25l");

        if was_alt != is_alt {
            if is_alt {
                out.push_str("\x1b[?1049h\x1b[2J\x1b[H");
            } else {
                out.push_str("\x1b[?1049l");
            }
        }

        if frame.full {
            out.push_str("\x1b[0m\x1b[2J\x1b[H");
        } else if frame.scroll > 0 && frame.rows > 0 {
            // 移到底行输出换行，让顶行自然进入 xterm.js 回滚缓冲区。
            let _ = write!(out, "\x1b[{};1H", frame.rows);
            for _ in 0..frame.scroll {
                out.push('\n');
            }
        }

        for (row, line) in &frame.lines {
            let _ = write!(out, "\x1b[{};1H\x1b[0m", usize::from(*row) + 1);
            write_line_ansi(&mut out, line);
            out.push_str("\x1b[K");
        }

        self.write_modes_diff(&mut out, frame.modes);
        self.write_cursor(&mut out, frame.cursor);
        out.into_bytes()
    }

    fn write_modes_diff(&mut self, out: &mut String, next: Modes) {
        const SYNC_MODES: &[(u32, u16)] = &[
            (Modes::APP_CURSOR, 1),
            (Modes::BRACKETED_PASTE, 2004),
            (Modes::FOCUS, 1004),
            (Modes::MOUSE_PRESS, 1000),
            (Modes::MOUSE_DRAG, 1002),
            (Modes::MOUSE_MOTION, 1003),
            (Modes::MOUSE_SGR, 1006),
            (Modes::ALT_SCROLL, 1007),
            (Modes::REVERSE, 5),
        ];
        for &(bit, dec) in SYNC_MODES {
            let prev_on = self.last_modes.has(bit);
            let next_on = next.has(bit);
            if prev_on != next_on {
                let _ = write!(out, "\x1b[?{dec}{}", if next_on { 'h' } else { 'l' });
            }
        }
        self.last_modes = next;
    }

    fn write_cursor(&mut self, out: &mut String, cursor: Cursor) {
        let shape_key = (cursor.shape, cursor.blink);
        if self.last_cursor_shape != Some(shape_key) {
            let code = match (cursor.shape, cursor.blink) {
                (None, None) => 0,
                (Some(CursorShape::Block) | None, Some(true)) => 1,
                (Some(CursorShape::Block) | None, Some(false) | None) => 2,
                (Some(CursorShape::Underline), Some(true)) => 3,
                (Some(CursorShape::Underline), Some(false) | None) => 4,
                (Some(CursorShape::Bar), Some(true)) => 5,
                (Some(CursorShape::Bar), Some(false) | None) => 6,
            };
            let _ = write!(out, "\x1b[{code} q");
            self.last_cursor_shape = Some(shape_key);
        }
        let _ = write!(
            out,
            "\x1b[{};{}H",
            usize::from(cursor.row) + 1,
            usize::from(cursor.col) + 1
        );
        if cursor.visible {
            out.push_str("\x1b[?25h");
        }
        self.last_cursor_visible = Some(cursor.visible);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Run;

    #[test]
    fn line_to_ansi_reconstructs_styles_and_wide_cells() {
        let mut attrs = Attrs::default();
        attrs.set(Attrs::BOLD, true);
        let line = Line {
            text: "中hi   ".to_owned(),
            runs: vec![
                Run {
                    start: 0,
                    style: Style {
                        fg: Color::Indexed(1),
                        attrs,
                        ..Style::default()
                    },
                },
                Run {
                    start: 2,
                    style: Style {
                        bg: Color::Rgb(10, 20, 30),
                        ..Style::default()
                    },
                },
            ],
            ..Line::default()
        };
        assert_eq!(line_to_ansi(&line), "\x1b[0;1;31m中\x1b[0;48;2;10;20;30mhi\x1b[0m");
    }

    #[test]
    fn encoder_emits_snapshot_scroll_and_alt_screen_transitions() {
        let mut enc = FrameAnsiEncoder::new();
        let hist = vec![Line {
            text: "old line".to_owned(),
            ..Line::default()
        }];
        let screen = vec![Line {
            text: "prompt $ ".to_owned(),
            ..Line::default()
        }];
        let snap = String::from_utf8(enc.encode_snapshot(
            &hist,
            &screen,
            Cursor {
                row: 0,
                col: 9,
                visible: true,
                ..Cursor::default()
            },
            Modes::default(),
        ))
        .unwrap();
        assert!(snap.contains("old line\x1b[K\r\n"));
        assert!(snap.contains("prompt $\x1b[K"));
        assert!(snap.contains("\x1b[1;10H\x1b[?25h"));

        // 切换到备选屏 + 括号粘贴模式
        let mut alt_modes = Modes::default();
        alt_modes.set(Modes::ALT_SCREEN, true);
        alt_modes.set(Modes::BRACKETED_PASTE, true);
        let alt = String::from_utf8(enc.encode_frame(&Frame {
            cols: 80,
            rows: 24,
            full: true,
            scroll: 0,
            lines: vec![(
                0,
                Line {
                    text: "vim".to_owned(),
                    ..Line::default()
                },
            )],
            cursor: Cursor {
                row: 0,
                col: 3,
                visible: true,
                ..Cursor::default()
            },
            modes: alt_modes,
            ..Frame::default()
        }))
        .unwrap();
        assert!(alt.contains("\x1b[?1049h"));
        assert!(alt.contains("\x1b[?2004h"));
        assert!(alt.contains("vim\x1b[K"));

        // 增量滚动一行
        let scrolled = String::from_utf8(enc.encode_frame(&Frame {
            cols: 80,
            rows: 24,
            full: false,
            scroll: 2,
            lines: vec![(
                23,
                Line {
                    text: "new bottom".to_owned(),
                    ..Line::default()
                },
            )],
            cursor: Cursor {
                row: 23,
                col: 10,
                visible: true,
                ..Cursor::default()
            },
            modes: alt_modes,
            ..Frame::default()
        }))
        .unwrap();
        assert!(scrolled.contains("\x1b[24;1H\n\n"));
        assert!(scrolled.contains("\x1b[24;1H\x1b[0mnew bottom\x1b[K"));
    }
}
