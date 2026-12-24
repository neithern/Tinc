//! 命令面板浮层卡片绘制（「显示所有命令」，对齐 Winc `view/overlays.rs::draw_picker` 与 `view/card.rs`）。

use cpui_render::{Color, Frame, Rect};

use crate::app::palette::{
    CommandPaletteState, PALETTE_ITEMS, PALETTE_VISIBLE_ROWS, matched_indices, needle,
};
use crate::app::{App, Focus, HeaderHit};
use crate::i18n::{is_en, tr};
use crate::theme::*;

use super::super::{
    PopupAnchor, ScrollbarSpec, draw_bar_field, draw_card_fx, draw_card_ghost, draw_popup_surface,
    draw_thin_scrollbar, ellipsize, icons, measure_cached, ui_text, ui_text_small,
};

/// 绘制居中浮动的命令面板卡片（以及关闭后的整卡淡出鬼影，始终使用应用 UI 主题 `app.theme_state.palette`）。
pub(super) fn draw_command_palette(app: &mut App, frame: &mut Frame<'_>) {
    let animations = app.animations_enabled();
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    if app.tabs_state.search_state.command_palette.is_none() {
        draw_card_ghost(
            frame,
            p,
            RADIUS_CARD,
            animations,
            &mut app.tabs_state.search_state.command_palette_leaving,
        );
        return;
    }

    let full = Rect::new(
        0.0,
        0.0,
        app.window_host.window_geometry.window_size.0,
        app.window_host.window_geometry.window_size.1,
    );
    let body = app.body_rect();
    let Some(mut pal) = app.tabs_state.search_state.command_palette.take() else {
        return;
    };

    let max_w = (body.w - 32.0).max(260.0);
    let card_w = max_w.min(540.0).round();
    let top_h = 44.0_f32;
    let row_h = 32.0_f32;
    let total = pal.results.len();
    let show_rows = total.clamp(1, PALETTE_VISIBLE_ROWS);
    let list_pad_v = 6.0_f32;
    let list_h = show_rows as f32 * row_h + list_pad_v * 2.0;
    let card_h = (top_h + 1.0 + list_h).round();
    let card_x = (body.x + (body.w - card_w) * 0.5).round();
    let card_y = (body.y + 18.0)
        .min((full.bottom() - card_h - 16.0).max(body.y + 8.0))
        .round();
    let card = Rect::new(card_x, card_y, card_w, card_h);

    let mut motion = std::mem::replace(&mut pal.motion, crate::app::ui_state::CardMotion::new());
    let (field_box_rect, row_hits) = draw_card_fx(
        frame,
        p,
        card,
        RADIUS_CARD,
        PopupAnchor::TopCenter,
        animations,
        &mut motion,
        |frame| draw_card_contents(app, frame, p, card, top_h, row_h, list_pad_v, &mut pal),
    );
    pal.motion = motion;
    app.tabs_state.search_state.command_palette = Some(pal);

    let mut hits = Vec::with_capacity(3 + row_hits.len());
    hits.push((field_box_rect, HeaderHit::PaletteField));
    hits.extend(row_hits);
    hits.push((card, HeaderHit::PaletteCard));
    hits.push((full, HeaderHit::PaletteBackdrop));
    app.tabs_state.header_state.header_hits.splice(0..0, hits);
}

/// 绘制命令面板卡片主体（无全屏暗色遮罩，配色对齐 Winc `draw_picker_card` + `draw_palette_rows`）。
#[allow(clippy::too_many_arguments)]
fn draw_card_contents(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    card: Rect,
    top_h: f32,
    row_h: f32,
    list_pad_v: f32,
    pal: &mut CommandPaletteState,
) -> (Rect, Vec<(Rect, HeaderHit)>) {
    let pad = 12.0_f32;
    let total = pal.results.len();
    let list_h = card.h - top_h - 1.0;
    let list_rect = Rect::new(card.x, card.y + top_h + 1.0, card.w, list_h);
    let focused = app.window_host.flags.focused && app.focus == Focus::CommandPalette;
    let cur_hover = app.tabs_state.header_state.hover_state.hover;
    let query_chars = needle(pal.field.text());
    let is_zh = !is_en();

    let count_text = if total == 0 {
        tr("无匹配", "No matches").to_owned()
    } else if is_zh {
        format!("{total} 条命令")
    } else if total == 1 {
        "1 command".to_owned()
    } else {
        format!("{total} commands")
    };

    draw_popup_surface(frame, p, card, RADIUS_CARD);

    // 顶部输入行：左侧放大镜图标 + 单行输入框 + 右侧匹配数量（对齐 Winc `draw_picker_card`）
    let top_rect = Rect::new(card.x, card.y, card.w, top_h);
    let icon_cx = card.x + pad + 7.0;
    let icon_cy = top_rect.y + top_rect.h * 0.5;
    icons::magnifier(frame, (icon_cx, icon_cy), p.text_dim, top_rect);

    let count_w = measure_cached(app, frame, app.theme_state.fonts.ui_small, &count_text);
    let count_x = card.right() - pad - count_w;
    ui_text_small(frame, app, count_x, top_rect, &count_text, p.text_dim, top_rect);

    let field_x = card.x + pad + 22.0;
    let field_w = (count_x - 10.0 - field_x).max(60.0);
    let field_box_rect = Rect::new(field_x, card.y + 4.0, field_w, top_h - 8.0);
    let placeholder = tr("输入命令名或拼音…", "Type a command…");
    let caret = draw_bar_field(app, frame, field_box_rect, &mut pal.field, placeholder, focused);
    if let Some(c) = caret {
        app.ime.cursor = Some(c);
    }

    // 输入栏与结果列表分隔线
    frame.rect(
        Rect::new(card.x + 1.0, card.y + top_h, card.w - 2.0, 1.0),
        p.separator,
    );

    let mut row_hits = Vec::new();
    let list_clip = list_rect.inset(0.0, 2.0);
    if total == 0 {
        let empty_row = Rect::new(field_x, list_rect.y + list_pad_v, card.w - pad * 2.0, row_h);
        ui_text(
            frame,
            app,
            empty_row.x,
            empty_row,
            tr("没有匹配的命令", "No matching commands"),
            p.text_dim,
            list_clip,
        );
        return (field_box_rect, row_hits);
    }

    let end = (pal.scroll + PALETTE_VISIBLE_ROWS).min(total);
    let has_scrollbar = total > PALETTE_VISIBLE_ROWS;
    let right_margin = pad + if has_scrollbar { 10.0 } else { 0.0 };

    for result_idx in pal.scroll..end {
        let item_idx = pal.results[result_idx];
        let item = PALETTE_ITEMS[item_idx];
        let visual_row = result_idx - pal.scroll;
        let row = Rect::new(
            card.x,
            list_rect.y + list_pad_v + visual_row as f32 * row_h,
            card.w,
            row_h,
        );
        let is_selected = result_idx == pal.selected;
        let is_hovered = cur_hover == Some(HeaderHit::PaletteRow(result_idx));
        if is_selected || is_hovered {
            // 对齐 Winc `draw_pick_row`：选中行用 `p.selected_inactive`，悬停行用 `p.hover`
            let bg = if is_selected {
                p.selected_inactive
            } else {
                p.hover
            };
            frame.rect_clipped(row.inset(6.0, 1.0), RADIUS_ROW, bg, list_clip);
        }
        row_hits.push((row, HeaderHit::PaletteRow(result_idx)));

        // 右侧快捷键 + 「最近使用」标注（对齐 Winc `draw_palette_rows`，使用 `p.text_dim` 小字）
        let mut right_limit = card.right() - right_margin;
        let shortcut_label = item
            .shortcut_action()
            .map(|act| app.prefs_state.shortcuts.label(act));
        if let Some(label) = shortcut_label
            && !label.is_empty()
        {
            let sw = measure_cached(app, frame, app.theme_state.fonts.ui_small, label);
            right_limit -= sw;
            ui_text_small(frame, app, right_limit, row, label, p.text_dim, list_clip);
            right_limit -= 14.0;
        }
        if result_idx == 0 && pal.recent_count > 0 {
            let recent_tag = tr("最近使用", "Recently Used");
            let rw = measure_cached(app, frame, app.theme_state.fonts.ui_small, recent_tag);
            if right_limit - rw > field_x + 80.0 {
                right_limit -= rw;
                ui_text_small(frame, app, right_limit, row, recent_tag, p.text_dim, list_clip);
                right_limit -= 14.0;
            }
        }

        // 左侧主标题与副标题（双语展示，中英文谁命中高亮谁，对齐 Winc `marked_label`）
        let title = item.title();
        let text_x = card.x + pad + 2.0;
        let avail_w = (right_limit - text_x).max(40.0);
        let drawn_title = ellipsize(frame, title, app.theme_state.fonts.ui, avail_w);
        let hit_chars = matched_indices(&query_chars, &drawn_title);
        let next_x = draw_highlighted_text(
            app,
            frame,
            text_x,
            row,
            &drawn_title,
            &hit_chars,
            p.text,
            p.accent,
            false,
            list_clip,
        );

        let sub = if is_zh { item.en } else { item.group() };
        let sub_x = next_x + 8.0;
        if sub_x + 24.0 < right_limit {
            let sub_avail = right_limit - sub_x;
            let sub_text = ellipsize(frame, sub, app.theme_state.fonts.ui_small, sub_avail);
            let sub_hits = if sub_text.len() == sub.len() {
                matched_indices(&query_chars, &sub_text)
            } else {
                Vec::new()
            };
            draw_highlighted_text(
                app,
                frame,
                sub_x,
                row,
                &sub_text,
                &sub_hits,
                p.text_dim,
                p.accent,
                true,
                list_clip,
            );
        }
    }

    // 细滚动条（对齐全局查找浮层，支持悬停变粗与拖拽）
    if has_scrollbar {
        let max_scroll = total.saturating_sub(PALETTE_VISIBLE_ROWS);
        let track_h = (list_rect.h - 12.0).max(16.0);
        let track = Rect::new(card.right() - 6.0, list_rect.y + 6.0, 4.0, track_h);
        draw_thin_scrollbar(
            app,
            frame,
            total as f32 / PALETTE_VISIBLE_ROWS as f32 * track.h,
            16.0,
            ScrollbarSpec {
                target: crate::app::geometry::ScrollbarTarget::CommandPalette,
                track,
                hit_right: card.right(),
                scroll: pal.scroll as f32,
                max_scroll: max_scroll as f32,
                clip: card,
            },
        );
    }

    (field_box_rect, row_hits)
}

/// 绘制带命中字符高亮的单行文本，返回绘制结束的 X 坐标。
#[allow(clippy::too_many_arguments)]
fn draw_highlighted_text(
    app: &App,
    frame: &mut Frame<'_>,
    mut x: f32,
    row: Rect,
    text: &str,
    hits: &[usize],
    normal: Color,
    highlight: Color,
    small: bool,
    clip: Rect,
) -> f32 {
    let draw_seg = |frame: &mut Frame<'_>, x: f32, slice: &str, color: Color| {
        if small {
            ui_text_small(frame, app, x, row, slice, color, clip)
        } else {
            ui_text(frame, app, x, row, slice, color, clip)
        }
    };
    if hits.is_empty() {
        return draw_seg(frame, x, text, normal);
    }
    let mut hit_idx = 0usize;
    let mut seg_start = 0usize;
    let mut seg_hit = false;

    for (char_i, (byte_i, _)) in text.char_indices().enumerate() {
        while hit_idx < hits.len() && hits[hit_idx] < char_i {
            hit_idx += 1;
        }
        let is_hit = hit_idx < hits.len() && hits[hit_idx] == char_i;
        if char_i == 0 {
            seg_hit = is_hit;
            continue;
        }
        if is_hit != seg_hit {
            let slice = &text[seg_start..byte_i];
            let color = if seg_hit { highlight } else { normal };
            x = draw_seg(frame, x, slice, color);
            seg_start = byte_i;
            seg_hit = is_hit;
        }
    }
    if seg_start < text.len() {
        let slice = &text[seg_start..];
        let color = if seg_hit { highlight } else { normal };
        x = draw_seg(frame, x, slice, color);
    }
    x
}
