//! 设置页共享控件与行绘制辅助（下拉项、字体行、主题色卡、分段按钮、步进器、开关、搜索结果与缩略预览）。

use super::*;

/// 绘制带右侧下拉箭头的原生菜单行（供字体、默认 Shell 与启动目录共用）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_popup_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    main: &str,
    more: &str,
    hit: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let size = app.fonts.ui;
    let arrow_w = 16.0;
    let chrome_w = 10.0 + SETTINGS_GLYPH_PAD + arrow_w;
    let main_w = frame.measure(Font::ui(size), main);
    let more_w = frame.measure(Font::ui(size), more);
    let max_ctrl_w = 180.0_f32.min((row.w * 0.36).max(96.0));
    let ctrl_w = (main_w + more_w + chrome_w).ceil().clamp(56.0, max_ctrl_w);
    let rect = Rect::new(
        row.right() - SETTINGS_INSET + SETTINGS_GLYPH_PAD - ctrl_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        ctrl_w,
        SETTINGS_CONTROL_H,
    );
    let enabled = crate::app::settings::is_setting_enabled(key, &app.prefs);
    draw_label_with_reset(app, frame, row, label, Some(key), rect.x, clip);
    if enabled && app.settings.hover == Some(hit) {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }

    let area = Rect::new(
        rect.x + 10.0,
        rect.y,
        (rect.w - chrome_w).max(0.0),
        rect.h,
    );
    let room = (area.w - more_w).max(0.0);
    let shown = if main.contains(['/', '\\']) {
        ellipsize(frame, main, size, room)
    } else {
        truncate_end(frame, main, size, room)
    };
    let text_w = frame.measure(Font::ui(size), &shown) + more_w;
    let tx = area.right() - text_w;
    let main_color = if enabled { p.text_muted } else { p.text_dim.alpha(0.55) };
    let dim_color = if enabled { p.text_dim } else { p.text_dim.alpha(0.45) };
    let end = ui_text(frame, app, tx, area, &shown, main_color, area.intersect(clip));
    if !more.is_empty() {
        ui_text(frame, app, end, area, more, dim_color, area.intersect(clip));
    }

    let arrows = (
        rect.right() - SETTINGS_GLYPH_PAD - 3.0,
        rect.y + rect.h / 2.0,
    );
    icons::up_down(frame, arrows, dim_color, clip);

    if enabled {
        let hit_rect = rect.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_font_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    configured: Option<&str>,
    hit: Hit,
    clip: Rect,
) {
    let list = winc_config::font_list(configured);
    let (main, more) = match list.split_first() {
        Some((first, rest)) if !rest.is_empty() => (*first, format!(" +{}", rest.len())),
        Some((first, _)) => (*first, String::new()),
        None => (t!("settings-font-default"), String::new()),
    };
    draw_popup_row(app, frame, row, label, key, main, &more, hit, clip);
}

/// 绘制深色或浅色主题分组：4 列 16:10 `mini_window` 缩略图 + 双环选中边框 + 居中名称（与 Winc 一致）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_theme_section(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
    title: &str,
    dark: bool,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    y = draw_heading(app, frame, x, y, w, title, clip);

    let selected_id = if dark {
        app.config.dark_theme.as_deref()
    } else {
        app.config.light_theme.as_deref()
    };
    let chosen = app.themes.index(dark, selected_id);
    let count = app.themes.list(dark).len();
    let rows = count.div_ceil(THEME_COLUMNS).max(1);

    let inner_w = (w - THEME_GRID_PAD * 2.0).max(120.0);
    let tile_w =
        ((inner_w - THEME_GRID_GAP * (THEME_COLUMNS - 1) as f32) / THEME_COLUMNS as f32).floor();
    let thumb_h = (tile_w * 10.0 / 16.0).round();
    let tile_h = thumb_h + THEME_NAME_H;
    let group_h =
        THEME_GRID_PAD * 2.0 + rows as f32 * tile_h + (rows - 1) as f32 * THEME_GRID_GAP;
    let group = Rect::new(x, y, w, group_h);
    frame.rect_clipped(group, RADIUS_CARD, p.group_bg, clip);

    let themes = std::sync::Arc::clone(&app.themes);
    for (i, theme) in themes.list(dark).iter().enumerate() {
        let col = i % THEME_COLUMNS;
        let row = i / THEME_COLUMNS;
        let tx = x + THEME_GRID_PAD + col as f32 * (tile_w + THEME_GRID_GAP);
        let ty = y + THEME_GRID_PAD + row as f32 * (tile_h + THEME_GRID_GAP);
        let tile = Rect::new(tx, ty, tile_w, tile_h);
        if tile.inset(-2.5, -2.5).intersect(clip).h <= 0.0 {
            continue;
        }
        let thumb = Rect::new(tile.x, tile.y, tile.w, thumb_h);
        let selected = i == chosen;
        let hit = Hit::NamedTheme(dark, i);
        let hovered = app.settings.hover == Some(hit);
        let ring = if selected {
            Some(p.accent)
        } else if hovered {
            Some(p.text_dim)
        } else {
            None
        };
        if let Some(ring) = ring {
            frame.rect_clipped(thumb.inset(-2.5, -2.5), THUMB_RADIUS + 2.5, ring, clip);
            frame.rect_clipped(
                thumb.inset(-1.0, -1.0),
                THUMB_RADIUS + 1.0,
                p.group_bg,
                clip,
            );
        }
        mini_window(frame, &theme.palette, thumb, clip);
        outline(frame, p.popup_border, thumb, THUMB_RADIUS, clip);

        let name = Rect::new(tile.x, thumb.bottom() + 4.0, tile.w, THEME_NAME_H - 4.0);
        let color = if selected { p.text } else { p.text_muted };
        let label = truncate_end(frame, theme.name(), app.fonts.ui_small, name.w);
        let lw = frame.measure(Font::ui(app.fonts.ui_small), &label);
        let lx = (name.x + (name.w - lw) / 2.0).round();
        ui_text_small(frame, app, lx, name, &label, color, name.intersect(clip));

        let hit_rect = tile.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
    }
    group.bottom()
}


/// 绘制动态宽度的分段控件行（供 Meta 键与右键单击共用）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_segmented_row<T: Copy + PartialEq>(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: SettingKey,
    current: T,
    choices: &[(T, &str)],
    make_hit: fn(T) -> Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let font = Font::ui(app.fonts.ui_small);
    let widths: Vec<f32> = choices
        .iter()
        .map(|(_, text)| (frame.measure(font, text) + 16.0).ceil().max(34.0))
        .collect();
    let track_w = widths.iter().sum::<f32>() + SEGMENT_SPACING * 2.0;
    let track = Rect::new(
        row.right() - SETTINGS_INSET - track_w,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        track_w,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(app, frame, row, label, Some(key), track.x, clip);
    let seg_at = |i: usize| {
        let offset: f32 = widths[..i].iter().sum();
        Rect::new(
            track.x + SEGMENT_SPACING + offset,
            track.y + SEGMENT_SPACING,
            widths[i],
            track.h - SEGMENT_SPACING * 2.0,
        )
    };
    let active_idx = choices.iter().position(|(c, _)| *c == current);
    controls::segment_track(
        frame,
        p,
        track,
        p.group_bg,
        active_idx.map(seg_at),
        clip,
    );
    for (i, &(choice, text)) in choices.iter().enumerate() {
        let seg = seg_at(i);
        let selected = current == choice;
        let hit = make_hit(choice);
        let hovered = app.settings.hover == Some(hit);
        if hovered && !selected {
            frame.rect_clipped(seg, RADIUS_ROW, p.hover, clip);
        }
        let color = if selected || hovered {
            p.text
        } else {
            p.text_muted
        };
        let tw = frame.measure(font, text);
        let tx = (seg.x + (seg.w - tw) / 2.0).round();
        ui_text_small(frame, app, tx, seg, text, color, clip);
        let hit_rect = seg.intersect(clip);
        if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
            app.settings.hits.push((hit_rect, hit));
        }
    }
}


/// 左侧搜索框有文字时，跨页面过滤并按所属页面分组展示匹配的设置项（由 `ALL_SETTINGS` 统一驱动）。
pub(super) fn draw_search_results(
    app: &mut App,
    frame: &mut Frame<'_>,
    clip: Rect,
    x: f32,
    w: f32,
    mut y: f32,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let q = app.settings.search.text().trim().to_lowercase();
    let matches = |key: SettingKey| -> bool {
        let spec = key.spec();
        spec.title.to_lowercase().contains(&q)
            || spec.keywords.to_lowercase().contains(&q)
            || spec.desc.is_some_and(|d| d.to_lowercase().contains(&q))
    };

    let mut drew_any = false;
    for &page in Page::ALL {
        if page == Page::About {
            continue;
        }
        if page == Page::Shortcuts {
            let gap = if drew_any { SETTINGS_GROUP_GAP } else { 0.0 };
            let (next_y, matched_any) =
                draw_shortcut_search_group(app, frame, clip, x, w, y + gap, &q);
            if matched_any {
                y = next_y;
                drew_any = true;
            }
            continue;
        }
        let keys: Vec<SettingKey> = ALL_SETTINGS
            .into_iter()
            .filter(|&key| key.is_available() && key.spec().page == page && matches(key))
            .collect();
        if keys.is_empty() {
            continue;
        }
        if drew_any {
            y += SETTINGS_GROUP_GAP;
        }
        y = draw_setting_group(app, frame, clip, x, w, y, page.title(), &keys);
        drew_any = true;
    }

    if !drew_any {
        let row = Rect::new(x + SETTINGS_INSET, y, w - SETTINGS_INSET, SETTINGS_ROW);
        ui_text(frame, app, row.x, row, tr("未找到匹配的设置", "No matching settings found"), p.text_muted, clip);
        return row.bottom();
    }
    y
}

pub(super) fn draw_separator(frame: &mut Frame<'_>, p: &Palette, x: f32, y: f32, w: f32, clip: Rect) {
    frame.rect_clipped(
        Rect::new(x + SETTINGS_INSET, y, (w - SETTINGS_INSET * 2.0).max(0.0), 1.0),
        0.0,
        p.separator,
        clip,
    );
}

/// 数值步进控件（对齐 Winc `draw_stepper`：按钮平时透明，悬停现底色，到上下限时变淡不可点）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_stepper_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: Option<SettingKey>,
    value: &str,
    at_min: bool,
    at_max: bool,
    dec: Hit,
    inc: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let val_w = frame
        .measure(Font::ui(app.fonts.ui), value)
        .max(SETTINGS_VALUE_W)
        + 12.0;
    let inc_rect = Rect::new(
        row.right() - SETTINGS_INSET - SETTINGS_STEP_W,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        SETTINGS_STEP_W,
        SETTINGS_CONTROL_H,
    );
    let val_rect = Rect::new(inc_rect.x - val_w, row.y, val_w, row.h);
    let dec_rect = Rect::new(
        val_rect.x - SETTINGS_STEP_W,
        inc_rect.y,
        SETTINGS_STEP_W,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(app, frame, row, label, key, dec_rect.x, clip);

    for (rect, hit, enabled, is_plus) in [
        (dec_rect, dec, !at_min, false),
        (inc_rect, inc, !at_max, true),
    ] {
        let hovered = enabled && app.settings.hover == Some(hit);
        draw_button(frame, p, rect, clip, hovered, false);
        let color = if enabled {
            p.text_muted
        } else {
            p.text_dim.alpha(p.text_dim.a * 0.5)
        };
        if is_plus {
            icons::plus(frame, center(rect), 8.0, color, clip);
        } else {
            icons::minus(frame, center(rect), 8.0, color, clip);
        }
        if enabled {
            let hit_rect = rect.intersect(clip);
            if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
                app.settings.hits.push((hit_rect, hit));
            }
        }
    }

    let tw = frame.measure(Font::ui(app.fonts.ui), value);
    let tx = (val_rect.x + (val_rect.w - tw) / 2.0).round();
    caps_label(frame, app, app.fonts.ui, (tx, val_rect), value, p.text, clip);
}

/// 开关控件行（复用 `controls::switch`）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_switch_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    label: &str,
    key: Option<SettingKey>,
    on: bool,
    hit: Hit,
    clip: Rect,
) {
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let track = Rect::new(
        row.right() - SETTINGS_INSET - SETTINGS_SWITCH_W,
        row.y + (row.h - SETTINGS_SWITCH_H) / 2.0,
        SETTINGS_SWITCH_W,
        SETTINGS_SWITCH_H,
    );
    draw_label_with_reset(app, frame, row, label, key, track.x, clip);
    controls::switch(frame, p, track, if on { 1.0 } else { 0.0 }, clip);
    let hit_rect = track.inset(-4.0, -4.0).intersect(clip);
    if hit_rect.h > 0.0 && hit_rect.w > 0.0 {
        app.settings.hits.push((hit_rect, hit));
    }
}

/// 示意小窗口主题缩略图（原样移植自 `winc-app/src/view/settings.rs::mini_window`）。
pub(super) fn mini_window(frame: &mut Frame<'_>, p: &Palette, rect: Rect, clip: Rect) {
    let unit = rect.h / 66.0;
    let bar = (2.0 * unit).max(1.5);
    let pitch = 6.5 * unit;
    let pad = (4.0 * unit).round();
    let radius = 3.0 * unit;
    let line = |frame: &mut Frame<'_>, x: f32, y: f32, w: f32, color: Color| {
        frame.rect_clipped(Rect::new(x, y, w, bar), bar / 2.0, color, clip);
    };

    frame.rect_clipped(rect, THUMB_RADIUS, p.frame_bg, clip);
    let top = (8.0 * unit).round();
    let inner = Rect::new(
        rect.x + pad,
        rect.y + top,
        rect.w - pad * 2.0,
        rect.h - top - pad,
    );
    let side_w = (inner.w * 0.3).round();
    let side = Rect::new(inner.x, inner.y, side_w, inner.h);
    let editor = Rect::new(
        side.right() + pad,
        inner.y,
        inner.right() - side.right() - pad,
        inner.h,
    );
    frame.rect_clipped(side, radius, p.sidebar_bg, clip);
    frame.rect_clipped(editor, radius, p.editor_bg, clip);

    for i in 0..3 {
        let d = 2.5 * unit;
        let dot = Rect::new(
            rect.x + pad + 1.0 + i as f32 * 4.5 * unit,
            rect.y + 3.0 * unit,
            d,
            d,
        );
        frame.rect_clipped(dot, d / 2.0, p.text_dim.alpha(0.6), clip);
    }

    let rows: [(f32, Color); 6] = [
        (0.55, p.text_muted),
        (0.7, p.text_muted),
        (0.6, p.text),
        (0.75, p.git_modified),
        (0.5, p.text_muted),
        (0.65, p.git_added),
    ];
    for (i, (w, color)) in rows.into_iter().enumerate() {
        let y = side.y + 5.0 * unit + i as f32 * pitch;
        if i == 2 {
            let back = Rect::new(side.x + 2.0, y - 2.0 * unit, side.w - 4.0, bar + 4.0 * unit);
            frame.rect_clipped(back, 1.5 * unit, p.selected, clip);
        }
        let indent = if i == 0 { 0.0 } else { 3.0 * unit };
        line(
            frame,
            side.x + 4.0 * unit + indent,
            y,
            (side.w - 10.0 * unit) * w,
            color,
        );
    }

    let tab = Rect::new(
        editor.x + 3.0 * unit,
        editor.y + 3.0 * unit,
        (editor.w * 0.34).round(),
        7.0 * unit,
    );
    frame.rect_clipped(tab, 2.0 * unit, p.tab_edge, clip);
    frame.rect_clipped(tab.inset(0.5, 0.5), 2.0 * unit, p.tab_fill, clip);
    line(
        frame,
        tab.x + 3.0 * unit,
        tab.y + (tab.h - bar) / 2.0,
        tab.w - 6.0 * unit,
        p.text,
    );

    let gutter = editor.x + 4.0 * unit;
    let x0 = editor.x + 12.0 * unit;
    let room = editor.right() - 4.0 * unit - x0;
    let code: [(f32, &[(Color, f32)]); 6] = [
        (0.0, &[(p.syntax_comment, 0.55)]),
        (
            0.0,
            &[
                (p.syntax_keyword, 0.14),
                (p.syntax_function, 0.28),
                (p.syntax_text, 0.08),
            ],
        ),
        (
            0.1,
            &[
                (p.syntax_keyword, 0.1),
                (p.syntax_text, 0.12),
                (p.syntax_string, 0.32),
            ],
        ),
        (0.1, &[(p.syntax_property, 0.16), (p.syntax_builtin, 0.2)]),
        (0.1, &[(p.syntax_function, 0.2), (p.syntax_number, 0.08)]),
        (0.0, &[(p.syntax_text, 0.06)]),
    ];
    for (i, (indent, parts)) in code.into_iter().enumerate() {
        let y = tab.bottom() + 5.0 * unit + i as f32 * pitch;
        let band = Rect::new(editor.x, y - 2.0 * unit, editor.w, bar + 4.0 * unit);
        let number = if i == 2 {
            frame.rect_clipped(band, 0.0, p.current_line, clip);
            p.gutter_text_current
        } else if i == 4 {
            frame.rect_clipped(band, 0.0, p.diff_added.line, clip);
            let mark = Rect::new(gutter + 4.0 * unit, band.y, 1.0 * unit, band.h);
            frame.rect_clipped(mark, 0.0, p.diff_added.mark, clip);
            p.gutter_text
        } else {
            p.gutter_text
        };
        line(frame, gutter, y, 3.0 * unit, number);
        let mut x = x0 + indent * room;
        for &(color, w) in parts {
            let w = (w * room).round();
            line(frame, x, y, w, color);
            x += w + 2.0 * unit;
        }
    }
}

/// 绘制圆角矩形外沿 1 逻辑像素的细边（与 Winc 一致）。
pub(super) fn outline(frame: &mut Frame<'_>, color: Color, rect: Rect, radius: f32, clip: Rect) {
    let inner = rect.inset(0.5, 0.5);
    let shapes = Stroke::rounded_rect(Rect::new(inner.x, inner.y, inner.w, inner.h), radius - 0.5);
    frame.stroke(&shapes, 1.0, color, clip);
}

