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
const MAX_W: f32 = 460.0;

/// 绘制居中确认浮层，并将按钮命中区域写回 `app.confirm`。
pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let Some(confirm) = app.confirm.as_ref() else {
        return;
    };
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let full = Rect::new(0.0, 0.0, app.window_size.0, app.window_size.1);
    frame.rect(full, p.scrim_strong);

    let title_size = app.fonts.ui;
    let detail_size = app.fonts.ui_small;
    let title_text = confirm.title.clone();
    let detail_text = confirm.detail.clone();
    let action_label = confirm.action_label.clone();
    let cancel_label = t!("common-cancel");
    let destructive = confirm.destructive;
    let hover = confirm.hover;
    let focused_btn = confirm.focused;

    let action_w = (frame.measure(Font::ui(detail_size), &action_label) + 28.0)
        .ceil()
        .max(72.0);
    let cancel_w = (frame.measure(Font::ui(detail_size), cancel_label) + 28.0)
        .ceil()
        .max(72.0);
    let buttons_w = action_w + BUTTON_GAP + cancel_w;

    let natural_text_w = frame
        .measure(Font::ui(title_size), &title_text)
        .max(frame.measure(Font::ui(detail_size), &detail_text))
        .max(buttons_w);
    let max_w = (full.w - 32.0).clamp(200.0, MAX_W);
    let card_w = (natural_text_w + PAD * 2.0)
        .clamp(MIN_W.min(max_w), max_w)
        .round();
    let text_w = (card_w - PAD * 2.0).max(120.0);

    let mut title_lines = wrap_lines(frame, title_size, &title_text, text_w);
    let mut detail_lines = if detail_text.is_empty() {
        Vec::new()
    } else {
        wrap_lines(frame, detail_size, &detail_text, text_w)
    };

    let max_card_h = (full.h - 24.0).max(PAD * 3.0 + BUTTON_H + TITLE_LINE);
    let max_text_h = (max_card_h - (PAD * 3.0 + BUTTON_H)).max(TITLE_LINE);
    let max_title_lines = ((max_text_h / TITLE_LINE).floor() as usize).max(1);
    if title_lines.len() > max_title_lines {
        title_lines.truncate(max_title_lines);
        if let Some(last) = title_lines.last_mut() {
            *last = truncate_end(frame, &format!("{last}…"), title_size, text_w).into_owned();
        }
    }
    let used_title_h = title_lines.len() as f32 * TITLE_LINE;
    let rem_h = (max_text_h - used_title_h - 6.0).max(0.0);
    let max_detail_lines = (rem_h / DETAIL_LINE).floor() as usize;
    if detail_lines.len() > max_detail_lines {
        if max_detail_lines == 0 {
            detail_lines.clear();
        } else {
            detail_lines.truncate(max_detail_lines);
            if let Some(last) = detail_lines.last_mut() {
                *last = truncate_end(frame, &format!("{last}…"), detail_size, text_w).into_owned();
            }
        }
    }

    let text_h = title_lines.len() as f32 * TITLE_LINE
        + if detail_lines.is_empty() {
            0.0
        } else {
            6.0 + detail_lines.len() as f32 * DETAIL_LINE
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

    draw_card_frame(frame, p, card, RADIUS_CARD);
    frame.rounded(card, RADIUS_CARD, p.editor_bg);

    let mut y = card.y + PAD;
    for line in &title_lines {
        let row = Rect::new(card.x + PAD, y, text_w, TITLE_LINE);
        ui_text(frame, app, row.x, row, line, p.text, card);
        y += TITLE_LINE;
    }
    if !detail_lines.is_empty() {
        y += 6.0;
        for line in &detail_lines {
            let row = Rect::new(card.x + PAD, y, text_w, DETAIL_LINE);
            ui_text_small(frame, app, row.x, row, line, p.text_muted, card);
            y += DETAIL_LINE;
        }
    }

    let row_y = card.bottom() - PAD - BUTTON_H;
    let confirm_rect = Rect::new(card.right() - PAD - action_w, row_y, action_w, BUTTON_H);
    let cancel_rect = Rect::new(
        confirm_rect.x - BUTTON_GAP - cancel_w,
        row_y,
        cancel_w,
        BUTTON_H,
    );

    // 确认按钮（危险操作使用错误色，普通确认使用强调填充色，与 Winc 3a42b8c74 一致）。
    let base_fill = if destructive { p.error } else { p.accent_fill };
    let confirm_fill = if hover == Some(ConfirmHit::Confirm) {
        base_fill.alpha(0.85)
    } else {
        base_fill
    };
    frame.rect_clipped(confirm_rect, confirm_rect.h / 2.0, confirm_fill, card);
    if focused_btn == ConfirmHit::Confirm {
        draw_focus_ring(frame, confirm_rect, confirm_rect.h / 2.0, p.accent, card);
    }
    let tw = frame.measure(Font::ui(detail_size), &action_label);
    let tx = (confirm_rect.x + (confirm_rect.w - tw) / 2.0).round();
    ui_text_small(frame, app, tx, confirm_rect, &action_label, p.text_on_accent, card);

    // 取消按钮（默认 hover 底色，悬停加深为 selected_inactive，与 Winc ButtonRole::Normal 一致）。
    let cancel_fill = if hover == Some(ConfirmHit::Cancel) {
        p.selected_inactive
    } else {
        p.hover
    };
    frame.rect_clipped(cancel_rect, cancel_rect.h / 2.0, cancel_fill, card);
    if focused_btn == ConfirmHit::Cancel {
        draw_focus_ring(frame, cancel_rect, cancel_rect.h / 2.0, p.accent, card);
    }
    let cw = frame.measure(Font::ui(detail_size), cancel_label);
    let cx = (cancel_rect.x + (cancel_rect.w - cw) / 2.0).round();
    ui_text_small(frame, app, cx, cancel_rect, cancel_label, p.text, card);

    if let Some(confirm) = app.confirm.as_mut() {
        confirm.confirm_rect = confirm_rect;
        confirm.cancel_rect = cancel_rect;
    }
}

fn draw_focus_ring(
    frame: &mut Frame<'_>,
    rect: Rect,
    radius: f32,
    color: cpui_render::Color,
    clip: Rect,
) {
    let ring = color.alpha(0.7);
    let t = 1.5;
    let r = Rect::new(rect.x - 1.5, rect.y - 1.5, rect.w + 3.0, rect.h + 3.0);
    let _ = radius;
    frame.rect_clipped(Rect::new(r.x, r.y, r.w, t), 0.0, ring, clip);
    frame.rect_clipped(Rect::new(r.x, r.bottom() - t, r.w, t), 0.0, ring, clip);
    frame.rect_clipped(Rect::new(r.x, r.y, t, r.h), 0.0, ring, clip);
    frame.rect_clipped(Rect::new(r.right() - t, r.y, t, r.h), 0.0, ring, clip);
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
