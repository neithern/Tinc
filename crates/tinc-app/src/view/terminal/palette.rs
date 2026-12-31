//! 统一命令面板浮层卡片绘制（「显示命令面板」，对齐 Winc `view/overlays.rs::draw_picker` 与 `view/card.rs`）。

use std::fmt::Write as _;

use cpui_render::{Color, Frame, Rect};

use crate::app::palette::{
    CommandPaletteState, ConnectTarget, PALETTE_ITEMS, PALETTE_VISIBLE_ROWS, PaletteMode,
    PaletteRow, SubPickerAction, SubPickerKind, matched_indices, needle,
};
use crate::app::{App, Focus, HeaderHit};
use crate::i18n::{is_en, tr};
use crate::theme::*;

use super::super::{
    PopupAnchor, ScrollbarSpec, agent_icons, draw_bar_field, draw_card_fx, draw_card_ghost,
    draw_popup_surface, draw_search_options, draw_thin_scrollbar, ellipsize_cached, icons,
    measure_cached, truncate_end, ui_text, ui_text_small,
};

/// 绘制命令面板主体返回的命中几何集合。
struct PaletteCardHits {
    field_rect: Rect,
    opt_hits: Vec<(Rect, HeaderHit)>,
    row_hits: Vec<(Rect, HeaderHit)>,
}

/// 绘制居中浮动的统一命令面板卡片（以及关闭后的整卡淡出鬼影，始终使用应用 UI 主题 `app.theme_state.palette`）。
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
    let card_w = max_w.min(560.0).round();
    let top_h = 44.0_f32;
    let row_h = 32.0_f32;
    let total = pal.rows.len();
    let show_rows = if pal.mode == PaletteMode::GlobalFind
        && (pal.effective_query().is_empty() || pal.find_invalid)
    {
        0
    } else {
        total.clamp(1, PALETTE_VISIBLE_ROWS)
    };
    let list_pad_v = if show_rows > 0 { 6.0_f32 } else { 0.0 };
    let list_h = show_rows as f32 * row_h + list_pad_v * 2.0;
    let card_h = (top_h + if show_rows > 0 { 1.0 + list_h } else { 0.0 }).round();
    let card_x = (body.x + (body.w - card_w) * 0.5).round();
    let card_y = (body.y + 18.0)
        .min((full.bottom() - card_h - 16.0).max(body.y + 8.0))
        .round();
    let card = Rect::new(card_x, card_y, card_w, card_h);

    let mut motion = std::mem::replace(&mut pal.motion, crate::app::ui_state::CardMotion::new());
    let PaletteCardHits {
        field_rect: field_box_rect,
        opt_hits,
        row_hits,
    } = draw_card_fx(
        frame,
        p,
        card,
        RADIUS_CARD,
        PopupAnchor::TopCenter,
        animations,
        &mut motion,
        |frame| draw_card_contents(app, frame, p, card, top_h, row_h, list_pad_v, show_rows, &mut pal),
    );
    pal.motion = motion;
    app.tabs_state.search_state.command_palette = Some(pal);

    if !app.is_partial_frame() {
        let mut hits = Vec::with_capacity(6 + row_hits.len());
        hits.extend(opt_hits);
        hits.push((field_box_rect, HeaderHit::PaletteField));
        hits.extend(row_hits);
        hits.push((card, HeaderHit::PaletteCard));
        hits.push((full, HeaderHit::PaletteBackdrop));
        app.tabs_state.header_state.header_hits.splice(0..0, hits);
    }
}

/// 绘制统一命令面板卡片主体（无全屏暗色遮罩，配色对齐 Winc `draw_picker_card` + `draw_palette_rows`）。
#[allow(clippy::too_many_arguments)]
fn draw_card_contents(
    app: &mut App,
    frame: &mut Frame<'_>,
    p: &Palette,
    card: Rect,
    top_h: f32,
    row_h: f32,
    list_pad_v: f32,
    show_rows: usize,
    pal: &mut CommandPaletteState,
) -> PaletteCardHits {
    let pad = 12.0_f32;
    let total = pal.rows.len();
    let focused = app.window_host.flags.focused && app.focus == Focus::CommandPalette;
    let cur_hover = app.tabs_state.header_state.hover_state.hover;
    let hovered = |hit: HeaderHit| cur_hover == Some(hit);
    let query_chars = needle(pal.effective_query());
    let is_zh = !is_en();

    draw_popup_surface(frame, p, card, RADIUS_CARD);

    // 顶部输入行：左侧放大镜图标 + 单行输入框 + 右侧模式信息/选项按钮
    let top_rect = Rect::new(card.x, card.y, card.w, top_h);
    let icon_cx = card.x + pad + 7.0;
    let icon_cy = top_rect.y + top_rect.h * 0.5;
    icons::magnifier(frame, (icon_cx, icon_cy), p.text_dim, top_rect);

    let mut opt_hits = Vec::new();
    let mut right_edge = card.right() - pad;

    if pal.mode == PaletteMode::GlobalFind {
        let btn_y = card.y + (top_h - BUTTON_SMALL) * 0.5;
        let opt_x = |i: f32| right_edge - (3.0 - i) * (TOGGLE_W + BUTTON_GAP) + BUTTON_GAP;
        let options = [
            (Rect::new(opt_x(0.0), btn_y, TOGGLE_W, BUTTON_SMALL), pal.find_case, HeaderHit::PaletteCase),
            (Rect::new(opt_x(1.0), btn_y, TOGGLE_W, BUTTON_SMALL), pal.find_word, HeaderHit::PaletteWord),
            (Rect::new(opt_x(2.0), btn_y, TOGGLE_W, BUTTON_SMALL), pal.find_regex, HeaderHit::PaletteRegex),
        ];
        draw_search_options(
            app,
            frame,
            options.map(|(r, on, h)| (r, on, hovered(h))),
            card,
        );
        opt_hits.extend(options.into_iter().map(|(r, _, h)| (r, h)));
        right_edge = options[0].0.x - 8.0;
    }

    let mut status_buf = std::mem::take(&mut *app.runtime_caches.render_cache.scratch.text.borrow_mut());
    status_buf.clear();
    let right_color = write_top_right_status(pal, total, is_zh, p, &mut status_buf);
    if !status_buf.is_empty() {
        let max_hint_w = (card.w * 0.42).max(80.0);
        let shown = ellipsize_cached(app, frame, &status_buf, app.theme_state.fonts.ui_small, max_hint_w);
        let rw = measure_cached(app, frame, app.theme_state.fonts.ui_small, &shown);
        let rx = right_edge - rw;
        ui_text_small(frame, app, rx, top_rect, &shown, right_color, top_rect);
        right_edge = rx - 10.0;
    }
    *app.runtime_caches.render_cache.scratch.text.borrow_mut() = status_buf;

    let field_x = card.x + pad + 22.0;
    let field_w = (right_edge - field_x).max(60.0);
    let field_box_rect = Rect::new(field_x, card.y + 4.0, field_w, top_h - 8.0);
    let placeholder = mode_placeholder(pal.mode);
    let caret = draw_bar_field(app, frame, field_box_rect, &mut pal.field, placeholder, focused);
    if let Some(c) = caret {
        app.ime.cursor = Some(c);
    }

    let mut row_hits = Vec::new();
    if show_rows == 0 {
        return PaletteCardHits {
            field_rect: field_box_rect,
            opt_hits,
            row_hits,
        };
    }

    let list_h = card.h - top_h - 1.0;
    let list_rect = Rect::new(card.x, card.y + top_h + 1.0, card.w, list_h);
    // 输入栏与结果列表分隔线
    frame.rect(
        Rect::new(card.x + 1.0, card.y + top_h, card.w - 2.0, 1.0),
        p.separator,
    );

    let list_clip = list_rect.inset(0.0, 2.0);
    if total == 0 {
        let empty_row = Rect::new(field_x, list_rect.y + list_pad_v, card.w - pad * 2.0, row_h);
        let msg = empty_message(pal);
        ui_text(frame, app, empty_row.x, empty_row, msg, p.text_dim, list_clip);
        return PaletteCardHits {
            field_rect: field_box_rect,
            opt_hits,
            row_hits,
        };
    }

    let end = (pal.scroll + PALETTE_VISIBLE_ROWS).min(total);
    let has_scrollbar = total > PALETTE_VISIBLE_ROWS;
    let right_margin = pad + if has_scrollbar { 10.0 } else { 0.0 };

    for result_idx in pal.scroll..end {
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
            let bg = if is_selected {
                p.selected_inactive
            } else {
                p.hover
            };
            frame.rect_clipped(row.inset(6.0, 1.0), RADIUS_ROW, bg, list_clip);
        }
        row_hits.push((row, HeaderHit::PaletteRow(result_idx)));

        let mut right_limit = card.right() - right_margin;
        let text_x = card.x + pad + 2.0;

        match &pal.rows[result_idx] {
            PaletteRow::Dir {
                name, is_parent, ..
            } => {
                let fy = row.y + (row.h - 13.0) * 0.5;
                icons::folder(frame, (text_x, fy), false, p.text_dim, list_clip);
                let label_x = text_x + 20.0;
                if is_selected {
                    let hint = if pal.active_pane_remote {
                        tr("Tab 进入 · ↩ 本地新标签", "Tab open · ↩ local tab")
                    } else if *is_parent {
                        tr("Tab 进入 · ↩ cd", "Tab open · ↩ cd")
                    } else {
                        tr("Tab 进入 · ↩ cd · ⇧↩ 新标签", "Tab open · ↩ cd · ⇧↩ new tab")
                    };
                    let hw = measure_cached(app, frame, app.theme_state.fonts.ui_small, hint);
                    if right_limit - hw > label_x + 60.0 {
                        right_limit -= hw;
                        ui_text_small(frame, app, right_limit, row, hint, p.text_dim, list_clip);
                        right_limit -= 12.0;
                    }
                }
                let avail_w = (right_limit - label_x).max(40.0);
                let drawn = ellipsize_cached(app, frame, name, app.theme_state.fonts.ui, avail_w);
                let hits = matched_indices(&query_chars, &drawn);
                let next_x = draw_highlighted_text(
                    app, frame, label_x, row, &drawn, &hits, p.text, p.accent, false, list_clip,
                );
                if *is_parent {
                    let sub = tr("上级目录", "Parent directory");
                    let sub_x = next_x + 8.0;
                    if sub_x + 24.0 < right_limit {
                        ui_text_small(frame, app, sub_x, row, sub, p.text_dim, list_clip);
                    }
                }
            }
            PaletteRow::Command(item_idx) => {
                let item = PALETTE_ITEMS[*item_idx];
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
                let title = item.title();
                let avail_w = (right_limit - text_x).max(40.0);
                let drawn_title = ellipsize_cached(app, frame, title, app.theme_state.fonts.ui, avail_w);
                let hit_chars = matched_indices(&query_chars, &drawn_title);
                let next_x = draw_highlighted_text(
                    app, frame, text_x, row, &drawn_title, &hit_chars, p.text, p.accent, false, list_clip,
                );
                let sub_x = next_x + 8.0;
                if sub_x + 24.0 < right_limit {
                    let sub_avail = right_limit - sub_x;
                    let mut sub_buf = std::mem::take(
                        &mut *app.runtime_caches.render_cache.scratch.text.borrow_mut(),
                    );
                    sub_buf.clear();
                    let sub_src: &str = if is_zh {
                        let _ = write!(sub_buf, "{} · {}", item.group_zh, item.en);
                        &sub_buf
                    } else {
                        item.group()
                    };
                    let sub_text =
                        ellipsize_cached(app, frame, sub_src, app.theme_state.fonts.ui_small, sub_avail);
                    let sub_hits = if sub_text.len() == sub_src.len() {
                        matched_indices(&query_chars, &sub_text)
                    } else {
                        Vec::new()
                    };
                    draw_highlighted_text(
                        app, frame, sub_x, row, &sub_text, &sub_hits, p.text_dim, p.accent, true,
                        list_clip,
                    );
                    *app.runtime_caches.render_cache.scratch.text.borrow_mut() = sub_buf;
                }
            }
            PaletteRow::Tab {
                title,
                subtitle,
                agent_icon,
                visual_state,
                mark,
                env_name,
                is_active,
                ..
            } => {
                let mut label_x = text_x;
                if let Some(icon) = agent_icon {
                    let icon_rect = Rect::new(label_x, row.y + (row.h - 14.0) * 0.5, 14.0, 14.0);
                    let ended = *visual_state == crate::app::agent_panel::AgentVisualState::Ended;
                    match icon.as_ref() {
                        crate::app::agent_panel::AgentBadgeIconRef::Builtin(kind) => {
                            let color = if ended { p.text_dim } else { p.text };
                            agent_icons::draw(frame, kind, icon_rect, color, list_clip);
                        }
                        crate::app::agent_panel::AgentBadgeIconRef::Custom(name) => {
                            let alpha = if ended { 0.45 } else { 1.0 };
                            agent_icons::draw_custom_badge(
                                frame, app, name, icon_rect, alpha, list_clip,
                            );
                        }
                    }
                    label_x += 20.0;
                }
                if let Some((dot_color, _)) =
                    super::resolve_status_dot(p, *visual_state, *mark)
                {
                    let dot_d = crate::view::STATUS_DOT_D;
                    right_limit -= dot_d;
                    frame.rect_clipped(
                        Rect::new(right_limit, row.y + (row.h - dot_d) * 0.5, dot_d, dot_d),
                        dot_d * 0.5,
                        dot_color,
                        list_clip,
                    );
                    right_limit -= 10.0;
                }
                if *is_active {
                    let tag = tr("当前", "Active");
                    let tw = measure_cached(app, frame, app.theme_state.fonts.ui_small, tag);
                    right_limit -= tw;
                    ui_text_small(frame, app, right_limit, row, tag, p.accent, list_clip);
                    right_limit -= 10.0;
                }
                if let Some(env) = env_name {
                    let ew = measure_cached(app, frame, app.theme_state.fonts.ui_small, env);
                    let pill_w = ew + 10.0;
                    let pill_h = 16.0;
                    if right_limit - pill_w > label_x + 40.0 {
                        right_limit -= pill_w;
                        let pill = Rect::new(
                            right_limit,
                            row.y + (row.h - pill_h) * 0.5,
                            pill_w,
                            pill_h,
                        );
                        frame.rect_clipped(
                            pill,
                            pill_h * 0.5,
                            crate::view::session_env_tab_tint(p, env, false),
                            list_clip,
                        );
                        ui_text_small(
                            frame,
                            app,
                            pill.x + 5.0,
                            pill,
                            env,
                            p.text_muted,
                            list_clip,
                        );
                        right_limit -= 8.0;
                    }
                }
                draw_title_with_subtitle(
                    app,
                    frame,
                    (label_x, right_limit),
                    row,
                    (title, subtitle),
                    &query_chars,
                    list_clip,
                );
            }
            PaletteRow::FindHit(hit) => {
                let mut badge_buf =
                    std::mem::take(&mut *app.runtime_caches.render_cache.scratch.text.borrow_mut());
                badge_buf.clear();
                let _ = write!(badge_buf, "[{} · #{}]", hit.tab_label, hit.pane_id);
                let max_badge_w = (row.w * 0.34).max(60.0);
                let badge_shown =
                    truncate_end(frame, &badge_buf, app.theme_state.fonts.ui_small, max_badge_w);
                let badge_w =
                    measure_cached(app, frame, app.theme_state.fonts.ui_small, &badge_shown);
                let badge_color = if is_selected { p.accent } else { p.text_muted };
                ui_text_small(frame, app, text_x, row, &badge_shown, badge_color, list_clip);
                *app.runtime_caches.render_cache.scratch.text.borrow_mut() = badge_buf;

                let preview_x = text_x + badge_w + 8.0;
                let preview_w = (right_limit - preview_x).max(0.0);
                if preview_w > 12.0 {
                    let preview =
                        truncate_end(frame, &hit.preview, app.theme_state.fonts.ui_small, preview_w);
                    ui_text_small(frame, app, preview_x, row, &preview, p.text, list_clip);
                }
            }
            PaletteRow::Block {
                command,
                exit,
                running,
                ..
            } => {
                let dot_color = if *running {
                    p.accent
                } else if matches!(exit, Some(code) if *code != 0) {
                    p.error
                } else {
                    p.text_dim
                };
                frame.rect_clipped(
                    Rect::new(text_x + 2.0, row.y + (row.h - 6.0) * 0.5, 6.0, 6.0),
                    3.0,
                    dot_color,
                    list_clip,
                );
                let label_x = text_x + 14.0;
                if let Some(code) = exit {
                    let mut exit_buf = std::mem::take(
                        &mut *app.runtime_caches.render_cache.scratch.text.borrow_mut(),
                    );
                    exit_buf.clear();
                    let _ = write!(exit_buf, "exit {code}");
                    let col = if *code == 0 { p.text_dim } else { p.error };
                    let tw = measure_cached(app, frame, app.theme_state.fonts.ui_small, &exit_buf);
                    right_limit -= tw;
                    ui_text_small(frame, app, right_limit, row, &exit_buf, col, list_clip);
                    *app.runtime_caches.render_cache.scratch.text.borrow_mut() = exit_buf;
                    right_limit -= 12.0;
                }
                let avail_w = (right_limit - label_x).max(40.0);
                let drawn = truncate_end(frame, command, app.theme_state.fonts.ui, avail_w);
                let hits = matched_indices(&query_chars, &drawn);
                draw_highlighted_text(
                    app, frame, label_x, row, &drawn, &hits, p.text, p.accent, false, list_clip,
                );
            }
            PaletteRow::Connect {
                label,
                detail,
                tag,
                target,
            } => {
                match target {
                    ConnectTarget::Agent(kind) => {
                        let icon_rect = Rect::new(text_x, row.y + (row.h - 15.0) * 0.5, 15.0, 15.0);
                        agent_icons::draw(frame, *kind, icon_rect, p.text, list_clip);
                    }
                    ConnectTarget::CustomAgent(_) => {
                        let icon_rect = Rect::new(text_x, row.y + (row.h - 15.0) * 0.5, 15.0, 15.0);
                        agent_icons::draw_custom_badge(
                            frame, app, label, icon_rect, 1.0, list_clip,
                        );
                    }
                    ConnectTarget::SshHost(_)
                | ConnectTarget::DockerContainer(_)
                | ConnectTarget::HcNew
                | ConnectTarget::HcLive(_)
                | ConnectTarget::HcMachine(_) => {
                        let ic_center = (text_x + 7.0, row.y + row.h * 0.5);
                        icons::remote(frame, ic_center, p.text_dim, list_clip);
                    }
                }
                let label_x = text_x + 22.0;
                let tw = measure_cached(app, frame, app.theme_state.fonts.ui_small, tag);
                right_limit -= tw;
                ui_text_small(frame, app, right_limit, row, tag, p.text_dim, list_clip);
                right_limit -= 12.0;

                draw_title_with_subtitle(
                    app,
                    frame,
                    (label_x, right_limit),
                    row,
                    (label, detail),
                    &query_chars,
                    list_clip,
                );
            }
            PaletteRow::SubItem {
                label,
                detail,
                active,
                action,
            } => {
                if *active {
                    let check_center = (right_limit - 7.0, row.y + row.h * 0.5);
                    icons::check(frame, check_center, 11.0, p.accent, list_clip);
                    right_limit -= 20.0;
                }
                let label_x = if let SubPickerAction::NewAgent(kind) = action {
                    let icon_rect = Rect::new(text_x, row.y + (row.h - 15.0) * 0.5, 15.0, 15.0);
                    agent_icons::draw(frame, *kind, icon_rect, p.text, list_clip);
                    text_x + 22.0
                } else {
                    text_x
                };
                draw_title_with_subtitle(
                    app,
                    frame,
                    (label_x, right_limit),
                    row,
                    (label, detail),
                    &query_chars,
                    list_clip,
                );
            }
        }
    }

    // 细滚动条（支持悬停变粗与拖拽）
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

    PaletteCardHits {
        field_rect: field_box_rect,
        opt_hits,
        row_hits,
    }
}

/// 绘制带匹配高亮的主标题与右侧省略副标题（复用于 Tab / Connect / `SubItem` 行）。
fn draw_title_with_subtitle(
    app: &crate::app::TincApp,
    frame: &mut Frame,
    x_range: (f32, f32),
    row: Rect,
    text: (&str, &str),
    query_chars: &[char],
    clip: Rect,
) {
    let p = &app.theme_state.palette;
    let (label_x, right_limit) = x_range;
    let (title, subtitle) = text;
    let avail_w = (right_limit - label_x).max(40.0);
    let drawn = ellipsize_cached(app, frame, title, app.theme_state.fonts.ui, avail_w);
    let hits = matched_indices(query_chars, &drawn);
    let next_x = draw_highlighted_text(
        app, frame, label_x, row, &drawn, &hits, p.text, p.accent, false, clip,
    );
    if !subtitle.is_empty() && next_x + 32.0 < right_limit {
        let sub_x = next_x + 8.0;
        let sub = ellipsize_cached(
            app,
            frame,
            subtitle,
            app.theme_state.fonts.ui_small,
            right_limit - sub_x,
        );
        ui_text_small(frame, app, sub_x, row, &sub, p.text_dim, clip);
    }
}

/// 向复用缓冲写入命令面板右上角状态文本（零堆分配），返回文本颜色。
fn write_top_right_status(
    pal: &CommandPaletteState,
    total: usize,
    is_zh: bool,
    p: &Palette,
    out: &mut String,
) -> Color {
    match pal.mode {
        PaletteMode::Directory => {
            out.push_str(&pal.browse_dir_display);
            p.text_dim
        }
        PaletteMode::GlobalFind => {
            if pal.effective_query().is_empty() {
                p.text_dim
            } else if pal.find_invalid {
                out.push_str(tr("正则无效", "Invalid regex"));
                p.error
            } else if total == 0 {
                out.push_str(tr("无结果", "No results"));
                p.error
            } else if is_zh {
                let _ = write!(out, "{total} 处命中");
                p.text_dim
            } else if total == 1 {
                out.push_str("1 match");
                p.text_dim
            } else {
                let _ = write!(out, "{total} matches");
                p.text_dim
            }
        }
        PaletteMode::SubPicker(kind) => {
            let title = match kind {
                SubPickerKind::UiTheme => tr("界面主题", "UI Theme"),
                SubPickerKind::TerminalTheme => tr("终端主题", "Terminal Theme"),
                SubPickerKind::NewAgentTab => tr("新建 Agent", "New Agent"),
                SubPickerKind::NewShellTab => tr("选择 Shell", "Select Shell"),
                SubPickerKind::RecentDirs => tr("最近目录", "Recent Directories"),
            };
            out.push_str(title);
            p.text_dim
        }
        PaletteMode::Commands => {
            if total == 0 {
                out.push_str(tr("无匹配", "No matches"));
            } else if is_zh {
                let _ = write!(out, "{total} 条命令");
            } else if total == 1 {
                out.push_str("1 command");
            } else {
                let _ = write!(out, "{total} commands");
            }
            p.text_dim
        }
        PaletteMode::Tabs | PaletteMode::Blocks | PaletteMode::Connect => {
            if total == 0 {
                out.push_str(tr("无匹配", "No matches"));
            } else if is_zh {
                let _ = write!(out, "{total} 项");
            } else {
                let _ = write!(out, "{total}");
            }
            p.text_dim
        }
    }
}

fn mode_placeholder(mode: PaletteMode) -> &'static str {
    match mode {
        PaletteMode::Directory => tr(
            "跳转目录（> 命令 · @ 标签 · / 查找 · : 历史 · ~ 连接）",
            "Go to folder (> commands · @ tabs · / find · : blocks · ~ connect)",
        ),
        PaletteMode::Commands => tr("输入命令名或拼音…", "Type a command…"),
        PaletteMode::Tabs => tr("搜索标签页或窗格…", "Search tabs or panes…"),
        PaletteMode::GlobalFind => tr("跨标签 / 窗格查找输出…", "Find across all tabs & panes…"),
        PaletteMode::Blocks => tr("搜索当前终端历史命令…", "Search command history blocks…"),
        PaletteMode::Connect => tr(
            "搜索 SSH 主机、Docker 容器、Herdr 或 Agent…",
            "Search SSH, Docker, Herdr, or Agents…",
        ),
        PaletteMode::SubPicker(_) => tr("输入筛选（Esc 返回）…", "Filter items (Esc to go back)…"),
    }
}

fn empty_message(pal: &CommandPaletteState) -> &'static str {
    match pal.mode {
        PaletteMode::Directory => {
            if pal.dir_scanning {
                tr("正在读取目录…", "Loading folder…")
            } else {
                tr("无匹配子目录", "No matching subdirectories")
            }
        }
        PaletteMode::Commands => tr("无匹配命令", "No matching commands"),
        PaletteMode::Tabs => tr("无匹配标签或窗格", "No matching tabs or panes"),
        PaletteMode::GlobalFind => tr("无匹配内容", "No matches"),
        PaletteMode::Blocks => tr("无匹配命令块", "No matching command blocks"),
        PaletteMode::Connect => tr("无匹配目标", "No matching targets"),
        PaletteMode::SubPicker(SubPickerKind::RecentDirs) => {
            tr("暂无最近使用的目录", "No recent directories")
        }
        PaletteMode::SubPicker(_) => tr("无匹配选项", "No matching options"),
    }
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
