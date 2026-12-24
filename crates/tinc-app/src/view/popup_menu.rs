//! 窗口内弹出菜单绘制（直接沿用上游 `winc-app/src/view/popup_menu.rs` 的视觉尺寸、排版与多级子菜单定位规则）。

use cpui_render::{Color, Font, Frame, Rect};

use crate::app::App;
use crate::app::popup_menu::{CHECK_COLUMN, ICON_COLUMN, POPUP_PAD, PopupLevel, PopupRow};
use crate::icons::{self, Direction};
use crate::theme::{RADIUS_CARD, RADIUS_ROW};

use super::{agent_icons, draw_card_surface, ellipsize, ui_text, ui_text_small};

/// 一行的高度（逻辑像素，对齐 Winc `ROW`）。
const ROW: f32 = 24.0;
/// 带副标题的一行高度（逻辑像素，对齐 Winc `ROW_TALL`）。
const ROW_TALL: f32 = 40.0;
/// 分隔线高度（逻辑像素，对齐 Winc `SEPARATOR`）。
const SEPARATOR: f32 = 9.0;
/// 文字右边到快捷键或子菜单箭头的最小间距（逻辑像素，对齐 Winc `KEY_GAP`）。
const KEY_GAP: f32 = 28.0;
/// 右边留白（逻辑像素，对齐 Winc `RIGHT_PAD`）。
const RIGHT_PAD: f32 = 12.0;
/// 无打勾列时的左侧文字留白（逻辑像素，与右边留白对称，对齐 Winc `TEXT_INSET`）。
const TEXT_INSET: f32 = RIGHT_PAD;
/// 菜单最小与最大宽度（逻辑像素，对齐 Winc `WIDTH`）。
const WIDTH: (f32, f32) = (160.0, 420.0);
/// 菜单与窗口边缘的最小边距（逻辑像素，对齐 Winc `MARGIN`）。
const MARGIN: f32 = 8.0;
/// 悬停高亮底色左右缩进（逻辑像素，对齐 Winc `ROW_INSET`）。
const ROW_INSET: f32 = 4.0;
/// 分隔线左右缩进（逻辑像素，对齐 Winc `SEPARATOR_INSET`）。
const SEPARATOR_INSET: f32 = ROW_INSET + 6.0;

/// 绘制窗口内弹出菜单（打开着时），并把各级菜单与各行的布局矩形写回 `PopupMenu` 供命中测试使用。
pub(in crate::view) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let Some(mut popup) = app.window_host.popup_menu.take() else {
        return;
    };
    let window = Rect::new(
        0.0,
        0.0,
        app.window_host.window_geometry.window_size.0,
        app.window_host.window_geometry.window_size.1,
    );
    for l in 0..popup.levels.len() {
        let check = check_column(popup.unfiltered(l));
        let (w, content) = measure(app, frame, &popup.levels[l].rows, check);
        let w = if l == 0 { w.max(popup.min_width) } else { w };
        let w = w.min(window.w - 2.0 * MARGIN).max(0.0);
        let h = content.min(window.h - 2.0 * MARGIN).max(0.0);
        let (x, y) = if l == 0 {
            let mut y = popup.at.1;
            if y + h > window.bottom() - MARGIN && y - h >= window.y + MARGIN {
                y -= h;
            }
            let x = if popup.right_aligned {
                popup.at.0 - w
            } else {
                popup.at.0
            };
            (x, y)
        } else {
            let parent = &popup.levels[l - 1];
            let row = popup.levels[l]
                .parent
                .and_then(|r| parent.row_rects.get(r))
                .copied()
                .unwrap_or(parent.rect);
            let right = parent.rect.right() - 2.0;
            let x = if right + w <= window.right() - MARGIN {
                right
            } else {
                parent.rect.x - w + 2.0
            };
            (x, row.y - POPUP_PAD)
        };
        let (left, top_min) = (window.x + MARGIN, window.y + MARGIN);
        let x = x.clamp(left, (window.right() - MARGIN - w).max(left)).round();
        let y = y
            .clamp(top_min, (window.bottom() - MARGIN - h).max(top_min))
            .round();
        let level = &mut popup.levels[l];
        level.rect = Rect::new(x, y, w, h);
        level.content = content;
        level.scroll = level.scroll.clamp(0.0, (content - h).max(0.0));
        let mut top = y + POPUP_PAD - level.scroll.round();
        level.row_rects.clear();
        level.row_rects.extend(level.rows.iter().map(|row| {
            let rect = Rect::new(x, top, w, row_height(row));
            top += rect.h;
            rect
        }));
    }

    for l in 0..popup.levels.len() {
        let check = check_column(popup.unfiltered(l));
        draw_level(app, frame, &popup.levels[l], check);
    }

    app.window_host.popup_menu = Some(popup);
}

fn check_column(rows: &[PopupRow]) -> f32 {
    if rows.iter().any(|row| {
        matches!(
            row,
            PopupRow::Item {
                checked: true,
                ..
            } | PopupRow::Item {
                checkable: true,
                ..
            }
        )
    }) {
        CHECK_COLUMN
    } else {
        TEXT_INSET
    }
}

fn row_height(row: &PopupRow) -> f32 {
    match row {
        PopupRow::Separator => SEPARATOR,
        PopupRow::Item {
            subtitle: Some(_), ..
        } => ROW_TALL,
        _ => ROW,
    }
}

fn measure(app: &App, frame: &mut Frame<'_>, rows: &[PopupRow], check: f32) -> (f32, f32) {
    let size = app.theme_state.fonts.ui;
    let small = app.theme_state.fonts.ui_small;
    let mut w: f32 = 0.0;
    let mut h = 2.0 * POPUP_PAD;
    for row in rows {
        h += row_height(row);
        let (row_lead, text) = match row {
            PopupRow::Separator => continue,
            PopupRow::Item {
                title,
                subtitle,
                key,
                icon,
                ..
            } => {
                let title_w = frame.measure(Font::ui(size), title);
                let sub_w = subtitle
                    .as_deref()
                    .map_or(0.0, |s| frame.measure(Font::ui(small), s));
                let key_w = if key.is_empty() {
                    0.0
                } else {
                    KEY_GAP + frame.measure(Font::ui(small), key)
                };
                let icon_w = if icon.is_some() { ICON_COLUMN } else { 0.0 };
                (check + icon_w, title_w.max(sub_w) + key_w)
            }
            PopupRow::Submenu { title, .. } => {
                (check, frame.measure(Font::ui(size), title) + KEY_GAP)
            }
            PopupRow::Query(query) => (check, frame.measure(Font::ui(size), query) + KEY_GAP),
        };
        w = w.max(row_lead + text + RIGHT_PAD);
    }
    (w.ceil().clamp(WIDTH.0, WIDTH.1), h)
}

fn draw_level(app: &App, frame: &mut Frame<'_>, level: &PopupLevel, check: f32) {
    let p = &*app.theme_state.palette;
    let card = level.rect;
    draw_card_surface(frame, p, card, RADIUS_CARD, p.popup_bg);
    let clip = card.inset(0.0, POPUP_PAD);

    for (i, (row, rect)) in level.rows.iter().zip(&level.row_rects).enumerate() {
        if rect.bottom() < clip.y || rect.y > clip.bottom() {
            continue;
        }
        let (title, subtitle, icon, checked, enabled, key, is_submenu) = match row {
            PopupRow::Separator => {
                let y = (rect.y + rect.h / 2.0).round();
                let line = Rect::new(
                    rect.x + SEPARATOR_INSET,
                    y,
                    (rect.w - 2.0 * SEPARATOR_INSET).max(0.0),
                    1.0,
                );
                frame.rect_clipped(line, 0.0, p.separator, clip);
                continue;
            }
            PopupRow::Query(query) => {
                let title_row = Rect::new(rect.x, rect.y, rect.w, ROW);
                let cy = title_row.y + title_row.h / 2.0;
                let icon_x = if check == CHECK_COLUMN {
                    rect.x + 13.0
                } else {
                    rect.right() - RIGHT_PAD - 4.0
                };
                icons::search(frame, (icon_x, cy), 0.75, p.text_muted, clip);
                ui_text(frame, app, rect.x + check, title_row, query, p.text, clip);
                let line = Rect::new(
                    rect.x + SEPARATOR_INSET,
                    rect.bottom() - 1.0,
                    (rect.w - 2.0 * SEPARATOR_INSET).max(0.0),
                    1.0,
                );
                frame.rect_clipped(line, 0.0, p.separator, clip);
                continue;
            }
            PopupRow::Item {
                title,
                subtitle,
                key,
                enabled,
                checked,
                icon,
                ..
            } => (
                title.as_ref(),
                subtitle.as_deref(),
                icon.as_ref(),
                *checked,
                *enabled,
                key.as_str(),
                false,
            ),
            PopupRow::Submenu { title, .. } => (title.as_ref(), None, None, false, true, "", true),
        };

        let hovered = level.hover == Some(i);
        if hovered {
            let band = rect.inset(ROW_INSET, 1.0);
            frame.rect_clipped(band, RADIUS_ROW, p.accent, clip);
        }
        let (ink, dim) = if hovered {
            let white = Color::hex(0xFFFFFF);
            (white, white.alpha(0.82))
        } else if enabled {
            (p.text, p.text_dim)
        } else {
            (p.text_dim, p.text_dim)
        };

        let title_row = Rect::new(rect.x, rect.y, rect.w, ROW);
        let cy = title_row.y + title_row.h / 2.0;
        if checked {
            icons::check(frame, (rect.x + 13.0, cy), 9.0, ink, clip);
        }
        match icon {
            Some(crate::menu::MenuIcon::Agent(agent_kind)) => {
                let icon_rect = Rect::new(rect.x + check, cy - 8.0, 16.0, 16.0);
                agent_icons::draw(frame, *agent_kind, icon_rect, ink, clip);
            }
            Some(crate::menu::MenuIcon::CustomAgent(name)) => {
                let icon_rect = Rect::new(rect.x + check, cy - 8.0, 16.0, 16.0);
                let badge_accent = if hovered { ink } else { p.accent };
                agent_icons::draw_custom_badge(frame, app, name, icon_rect, badge_accent, ink, clip);
            }
            None => {}
        }

        let text_x = rect.x + check + if icon.is_some() { ICON_COLUMN } else { 0.0 };
        let right = rect.right() - RIGHT_PAD;
        let mut room = (right - text_x).max(0.0);

        if !key.is_empty() {
            let kw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), key);
            ui_text_small(frame, app, right - kw, title_row, key, dim, clip);
            room = (room - kw - KEY_GAP / 2.0).max(0.0);
        }
        if is_submenu {
            icons::chevron(frame, (right - 3.0, cy), 6.0, Direction::Right, dim, clip);
            room = (room - KEY_GAP / 2.0).max(0.0);
        }

        let label = ellipsize(frame, title, app.theme_state.fonts.ui, room);
        ui_text(frame, app, text_x, title_row, &label, ink, clip);
        if let Some(sub) = subtitle {
            let sub_row = Rect::new(rect.x, rect.y + ROW - 6.0, rect.w, ROW - 4.0);
            let sub_label = ellipsize(frame, sub, app.theme_state.fonts.ui_small, room);
            ui_text_small(frame, app, text_x, sub_row, &sub_label, dim, clip);
        }
    }
}
