//! 窗口内非阻塞确认浮层绘制（对齐 `winc-app/src/view/alert.rs` 样式）。
//!
//! 替代原生 `NSAlert::runModal`，避免在 `winit` 事件回调中启动嵌套 `RunLoop` 导致
//! macOS 窗口析构重入崩溃。

use cpui_render::{Font, Frame, Rect};
use winc_i18n::t;

use super::*;
use crate::app::{App, ConfirmHit};
use crate::theme::{RADIUS_CARD, SETTINGS_CONTROL_H, SETTINGS_PAD};

/// 卡片内边距（逻辑像素）。
const PAD: f32 = SETTINGS_PAD;
/// 按钮高度（逻辑像素）。
const BUTTON_H: f32 = SETTINGS_CONTROL_H;
/// 按钮间距（逻辑像素）。
const BUTTON_GAP: f32 = 8.0;
/// 主句行高（逻辑像素）。
const TITLE_LINE: f32 = 22.0;
/// 说明行高（逻辑像素）。
const DETAIL_LINE: f32 = 19.0;
/// 卡片最小 / 最大宽度（逻辑像素）。
const MIN_W: f32 = 340.0;
const MAX_W: f32 = 500.0;

/// 绘制居中确认浮层，并将按钮命中区域写回 `app.window_host.confirm`（复用 Winc 整卡图层快照动效）。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let animations = app.animations_enabled();
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let full = Rect::new(0.0, 0.0, app.window_host.window_geometry.window_size.0, app.window_host.window_geometry.window_size.1);
    if app.window_host.confirm.is_none() {
        if let Some(g) = app.window_host.confirm_leaving.as_ref() {
            let elapsed = g.leaving_at.elapsed();
            if animations && elapsed < crate::app::ui_state::CARD_OUT {
                let (fade, _) = card_dialog_curve(false, elapsed);
                frame.with_opacity(fade, |frame| frame.rect(full, p.scrim_strong));
            }
        }
        draw_card_ghost(
            frame,
            p,
            RADIUS_CARD,
            animations,
            &mut app.window_host.confirm_leaving,
        );
        return;
    }
    let Some(confirm) = app.window_host.confirm.as_ref() else {
        return;
    };
    let scrim_fade = if animations && confirm.motion.entered.elapsed() < crate::app::ui_state::CARD_IN {
        card_dialog_curve(true, confirm.motion.entered.elapsed()).0
    } else {
        1.0
    };
    frame.with_opacity(scrim_fade, |frame| frame.rect(full, p.scrim_strong));

    let title_size = app.theme_state.fonts.ui;
    let detail_size = app.theme_state.fonts.ui_small;
    let title_text = confirm.title.clone();
    let detail_text = confirm.detail.clone();
    let action_label = confirm.action_label.clone();
    let cancel_label = confirm.cancel_label.unwrap_or_else(|| t!("common-cancel"));
    let destructive = confirm.destructive;
    let hover = confirm.hover;
    let focused_btn = confirm.focused;

    let detail_scroll_raw = confirm.detail_scroll;
    let detail_size_bits = detail_size.to_bits();
    let cached_max_w = confirm
        .cached_detail_max_w
        .filter(|&(sz, _)| sz == detail_size_bits)
        .map(|(_, w)| w);
    let action_w = pill_button_width(frame, app, &action_label, 28.0, 72.0);
    let cancel_w = pill_button_width(frame, app, cancel_label, 28.0, 72.0);
    let buttons_w = action_w + BUTTON_GAP + cancel_w;

    let detail_max_w = cached_max_w.unwrap_or_else(|| {
        detail_text
            .lines()
            .map(|line| frame.measure(Font::ui(detail_size), line))
            .fold(0.0_f32, f32::max)
    });
    let natural_text_w = frame
        .measure(Font::ui(title_size), &title_text)
        .max(detail_max_w)
        .max(buttons_w);
    let max_w = (full.w - 32.0).clamp(200.0, MAX_W);
    let card_w = (natural_text_w + PAD * 2.0)
        .clamp(MIN_W.min(max_w), max_w)
        .round();
    let text_w = (card_w - PAD * 2.0).max(120.0);
    let wrap_w = (text_w - 8.0).max(120.0);
    let wrap_w_bits = wrap_w.to_bits();

    let mut title_lines = wrap_lines(frame, title_size, &title_text, text_w);
    let detail_lines: std::sync::Arc<[String]> = if detail_text.is_empty() {
        std::sync::Arc::from([])
    } else if let Some(lines) = app
        .window_host.confirm
        .as_ref()
        .and_then(|c| c.cached_detail_lines.as_ref())
        .filter(|(w, sz, _)| *w == wrap_w_bits && *sz == detail_size_bits)
        .map(|(_, _, lines)| std::sync::Arc::clone(lines))
    {
        lines
    } else {
        let lines: std::sync::Arc<[String]> =
            wrap_lines(frame, detail_size, &detail_text, wrap_w).into();
        if let Some(c) = app.window_host.confirm.as_mut() {
            c.cached_detail_lines = Some((wrap_w_bits, detail_size_bits, std::sync::Arc::clone(&lines)));
        }
        lines
    };
    if cached_max_w.is_none()
        && let Some(c) = app.window_host.confirm.as_mut()
    {
        c.cached_detail_max_w = Some((detail_size_bits, detail_max_w));
    }

    let max_card_h = (full.h - 24.0).max(PAD * 3.0 + BUTTON_H + TITLE_LINE);
    let max_text_h = (max_card_h - (PAD * 3.0 + BUTTON_H)).max(TITLE_LINE);
    let max_title_lines = ((max_text_h / TITLE_LINE).floor() as usize).max(1);
    if title_lines.len() > max_title_lines {
        title_lines.truncate(max_title_lines);
        if let Some(last) = title_lines.last_mut() {
            last.push('…');
            *last = truncate_end(frame, last, title_size, text_w).into_owned();
        }
    }
    let used_title_h = title_lines.len() as f32 * TITLE_LINE;
    let max_detail_h = (max_text_h - used_title_h - 6.0).clamp(0.0, 320.0);
    let detail_content_h = detail_lines.len() as f32 * DETAIL_LINE;
    let detail_view_h = detail_content_h.min(max_detail_h);
    let detail_max_scroll = (detail_content_h - detail_view_h).max(0.0);
    let detail_scroll = detail_scroll_raw.clamp(0.0, detail_max_scroll);

    let text_h = used_title_h
        + if detail_lines.is_empty() {
            0.0
        } else {
            6.0 + detail_view_h
        };
    let card_h = (PAD + text_h + PAD + BUTTON_H + PAD)
        .min(max_card_h)
        .round();
    let card = Rect::new(
        ((full.w - card_w) / 2.0).round(),
        ((full.h - card_h) / 2.0).round(),
        card_w,
        card_h,
    );

    let row_y = card.bottom() - PAD - BUTTON_H;
    let confirm_rect = Rect::new(card.right() - PAD - action_w, row_y, action_w, BUTTON_H);
    let cancel_rect = Rect::new(
        confirm_rect.x - BUTTON_GAP - cancel_w,
        row_y,
        cancel_w,
        BUTTON_H,
    );

    let mut motion = app
        .window_host
        .confirm
        .as_mut()
        .map(|c| std::mem::replace(&mut c.motion, crate::app::ui_state::CardMotion::new()))
        .unwrap_or_else(crate::app::ui_state::CardMotion::new);
    draw_card_fx(
        frame,
        p,
        card,
        RADIUS_CARD,
        PopupAnchor::Center,
        animations,
        &mut motion,
        |frame| {
        draw_card_surface(frame, p, card, RADIUS_CARD, p.editor_bg);

        let mut y = card.y + PAD;
        for line in &title_lines {
            let row = Rect::new(card.x + PAD, y, text_w, TITLE_LINE);
            ui_text(frame, app, row.x, row, line, p.text, card);
            y += TITLE_LINE;
        }
        if !detail_lines.is_empty() && detail_view_h > 0.0 {
            y += 6.0;
            let detail_clip = Rect::new(card.x + PAD, y, text_w, detail_view_h);
            let first_line =
                ((detail_scroll / DETAIL_LINE).floor() as usize).min(detail_lines.len());
            let mut ly = detail_clip.y + first_line as f32 * DETAIL_LINE - detail_scroll;
            for line in &detail_lines[first_line..] {
                if ly >= detail_clip.bottom() {
                    break;
                }
                let row = Rect::new(detail_clip.x, ly, (text_w - 8.0).max(120.0), DETAIL_LINE);
                ui_text_small(frame, app, row.x, row, line, p.text_muted, detail_clip);
                ly += DETAIL_LINE;
            }
            if detail_max_scroll > 0.5 {
                let track = Rect::new(detail_clip.right() - 4.0, detail_clip.y, 4.0, detail_clip.h);
                draw_thin_scrollbar(
                    app,
                    frame,
                    detail_content_h,
                    24.0,
                    ScrollbarSpec {
                        target: crate::app::geometry::ScrollbarTarget::Confirm,
                        track,
                        hit_right: detail_clip.right(),
                        scroll: detail_scroll,
                        max_scroll: detail_max_scroll,
                        clip: detail_clip,
                    },
                );
            }
        }

        // 确认按钮（危险操作使用错误色，普通确认使用强调填充色，与 Winc 3a42b8c74 一致）。
        if focused_btn == ConfirmHit::Confirm {
            let ring_color = if destructive { p.error } else { p.accent };
            draw_focus_ring(
                frame,
                confirm_rect,
                confirm_rect.h / 2.0,
                ring_color,
                p.editor_bg,
                card,
            );
        }
        let confirm_role = if destructive {
            PillButtonRole::Destructive
        } else {
            PillButtonRole::Primary
        };
        draw_pill_button(
            app,
            frame,
            PillButton {
                rect: confirm_rect,
                label: &action_label,
                role: confirm_role,
                hovered: hover == Some(ConfirmHit::Confirm),
                enabled: true,
            },
            card,
        );

        // 取消按钮（默认 hover 底色，悬停加深为 selected_inactive，与 Winc ButtonRole::Normal 一致）。
        if focused_btn == ConfirmHit::Cancel {
            draw_focus_ring(
                frame,
                cancel_rect,
                cancel_rect.h / 2.0,
                p.accent,
                p.editor_bg,
                card,
            );
        }
        draw_pill_button(
            app,
            frame,
            PillButton {
                rect: cancel_rect,
                label: cancel_label,
                role: PillButtonRole::Secondary,
                hovered: hover == Some(ConfirmHit::Cancel),
                enabled: true,
            },
            card,
        );
    });

    if let Some(confirm) = app.window_host.confirm.as_mut() {
        confirm.motion = motion;
        confirm.confirm_rect = confirm_rect;
        confirm.cancel_rect = cancel_rect;
        confirm.detail_scroll = detail_scroll;
        confirm.detail_max_scroll = detail_max_scroll;
    }
}

/// 绘制与设置页主题卡片一致的同心圆角焦点环（1.5px 外环 + 1px 卡片底色呼吸间隙）。
fn draw_focus_ring(
    frame: &mut Frame<'_>,
    rect: Rect,
    radius: f32,
    color: cpui_render::Color,
    bg: cpui_render::Color,
    clip: Rect,
) {
    frame.rect_clipped(rect.inset(-2.5, -2.5), radius + 2.5, color.alpha(0.75), clip);
    frame.rect_clipped(rect.inset(-1.0, -1.0), radius + 1.0, bg, clip);
}

/// 按字符宽度将文本折行为不超过 `max_w` 的多行（保留显式换行）。
fn wrap_lines(frame: &mut Frame<'_>, size: f32, text: &str, max_w: f32) -> Vec<String> {
    let font = Font::ui(size);
    let mut out = Vec::new();
    for para in text.split('\n') {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        if frame.measure(font, para) <= max_w {
            out.push(para.to_owned());
            continue;
        }
        let mut cur = String::new();
        for ch in para.chars() {
            cur.push(ch);
            if frame.measure(font, &cur) > max_w && cur.chars().count() > 1 {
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
