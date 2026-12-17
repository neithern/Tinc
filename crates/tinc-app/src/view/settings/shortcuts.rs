//! 设置页动态「快捷键」视图、录制态按键帽胶囊、冲突/高危内联提示与搜索结果渲染。
//!
//! 全部快捷键数据均来自 `app.shortcuts`（单一数据源），绘制热路径零逐帧 `format!()` 与临时 `Vec<String>` 分配。

use super::*;
use super::widgets::outline;
use crate::app::shortcuts::{
    BindingForbiddenReason, BindingWarningReason, ShortcutAction, ShortcutGroup, ShortcutPending,
};
use crate::app::settings::Hit;

/// 录制态出现冲突/警告/禁止绑定提示时的内联展开行高（逻辑像素）。
const PENDING_BANNER_H: f32 = 34.0;

/// 返回某条快捷键当前渲染所需总高度（含可能展开的录制内联提示条）。
pub(super) fn shortcut_row_height(app: &App, action: ShortcutAction, has_desc: bool) -> f32 {
    let base = if has_desc {
        SETTINGS_ROW_TALL
    } else {
        SETTINGS_ROW
    };
    let has_pending = app
        .settings
        .recorder
        .is_some_and(|r| r.action == action && r.pending.is_some());
    if has_pending {
        base + PENDING_BANNER_H
    } else {
        base
    }
}

/// 动态「快捷键」设置页：按 `ShortcutGroup` 分组渲染，支持点击录制、单项恢复与顶部「全部恢复默认」。
pub(super) fn draw_shortcuts_page(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
) -> f32 {
    let is_macos = cfg!(target_os = "macos");
    let has_any = app.shortcuts.has_any_override(is_macos);

    let mut first_group = true;
    for group in ShortcutGroup::ALL {
        if !is_macos && group == ShortcutGroup::GlobalHotkey {
            continue;
        }
        if !first_group {
            y += SETTINGS_GROUP_GAP;
        }
        let heading_y = y;
        y = draw_heading(app, frame, x, y, w, group.title(), clip);

        // 首个分组标题右侧展示「全部恢复默认」按钮（仅在存在任意自定义项时显示）。
        if first_group && has_any {
            draw_reset_all_button(app, frame, x, heading_y, w, clip);
        }
        first_group = false;

        let total_h: f32 = ShortcutAction::ALL
            .into_iter()
            .filter(|a| a.spec().group == group)
            .map(|a| shortcut_row_height(app, a, false))
            .sum();
        if total_h <= 0.0 {
            continue;
        }

        let palette = std::sync::Arc::clone(&app.palette);
        let p = &*palette;
        let card = Rect::new(x, y, w, total_h);
        frame.rect_clipped(card, RADIUS_CARD, p.group_bg, clip);

        let mut ry = y;
        let mut idx = 0usize;
        for action in ShortcutAction::ALL {
            if action.spec().group != group {
                continue;
            }
            let h = shortcut_row_height(app, action, false);
            let row_rect = Rect::new(x, ry, w, h);
            if idx > 0 {
                draw_separator(frame, p, x, row_rect.y, w, clip);
            }
            draw_shortcut_row(app, frame, row_rect, action, None, None, clip);
            ry += h;
            idx += 1;
        }
        y = card.bottom();
    }
    y
}

fn draw_reset_all_button(
    app: &mut App,
    frame: &mut Frame<'_>,
    x: f32,
    heading_y: f32,
    w: f32,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let label = tr("全部恢复默认", "Reset All");
    let tw = frame.measure(Font::ui(app.fonts.ui_small), label);
    let bw = (tw + 14.0).ceil();
    let bh = 22.0;
    let btn = Rect::new(
        (x + w - SETTINGS_INSET - bw).round(),
        heading_y + (SETTINGS_TITLE - bh) / 2.0,
        bw,
        bh,
    );
    let hovered = app.settings.hover == Some(Hit::ResetAllShortcuts);
    if hovered {
        frame.rect_clipped(btn, RADIUS_ROW, p.hover, clip);
    }
    let fg = if hovered { p.accent } else { p.text_muted };
    let tx = (btn.x + (btn.w - tw) / 2.0).round();
    ui_text_small(frame, app, tx, btn, label, fg, clip);
    let hit = btn.intersect(clip);
    if hit.h > 0.0 && hit.w > 0.0 {
        app.settings.hits.push((hit, Hit::ResetAllShortcuts));
    }
}

/// 供「快捷键」页、「下拉终端」页（`QuickTerminalHotkey`）与搜索结果共用的单行快捷键录制组件。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_shortcut_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    full_row: Rect,
    action: ShortcutAction,
    override_title: Option<&str>,
    desc: Option<&str>,
    clip: Rect,
) {
    let is_macos = cfg!(target_os = "macos");
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;

    let recording = app
        .settings
        .recorder
        .filter(|r| r.action == action);
    let has_pending = recording.is_some_and(|r| r.pending.is_some());
    let main_h = if has_pending {
        (full_row.h - PENDING_BANNER_H).max(SETTINGS_ROW)
    } else {
        full_row.h
    };
    let row = Rect::new(full_row.x, full_row.y, full_row.w, main_h);

    // 1. 右侧可点击按键帽胶囊区域
    let pill_left = draw_shortcut_pill(
        app,
        frame,
        row,
        action,
        recording.is_some(),
        recording.and_then(|r| r.pending),
        is_macos,
        clip,
    );

    // 2. 左侧标题、偏离默认时的「恢复默认」小链接与可选说明行
    let (title_rect, desc_rect) = if desc.is_some() {
        let (top, bottom) = two_lines(row);
        (top, Some(bottom))
    } else {
        (row, None)
    };
    let x = row.x + SETTINGS_INSET;
    let customized = app.shortcuts.is_customized(action, is_macos);
    let reset_label = tr("恢复默认", "Reset");
    let reset_reserve = if customized {
        frame.measure(Font::ui(app.fonts.ui), reset_label) + 18.0
    } else {
        8.0
    };
    let title = override_title.unwrap_or_else(|| action.spec().title);
    let label_max_w = (pill_left - reset_reserve - x).max(24.0);
    let shown = truncate_end(frame, title, app.fonts.ui, label_max_w);
    let end = ui_text(frame, app, x, title_rect, &shown, p.text, clip);

    if customized {
        let reset_hit = Hit::ResetShortcut(action);
        let hovered = app.settings.hover == Some(reset_hit);
        let color = if hovered { p.accent } else { p.text_dim };
        let rx = end + 10.0;
        if rx + 16.0 < pill_left {
            let last = ui_text(frame, app, rx, title_rect, reset_label, color, clip);
            let hit = Rect::new(rx - 4.0, title_rect.y, last - rx + 8.0, title_rect.h)
                .intersect(clip);
            if hit.h > 0.0 && hit.w > 0.0 {
                app.settings.hits.push((hit, reset_hit));
            }
        }
    }

    if let (Some(desc), Some(bottom)) = (desc, desc_rect) {
        let room = (pill_left - 12.0 - x).max(0.0);
        if room > 8.0 {
            let shown_desc = truncate_end(frame, desc, app.fonts.ui_small, room);
            ui_text_small(frame, app, x, bottom, &shown_desc, p.text_muted, clip);
        }
    }

    // 3. 若处于录制态且存在冲突/警告/拒绝提示，在行底绘制内联提示条与操作按钮
    if let Some(pending) = recording.and_then(|r| r.pending) {
        let banner = Rect::new(
            full_row.x + SETTINGS_INSET,
            row.bottom(),
            (full_row.w - SETTINGS_INSET * 2.0).max(0.0),
            PENDING_BANNER_H - 6.0,
        );
        draw_pending_banner(app, frame, banner, pending, clip);
    }
}

/// 在行右侧绘制可点击的按键帽胶囊（正常态 / 悬停态 / 录制态 / 禁绑态），返回胶囊左边界。
#[allow(clippy::too_many_arguments)]
fn draw_shortcut_pill(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    action: ShortcutAction,
    is_recording: bool,
    pending: Option<ShortcutPending>,
    is_macos: bool,
    clip: Rect,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let font = Font::ui(app.fonts.ui_small);
    let hit = Hit::RecordShortcut(action);
    let hovered = app.settings.hover == Some(hit);

    let pill_h = SETTINGS_CONTROL_H;
    let pill_y = row.y + (row.h - pill_h) / 2.0;

    if is_recording {
        // 录制态：若当前按住了修饰键，实时展示按住的修饰键帽 + `…`；否则展示引导提示。
        let mut live_caps = [""; 5];
        let mut live_len = 0usize;
        if app.modifiers.control_key() {
            live_caps[live_len] = if is_macos { "⌃" } else { "Ctrl" };
            live_len += 1;
        }
        if app.modifiers.alt_key() {
            live_caps[live_len] = if is_macos { "⌥" } else { "Alt" };
            live_len += 1;
        }
        if app.modifiers.shift_key() {
            live_caps[live_len] = if is_macos { "⇧" } else { "Shift" };
            live_len += 1;
        }
        if app.modifiers.super_key() {
            live_caps[live_len] = if is_macos { "⌘" } else { "Super" };
            live_len += 1;
        }
        if live_len > 0 {
            live_caps[live_len] = "…";
            live_len += 1;
            let caps_w = measure_keycaps(frame, font, &live_caps[..live_len]);
            let pill_w = (caps_w + 16.0).ceil().max(64.0);
            let pill = Rect::new(row.right() - SETTINGS_INSET - pill_w, pill_y, pill_w, pill_h);
            frame.rect_clipped(pill, RADIUS_ROW, p.accent.alpha(0.14), clip);
            outline(frame, p.accent, pill, RADIUS_ROW, clip);
            draw_keycaps_in_rect(app, frame, pill, &live_caps[..live_len], clip);
            let hit_rect = pill.intersect(clip);
            if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
                app.settings.hits.push((hit_rect, hit));
            }
            return pill.x;
        }

        // 冲突或高危待确认态且用户已松手时，展示待确认的组合键帽以便核对。
        if let Some(
            ShortcutPending::Conflict { chord, .. } | ShortcutPending::Warning { chord, .. },
        ) = pending
        {
            let (caps, len) = chord.keycaps(is_macos);
            let caps_w = measure_keycaps(frame, font, &caps[..len]);
            let pill_w = (caps_w + 16.0).ceil().max(56.0);
            let pill = Rect::new(row.right() - SETTINGS_INSET - pill_w, pill_y, pill_w, pill_h);
            frame.rect_clipped(pill, RADIUS_ROW, p.warning.alpha(0.14), clip);
            outline(frame, p.warning, pill, RADIUS_ROW, clip);
            draw_keycaps_in_rect(app, frame, pill, &caps[..len], clip);
            let hit_rect = pill.intersect(clip);
            if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
                app.settings.hits.push((hit_rect, hit));
            }
            return pill.x;
        }

        let prompt = tr("按下快捷键…", "Press shortcut…");
        let tw = frame.measure(font, prompt);
        let pill_w = (tw + 20.0).ceil().max(96.0);
        let pill = Rect::new(row.right() - SETTINGS_INSET - pill_w, pill_y, pill_w, pill_h);
        frame.rect_clipped(pill, RADIUS_ROW, p.accent.alpha(0.14), clip);
        outline(frame, p.accent, pill, RADIUS_ROW, clip);
        let tx = (pill.x + (pill.w - tw) / 2.0).round();
        ui_text_small(frame, app, tx, pill, prompt, p.accent, clip);
        let hit_rect = pill.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
        return pill.x;
    }

    if let Some(chord) = app.shortcuts.chord(action) {
        let (caps, len) = chord.keycaps(is_macos);
        let caps_w = measure_keycaps(frame, font, &caps[..len]);
        let pill_w = (caps_w + 12.0).ceil().max(40.0);
        let pill = Rect::new(row.right() - SETTINGS_INSET - pill_w, pill_y, pill_w, pill_h);
        if hovered {
            frame.rect_clipped(pill, RADIUS_ROW, p.hover, clip);
            outline(frame, p.popup_border, pill, RADIUS_ROW, clip);
        }
        draw_keycaps_in_rect(app, frame, pill, &caps[..len], clip);
        let hit_rect = pill.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
        return pill.x;
    }

    // 禁绑（未设置）态
    let unset = tr("未设置", "Not Set");
    let tw = frame.measure(font, unset);
    let pill_w = (tw + 18.0).ceil().max(56.0);
    let pill = Rect::new(row.right() - SETTINGS_INSET - pill_w, pill_y, pill_w, pill_h);
    let bg = if hovered { p.hover } else { p.selected_inactive.alpha(0.55) };
    frame.rect_clipped(pill, RADIUS_ROW, bg, clip);
    if hovered {
        outline(frame, p.popup_border, pill, RADIUS_ROW, clip);
    }
    let tx = (pill.x + (pill.w - tw) / 2.0).round();
    ui_text_small(frame, app, tx, pill, unset, p.text_dim, clip);
    let hit_rect = pill.intersect(clip);
    if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
        app.settings.hits.push((hit_rect, hit));
    }
    pill.x
}

fn measure_keycaps(frame: &mut Frame<'_>, font: Font, keys: &[&str]) -> f32 {
    let mut total = 0.0f32;
    for (i, &part) in keys.iter().enumerate() {
        let tw = frame.measure(font, part);
        let cw = (tw + 12.0).max(CHIP_H);
        total += cw;
        if i + 1 < keys.len() {
            total += 4.0;
        }
    }
    total
}

fn draw_keycaps_in_rect(
    app: &App,
    frame: &mut Frame<'_>,
    pill: Rect,
    keys: &[&str],
    clip: Rect,
) {
    let p = &*app.palette;
    let font = Font::ui(app.fonts.ui_small);
    let mut right = pill.right() - 6.0;
    let cy = pill.y + (pill.h - CHIP_H) / 2.0;
    for &part in keys.iter().rev() {
        let tw = frame.measure(font, part);
        let cw = (tw + 12.0).max(CHIP_H);
        right -= cw;
        let chip = Rect::new(right, cy, cw, CHIP_H);
        frame.rect_clipped(chip, RADIUS_ROW, p.selected_inactive, clip);
        let tx = (chip.x + (chip.w - tw) / 2.0).round();
        caps_label(frame, app, app.fonts.ui_small, (tx, chip), part, p.text, clip);
        right -= 4.0;
    }
}

/// 在录制行下方绘制冲突 / 高危 / 禁止绑定内联提示条及操作按钮。
fn draw_pending_banner(
    app: &mut App,
    frame: &mut Frame<'_>,
    banner: Rect,
    pending: ShortcutPending,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let font = Font::ui(app.fonts.ui_small);
    let is_error = matches!(pending, ShortcutPending::Forbidden(_));
    let accent = if is_error { p.error } else { p.warning };

    frame.rect_clipped(banner, RADIUS_ROW, accent.alpha(0.12), clip);
    outline(frame, accent.alpha(0.35), banner, RADIUS_ROW, clip);

    // 右侧操作芯片：「取消」与（冲突/预警时的）「替换」/「仍要绑定」
    let mut right = banner.right() - 6.0;
    let btn_h = 20.0;
    let btn_y = banner.y + (banner.h - btn_h) / 2.0;

    let cancel_label = tr("取消", "Cancel");
    let cancel_tw = frame.measure(font, cancel_label);
    let cancel_w = (cancel_tw + 12.0).ceil();
    right -= cancel_w;
    let cancel_rect = Rect::new(right, btn_y, cancel_w, btn_h);
    let cancel_hover = app.settings.hover == Some(Hit::CancelShortcutRecord);
    if cancel_hover {
        frame.rect_clipped(cancel_rect, RADIUS_ROW, p.hover, clip);
    }
    ui_text_small(
        frame,
        app,
        (cancel_rect.x + (cancel_rect.w - cancel_tw) / 2.0).round(),
        cancel_rect,
        cancel_label,
        if cancel_hover { p.text } else { p.text_muted },
        clip,
    );
    let hit_c = cancel_rect.intersect(clip);
    if hit_c.h > 0.0 && hit_c.w > 0.0 {
        app.settings.hits.push((hit_c, Hit::CancelShortcutRecord));
    }

    let confirm_label = match pending {
        ShortcutPending::Forbidden(_) => None,
        ShortcutPending::Conflict { .. } => Some(tr("替换", "Replace")),
        ShortcutPending::Warning { .. } => Some(tr("仍要绑定", "Bind Anyway")),
    };
    if let Some(lbl) = confirm_label {
        right -= 6.0;
        let tw = frame.measure(font, lbl);
        let bw = (tw + 14.0).ceil();
        right -= bw;
        let btn = Rect::new(right, btn_y, bw, btn_h);
        let hovered = app.settings.hover == Some(Hit::ConfirmShortcutPending);
        let bg = if hovered {
            accent.alpha(0.28)
        } else {
            accent.alpha(0.18)
        };
        frame.rect_clipped(btn, RADIUS_ROW, bg, clip);
        ui_text_small(
            frame,
            app,
            (btn.x + (btn.w - tw) / 2.0).round(),
            btn,
            lbl,
            accent,
            clip,
        );
        let hit_ok = btn.intersect(clip);
        if hit_ok.h > 0.0 && hit_ok.w > 0.0 {
            app.settings.hits.push((hit_ok, Hit::ConfirmShortcutPending));
        }
    }

    // 左侧提示文案
    let msg: std::borrow::Cow<'static, str> = match pending {
        ShortcutPending::Forbidden(reason) => std::borrow::Cow::Borrowed(match reason {
            BindingForbiddenReason::BareCharacter => tr(
                "不能使用无修饰键的普通字符作为快捷键",
                "Cannot bind a bare character without modifiers",
            ),
            BindingForbiddenReason::ShiftOnlyCharacter => tr(
                "不能仅用 Shift + 字符作为快捷键",
                "Cannot bind Shift + character alone",
            ),
            BindingForbiddenReason::BareEditingKey => tr(
                "该控制/编辑键需要搭配修饰键使用",
                "This key requires at least one modifier",
            ),
            BindingForbiddenReason::SystemReserved => tr(
                "该组合键为系统保留快捷键，无法绑定",
                "Reserved by the system and cannot be bound",
            ),
            BindingForbiddenReason::GlobalNeedsModifier => tr(
                "全局快捷键至少需包含 ⌃/⌥/⌘ 或使用功能键",
                "Global shortcut requires ⌃/⌥/⌘ or a function key",
            ),
        }),
        ShortcutPending::Conflict { other, .. } => {
            let other_title = other.spec().title;
            std::borrow::Cow::Owned(crate::i18n::tr_fmt!(
                "与「{other_title}」冲突，点击替换或再按一次确认",
                "與「{other_title}」衝突，點擊替換或再按一次確認",
                "Conflicts with \"{other_title}\" — click Replace or press again"
            ))
        }
        ShortcutPending::Warning { reason, .. } => std::borrow::Cow::Borrowed(match reason {
            BindingWarningReason::TerminalCtrlKey => tr(
                "可能覆盖终端控制键（如 Ctrl+C/D/Z），再按一次确认",
                "May shadow terminal Ctrl keys (Ctrl+C/D/Z) — press again to confirm",
            ),
            BindingWarningReason::OptionAsMetaConflict => tr(
                "与当前 Option 作为 Meta 键冲突，再按一次确认",
                "Conflicts with Option as Meta — press again to confirm",
            ),
            BindingWarningReason::SystemAppMenuKey => tr(
                "与系统标准菜单快捷键重叠，再按一次确认",
                "Overlaps with a standard macOS menu shortcut — press again to confirm",
            ),
        }),
    };

    let msg_x = banner.x + 8.0;
    let msg_max_w = (right - 8.0 - msg_x).max(24.0);
    let shown = truncate_end(frame, &msg, app.fonts.ui_small, msg_max_w);
    ui_text_small(frame, app, msg_x, banner, &shown, accent, clip);
}

/// 在设置搜索结果中绘制匹配的快捷键分组（支持原地点击录制与单项恢复）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_shortcut_search_group(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
    q: &str,
    skip_quick_hotkey: bool,
) -> (f32, bool) {
    let is_macos = cfg!(target_os = "macos");
    let mut matched = [ShortcutAction::OpenSettings; ShortcutAction::COUNT];
    let mut count = 0usize;
    for action in ShortcutAction::ALL {
        if action == ShortcutAction::ToggleQuickTerminal && (!is_macos || skip_quick_hotkey) {
            continue;
        }
        let spec = action.spec();
        let label = app.shortcuts.label(action);
        if spec.title.to_lowercase().contains(q)
            || spec.keywords.to_lowercase().contains(q)
            || (!label.is_empty() && label.to_lowercase().contains(q))
        {
            matched[count] = action;
            count += 1;
        }
    }
    if count == 0 {
        return (y, false);
    }

    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    y = draw_heading(app, frame, x, y, w, Page::Shortcuts.title(), clip);
    let total_h: f32 = matched[..count]
        .iter()
        .map(|&a| shortcut_row_height(app, a, false))
        .sum();
    let group = Rect::new(x, y, w, total_h);
    frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);
    let mut ry = y;
    for (i, &action) in matched[..count].iter().enumerate() {
        let h = shortcut_row_height(app, action, false);
        let row = Rect::new(x, ry, w, h);
        if i > 0 {
            draw_separator(frame, p, x, row.y, w, clip);
        }
        draw_shortcut_row(app, frame, row, action, None, None, clip);
        ry += h;
    }
    (group.bottom(), true)
}
