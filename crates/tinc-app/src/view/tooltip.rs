//! 悬停工具提示模块（独立于编辑器业务，对齐 Winc `view/tooltip.rs` 样式与动画节奏）：
//! 统一处理顶栏按钮、Agent 面板按钮、设置页按钮与 OSC 7501 标签状态的延迟淡入与离开平滑淡出，
//! 以及 `⌘+悬停` 链接地址提示卡。

use crate::i18n::tr;
use cpui_render::{Font, Frame, Rect};

use super::*;
use crate::app::{App, Drag};
use crate::theme::RADIUS_ROW;

/// 工具提示单行高度（逻辑像素，与 Winc `view/tooltip.rs::TIP_LINE` 一致）。
pub(in crate::view) const TIP_LINE: f32 = 18.0;

/// 统一绘制当前活动层（设置浮层、Agent 侧栏或主窗口）的悬停工具提示。
pub(in crate::view) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    if !matches!(app.pointer.drag, Drag::None) {
        return;
    }

    // 主窗口下的即时提示：`⌘+悬停` 链接地址卡。
    if !app.settings.open
        && let Some(link) = app.tabs_state.header_state.hover_state.hover_link.clone()
        && app
            .tabs_state.tabs
            .get(app.tabs_state.active)
            .is_some_and(|tab| tab.id == link.tab)
    {
        let lh = app.theme_state.fonts.terminal_line_height;
        let anchor = Rect::new(app.pointer.input_state.mouse.0 - 8.0, app.pointer.input_state.mouse.1 - lh * 0.5, 16.0, lh);
        let hint = if cfg!(target_os = "macos") {
            tr("⌘ 点击打开", "⌘+Click to open")
        } else {
            tr("Ctrl+点击打开", "Ctrl+Click to open")
        };
        draw_card(app, frame, anchor, &link.label, Some(hint), 1.0);
        return;
    }

    // 鼠标离开目标后在原位置平滑淡出。
    if let Some((rect, label, shortcut, at)) = &app.tabs_state.header_state.hover_state.tooltip.leaving {
        let opacity = app.tooltip_fade_out(*at);
        if opacity > 0.01 {
            draw_card(app, frame, *rect, label, shortcut.as_deref(), opacity);
        }
    }

    // 按钮与 OSC 7501 标签状态统一走同一套延迟淡入状态机。
    let opacity = app.tooltip_opacity();
    if opacity <= 0.01 {
        return;
    }
    let Some((rect, label, shortcut)) = app.active_tooltip() else {
        return;
    };
    app.tabs_state.header_state.hover_state.tooltip.shown = true;
    draw_card(app, frame, rect, &label, shortcut.as_deref(), opacity);
    app.tabs_state.header_state.hover_state.tooltip.last = Some((rect, label, shortcut));
}

/// 绘制单个工具提示卡片：基础单行高 26px、左右留白 10px、快捷键右对齐间距 16px，居中贴在锚点下方 6px
/// （下方放不下时自动翻到上方）。无快捷键的长文案（如设置说明）自动折行，最多展示 6 行。
pub(in crate::view) fn draw_card(
    app: &App,
    frame: &mut Frame<'_>,
    button: Rect,
    label: &str,
    shortcut: Option<&str>,
    opacity: f32,
) {
    let (win_w, win_h) = app.window_host.window_geometry.window_size;
    draw_card_with_placement(
        app,
        frame,
        TooltipCardSpec {
            label,
            shortcut,
            opacity,
            max_width_cap: 420.0,
            max_lines_cap: 6,
        },
        |width, height| {
            let x = (button.x + (button.w - width) / 2.0).clamp(4.0, (win_w - width - 4.0).max(4.0));
            let down = button.bottom() + 6.0;
            let y = if down + height <= win_h {
                down
            } else {
                (button.y - 6.0 - height).max(4.0)
            };
            (x, y)
        },
    );
}

/// 在锚点左侧绘制同款工具提示卡片（垂直居中对齐锚点，供 Agent 右侧会话历史跳转条悬停单条预览复用）。
pub(in crate::view) fn draw_card_left_of(
    app: &App,
    frame: &mut Frame<'_>,
    anchor: Rect,
    label: &str,
    opacity: f32,
) {
    let (_, win_h) = app.window_host.window_geometry.window_size;
    let max_w = (anchor.x - 16.0).clamp(100.0, 320.0);
    draw_card_with_placement(
        app,
        frame,
        TooltipCardSpec {
            label,
            shortcut: None,
            opacity,
            max_width_cap: max_w,
            max_lines_cap: 3,
        },
        |width, height| {
            let x = (anchor.x - 6.0 - width).max(6.0);
            let y = (anchor.y + (anchor.h - height) * 0.5)
                .clamp(6.0, (win_h - height - 6.0).max(6.0));
            (x, y)
        },
    );
}

struct TooltipCardSpec<'a> {
    label: &'a str,
    shortcut: Option<&'a str>,
    opacity: f32,
    max_width_cap: f32,
    max_lines_cap: usize,
}

fn draw_card_with_placement(
    app: &App,
    frame: &mut Frame<'_>,
    spec: TooltipCardSpec<'_>,
    place: impl FnOnce(f32, f32) -> (f32, f32),
) {
    let TooltipCardSpec {
        label,
        shortcut,
        opacity,
        max_width_cap,
        max_lines_cap,
    } = spec;
    let p = &*app.theme_state.palette;
    let font = Font::ui(app.theme_state.fonts.ui_small);
    let (win_w, win_h) = app.window_host.window_geometry.window_size;
    let shortcut_w = shortcut.map_or(0.0, |s| frame.measure(font, s));
    let extra = if shortcut.is_some() { 16.0 + shortcut_w } else { 0.0 };
    let max_label_w = (win_w - 36.0 - extra).clamp(80.0, max_width_cap);
    let lines: Vec<String> = if shortcut.is_none() && frame.measure(font, label) > max_label_w {
        let mut measure = |s: &str| frame.measure(font, s);
        let mut lines = wrap_tooltip_lines(label, max_label_w, &mut measure);
        let max_lines = (((win_h - 16.0) / TIP_LINE).floor() as usize).clamp(1, max_lines_cap);
        if lines.len() > max_lines {
            lines.truncate(max_lines);
            if let Some(last) = lines.last_mut() {
                *last = truncate_end(frame, last, app.theme_state.fonts.ui_small, max_label_w).into_owned();
            }
        }
        lines
    } else {
        vec![truncate_end(frame, label, app.theme_state.fonts.ui_small, max_label_w).into_owned()]
    };
    let label_w = lines.iter().map(|line| frame.measure(font, line)).fold(0.0_f32, f32::max);
    let width = (label_w + extra + 20.0).ceil();
    let height = 8.0 + TIP_LINE * lines.len() as f32;
    let (x, y) = place(width, height);
    let rect = Rect::new(x.round(), y.round(), width, height);

    frame.with_opacity(opacity, |frame| {
        draw_card_frame(frame, p, rect, RADIUS_ROW);
        frame.rounded(rect, RADIUS_ROW, p.popup_bg.alpha(1.0));
        for (i, line) in lines.iter().enumerate() {
            let row = Rect::new(rect.x, rect.y + 4.0 + i as f32 * TIP_LINE, rect.w, TIP_LINE);
            ui_text_small(frame, app, rect.x + 10.0, row, line, p.text, rect);
        }
        if let Some(key) = shortcut {
            let row = Rect::new(rect.x, rect.y + 4.0, rect.w, TIP_LINE);
            let sx = rect.right() - 10.0 - shortcut_w;
            ui_text_small(frame, app, sx, row, key, p.text_dim, rect);
        }
    });
}

/// 按字符宽度折行（保留显式换行）；仅用于悬停提示卡，宽字符/emoji 由 `measure` 统一计量。
fn wrap_tooltip_lines(
    label: &str,
    max_w: f32,
    measure: &mut dyn FnMut(&str) -> f32,
) -> Vec<String> {
    let mut out = Vec::new();
    for para in label.split('\n') {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        if measure(para) <= max_w {
            out.push(para.to_owned());
            continue;
        }
        let mut cur = String::new();
        for ch in para.chars() {
            cur.push(ch);
            if measure(&cur) > max_w && cur.chars().count() > 1 {
                cur.pop();
                out.push(std::mem::take(&mut cur));
                cur.push(ch);
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::wrap_tooltip_lines;

    #[test]
    fn wrap_tooltip_lines_keeps_long_description_complete_and_bounded() {
        let mut measure = |s: &str| s.chars().count() as f32 * 10.0;
        let label = "Continue the last session on follow-up prompts in the same pane & folder";
        let lines = wrap_tooltip_lines(label, 100.0, &mut measure);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| measure(line) <= 100.0));
        assert_eq!(lines.concat(), label);
    }

    #[test]
    fn wrap_tooltip_lines_preserves_short_labels_and_wide_characters() {
        let mut measure = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(wrap_tooltip_lines("短说明", 100.0, &mut measure), vec!["短说明"]);
        let lines = wrap_tooltip_lines("中文说明需要按显示宽度折行并完整保留", 60.0, &mut measure);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| measure(line) <= 60.0));
        assert_eq!(lines.concat(), "中文说明需要按显示宽度折行并完整保留");
    }
}
