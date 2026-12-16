//! 终端主窗口视图绘制（镜像 `winc-app/src/view/terminal.rs` 与 `tabs.rs`）：
//! 顶栏标签（自适应宽度、横向滚动与渐隐、标签分隔线、状态点、圆底关闭按钮、内联重命名）、
//! 「连接至…」SSH 目标菜单按钮、拆分窗格、终端网格（零拷贝挂载 `winc-app` 的 `grid.rs` 与 `powerline.rs`）、
//! 命令块色带、折叠行胶囊、命令结果与耗时、吸顶命令行与阴影、退出提示与重启按钮、查找条（含 `Aa`/`ab`/`.*`
//! 开关与滚动条匹配刻度）、OSC 8 与纯文本网址 `⌘+悬停` 多行下划线与悬浮卡片、光标与输入法组字。

use crate::i18n::{is_en, is_zh_hant, tr};
/// 直接零拷贝挂载 `winc-app` 的 Powerline 符号矢量绘制模块。
#[path = "../../../../vendor/winc/crates/winc-app/src/view/terminal/powerline.rs"]
mod powerline;

/// 直接零拷贝挂载 `winc-app` 的终端网格绘制、光标与输入法组字模块。
#[path = "../../../../vendor/winc/crates/winc-app/src/view/terminal/grid.rs"]
mod grid;

use cpui_render::{Color, Font, Frame, Rect, Stroke};
use winc_pty::protocol::{
    Attrs, Block, Color as TermColor, Line, Modes, StatusState, Style, Underline,
};
use winc_pty::width::cells;

use super::*;
use crate::app::terminal::{
    BAND_X, FIND_OPTIONS_MIN, MARK_W, TAB_GAP, TabEnd, TabMark, TermTab, ViewRow, fit_named_tabs,
    format_duration,
};
use crate::app::{App, Focus, HEADER_HEIGHT, HeaderHit, TAB_PILL_HEIGHT, TermFind};
use crate::field::TextField;
use crate::icons;
use crate::theme::{
    BUTTON, BUTTON_GAP, BUTTON_SMALL, ISLAND_MARGIN, Palette, RADIUS_BAR, RADIUS_CARD,
    RADIUS_ISLAND, RADIUS_ROW, RADIUS_TAB, TOGGLE_W, TOP_BAR,
};
use grid::{Colors, draw_cursor, draw_images, draw_line, draw_preedit, preedit_x, width_at};

/// 标签栏超出宽度时两端渐隐的宽度（逻辑像素，与 Winc `view/workspace/top_bar.rs` 一致）。
const TAB_FADE: f32 = 24.0;
/// 最右端的按钮离窗口右边的距离（逻辑像素），与 Winc 一致。
const BUTTONS_END: f32 = 8.0;
/// 成功命令色带的不透明度（0–1），与 Winc 一致。
const SUCCESS_BAND_ALPHA: f32 = 0.45;
/// 「重新启动」按钮上回车图标占的宽度，含与文字的间距（逻辑像素）。
const RESTART_ICON: f32 = icons::RETURN_KEY_WIDTH + 5.0;
/// 显示命令时长的下限（毫秒）。
const MIN_SHOWN_DURATION: u32 = 50;

/// 绘制 Tinc 主窗口的顶栏标签、终端窗格、查找条与浮动提示条。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    app.header_hits.clear();
    draw_header(app, frame);
    let frame_bg = app.palette.frame_bg;
    with_terminal_palette(app, |app| {
        draw_panes(app, frame, frame_bg);
        draw_find(app, frame);
        draw_global_find(app, frame);
    });
    let upload_rect = draw_upload_toast(app, frame);
    draw_error_toast(app, frame, upload_rect);
}

/// 在绘制终端窗格与查找条期间临时切换至独立的 `terminal_palette`（对齐 Winc `d0f3ecfd2`）。
fn with_terminal_palette(app: &mut App, draw: impl FnOnce(&mut App)) {
    if std::sync::Arc::ptr_eq(&app.palette, &app.terminal_palette) {
        draw(app);
        return;
    }
    let saved = std::mem::replace(&mut app.palette, std::sync::Arc::clone(&app.terminal_palette));
    draw(app);
    app.palette = saved;
}

/// 顶栏：最左侧固定边栏开关按钮（对齐 Winc）、中间自适应胶囊标签栏（横向滚动、状态点、
/// 圆底关闭按钮、内联重命名）紧跟「+」新建按钮，右侧依次排列「连接至…」与查找按钮。
fn draw_header(app: &mut App, frame: &mut Frame<'_>) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let width = app.window_size.0;
    let full_header = Rect::new(0.0, 0.0, width, HEADER_HEIGHT);
    let header = app.header_rect();
    let y = ISLAND_MARGIN + (TOP_BAR - TAB_PILL_HEIGHT) / 2.0;
    let button_y = ISLAND_MARGIN + (TOP_BAR - BUTTON) / 2.0;
    let sidebar_btn = app.sidebar_button_rect();
    let visible_w = app.agent_sidebar_visible_w();
    let left = if visible_w > 0.0 {
        header.x
    } else {
        header.x.max(sidebar_btn.right() + TAB_GAP)
    };

    let find = Rect::new(header.right() - BUTTONS_END - BUTTON, button_y, BUTTON, BUTTON);
    let connect = Rect::new(find.x - TAB_GAP - BUTTON, button_y, BUTTON, BUTTON);
    let broadcast_pill = app.active_tab_broadcast().map(|total| {
        let text = if is_en() { format!("Broadcast {total}") } else if is_zh_hant() { format!("廣播 {total}") } else { format!("广播 {total}") };
        let tw = frame.measure(Font::ui(app.fonts.ui_small), &text);
        let pw = (tw + 14.0).ceil();
        let rect = Rect::new(connect.x - TAB_GAP - pw, button_y, pw, BUTTON);
        (rect, text)
    });
    let right_edge = broadcast_pill.as_ref().map_or(connect.x, |(r, _)| r.x);
    let room = (right_edge - TAB_GAP - BUTTON - TAB_GAP - left).max(0.0);
    let area = Rect::new(left, header.y, room, header.h).intersect(header);
    app.tab_area = area;

    let mut hits = std::mem::take(&mut app.header_hits);
    hits.clear();
    let new_x = draw_header_tabs(app, frame, area, y, &mut hits);

    if let Some((pill, text)) = broadcast_pill {
        let hovered = app.hover == Some(HeaderHit::BroadcastInput);
        let fill = if hovered { p.warning } else { p.warning.alpha(0.24) };
        let fg = if hovered { p.editor_bg } else { p.warning };
        frame.rect_clipped(pill, pill.h / 2.0, fill, header);
        ui_text_small(frame, app, pill.x + 7.0, pill, &text, fg, header);
        hits.push((pill, HeaderHit::BroadcastInput));
    }

    let new = Rect::new(new_x, button_y, BUTTON, BUTTON);
    let new_hovered = app.hover == Some(HeaderHit::New);
    draw_button(frame, p, new, header, new_hovered, false);
    let new_color = if new_hovered { p.text } else { p.text_muted };
    icons::plus(frame, center(new), 9.0, new_color, header);
    hits.push((new, HeaderHit::New));

    let connect_hovered = app.hover == Some(HeaderHit::ConnectMenu);
    draw_button(frame, p, connect, header, connect_hovered, false);
    let connect_color = if connect_hovered {
        p.text
    } else {
        p.text_muted
    };
    icons::remote(frame, center(connect), connect_color, header);
    hits.push((connect, HeaderHit::ConnectMenu));

    draw_button(
        frame,
        p,
        find,
        header,
        app.hover == Some(HeaderHit::Find),
        app.find_bar_rect().is_some(),
    );
    icons::search(frame, center(find), 1.0, p.text_muted, header);
    hits.push((find, HeaderHit::Find));

    let sidebar_hovered = app.hover == Some(HeaderHit::AgentPanel);
    draw_button(frame, p, sidebar_btn, full_header, sidebar_hovered, false);
    let sidebar_color = if sidebar_hovered { p.text } else { p.text_muted };
    icons::sidebar(frame, center(sidebar_btn), app.agent_panel.open, sidebar_color, full_header);
    if !app.agent_panel.open
        && let Some(level) = app.agent_panel_attention_level_cached()
        && let Some(dot_color) = crate::app::agent_panel::agent_state_dot_color(p, level)
    {
        draw_agent_status_indicator(
            frame,
            (sidebar_btn.right() - 3.5, sidebar_btn.y + 5.5),
            dot_color,
            level,
            app.agent_status_anim_phase(),
            app.animations_enabled(),
            1.0,
            full_header,
        );
    }
    hits.push((sidebar_btn, HeaderHit::AgentPanel));

    app.header_hits = hits;
}

/// 绘制横向标签列表：按名称自适应宽度（[`fit_named_tabs`]）、超出时横向滚动与两端渐隐。
/// 返回「+」新建按钮的左沿 x 坐标。
fn draw_header_tabs(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    y: f32,
    hits: &mut Vec<(Rect, HeaderHit)>,
) -> f32 {
    const TRACK_PAD: f32 = 2.0;
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let n = app.tabs.len();
    app.tab_rects.clear();
    if n == 0 {
        app.tab_scroll = 0.0;
        app.tab_max_scroll = 0.0;
        return area.x;
    }

    app.sync_agent_snapshots();
    let inner_room = (area.w - 2.0 * TRACK_PAD).max(0.0);
    let ui_size = app.fonts.ui;
    // 每个标签按名字宽度 + 左右留白/关闭按钮（46px）算期望宽度；命中 Agent 图标时按并排外圈徽标数预留空间。
    let mut names = std::mem::take(&mut app.scratch_tab_names);
    names.clear();
    names.extend(app.tabs.iter().map(|tab| {
        let header_meta = app.tab_header_meta(tab.id);
        let badge_count = header_meta.map_or(0, |m| m.agent_badges.len());
        let icon_extra = if badge_count > 0 {
            14.0 + (badge_count.saturating_sub(1)) as f32 * TAB_AGENT_STEP
        } else {
            let has_leading_dot = header_meta
                .and_then(|m| m.visual_state)
                .is_some_and(|vs| crate::app::agent_panel::agent_state_dot_color(p, vs).is_some())
                || tab.group_mark().is_some()
                || app.tab_hc_badge(tab).is_some();
            if has_leading_dot { 3.5 } else { 0.0 }
        };
        let label = match &app.rename {
            Some((id, field)) if *id == tab.id => field.text(),
            _ => tab.label(),
        };
        (measure_cached(app, frame, ui_size, label) + 46.0 + icon_extra).ceil()
    }));
    let widths = fit_named_tabs(&names, inner_room);
    app.scratch_tab_names = names;
    let total: f32 =
        widths.iter().sum::<f32>() + TAB_GAP * n.saturating_sub(1) as f32;
    let max_scroll = (total - inner_room).max(0.0);
    app.tab_max_scroll = max_scroll;
    app.tab_scroll = app.tab_scroll.clamp(0.0, max_scroll);

    // 正在看的标签滚入可视范围。
    let mut active_x = 0.0;
    for w in &widths[..app.active.min(n)] {
        active_x += *w + TAB_GAP;
    }
    let active_w = widths.get(app.active).copied().unwrap_or(0.0);
    if active_x < app.tab_scroll {
        app.tab_scroll = active_x;
    } else if active_x + active_w > app.tab_scroll + inner_room {
        app.tab_scroll = (active_x + active_w - inner_room).clamp(0.0, max_scroll);
    }

    // 紧凑标签轨道：外圆角与终端卡片一致（`RADIUS_ISLAND`），右侧保留干净的 `frame_bg` 拖拽空白。
    let track_bg = tab_track_bg(p);
    let track_w = (total + 2.0 * TRACK_PAD).min(area.w);
    let track = Rect::new(area.x, y - TRACK_PAD, track_w, TAB_PILL_HEIGHT + 2.0 * TRACK_PAD);
    if track.w > 0.0 {
        frame.rect_clipped(track, RADIUS_ISLAND, track_bg, area);
    }
    let tabs_clip = Rect::new(
        track.x + TRACK_PAD,
        area.y,
        (track.w - 2.0 * TRACK_PAD).max(0.0),
        area.h,
    );

    let dragging = match app.drag {
        crate::app::Drag::Tab {
            index,
            grab_offset,
            active: true,
            ..
        } => Some((index, grab_offset)),
        _ => None,
    };

    let mut rename = app.rename.take();
    let mut x = tabs_clip.x - app.tab_scroll;

    for (i, &w) in widths.iter().enumerate() {
        let rect = Rect::new(x, y, w, TAB_PILL_HEIGHT);
        app.tab_rects.push(rect);
        let is_dragged = dragging.is_some_and(|(idx, _)| idx == i);

        if !is_dragged && rect.right() > tabs_clip.x && rect.x < tabs_clip.right() {
            let caret = draw_terminal_tab(app, frame, i, rect, tabs_clip, hits, rename.as_mut());
            if caret.is_some() {
                app.ime_cursor = caret;
            }
        }
        x += w + TAB_GAP;
    }

    // 正在拖动的标签跟随鼠标水平移动，置顶绘制在其他标签之上。
    if let Some((idx, grab_offset)) = dragging
        && let Some(&orig) = app.tab_rects.get(idx)
    {
        let drag_x = (app.mouse.0 - grab_offset)
            .clamp(tabs_clip.x, (tabs_clip.right() - orig.w).max(tabs_clip.x));
        let drag_rect = Rect::new(drag_x, y, orig.w, TAB_PILL_HEIGHT);
        let covered = frame.covered(drag_rect, RADIUS_TAB);
        frame.within(tabs_clip, |frame| {
            frame.shadow(drag_rect, RADIUS_TAB, 6.0, 0.0, p.shadow, Some(covered));
        });
        let _ = draw_terminal_tab(app, frame, idx, drag_rect, tabs_clip, hits, rename.as_mut());
    }
    app.rename = rename;

    // 两侧还有更多标签时画渐隐遮罩（融回胶囊轨道底色）。
    if app.tab_scroll > 0.5 {
        let left_fade = Rect::new(tabs_clip.x, y, TAB_FADE.min(tabs_clip.w / 2.0), TAB_PILL_HEIGHT);
        fade(frame, left_fade, track_bg, true);
    }
    if app.tab_scroll < max_scroll - 0.5 {
        let fw = TAB_FADE.min(tabs_clip.w / 2.0);
        let right_fade = Rect::new(tabs_clip.right() - fw, y, fw, TAB_PILL_HEIGHT);
        fade(frame, right_fade, track_bg, false);
    }

    (track.right() + TAB_GAP).min(area.right() + TAB_GAP)
}

/// 单个终端标签：底色、状态点、名字、圆底关闭按钮或内联重命名输入框。
fn draw_terminal_tab(
    app: &App,
    frame: &mut Frame<'_>,
    i: usize,
    rect: Rect,
    clip: Rect,
    hits: &mut Vec<(Rect, HeaderHit)>,
    rename: Option<&mut (u16, TextField)>,
) -> Option<Rect> {
    let p = &*app.palette;
    let tab = &app.tabs[i];
    if let Some((_, field)) = rename.filter(|(id, _)| *id == tab.id) {
        draw_tab_fill(frame, p, rect, true, false, clip);
        let focused = app.focus == Focus::Rename;
        let field_rect = rect.inset(3.0, 3.0);
        let area = field_rect.inset(6.0, 0.0);
        hits.push((rect.intersect(clip), HeaderHit::Tab(i)));
        let caret = frame.within(clip, |frame| {
            field_box(app, frame, field_rect, p.tab_fill, focused, false);
            draw_bar_field(app, frame, area, field, "", focused)
        });
        return caret
            .map(|c| c.intersect(clip))
            .filter(|c| c.w > 0.0 && c.h > 0.0);
    }

    let active = i == app.active;
    let hovered = matches!(
        app.hover,
        Some(HeaderHit::Tab(j) | HeaderHit::Close(j) | HeaderHit::Unpin(j)) if j == i
    );
    draw_tab_fill(frame, p, rect, active, hovered, clip);

    let color = match (active, tab.ended.is_some()) {
        (_, true) => p.text_dim,
        (true, _) => p.text,
        _ => p.text_muted,
    };
    let header_meta = app.tab_header_meta(tab.id);
    let agent_badges = header_meta.map_or(&[][..], |m| m.agent_badges.as_slice());
    let cutout_bg = tab_surface_bg(p, active, hovered);
    let hc_badge = app.tab_hc_badge(tab);

    // 无 Agent 图标的普通终端标签：把状态点（含运行中小灰圆点）画在左上角，
    // 与有 Agent 标签的徽章左上角小圆点保持完全一致的坐标（x + 7.0, cy - 7.5）与半径（2.375）。
    let mut non_agent_leading_dot = false;
    if agent_badges.is_empty() {
        let dot_center = (rect.x + 7.0, rect.y + TAB_PILL_HEIGHT / 2.0 - 7.5);
        if let Some(vs) = header_meta.and_then(|m| m.visual_state)
            && let Some(dot_color) = crate::app::agent_panel::agent_state_dot_color(p, vs)
        {
            draw_agent_status_indicator(
                frame,
                dot_center,
                dot_color,
                vs,
                app.agent_status_anim_phase(),
                app.animations_enabled(),
                1.0,
                clip,
            );
            non_agent_leading_dot = true;
        } else if let Some(dot) = tab
            .group_mark()
            .map(|mark| mark_color(p, mark))
            .or_else(|| hc_badge.map(|badge| hc_badge_color(p, badge)))
        {
            let dot_r = 2.375;
            let at = Rect::new(dot_center.0 - dot_r, dot_center.1 - dot_r, dot_r * 2.0, dot_r * 2.0);
            frame.rect_clipped(at, dot_r, dot, clip);
            non_agent_leading_dot = true;
        }
    }

    draw_tab_label(
        app,
        frame,
        rect,
        clip,
        tab.label(),
        color,
        cutout_bg,
        agent_badges,
        non_agent_leading_dot,
    );

    // 底部 2px 进度条（方案 A：有 Agent 图标的标签由图标下方微条直接承载 OSC 7501 进度，避免双条叠加；
    // 仅对无 Agent 的普通终端保留 OSC 7501 底边进度条，其余标签仍保留 herdr-core 远端状态条）。
    if agent_badges.is_empty()
        && let Some(pct) = header_meta.and_then(|m| m.progress)
    {
        let frac = f32::from(pct.min(100)) / 100.0;
        let bar_w = (rect.w - 16.0).max(0.0) * frac;
        if bar_w > 0.5 {
            let bar_color = header_meta
                .and_then(|m| m.progress_state)
                .and_then(|st| crate::app::agent_panel::agent_state_dot_color(p, st))
                .unwrap_or(p.accent);
            let bar = Rect::new(rect.x + 8.0, rect.bottom() - 3.0, bar_w, 2.0);
            frame.rect_clipped(bar, 1.0, bar_color, clip);
        }
    } else if let Some(badge) = hc_badge {
        let full_w = (rect.w - 16.0).max(0.0);
        let bar_w = match badge {
            crate::app::hc::HcBadge::Lost => Some(full_w),
            crate::app::hc::HcBadge::Starting => Some(full_w * 0.5),
            crate::app::hc::HcBadge::Attached => Some(full_w.min(18.0)),
            crate::app::hc::HcBadge::Kept => None,
        };
        if let Some(bar_w) = bar_w
            && bar_w > 0.5
        {
            let bar = Rect::new(rect.x + 8.0, rect.bottom() - 3.0, bar_w, 2.0);
            frame.rect_clipped(bar, 1.0, hc_badge_color(p, badge), clip);
        }
    }

    let close = tab_close(rect);
    let close_hit = close.intersect(clip);
    if app.is_tab_pinned(i) {
        let on = app.hover == Some(HeaderHit::Unpin(i));
        if on {
            frame.rect_clipped(close, close.h / 2.0, p.hover, clip);
        }
        let color = if on { p.text } else { p.text_muted };
        icons::pin(frame, center(close), color, clip);
        if close_hit.w > 0.0 && close_hit.h > 0.0 {
            hits.push((close_hit, HeaderHit::Unpin(i)));
        }
    } else {
        if active || hovered {
            let on = app.hover == Some(HeaderHit::Close(i));
            draw_tab_close(frame, p, close, on, clip);
        }
        if close_hit.w > 0.0 && close_hit.h > 0.0 {
            hits.push((close_hit, HeaderHit::Close(i)));
        }
    }
    let tab_hit = rect.intersect(clip);
    if tab_hit.w > 0.0 && tab_hit.h > 0.0 {
        hits.push((tab_hit, HeaderHit::Tab(i)));
    }
    None
}

/// 在卡片（顶部标签或 Agent 面板行）左上角绘制统一的 `5×5` 静态状态小圆点。
pub(super) fn draw_status_dot(frame: &mut Frame<'_>, rect: Rect, color: Color, clip: Rect) {
    let at = Rect::new(rect.x + 5.0, rect.y + 5.0, 5.0, 5.0);
    frame.rect_clipped(at, 2.5, color, clip);
}

/// 在指定中心点绘制统一的 Agent 状态小图标/动画指示器（四处 UI 共用，`scale` 控制缩放比例）：
/// - `Working`：旋转 250° 弧环 + 淡底轨（减弱动态效果时为静态点 + 淡环）；
/// - `Blocked`：实心核心点 + 1.4s 缓出扩散呼吸波纹环；
/// - `Error`：实心红点 + 静态外环（0 FPS）；
/// - `DoneUnread`：实心绿点（0 FPS）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_agent_status_indicator(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    color: Color,
    state: crate::app::agent_panel::AgentVisualState,
    phase_secs: f32,
    animated: bool,
    scale: f32,
    clip: Rect,
) {
    use crate::app::agent_panel::AgentVisualState;
    use std::f32::consts::{PI, TAU};

    let s = scale.max(0.5);
    let sw = 1.0 + (s - 1.0) * 0.55;
    let core_d = (5.0 * (1.0 + (s - 1.0) * 0.78)).round();
    let core_r = core_d / 2.0;

    match state {
        AgentVisualState::Working => {
            let r = 3.1 * s;
            let track = [Stroke::Arc(cx, cy, r, 0.0, TAU)];
            frame.stroke(&track, 1.2 * sw, color.alpha(0.22), clip);
            if animated {
                let start = (phase_secs / 0.9).fract() * TAU;
                let arc = [Stroke::Arc(cx, cy, r, start, start + 1.38 * PI)];
                frame.stroke(&arc, 1.35 * sw, color, clip);
            } else {
                let d = (4.6 * (1.0 + (s - 1.0) * 0.78)).round();
                let dot = Rect::new(cx - d / 2.0, cy - d / 2.0, d, d);
                frame.rect_clipped(dot, d / 2.0, color, clip);
            }
        }
        AgentVisualState::Blocked => {
            if animated {
                let t = (phase_secs / 1.4).fract();
                let ease = 1.0 - (1.0 - t) * (1.0 - t);
                let radius = (2.4 + 2.8 * ease) * s;
                let alpha = 0.58 * (1.0 - ease);
                if alpha > 0.02 {
                    let ring = [Stroke::Arc(cx, cy, radius, 0.0, TAU)];
                    frame.stroke(&ring, 1.1 * sw, color.alpha(alpha), clip);
                }
            } else {
                let ring = [Stroke::Arc(cx, cy, 3.9 * s, 0.0, TAU)];
                frame.stroke(&ring, 1.0 * sw, color.alpha(0.32), clip);
            }
            let core = Rect::new(cx - core_r, cy - core_r, core_d, core_d);
            frame.rect_clipped(core, core_r, color, clip);
        }
        AgentVisualState::Error => {
            let ring = [Stroke::Arc(cx, cy, 3.9 * s, 0.0, TAU)];
            frame.stroke(&ring, 1.0 * sw, color.alpha(0.28), clip);
            let core = Rect::new(cx - core_r, cy - core_r, core_d, core_d);
            frame.rect_clipped(core, core_r, color, clip);
        }
        AgentVisualState::DoneUnread => {
            let core = Rect::new(cx - core_r, cy - core_r, core_d, core_d);
            frame.rect_clipped(core, core_r, color, clip);
        }
        AgentVisualState::Idle | AgentVisualState::Ended => {}
    }
}

/// 标签与 Agent 面板共用的状态点颜色（对齐 Winc `mark_color`）。
pub(super) fn mark_color(p: &Palette, mark: TabMark) -> Color {
    match mark {
        TabMark::Blocked => p.warning,
        TabMark::Failed => p.error,
        TabMark::Finished => p.accent,
        TabMark::Busy => p.text_dim,
    }
}

/// 顶栏标签 `herdr-core` 状态点与底边进度条共用的配色映射。
fn hc_badge_color(p: &Palette, badge: crate::app::hc::HcBadge) -> Color {
    match badge {
        crate::app::hc::HcBadge::Lost => p.warning,
        crate::app::hc::HcBadge::Starting => p.text_dim,
        crate::app::hc::HcBadge::Kept | crate::app::hc::HcBadge::Attached => p.accent,
    }
}

/// 标签栏多 Agent 徽标并排时的中心间距（逻辑像素，12.5px 图标 + 5px 净间距，避免微流光条与右上角标碰撞）。
const TAB_AGENT_STEP: f32 = 17.5;

/// 方案 3（原色图标 + 底部微流光条 + 右上角完成绿点）：以 Agent 图标为核心、克制联动状态动效
/// （Agent 面板与顶栏标签共用，图标本身颜色保持不变，仅 Ended 降灰）：
/// - `Idle`：仅干净原色图标，零光条零圆点（0 FPS）；
/// - `Ended`：低不透明度单色图标（0 FPS）；
/// - `Working`：原色图标 + 底部蓝色微流光条（有 OSC 7501 进度时切为实测进度条；减弱动态效果时为静态居中条）；
/// - `Blocked`：原色图标 + 底部琥珀呼吸条（减弱动态效果时为静态琥珀条）；
/// - `DoneUnread`：原色图标 + 右上角静态镂空绿点，呼应 Tinc 图标上的绿色 `i` 点（0 FPS）；
/// - `Error`：原色图标 + 右上角静态镂空红点（0 FPS）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_agent_icon_with_status(
    frame: &mut Frame<'_>,
    p: &Palette,
    kind: crate::agent_setup::AgentKind,
    (cx, cy): (f32, f32),
    icon_size: f32,
    bar_h: f32,
    state: crate::app::agent_panel::AgentVisualState,
    progress: Option<u8>,
    base_icon_color: Color,
    cutout_bg: Color,
    phase_secs: f32,
    animated: bool,
    clip: Rect,
) {
    use crate::app::agent_panel::AgentVisualState;
    use std::f32::consts::TAU;

    let has_bar = matches!(state, AgentVisualState::Working | AgentVisualState::Blocked);
    let bar_gap = (bar_h * 1.0).clamp(2.0, 2.5);
    let icon_color = if state == AgentVisualState::Ended {
        p.text_dim
    } else {
        base_icon_color
    };

    // 1. 居中 Agent 图标（任何状态下位置固定，不随微流光条显隐跳动）
    let icon_rect = Rect::new(
        cx - icon_size / 2.0,
        cy - icon_size / 2.0,
        icon_size,
        icon_size,
    );
    super::agent_icons::draw(frame, kind, icon_rect, icon_color, clip);

    // 2. Working / Blocked 底部微流光条（或实测进度条），紧贴固定图标正下方
    if has_bar {
        let bar_w = icon_size.max(13.0);
        let bar_x = cx - bar_w / 2.0;
        let bar_y = icon_rect.bottom() + bar_gap;
        let bar_r = bar_h / 2.0;
        let track = Rect::new(bar_x, bar_y, bar_w, bar_h);
        let track_clip = track.intersect(clip);
        if track_clip.w > 0.0 && track_clip.h > 0.0 {
            match state {
                AgentVisualState::Working => {
                    frame.rect_clipped(track, bar_r, p.accent.alpha(0.22), clip);
                    if let Some(pct) = progress {
                        let fill_w = (bar_w * (f32::from(pct.min(100)) / 100.0)).max(bar_h);
                        let fill = Rect::new(bar_x, bar_y, fill_w, bar_h);
                        frame.rect_clipped(fill, bar_r, p.accent, track_clip);
                    } else if animated {
                        let seg_w = bar_w * 0.48;
                        let wave = 0.5 - 0.5 * ((phase_secs / 1.25).fract() * TAU).cos();
                        let seg_x = bar_x + (bar_w - seg_w) * wave;
                        let seg = Rect::new(seg_x, bar_y, seg_w, bar_h);
                        frame.rect_clipped(seg, bar_r, p.accent, track_clip);
                    } else {
                        let seg_w = bar_w * 0.56;
                        let seg = Rect::new(bar_x + (bar_w - seg_w) / 2.0, bar_y, seg_w, bar_h);
                        frame.rect_clipped(seg, bar_r, p.accent, track_clip);
                    }
                }
                AgentVisualState::Blocked => {
                    if animated {
                        let wave = 0.5 - 0.5 * ((phase_secs / 1.5).fract() * TAU).cos();
                        let alpha = 0.35 + 0.65 * wave;
                        let w = bar_w * (0.82 + 0.18 * wave);
                        let bar = Rect::new(cx - w / 2.0, bar_y, w, bar_h);
                        frame.rect_clipped(bar, bar_r, p.warning.alpha(alpha), clip);
                    } else {
                        frame.rect_clipped(track, bar_r, p.warning.alpha(0.85), clip);
                    }
                }
                _ => {}
            }
        }
    }

    // 3. DoneUnread / Error 左上角静态镂空角标（0 FPS）
    let corner_color = match state {
        AgentVisualState::DoneUnread => Some(p.git_added),
        AgentVisualState::Error => Some(p.error),
        _ => None,
    };
    if let Some(dot_color) = corner_color {
        let dot_r = (icon_size * 0.19).clamp(2.2, 3.1);
        let cutout_r = dot_r + (icon_size * 0.08).clamp(1.0, 1.35);
        let dx = cx - icon_size * 0.44 - 1.0;
        let dy = cy - icon_size * 0.44 - 2.0;
        let cutout = Rect::new(
            dx - cutout_r,
            dy - cutout_r,
            cutout_r * 2.0,
            cutout_r * 2.0,
        );
        frame.rect_clipped(cutout, cutout_r, cutout_bg, clip);
        let dot = Rect::new(dx - dot_r, dy - dot_r, dot_r * 2.0, dot_r * 2.0);
        frame.rect_clipped(dot, dot_r, dot_color, clip);
    }
}

/// 标签名称（可选左侧并排 Agent 徽标，每个图标各自携带方案 3 微流光条 / 右上角标状态）：
/// 路径中间省略，命令和进程名末尾截断（与 Winc 一致）。
#[allow(clippy::too_many_arguments)]
fn draw_tab_label(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    label: &str,
    color: Color,
    cutout_bg: Color,
    badges: &[crate::app::agent_panel::TabAgentBadge],
    has_leading_dot: bool,
) {
    const ICON_SIZE: f32 = 12.5;
    const BAR_H: f32 = 2.0;
    const FIRST_CX: f32 = 13.5;

    let text_left = if badges.is_empty() {
        if has_leading_dot { 15.5 } else { 12.0 }
    } else {
        // 标签被挤压变窄时优先保留最高优先级徽标，避免与右侧关闭按钮或标题碰撞。
        let usable = (rect.w - 24.0 - 20.0 - 26.0).max(0.0);
        let visible_count = ((usable / TAB_AGENT_STEP).floor() as usize + 1).clamp(1, badges.len());
        let icon_clip = rect.intersect(clip);
        if icon_clip.w > 0.0 && icon_clip.h > 0.0 {
            let p = &*app.palette;
            let cy = rect.y + TAB_PILL_HEIGHT / 2.0;
            let phase = app.agent_status_anim_phase();
            let animated = app.animations_enabled();
            for (idx, badge) in badges.iter().take(visible_count).enumerate() {
                let cx = rect.x + FIRST_CX + idx as f32 * TAB_AGENT_STEP;
                draw_agent_icon_with_status(
                    frame,
                    p,
                    badge.kind,
                    (cx, cy),
                    ICON_SIZE,
                    BAR_H,
                    badge.visual_state,
                    badge.progress,
                    color,
                    cutout_bg,
                    phase,
                    animated,
                    icon_clip,
                );
            }
        }
        26.0 + (visible_count.saturating_sub(1)) as f32 * TAB_AGENT_STEP
    };
    let text = Rect::new(
        rect.x + text_left,
        rect.y,
        (rect.w - text_left - 24.0).max(0.0),
        TAB_PILL_HEIGHT,
    );
    let label = if label.contains(['/', '\\']) {
        ellipsize_cached(app, frame, label, app.fonts.ui, text.w)
    } else {
        truncate_end_cached(app, frame, label, app.fonts.ui, text.w)
    };
    ui_text(frame, app, text.x, text, &label, color, text.intersect(clip));
}

/// 绘制当前标签的全部拆分窗格及分隔线。
fn draw_panes(app: &mut App, frame: &mut Frame<'_>, frame_bg: Color) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let body = app.body_rect();
    if app.tabs.is_empty()
        && let Some(err) = app.error.clone()
    {
        frame.surface_clipped(body, 0.0, p.editor_bg, body);
        let grid = app.grid_rect_for(body);
        let row = Rect::new(grid.x, grid.y, grid.w, app.fonts.terminal_line_height);
        ui_text(frame, app, grid.x, row, &err, p.error, grid);
        frame.round_surface_corners(body, app.island_corners(body), frame_bg);
        return;
    }
    let Some(tab) = app.tabs.get(app.active) else {
        return;
    };
    let (rects, _) = app.active_pane_layout();
    let focused_at = tab.pane_at();
    let mut pane_ids = std::mem::take(&mut app.scratch_pane_ids);
    pane_ids.clear();
    pane_ids.extend(tab.split_order().into_iter().map(|p| p.id));
    let pane_count = pane_ids.len();
    let zoomed = app.active_tab_zoomed();
    let broadcasting = app.active_tab_broadcast().is_some();
    let find_bar = app.find_bar_rect();
    let mut marks = std::mem::take(&mut app.scratch_marks);

    for (i, &pane_id) in pane_ids.iter().enumerate() {
        let Some(rect) = rects.get(i).copied().flatten() else {
            continue;
        };
        let is_active_pane = i == focused_at;
        let pane_focused = app.focused && is_active_pane && app.focus == Focus::Terminal;
        // 每个终端窗格（含拆分后的子窗格）独立成一张岛屿卡片。
        frame.surface_clipped(rect, 0.0, p.editor_bg, rect);
        let (ime_cursor, restart_hit) =
            draw_pane(app, frame, pane_id, rect, is_active_pane, pane_focused, &mut marks);
        if is_active_pane && ime_cursor.is_some() {
            app.ime_cursor = ime_cursor;
        }
        if let Some(button) = restart_hit {
            app.header_hits.push((button, HeaderHit::Restart));
        }
        if broadcasting {
            frame.rect_clipped(Rect::new(rect.x, rect.y, rect.w, 2.0), 0.0, p.warning, rect);
            let border = p.warning.alpha(0.45);
            frame.rect_clipped(
                Rect::new(rect.x, rect.bottom() - 1.0, rect.w, 1.0),
                0.0,
                border,
                rect,
            );
            frame.rect_clipped(Rect::new(rect.x, rect.y, 1.0, rect.h), 0.0, border, rect);
            frame.rect_clipped(
                Rect::new(rect.right() - 1.0, rect.y, 1.0, rect.h),
                0.0,
                border,
                rect,
            );
        }

        let flash_alpha = app.external_write_alpha(pane_id);
        let bell_alpha = app.bell_flash_alpha(pane_id);
        let locked = app.is_pane_locked(pane_id);
        let show_toolbar = app.hover_pane == Some(pane_id)
            && !app.settings.open
            && app.confirm.is_none()
            && rect.w >= 148.0
            && rect.h >= 60.0;
        let find_overlap = find_bar.is_some_and(|bar| {
            bar.right() > rect.right() - 160.0
                && bar.x < rect.right()
                && bar.y < rect.y + 44.0
                && bar.bottom() > rect.y
        });
        if bell_alpha > 0.01 {
            frame.rect_clipped(rect, 0.0, p.accent.alpha(bell_alpha * 0.14), rect);
        }
        if flash_alpha > 0.01 {
            let edge = p.accent.alpha(flash_alpha);
            frame.rect_clipped(Rect::new(rect.x, rect.y, rect.w, 2.0), 0.0, edge, rect);
            frame.rect_clipped(
                Rect::new(rect.x, rect.bottom() - 2.0, rect.w, 2.0),
                0.0,
                edge,
                rect,
            );
            frame.rect_clipped(Rect::new(rect.x, rect.y, 2.0, rect.h), 0.0, edge, rect);
            frame.rect_clipped(
                Rect::new(rect.right() - 2.0, rect.y, 2.0, rect.h),
                0.0,
                edge,
                rect,
            );
        }
        let overlay_top = if find_overlap {
            rect.y + 44.0
        } else {
            rect.y + 8.0
        };
        let overlay_cy = overlay_top + (BUTTON_SMALL + 4.0) / 2.0;
        let mut badge_right = rect.right() - 10.0;
        if show_toolbar || (locked && rect.w >= 40.0 && rect.h >= 40.0) {
            let toolbar = draw_pane_toolbar(
                app,
                frame,
                p,
                rect,
                pane_id,
                show_toolbar,
                locked,
                pane_count < crate::app::MAX_PANES_PER_TAB,
                pane_count > 1,
                zoomed && is_active_pane,
                overlay_top,
            );
            badge_right = toolbar.x - 8.0;
        }
        if flash_alpha > 0.01 {
            let badge_h = 20.0;
            let text = tr("Agent 写入", "Agent Write");
            let tw = frame.measure(Font::ui(app.fonts.ui_small), text);
            let bw = (tw + 14.0).ceil();
            let badge = Rect::new(badge_right - bw, overlay_cy - badge_h / 2.0, bw, badge_h);
            frame.rect_clipped(badge, badge.h / 2.0, p.accent.alpha(0.24 * flash_alpha), rect);
            ui_text_small(
                frame,
                app,
                badge.x + 7.0,
                badge,
                text,
                p.accent.alpha(flash_alpha),
                rect,
            );
        }
        frame.round_surface_corners(rect, app.island_corners(rect), frame_bg);
    }
    marks.clear();
    app.scratch_marks = marks;
    pane_ids.clear();
    app.scratch_pane_ids = pane_ids;
}

/// 在窗格右上角绘制与终端同底色同圆角的浮动工具栏（避免与底层终端文字重叠）：
/// - 悬停窗格时展示：关闭窗格（仅多窗格时显示）、放大/还原（仅多窗格时显示）、向右拆分、向下拆分、锁定/解锁；
/// - 未悬停但窗格处于锁定状态时，仅保留同风格的锁定状态按钮常驻提示。
#[allow(clippy::too_many_arguments)]
fn draw_pane_toolbar(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    pane_rect: Rect,
    pane_id: u16,
    expanded: bool,
    locked: bool,
    can_split: bool,
    can_zoom: bool,
    is_zoomed: bool,
    bar_y: f32,
) -> Rect {
    const PAD: f32 = 2.0;
    const GAP: f32 = 2.0;
    let btn = BUTTON_SMALL;
    let mut items = Vec::with_capacity(5);
    if expanded {
        if can_zoom {
            items.push(HeaderHit::PaneClose(pane_id));
            items.push(HeaderHit::PaneZoom(pane_id));
        }
        items.push(HeaderHit::PaneSplitRight(pane_id));
        items.push(HeaderHit::PaneSplitDown(pane_id));
        items.push(HeaderHit::LockPane(pane_id));
    } else {
        items.push(HeaderHit::LockPane(pane_id));
    }
    let count = items.len() as f32;
    let bar_w = count * btn + (count - 1.0).max(0.0) * GAP + 2.0 * PAD;
    let bar_h = btn + 2.0 * PAD;
    let bar_x = pane_rect.right() - 8.0 - bar_w;
    let bar = Rect::new(bar_x, bar_y, bar_w, bar_h);
    frame.rect_clipped(bar, RADIUS_ISLAND, p.editor_bg, pane_rect);

    for (idx, &hit_kind) in items.iter().enumerate() {
        let bx = bar.x + PAD + idx as f32 * (btn + GAP);
        let btn_rect = Rect::new(bx, bar.y + PAD, btn, btn);
        let hovered = app.hover == Some(hit_kind);
        let active = matches!(hit_kind, HeaderHit::PaneZoom(_)) && is_zoomed;
        let disabled = matches!(
            hit_kind,
            HeaderHit::PaneSplitRight(_) | HeaderHit::PaneSplitDown(_)
        ) && !can_split;
        if matches!(hit_kind, HeaderHit::LockPane(_)) && locked {
            let fill = p.warning.alpha(if hovered { 0.28 } else { 0.16 });
            frame.rect_clipped(btn_rect, RADIUS_ROW, fill, pane_rect);
        } else if !disabled {
            draw_button(frame, p, btn_rect, pane_rect, hovered, active);
        }
        let color = if disabled {
            p.text_dim
        } else if matches!(hit_kind, HeaderHit::LockPane(_)) && locked {
            p.warning
        } else if active {
            p.accent
        } else if hovered && matches!(hit_kind, HeaderHit::PaneClose(_)) {
            p.error
        } else if hovered {
            p.text
        } else {
            p.text_muted
        };
        let c = center(btn_rect);
        match hit_kind {
            HeaderHit::LockPane(_) => {
                super::agent_panel::draw_lock_icon(frame, c, locked, color, pane_rect);
            }
            HeaderHit::PaneSplitRight(_) => {
                icons::split_scaled(frame, c, 0.86, false, color, pane_rect);
            }
            HeaderHit::PaneSplitDown(_) => {
                icons::split_scaled(frame, c, 0.86, true, color, pane_rect);
            }
            HeaderHit::PaneZoom(_) => {
                draw_zoom_icon(frame, c, is_zoomed, color, pane_rect);
            }
            HeaderHit::PaneClose(_) => {
                icons::close(frame, c, 7.5, color, pane_rect);
            }
            _ => {}
        }
        if !disabled {
            let hit_rect = btn_rect.intersect(pane_rect);
            if hit_rect.w > 0.0 && hit_rect.h > 0.0 {
                app.header_hits.push((hit_rect, hit_kind));
            }
        }
    }
    bar
}

/// 绘制窗格放大（对角外扩双箭头）或还原（对角内收双箭头）图标。
fn draw_zoom_icon(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    restore: bool,
    color: Color,
    clip: Rect,
) {
    let cx = cx.round();
    let cy = cy.round();
    let strokes = if restore {
        // 对角内收：从左上/右下指向中心
        [
            Stroke::Line(cx - 5.0, cy - 5.0, cx - 1.5, cy - 1.5),
            Stroke::Line(cx - 4.5, cy - 1.5, cx - 1.5, cy - 1.5),
            Stroke::Line(cx - 1.5, cy - 4.5, cx - 1.5, cy - 1.5),
            Stroke::Line(cx + 5.0, cy + 5.0, cx + 1.5, cy + 1.5),
            Stroke::Line(cx + 4.5, cy + 1.5, cx + 1.5, cy + 1.5),
            Stroke::Line(cx + 1.5, cy + 4.5, cx + 1.5, cy + 1.5),
        ]
    } else {
        // 对角外扩：指向左上角与右下角
        [
            Stroke::Line(cx - 1.5, cy - 1.5, cx - 5.0, cy - 5.0),
            Stroke::Line(cx - 5.0, cy - 2.0, cx - 5.0, cy - 5.0),
            Stroke::Line(cx - 2.0, cy - 5.0, cx - 5.0, cy - 5.0),
            Stroke::Line(cx + 1.5, cy + 1.5, cx + 5.0, cy + 5.0),
            Stroke::Line(cx + 5.0, cy + 2.0, cx + 5.0, cy + 5.0),
            Stroke::Line(cx + 2.0, cy + 5.0, cx + 5.0, cy + 5.0),
        ]
    };
    frame.stroke(&strokes, 1.25, color, clip);
}

/// 绘制单个终端窗格，返回 `(ime_cursor, restart_button_rect)`。
fn draw_pane(
    app: &App,
    frame: &mut Frame<'_>,
    pane_id: u16,
    card: Rect,
    is_active_pane: bool,
    focused: bool,
    marks: &mut Vec<(usize, usize, Color)>,
) -> (Option<Rect>, Option<Rect>) {
    let p = &*app.palette;
    let Some(group) = app.tabs.get(app.active) else {
        return (None, None);
    };
    let Some(tab) = group.panes().find(|pane| pane.id == pane_id) else {
        return (None, None);
    };

    let (cell, lh) = (app.metrics.terminal_cell, app.fonts.terminal_line_height);
    let (ascent, descent) = (app.metrics.terminal.ascent, app.metrics.terminal.descent);
    let view = app.grid_rect_for(card);
    let colors = Colors {
        p,
        reverse: tab.modes.has(Modes::REVERSE),
        min: app.terminal_contrast(),
        bright: app.config.terminal_bold_is_bright == Some(true),
    };
    if colors.reverse {
        frame.rect_clipped(card, 0.0, colors.default_bg(), card);
    }

    let find = app.find.as_ref().filter(|f| f.tab == tab.id);
    let jumped = tab
        .jump
        .and_then(|id| tab.blocks.iter().find(|b| b.id == id));
    let hover_band = if is_active_pane { app.hover_band } else { None };
    let band_clip = Rect::new(card.x, view.y, card.w, view.h);
    let (first, cut) = tab.viewport();
    let origin = view.y - cut * lh;
    enum PaneSelection {
        None,
        Rect(u64, u64, usize, usize),
        Range(crate::app::terminal::Point, crate::app::terminal::Point),
    }
    let selection = if let Some((l0, l1, c0, c1)) = app.rect_selection_bounds(tab) {
        PaneSelection::Rect(l0, l1, c0, c1)
    } else if let Some((from, to)) = tab.selection_range() {
        PaneSelection::Range(from, to)
    } else {
        PaneSelection::None
    };
    let sel_color = if focused {
        p.selection
    } else {
        p.selected_inactive
    };
    let count = tab.grid_rows() as u64 + 2;
    let mut cursor_y = None;
    marks.clear();

    if !tab.images.is_empty() {
        draw_images(frame, tab, view, view, (cell, lh), (first, origin), true);
    }

    for (r, view_row) in tab.rows_from(first, count).into_iter().enumerate() {
        let y = origin + r as f32 * lh;
        if y >= view.bottom() {
            break;
        }
        let row = Rect::new(view.x, y, view.w, lh);
        let (number, block_index) = match view_row {
            ViewRow::Line(number) => (number, tab.block_at(number)),
            ViewRow::Fold(block, hidden) => {
                draw_band(app, frame, tab, view_row, Some(block), row, band_clip, hover_band);
                draw_fold(app, frame, row, (block, hidden), hover_band, view);
                continue;
            }
        };
        draw_band(app, frame, tab, view_row, block_index, row, band_clip, hover_band);
        if number == tab.history.1 + u64::from(tab.cursor.row) {
            cursor_y = Some(y);
        }
        let Some(line) = tab.line(number) else {
            continue;
        };

        marks.clear();
        if jumped.is_some_and(|b| b.command == number) {
            marks.push((0, usize::from(tab.size.cols), p.current_line));
        }
        let selected_cols = match selection {
            PaneSelection::None => None,
            PaneSelection::Rect(l0, l1, c0, c1) => {
                (number >= l0 && number <= l1).then_some((c0, c1))
            }
            PaneSelection::Range(from, to) => {
                if number < from.line || number > to.line {
                    None
                } else {
                    let start = if number == from.line { from.col } else { 0 };
                    let end = if number == to.line { to.col } else { usize::MAX };
                    (start < end).then_some((start, end))
                }
            }
        };
        if let Some((start, end)) = selected_cols {
            marks.push((start, end.min(usize::from(tab.size.cols)), sel_color));
        }
        if let Some(find) = find {
            let first_idx = find.matches.partition_point(|(_, end)| end.line < number);
            let here = find.matches[first_idx..]
                .iter()
                .take_while(|(start, _)| start.line <= number);
            for (idx, &(start, end)) in (first_idx..).zip(here) {
                let color = if find.current == Some(idx) {
                    p.search_current
                } else {
                    p.search_match
                };
                let from = if start.line == number { start.col } else { 0 };
                let to = if end.line == number {
                    end.col
                } else {
                    usize::from(tab.size.cols)
                };
                marks.push((from, to, color));
            }
        }

        let baseline = baseline_in(row, ascent, descent);
        draw_line(app, frame, &colors, line, row, baseline, marks, view);

        // 按住 ⌘ 悬停在 OSC 8 或纯文本网址链接上时画强调色下划线（支持折行多段）。
        if let Some(link) = app.hover_link.as_ref().filter(|l| l.tab == tab.id) {
            for &(line_no, start, end) in &link.spans {
                if line_no == number && end > start {
                    let under = Rect::new(
                        view.x + start as f32 * cell,
                        baseline + 2.0,
                        (end - start) as f32 * cell,
                        1.0,
                    );
                    frame.rect_clipped(under, 0.0, p.accent, view);
                }
            }
        }

        if let Some(block) = block_index.and_then(|i| tab.blocks.get(i))
            && block.command == number
        {
            draw_outcome(app, frame, block, line, row, view);
        }
        if let Some(hint_state) = app.link_hints.as_ref().filter(|s| s.pane_id == tab.id) {
            for hint in &hint_state.hints {
                if hint.line_no == number && hint.label.starts_with(&hint_state.input) {
                    draw_link_hint_pill(app, frame, hint, view, y, cell, lh);
                }
            }
        }
    }

    if !tab.images.is_empty() {
        draw_images(frame, tab, view, view, (cell, lh), (first, origin), false);
    }

    // 吸顶命令行（滚动到某条命令的输出中时盖在顶部并带阴影）。
    if let Some(block) = tab.sticky() {
        draw_sticky(app, frame, tab, &colors, block, card, is_active_pane);
    }

    // 窗格顶部 2px OSC 7501 状态/进度条（分屏多 Agent 并行时直观识别状态）。
    if let Some(status) = &tab.status {
        let bar = match (status.state, status.progress) {
            (StatusState::Blocked, _) => Some((card.w, p.warning)),
            (StatusState::Error, _) => Some((card.w, p.error)),
            (_, Some(pct)) => Some((card.w * (f32::from(pct.min(100)) / 100.0), p.accent)),
            _ => None,
        };
        if let Some((w, color)) = bar
            && w > 0.5
        {
            frame.rect_clipped(Rect::new(card.x, card.y, w, 2.0), 0.0, color, card);
        }
    }

    // 查找匹配刻度（滚动条轨道上）。
    if let Some(find) = find {
        draw_find_marks(frame, app, tab, find, card, view);
    }

    // 右侧滚动条滑块。
    if let Some(thumb) = app.scrollbar_thumb_for(tab, card) {
        let color = if matches!(app.drag, crate::app::Drag::Scrollbar) && is_active_pane {
            p.scrollbar_active
        } else {
            p.scrollbar
        };
        frame.rect_clipped(thumb, 2.0, color, card);
    }

    // `herdr-core` 启动中 / 断线重连中轻量顶部提示胶囊（避免空白窗格无反馈）。
    if tab.ended.is_none()
        && let Some((msg, is_lost)) = app.hc_pane_status_banner(pane_id)
    {
        let pill_h = 24.0;
        let max_w = (view.w - 16.0).max(80.0);
        let text = truncate_end(frame, msg, app.fonts.ui_small, (max_w - 20.0).max(40.0));
        let tw = frame.measure(Font::ui(app.fonts.ui_small), &text);
        let pw = (tw + 20.0).min(max_w);
        let pill = Rect::new(
            (card.x + (card.w - pw) / 2.0).round(),
            (card.y + 8.0).round(),
            pw,
            pill_h,
        );
        draw_popup_surface(frame, p, pill, RADIUS_BAR);
        let fg = if is_lost { p.warning } else { p.text_muted };
        ui_text_small(frame, app, pill.x + 10.0, pill, &text, fg, pill);
    }

    // 终端已退出或断开时的底部提示 + 「重新启动」按钮。
    if tab.ended.is_some() || app.crashed {
        if let Some(y) = cursor_y {
            let blank = tab
                .rows
                .get(usize::from(tab.cursor.row))
                .is_none_or(|line| line.trimmed().is_empty());
            let y = (y + if blank { 0.0 } else { lh }).min(view.bottom() - lh);
            let row = Rect::new(view.x, y, view.w, lh);
            let btn = draw_end_notice(app, frame, tab, row, view, is_active_pane);
            return (None, btn);
        }
        return (None, None);
    }

    // 光标与输入法组字。
    let Some(y) = cursor_y else {
        return (None, None);
    };
    let cursor = tab.cursor;
    let Some(line) = tab.rows.get(usize::from(cursor.row)) else {
        return (None, None);
    };
    let x = view.x + f32::from(cursor.col) * cell;
    let at = Rect::new(
        x,
        y,
        cell * width_at(line, usize::from(cursor.col)) as f32,
        lh,
    );
    let preedit = if focused {
        app.preedit_at(Focus::Terminal)
    } else {
        ""
    };
    let start = preedit_x(x, preedit, cell, view.right());
    let mut anchor = start;
    if !preedit.is_empty() {
        let baseline = baseline_in(at, ascent, descent);
        anchor = draw_preedit(app, frame, (start, y), baseline, view).unwrap_or(start);
    } else if cursor.visible && tab.settle.is_none() {
        draw_cursor(app, frame, &colors, tab, at, focused, view);
    }
    let ime = focused.then(|| Rect::new(anchor.max(view.x), y, cell, lh));
    (ime, None)
}

/// 命令块色带颜色（与 Winc 一致）。
fn band_color(p: &Palette, block: &Block) -> Option<Color> {
    block.output?;
    Some(match block.exit {
        _ if block.running() => p.text_dim,
        Some(0) => p.git_added.alpha(SUCCESS_BAND_ALPHA),
        Some(_) => p.error,
        None => p.text_dim,
    })
}

/// 键盘 Hint 模式（`⇧⌘U`）在可见链接/文件路径起始格绘制的高对比度标签胶囊。
fn draw_link_hint_pill(
    app: &App,
    frame: &mut Frame<'_>,
    hint: &crate::app::LinkHint,
    view: Rect,
    row_y: f32,
    cell: f32,
    lh: f32,
) {
    let p = &*app.palette;
    let tw = frame.measure(Font::ui(app.fonts.ui_small), &hint.label);
    let pw = (tw + 8.0).max(cell * hint.label.len() as f32 + 4.0);
    let ph = (lh - 2.0).max(14.0);
    let px = (view.x + hint.start_col as f32 * cell)
        .min(view.right() - pw)
        .max(view.x)
        .round();
    let py = (row_y + (lh - ph) * 0.5).round();
    let pill = Rect::new(px, py, pw, ph);
    frame.rect_clipped(pill, 4.0, p.accent, view);
    let tx = (pill.x + (pill.w - tw) * 0.5).round();
    ui_text_small(frame, app, tx, pill, &hint.label, p.editor_bg, view);
}

/// 命令块左侧色带。
#[allow(clippy::too_many_arguments)]
fn draw_band(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    row: ViewRow,
    block_index: Option<usize>,
    at: Rect,
    card: Rect,
    hover_band: Option<usize>,
) {
    let index = match row {
        ViewRow::Fold(block, _) => Some(block),
        ViewRow::Line(_) => block_index,
    };
    let Some(block) = index.and_then(|i| tab.blocks.get(i)) else {
        return;
    };
    let Some(color) = band_color(&app.palette, block) else {
        return;
    };
    let line = row.line(tab);
    let last = match row {
        ViewRow::Fold(..) => true,
        ViewRow::Line(l) => l + 1 == tab.block_end(block),
    };
    let top = if line == block.prompt { 2.0 } else { 0.0 };
    let bottom = if last { 2.0 } else { 0.0 };
    let lit = index.is_some() && index == hover_band;
    let (w, color) = if lit {
        (MARK_W + 1.0, color.alpha(1.0))
    } else {
        (MARK_W, color)
    };
    let bar = Rect::new(card.x + BAND_X, at.y + top, w, (at.h - top - bottom).max(0.0));
    frame.rect_clipped(bar, 0.0, color, card);
}

/// 折叠行胶囊：「⋯ 1 284 行」（与 Winc 三段间距排版一致）。
fn draw_fold(
    app: &App,
    frame: &mut Frame<'_>,
    row: Rect,
    (block, hidden): (usize, u64),
    hover_band: Option<usize>,
    clip: Rect,
) {
    let p = &*app.palette;
    let lit = hover_band == Some(block);
    let (fill, color) = if lit {
        (p.selected, p.text)
    } else {
        (p.hover, p.text_muted)
    };
    let count = group_digits(hidden);
    let parts = ["⋯", count.as_str(), tr("行", "lines")];
    let gaps = [6.0, 3.0, 0.0];
    let widths = parts.map(|part| frame.measure(Font::ui(app.fonts.ui), part));
    let pad = 8.0;
    let w = pad * 2.0 + widths.iter().sum::<f32>() + gaps.iter().sum::<f32>();
    let pill = Rect::new(row.x, row.y + 2.0, w, (row.h - 4.0).max(1.0));
    frame.rect_clipped(pill, pill.h / 2.0, fill, clip);
    let mut x = row.x + pad;
    for ((part, width), gap) in parts.iter().zip(widths).zip(gaps) {
        ui_text(frame, app, x, row, part, color, clip);
        x += width + gap;
    }
}

/// 数字按三位一组用空格分开：`1 284`。
fn group_digits(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// 命令行右端结果与耗时：`✓ 12.4 s`、`✗ 1  0.8 s`（与 Winc 一致）。
fn draw_outcome(
    app: &App,
    frame: &mut Frame<'_>,
    block: &Block,
    line: &Line,
    row: Rect,
    clip: Rect,
) {
    let p = &*app.palette;
    let Some(exit) = block.exit.filter(|_| block.output.is_some()) else {
        return;
    };
    let duration = block
        .duration
        .filter(|&ms| ms >= MIN_SHOWN_DURATION)
        .map(format_duration);
    if exit == 0 && block.duration.is_none_or(|d| d < 1000) {
        return;
    }
    let code = (exit != 0).then(|| exit.to_string());
    let measure = |frame: &mut Frame<'_>, s: &str| frame.measure(Font::ui(app.fonts.ui), s);
    let icon = 10.0;
    let code_w = code.as_deref().map_or(0.0, |c| measure(frame, c) + 4.0);
    let time_w = duration.as_deref().map_or(0.0, |d| measure(frame, d) + 8.0);
    let w = icon + code_w + time_w;
    let x = row.right() - w - 4.0;
    let used =
        cells(line.trimmed()).map(|(_, w)| w).sum::<usize>() as f32 * app.metrics.terminal_cell;
    if row.x + used + 2.0 * app.metrics.terminal_cell > x {
        return;
    }
    let icon_center = (x + icon / 2.0, row.y + row.h / 2.0);
    let color = if exit == 0 { p.git_added } else { p.error };
    if exit == 0 {
        icons::check(frame, icon_center, 8.0, color, clip);
    } else {
        icons::close(frame, icon_center, 6.0, color, clip);
    }
    let mut tx = x + icon + 4.0;
    if let Some(code) = &code {
        ui_text(frame, app, tx, row, code, color, clip);
        tx += code_w;
    }
    if let Some(duration) = &duration {
        ui_text(frame, app, tx + 4.0, row, duration, p.text_dim, clip);
    }
}

/// 吸顶命令行：带 6px 下阴影与左侧色带，悬停时亮起，点击跳回该命令顶部（与 Winc 一致）。
fn draw_sticky(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    colors: &Colors<'_>,
    index: usize,
    card: Rect,
    is_active_pane: bool,
) {
    let p = &*app.palette;
    let view = app.grid_rect_for(card);
    let lh = app.fonts.terminal_line_height;
    let block = &tab.blocks[index];
    let band = app.sticky_band_for(card);
    let covered = frame.covered(band, 0.0);
    let content = Rect::new(card.x, band.y, card.w, card.bottom() - band.y);
    frame.within(content, |frame| {
        frame.shadow(band, 0.0, 6.0, 0.0, p.shadow, Some(covered));
    });
    frame.surface_clipped(band, 0.0, colors.default_bg(), card);
    let row = Rect::new(view.x, band.bottom() - lh, view.w, lh);
    let clip = Rect::new(view.x, band.y, view.w, band.h);
    if is_active_pane && app.hover_sticky {
        let hover = Rect::new(view.x - 4.0, row.y, view.w + 4.0, lh);
        frame.rect_clipped(hover, RADIUS_ROW, p.hover, band);
    }
    if let Some(color) = band_color(p, block) {
        let bar = Rect::new(card.x + BAND_X, row.y + 2.0, MARK_W, (lh - 4.0).max(0.0));
        frame.rect_clipped(bar, 0.0, color, band);
    }
    let baseline = baseline_in(
        row,
        app.metrics.terminal.ascent,
        app.metrics.terminal.descent,
    );
    match tab.sticky_line(index) {
        Some(line) => {
            draw_line(app, frame, colors, line, row, baseline, &[], clip);
            draw_outcome(app, frame, block, line, row, clip);
        }
        None => {
            let text = format!("$ {}", block.text);
            ui_text(frame, app, view.x, row, &text, p.text_muted, clip);
        }
    }
}

/// 终端结束提示与「重新启动」按钮（含回车键图标，与 Winc 一致）。
fn draw_end_notice(
    app: &App,
    frame: &mut Frame<'_>,
    tab: &TermTab,
    row: Rect,
    clip: Rect,
    is_active_pane: bool,
) -> Option<Rect> {
    let p = &*app.palette;
    let (note, color) = if app.crashed {
        (tr("终端辅助进程已退出", "Terminal helper exited").to_owned(), p.error)
    } else {
        match tab.ended? {
            TabEnd::Exited(code) => (if is_en() { format!("Process exited (code {code})") } else if is_zh_hant() { format!("處理程序已結束（結束代碼 {code}）") } else { format!("进程已退出（退出码 {code}）") }, p.text_dim),
            TabEnd::Disconnected => (tr("终端连接已断开", "Terminal disconnected").to_owned(), p.error),
        }
    };
    frame.surface_clipped(row, 0.0, p.editor_bg, clip);
    let label = tr("重新启动", "Restart");
    let label_w = frame.measure(Font::ui(app.fonts.ui), label);
    let btn_w = label_w + RESTART_ICON + 12.0;
    let note_max_w = (row.w - btn_w - 14.0).max(0.0);
    let shown_note = truncate_end(frame, &note, app.fonts.ui, note_max_w);
    let note_w = if note_max_w > 12.0 {
        ui_text(frame, app, row.x, row, &shown_note, color, clip);
        frame.measure(Font::ui(app.fonts.ui), &shown_note) + 10.0
    } else {
        0.0
    };
    let button = Rect::new(
        (row.x + note_w).min((row.right() - btn_w).max(row.x)),
        row.y,
        btn_w.min(row.w),
        row.h,
    );
    let hovered = is_active_pane && app.hover == Some(HeaderHit::Restart);
    let fill = if hovered { p.hover } else { p.tab_fill };
    frame.rect_clipped(button, button.h / 2.0, fill, clip);
    let icon = (
        button.x + 6.0 + icons::RETURN_KEY_WIDTH / 2.0,
        button.y + button.h / 2.0,
    );
    icons::return_key(frame, icon, p.text, clip);
    ui_text(frame, app, button.x + 6.0 + RESTART_ICON, row, label, p.text, button.intersect(clip));
    let hit = button.intersect(clip);
    (is_active_pane && hit.w > 0.0 && hit.h > 0.0).then_some(hit)
}

/// 查找匹配刻度使用的单次折叠行映射快照（避免每条刻度重复调用 `tab.display_of` 重建折叠表）。
struct FindMarkLayout {
    first: u64,
    display_len: u64,
    folds: Vec<(u64, u64)>,
}

impl FindMarkLayout {
    fn of(tab: &TermTab) -> Self {
        let first = tab.history.0;
        let last = tab.history.1 + tab.rows.len() as u64;
        let mut folds = Vec::new();
        if !tab.folded.is_empty() && !tab.modes.has(Modes::ALT_SCREEN) {
            for b in &tab.blocks {
                if !tab.folded.contains(&b.id) {
                    continue;
                }
                let (Some(output), Some(end)) = (b.output, b.end) else {
                    continue;
                };
                let start = output.max(first);
                let end = end.min(last);
                if end > start {
                    folds.push((start, end));
                }
            }
        }
        Self::from_parts(first, last, folds)
    }

    fn from_parts(first: u64, last: u64, folds: Vec<(u64, u64)>) -> Self {
        let hidden: u64 = folds.iter().map(|&(s, e)| e - s - 1).sum();
        let display_len = last.saturating_sub(first).saturating_sub(hidden);
        Self { first, display_len, folds }
    }

    fn display_of(&self, line: u64) -> u64 {
        let line = line.max(self.first);
        let mut d = line - self.first;
        for &(start, end) in &self.folds {
            if start >= line {
                break;
            }
            if line < end {
                d -= line - start;
                break;
            }
            d -= end - start - 1;
        }
        d
    }
}

/// 滚动条轨道上的查找匹配刻度（与 Winc 一致，单次构建折叠映射并向上取整采样步长）。
fn draw_find_marks(
    frame: &mut Frame<'_>,
    app: &App,
    tab: &TermTab,
    find: &TermFind,
    card: Rect,
    view: Rect,
) {
    const MAX_MARKS: usize = 2000;
    const MARK_SIZE: (f32, f32) = (4.0, 2.0);
    if find.matches.is_empty() {
        return;
    }
    let p = &*app.palette;
    let lh = app.fonts.terminal_line_height;
    let layout = FindMarkLayout::of(tab);
    let content = (layout.display_len as f32 * lh).max(view.h).max(1.0);
    let x = card.right() - 2.0 - MARK_SIZE.0;
    let clip = Rect::new(card.x, view.y, card.w, view.h);
    let mark = |frame: &mut Frame<'_>, at: usize, color: Color| {
        let display = layout.display_of(find.matches[at].0.line) as f32;
        let y = view.y + display * lh / content * view.h;
        frame.rect_clipped(Rect::new(x, y, MARK_SIZE.0, MARK_SIZE.1), 0.0, color, clip);
    };
    let step = find.matches.len().div_ceil(MAX_MARKS).max(1);
    for at in (0..find.matches.len()).step_by(step) {
        mark(frame, at, p.search_match);
    }
    if let Some(current) = find.current.filter(|&i| i < find.matches.len()) {
        mark(frame, current, p.accent);
    }
}

/// 查找条：浮在内容区右上角，与 Winc 查找条完全一致（`Aa`/`ab`/`.*` 开关、计数、真实光标）。
fn draw_find(app: &mut App, frame: &mut Frame<'_>) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let Some(bar) = app.find_bar_rect() else {
        return;
    };
    let Some(mut find) = app.find.take() else {
        return;
    };
    let focused = app.focused && app.focus == Focus::Find;
    let covered = frame.covered(bar, RADIUS_TAB);
    let edge = bar.inset(-1.0, -1.0);
    frame.rect_except(edge, RADIUS_TAB + 1.0, p.popup_border, covered);
    frame.rounded(bar, RADIUS_TAB, p.popup_bg);

    let inset = (bar.h - BUTTON_SMALL) / 2.0;
    let history = Rect::new(bar.x + inset, bar.y + inset, BUTTON_SMALL, BUTTON_SMALL);
    let button = |i: f32| {
        let x = bar.right() - inset - BUTTON_SMALL - i * (BUTTON_SMALL + BUTTON_GAP);
        Rect::new(x, bar.y + inset, BUTTON_SMALL, BUTTON_SMALL)
    };
    let (close, next, previous) = (button(0.0), button(1.0), button(2.0));
    let hovered = |hit: HeaderHit| app.hover == Some(hit);
    let history_hovered = hovered(HeaderHit::FindHistory);
    draw_button(frame, p, history, bar, history_hovered, false);
    let history_color = if history_hovered {
        p.text
    } else if app.search_history.is_empty() {
        p.text_dim
    } else {
        p.text_muted
    };
    icons::history(frame, center(history), history_color, bar);
    let can_step = !find.matches.is_empty();
    let step = if can_step { p.text_muted } else { p.text_dim };
    draw_button(
        frame,
        p,
        previous,
        bar,
        can_step && hovered(HeaderHit::FindPrev),
        false,
    );
    draw_button(
        frame,
        p,
        next,
        bar,
        can_step && hovered(HeaderHit::FindNext),
        false,
    );
    draw_button(frame, p, close, bar, hovered(HeaderHit::FindClose), false);
    icons::chevron(
        frame,
        center(previous),
        8.0,
        icons::Direction::Up,
        step,
        bar,
    );
    icons::chevron(
        frame,
        center(next),
        8.0,
        icons::Direction::Down,
        step,
        bar,
    );
    icons::close(frame, center(close), 7.0, p.text_muted, bar);

    let option = |i: f32| {
        let x = previous.x - 6.0 - (3.0 - i) * (TOGGLE_W + BUTTON_GAP) + BUTTON_GAP;
        Rect::new(x, previous.y, TOGGLE_W, BUTTON_SMALL)
    };
    let options = [
        (option(0.0), find.case_sensitive, HeaderHit::FindCase),
        (option(1.0), find.whole_word, HeaderHit::FindWord),
        (option(2.0), find.regex, HeaderHit::FindRegex),
    ];
    let show_options = bar.w >= FIND_OPTIONS_MIN;
    if show_options {
        draw_search_options(
            app,
            frame,
            options.map(|(rect, on, hit)| (rect, on, hovered(hit))),
            bar,
        );
    }

    let count = match (
        find.field.text().is_empty(),
        find.matches.len(),
        find.current,
    ) {
        (true, ..) => String::new(),
        _ if find.invalid => tr("正则无效", "Invalid regex").to_owned(),
        (false, 0, _) if !find.loaded => tr("查找中…", "Searching…").to_owned(),
        (false, 0, _) => tr("无结果", "No results").to_owned(),
        (false, n, Some(i)) => format!("{}/{n}", i + 1),
        (false, n, None) => format!("{n}"),
    };
    let failed = find.invalid || (!count.is_empty() && find.loaded && !can_step);
    let count_color = if failed { p.error } else { p.text_dim };
    let right = if show_options {
        options[0].0.x - 6.0
    } else {
        previous.x - 6.0
    };
    let count_x = right - frame.measure(Font::ui(app.fonts.ui_small), &count);
    ui_text_small(frame, app, count_x, bar, &count, count_color, bar);
    let text_right = if count.is_empty() {
        right
    } else {
        count_x - 10.0
    };
    let left = history.right() + 4.0;
    let field_rect = Rect::new(left, bar.y, (text_right - left).max(0.0), bar.h);
    let caret = draw_bar_field(app, frame, field_rect, &mut find.field, tr("查找", "Find"), focused);
    if focused && caret.is_some() {
        app.ime_cursor = caret;
    }
    app.find = Some(find);

    // 排在命中列表最前，覆盖下方内容。
    let mut hits: Vec<(Rect, HeaderHit)> = options
        .into_iter()
        .filter(|_| show_options)
        .map(|(rect, _, hit)| (rect, hit))
        .collect();
    hits.extend([
        (history, HeaderHit::FindHistory),
        (previous, HeaderHit::FindPrev),
        (next, HeaderHit::FindNext),
        (close, HeaderHit::FindClose),
        (bar, HeaderHit::FindBar),
    ]);
    app.header_hits.splice(0..0, hits);
}

/// 跨标签 / 跨窗格全局查找居中浮层卡片（`⇧⌘F`）。
fn draw_global_find(app: &mut App, frame: &mut Frame<'_>) {
    if app.global_find.is_none() {
        return;
    }
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let full = Rect::new(0.0, 0.0, app.window_size.0, app.window_size.1);
    frame.rect(full, p.scrim);

    let body = app.body_rect();
    let Some(mut gf) = app.global_find.take() else {
        return;
    };

    let max_w = (body.w - 32.0).max(240.0);
    let card_w = max_w.min(560.0).round();
    let pad = 10.0_f32;
    let top_h = 44.0_f32;
    let row_h = 30.0_f32;
    let visible_max = crate::app::find::GLOBAL_FIND_VISIBLE_ROWS;
    let total_hits = gf.hits.len();
    let show_rows = if gf.field.text().is_empty() || gf.invalid {
        0
    } else if total_hits == 0 {
        1
    } else {
        total_hits.min(visible_max)
    };
    let list_pad_v = if show_rows > 0 { 6.0 } else { 0.0 };
    let list_h = show_rows as f32 * row_h + list_pad_v * 2.0;
    let card_h = (top_h + if show_rows > 0 { 1.0 + list_h } else { 0.0 }).round();
    let card_x = (body.x + (body.w - card_w) * 0.5).round();
    let card_y = (body.y + 18.0)
        .min((full.bottom() - card_h - 16.0).max(body.y + 8.0))
        .round();
    let card = Rect::new(card_x, card_y, card_w, card_h);

    draw_card_frame(frame, p, card, RADIUS_CARD);
    frame.rounded(card, RADIUS_CARD, p.popup_bg);

    let focused = app.focused && app.focus == Focus::GlobalFind;
    let hovered = |hit: HeaderHit| app.hover == Some(hit);

    let btn_y = card.y + (top_h - BUTTON_SMALL) * 0.5;
    let close = Rect::new(
        card.right() - pad - BUTTON_SMALL,
        btn_y,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    draw_button(
        frame,
        p,
        close,
        card,
        hovered(HeaderHit::GlobalFindClose),
        false,
    );
    icons::close(frame, center(close), 7.0, p.text_muted, card);

    let opt = |i: f32| {
        let x = close.x - 6.0 - (3.0 - i) * (TOGGLE_W + BUTTON_GAP) + BUTTON_GAP;
        Rect::new(x, btn_y, TOGGLE_W, BUTTON_SMALL)
    };
    let options = [
        (opt(0.0), gf.case_sensitive, HeaderHit::GlobalFindCase),
        (opt(1.0), gf.whole_word, HeaderHit::GlobalFindWord),
        (opt(2.0), gf.regex, HeaderHit::GlobalFindRegex),
    ];
    draw_search_options(
        app,
        frame,
        options.map(|(rect, on, hit)| (rect, on, hovered(hit))),
        card,
    );

    let query_empty = gf.field.text().is_empty();
    let count = if query_empty {
        String::new()
    } else if gf.invalid {
        tr("正则无效", "Invalid regex").to_owned()
    } else if total_hits == 0 {
        tr("无结果", "No results").to_owned()
    } else {
        crate::i18n::pick3(
            format!("{total_hits} 处命中"),
            format!("{total_hits} 處命中"),
            if total_hits == 1 {
                "1 match".to_owned()
            } else {
                format!("{total_hits} matches")
            },
        )
    };
    let count_color = if gf.invalid || (!query_empty && total_hits == 0) {
        p.error
    } else {
        p.text_dim
    };
    let count_right = options[0].0.x - 8.0;
    let count_w = if count.is_empty() {
        0.0
    } else {
        frame.measure(Font::ui(app.fonts.ui_small), &count)
    };
    let count_x = count_right - count_w;
    let top_row = Rect::new(card.x, card.y, card.w, top_h);
    if !count.is_empty() {
        ui_text_small(frame, app, count_x, top_row, &count, count_color, card);
    }
    let field_right = if count.is_empty() {
        count_right
    } else {
        count_x - 8.0
    };
    let field_box_rect = Rect::new(
        card.x + pad,
        card.y + 8.0,
        (field_right - (card.x + pad)).max(80.0),
        top_h - 16.0,
    );
    field_box(app, frame, field_box_rect, p.popup_bg, focused, gf.invalid);
    let inner_field = field_box_rect.inset(8.0, 0.0);
    let caret = draw_bar_field(
        app,
        frame,
        inner_field,
        &mut gf.field,
        tr("全局查找（跨标签 / 窗格）", "Global find (all tabs & panes)"),
        focused,
    );
    if focused && caret.is_some() {
        app.ime_cursor = caret;
    }

    let mut row_hits = Vec::new();
    if show_rows > 0 {
        frame.rect_clipped(
            Rect::new(card.x + 1.0, card.y + top_h, (card.w - 2.0).max(0.0), 1.0),
            0.0,
            p.separator,
            card,
        );
        let list_top = card.y + top_h + 1.0 + list_pad_v;
        if total_hits == 0 {
            let empty_row = Rect::new(card.x + pad, list_top, card.w - pad * 2.0, row_h);
            let msg = tr(
                "未在任何标签或窗格中找到匹配",
                "No matches found across tabs or panes",
            );
            let shown = truncate_end(frame, msg, app.fonts.ui_small, empty_row.w);
            ui_text_small(
                frame,
                app,
                empty_row.x + 4.0,
                empty_row,
                &shown,
                p.text_dim,
                card,
            );
        } else {
            let max_scroll = total_hits.saturating_sub(visible_max);
            gf.scroll = gf.scroll.min(max_scroll);
            gf.selected = gf.selected.min(total_hits - 1);
            let end = (gf.scroll + visible_max).min(total_hits);
            let scrollbar_reserve = if total_hits > visible_max { 8.0 } else { 0.0 };
            for (slot, idx) in (gf.scroll..end).enumerate() {
                let hit = &gf.hits[idx];
                let row = Rect::new(
                    card.x + 6.0,
                    list_top + slot as f32 * row_h,
                    (card.w - 12.0 - scrollbar_reserve).max(40.0),
                    row_h,
                );
                let is_sel = idx == gf.selected;
                let is_hov = hovered(HeaderHit::GlobalFindRow(idx));
                if is_sel {
                    frame.rect_clipped(row, RADIUS_ROW, p.selected, card);
                } else if is_hov {
                    frame.rect_clipped(row, RADIUS_ROW, p.hover, card);
                }
                let badge = format!("[{} · #{}]", hit.tab_label, hit.pane_id);
                let max_badge_w = (row.w * 0.36).max(60.0);
                let badge_shown = truncate_end(frame, &badge, app.fonts.ui_small, max_badge_w);
                let badge_w = frame.measure(Font::ui(app.fonts.ui_small), &badge_shown);
                let badge_x = row.x + 8.0;
                let badge_color = if is_sel { p.accent } else { p.text_muted };
                ui_text_small(frame, app, badge_x, row, &badge_shown, badge_color, row);

                let text_x = badge_x + badge_w + 8.0;
                let text_w = (row.right() - 8.0 - text_x).max(0.0);
                if text_w > 4.0 {
                    let preview = truncate_end(frame, &hit.preview, app.fonts.ui_small, text_w);
                    ui_text_small(frame, app, text_x, row, &preview, p.text, row);
                }
                row_hits.push((row, HeaderHit::GlobalFindRow(idx)));
            }
            if total_hits > visible_max {
                let track_h = visible_max as f32 * row_h;
                let track = Rect::new(
                    card.right() - 7.0,
                    list_top + 2.0,
                    3.0,
                    (track_h - 4.0).max(4.0),
                );
                let thumb_h = ((visible_max as f32 / total_hits as f32) * track.h)
                    .max(16.0)
                    .min(track.h);
                let ratio = if max_scroll == 0 {
                    0.0
                } else {
                    gf.scroll as f32 / max_scroll as f32
                };
                let thumb_y = track.y + (track.h - thumb_h) * ratio;
                frame.rect_clipped(
                    Rect::new(track.x, thumb_y, track.w, thumb_h),
                    1.5,
                    p.text_dim,
                    card,
                );
            }
        }
    }

    app.global_find = Some(gf);

    let mut hits = Vec::with_capacity(7 + row_hits.len());
    hits.push((close, HeaderHit::GlobalFindClose));
    hits.extend(options.into_iter().map(|(rect, _, hit)| (rect, hit)));
    hits.push((field_box_rect, HeaderHit::GlobalFindField));
    hits.extend(row_hits);
    hits.push((card, HeaderHit::GlobalFindCard));
    hits.push((full, HeaderHit::GlobalFindBackdrop));
    app.header_hits.splice(0..0, hits);
}

const NOTICE_MARGIN: f32 = 8.0;
const NOTICE_ICON_X: f32 = 16.0;
const NOTICE_TEXT_X: f32 = 30.0;
const NOTICE_H: f32 = 36.0;
const NOTICE_LINE_HEIGHT_RATIO: f32 = 1.4;

/// 计算右上角 Toast 卡片的基准顶部 Y 坐标（若右上角打开了查找条则自动下移避让）。
fn toast_base_top(app: &App, body: Rect) -> f32 {
    if app
        .find_bar_rect()
        .is_some_and(|bar| bar.right() > body.right() - 40.0 && bar.y < body.y + 60.0)
    {
        body.y + NOTICE_MARGIN + 44.0
    } else {
        body.y + NOTICE_MARGIN
    }
}

/// 正在进行 SSH 远端文件上传时，在右上角复用 Toast 卡片显示实时进度条、速率与取消按钮。
fn draw_upload_toast(app: &mut App, frame: &mut Frame<'_>) -> Option<Rect> {
    if app.tabs.is_empty() {
        return None;
    }
    let up = app.upload_progress.clone()?;
    if !up.visible() {
        return None;
    }

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let body = app.body_rect();
    let (size, small) = (app.fonts.ui, app.fonts.ui_small);

    let raw_title = if up.file_count > 1 {
        if is_en() { format!("Uploading to {} ({}/{})", up.host, up.file_index + 1, up.file_count) } else if is_zh_hant() { format!("正在上傳至 {} ({}/{})", up.host, up.file_index + 1, up.file_count) } else { format!("正在上传到 {} ({}/{})", up.host, up.file_index + 1, up.file_count) }
    } else {
        if is_en() { format!("Uploading to {}", up.host) } else if is_zh_hant() { format!("正在上傳至 {}", up.host) } else { format!("正在上传到 {}", up.host) }
    };
    let pct = if up.total > 0 {
        ((up.sent as f64 / up.total as f64) * 100.0).clamp(0.0, 100.0) as u32
    } else {
        0
    };
    let sent_s = crate::app::paste::format_size(up.sent);
    let total_s = crate::app::paste::format_size(up.total);
    let speed = if up.bytes_per_sec >= 1.0 {
        format!(" · {}/s", crate::app::paste::format_size(up.bytes_per_sec as u64))
    } else {
        String::new()
    };
    let raw_detail = format!("{} · {sent_s} / {total_s} ({pct}%){speed}", up.file_name);

    let close_w = BUTTON_SMALL + 6.0;
    let pad = NOTICE_TEXT_X + 16.0;
    let max_room = (body.w - 2.0 * NOTICE_MARGIN - 20.0 - pad - close_w).clamp(120.0, 480.0);
    let title = truncate_end(frame, &raw_title, size, max_room);
    let detail = truncate_end(frame, &raw_detail, small, max_room);
    let text_w = frame
        .measure(Font::ui(size), &title)
        .max(frame.measure(Font::ui(small), &detail));
    let max_w = (body.w - 2.0 * NOTICE_MARGIN).max(160.0);
    let width = (text_w + pad + close_w).ceil().clamp(220.0_f32.min(max_w), max_w);
    let detail_h = (small * NOTICE_LINE_HEIGHT_RATIO).round();
    let progress_pad = 6.0;
    let height = NOTICE_H + detail_h + progress_pad;
    let top = toast_base_top(app, body);
    let vis_elapsed = up.visible_elapsed().unwrap_or_default();
    let (opacity, dy) = popup_enter_motion(vis_elapsed, app.animations_enabled(), true);
    let x = (body.right() - NOTICE_MARGIN - width)
        .max(body.x + NOTICE_MARGIN)
        .round();
    let rect = Rect::new(x, (top + dy).round(), width, height);
    let line_h = (size * NOTICE_LINE_HEIGHT_RATIO).round();
    let title_row = Rect::new(rect.x, rect.y + (NOTICE_H - line_h) / 2.0, rect.w, line_h);
    let detail_row = Rect::new(rect.x, title_row.bottom(), rect.w, detail_h);

    let close = Rect::new(
        rect.right() - 6.0 - BUTTON_SMALL,
        rect.y + (rect.h - 4.0 - BUTTON_SMALL) / 2.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    frame.with_opacity(opacity, |frame| {
        draw_popup_surface(frame, p, rect, RADIUS_BAR);

        let icon_center = (rect.x + NOTICE_ICON_X, title_row.y + title_row.h / 2.0);
        icons::remote(frame, icon_center, p.accent, rect);

        let text_x = rect.x + NOTICE_TEXT_X;
        ui_text(frame, app, text_x, title_row, &title, p.text, rect);
        ui_text_small(frame, app, text_x, detail_row, &detail, p.text_muted, rect);

        let track = Rect::new(rect.x + 6.0, rect.bottom() - 4.0, (rect.w - 12.0).max(0.0), 2.5);
        frame.rounded(track, 1.25, p.border);
        let ratio = if up.total > 0 {
            (up.sent as f32 / up.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if ratio > 0.0 && track.w > 0.0 {
            let fill_w = (track.w * ratio).max(2.5).min(track.w);
            frame.rounded(Rect::new(track.x, track.y, fill_w, track.h), 1.25, p.accent);
        }

        let hovered = app.hover == Some(HeaderHit::CancelUpload);
        draw_button(frame, p, close, rect, hovered, false);
        icons::close(
            frame,
            center(close),
            6.0,
            if hovered { p.text } else { p.text_muted },
            close,
        );
    });
    // 排在命中列表最前，覆盖底层窗格浮动工具栏与终端区域。
    app.header_hits.splice(
        0..0,
        [(close, HeaderHit::CancelUpload), (rect, HeaderHit::Toast)],
    );
    Some(Rect::new(x, top.round(), width, height))
}

/// 有活跃终端标签时，在右上角绘制对齐 Winc 标准样式的 Toast 提示卡（左侧状态图标、白/深底浮卡、
/// 正文+淡色说明双行布局、右侧关闭按钮，6 秒后自动消失）。
fn draw_error_toast(app: &mut App, frame: &mut Frame<'_>, above: Option<Rect>) {
    if app.tabs.is_empty() {
        return;
    }
    let (err, level, action_label, leaving_at) = if let Some(err) = app.error.clone() {
        (
            err,
            app.error_level,
            app.error_action.as_ref().map(|a| a.label.clone()),
            None,
        )
    } else if let Some((err, level, action, at)) = app.error_leaving.clone() {
        (err, level, action.map(|a| a.label), Some(at))
    } else {
        return;
    };

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let body = app.body_rect();
    let (size, small) = (app.fonts.ui, app.fonts.ui_small);
    let (raw_msg, raw_detail) = match err.split_once('：').or_else(|| err.split_once(": ")) {
        Some((head, tail)) if !head.trim().is_empty() && !tail.trim().is_empty() => {
            (head.trim(), Some(tail.trim()))
        }
        _ => (err.as_str(), None),
    };

    let action_btn_w = action_label
        .as_ref()
        .map_or(0.0, |label| pill_button_width(frame, app, label, 16.0, 56.0));
    let action_slot_w = if action_btn_w > 0.0 {
        action_btn_w + 6.0
    } else {
        0.0
    };

    let close_w = BUTTON_SMALL + 6.0;
    let pad = NOTICE_TEXT_X + 16.0;
    let max_toast_w = (body.w - 2.0 * NOTICE_MARGIN).max(120.0);
    let max_room = (max_toast_w - 20.0 - pad - close_w - action_slot_w).clamp(40.0, 480.0);
    let message = truncate_end(frame, raw_msg, size, max_room);
    let detail = raw_detail.map(|d| truncate_end(frame, d, small, max_room));
    let text_w = frame.measure(Font::ui(size), &message).max(
        detail
            .as_ref()
            .map_or(0.0, |d| frame.measure(Font::ui(small), d)),
    );
    let width = (text_w + pad + action_slot_w + close_w)
        .ceil()
        .min(max_toast_w);
    let detail_h = detail
        .as_ref()
        .map_or(0.0, |_| (small * NOTICE_LINE_HEIGHT_RATIO).round());
    let height = NOTICE_H + detail_h;
    let top = above.map_or_else(|| toast_base_top(app, body), |r| r.bottom() + NOTICE_MARGIN);
    let (opacity, dy) = if let Some(at) = leaving_at {
        let op = popup_leave_opacity(at.elapsed(), app.animations_enabled());
        if op <= 0.01 {
            return;
        }
        (op, 0.0)
    } else {
        app.error_entered.map_or((1.0, 0.0), |at| {
            popup_enter_motion(at.elapsed(), app.animations_enabled(), true)
        })
    };
    let x = (body.right() - NOTICE_MARGIN - width)
        .max(body.x + NOTICE_MARGIN)
        .round();
    let rect = Rect::new(x, (top + dy).round(), width, height);
    let line_h = (size * NOTICE_LINE_HEIGHT_RATIO).round();
    let message_row = Rect::new(rect.x, rect.y + (NOTICE_H - line_h) / 2.0, rect.w, line_h);

    let close = Rect::new(
        rect.right() - 6.0 - BUTTON_SMALL,
        rect.y + (rect.h - BUTTON_SMALL) / 2.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    let mut action_btn_rect = None;
    frame.with_opacity(opacity, |frame| {
        draw_popup_surface(frame, p, rect, RADIUS_BAR);

        let icon_center = (rect.x + NOTICE_ICON_X, message_row.y + message_row.h / 2.0);
        if action_label.is_some() {
            icons::check(frame, icon_center, 8.0, p.accent, rect);
        } else {
            match level {
                crate::app::NoticeLevel::Success => {
                    icons::check(frame, icon_center, 8.0, p.git_added, rect);
                }
                crate::app::NoticeLevel::Warning => {
                    icons::warning(frame, icon_center, p.warning, rect);
                }
                crate::app::NoticeLevel::Info => {
                    icons::info(frame, icon_center, p.accent, rect);
                }
                crate::app::NoticeLevel::Error => {
                    icons::error(frame, icon_center, p.error, rect);
                }
            }
        }

        let text_x = rect.x + NOTICE_TEXT_X;
        ui_text(frame, app, text_x, message_row, &message, p.text, rect);
        if let Some(detail) = &detail {
            let row = Rect::new(rect.x, message_row.bottom(), rect.w, detail_h);
            ui_text_small(frame, app, text_x, row, detail, p.text_muted, rect);
        }

        if let Some(label) = &action_label {
            let btn_h = 22.0;
            let btn = Rect::new(
                (close.x - 6.0 - action_btn_w).round(),
                (rect.y + (rect.h - btn_h) / 2.0).round(),
                action_btn_w,
                btn_h,
            );
            let btn_hovered = app.hover == Some(HeaderHit::ErrorAction);
            draw_pill_button(
                app,
                frame,
                btn,
                label,
                PillButtonRole::Primary,
                btn_hovered,
                true,
                rect,
            );
            action_btn_rect = Some(btn);
        }
        let hovered = app.hover == Some(HeaderHit::DismissError);
        draw_button(frame, p, close, rect, hovered, false);
        icons::close(
            frame,
            center(close),
            6.0,
            if hovered { p.text } else { p.text_muted },
            close,
        );
    });
    if leaving_at.is_none() {
        // 排在命中列表最前，覆盖底层窗格浮动工具栏与终端区域。
        let mut hits = Vec::with_capacity(3);
        if let Some(btn) = action_btn_rect {
            hits.push((btn, HeaderHit::ErrorAction));
        }
        hits.push((close, HeaderHit::DismissError));
        hits.push((rect, HeaderHit::Toast));
        app.header_hits.splice(0..0, hits);
    }
}

#[cfg(test)]
mod tests {
    use super::FindMarkLayout;

    #[test]
    fn find_mark_layout_without_folds() {
        let layout = FindMarkLayout::from_parts(10, 40, Vec::new());
        assert_eq!(layout.display_len, 30);
        assert_eq!(layout.display_of(5), 0);
        assert_eq!(layout.display_of(10), 0);
        assert_eq!(layout.display_of(25), 15);
    }

    #[test]
    fn find_mark_layout_with_multiple_folds() {
        // Range [0, 30), folds: [5, 10) hides 4 lines, [15, 21) hides 5 lines.
        let layout = FindMarkLayout::from_parts(0, 30, vec![(5, 10), (15, 21)]);
        assert_eq!(layout.display_len, 21);
        assert_eq!(layout.display_of(4), 4);
        // Lines inside [5, 10) collapse onto display row 5.
        assert_eq!(layout.display_of(5), 5);
        assert_eq!(layout.display_of(7), 5);
        assert_eq!(layout.display_of(9), 5);
        // Line 10 is right after the first fold: 10 - 4 = 6.
        assert_eq!(layout.display_of(10), 6);
        assert_eq!(layout.display_of(14), 10);
        // Lines inside [15, 21) collapse onto display row 11.
        assert_eq!(layout.display_of(15), 11);
        assert_eq!(layout.display_of(20), 11);
        // Line 21 is right after the second fold: 21 - 4 - 5 = 12.
        assert_eq!(layout.display_of(21), 12);
        assert_eq!(layout.display_of(29), 20);
    }
}
