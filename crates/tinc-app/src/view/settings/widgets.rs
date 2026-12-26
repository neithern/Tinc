//! 设置页共享控件与行绘制辅助（下拉项、字体行、主题色卡、分段按钮、步进器、开关、搜索结果与缩略预览）。

use super::*;

/// 绘制带右侧下拉箭头的原生菜单行（供字体、默认 Shell 与启动目录共用）。
pub(super) fn draw_popup_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    main: &str,
    more: &str,
    hit: Hit,
) {
    let RowMeta { row, clip, key, .. } = meta;
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let size = app.theme_state.fonts.ui;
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
    let enabled = key.is_none_or(|k| crate::app::settings::is_setting_enabled(k, &app.prefs_state.prefs));
    draw_label_with_reset(app, frame, meta, rect.x);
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
        push_clipped_hit(&mut app.settings.hits, rect, clip, hit);
    }
}

pub(super) fn draw_font_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    configured: Option<&str>,
    hit: Hit,
) {
    let list = winc_config::font_list(configured);
    let (main, more) = match list.split_first() {
        Some((first, rest)) if !rest.is_empty() => (*first, format!(" +{}", rest.len())),
        Some((first, _)) => (*first, String::new()),
        None => (t!("settings-font-default"), String::new()),
    };
    draw_popup_row(app, frame, meta, main, &more, hit);
}

/// 绘制深色或浅色主题分组：4 列 16:10 `mini_window` 缩略图 + 双环选中边框 + 居中名称（与 Winc 一致）。
pub(super) fn draw_theme_section(
    app: &mut App,
    frame: &mut Frame<'_>,
    layout: GroupLayout,
    title: &str,
    dark: bool,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let GroupLayout { x, mut y, w, clip } = layout;
    y = draw_heading(app, frame, x, y, w, title, clip);

    let selected_id = crate::app::appearance::configured_theme_id(&app.config, dark);
    let chosen = app.theme_state.themes.index(dark, selected_id);
    let count = crate::app::appearance::visible_theme_entries(
        &app.theme_state.themes,
        dark,
        selected_id,
    )
    .count();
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

    let themes = std::sync::Arc::clone(&app.theme_state.themes);
    for (visual_idx, (orig_idx, theme)) in
        crate::app::appearance::visible_theme_entries(&themes, dark, selected_id).enumerate()
    {
        let col = visual_idx % THEME_COLUMNS;
        let row = visual_idx / THEME_COLUMNS;
        let tx = x + THEME_GRID_PAD + col as f32 * (tile_w + THEME_GRID_GAP);
        let ty = y + THEME_GRID_PAD + row as f32 * (tile_h + THEME_GRID_GAP);
        let tile = Rect::new(tx, ty, tile_w, tile_h);
        if tile.inset(-2.5, -2.5).intersect(clip).h <= 0.0 {
            continue;
        }
        let thumb = Rect::new(tile.x, tile.y, tile.w, thumb_h);
        let selected = orig_idx == chosen;
        let hit = Hit::NamedTheme(dark, orig_idx);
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
        let label = truncate_end(frame, theme.name(), app.theme_state.fonts.ui_small, name.w);
        let lw = frame.measure(Font::ui(app.theme_state.fonts.ui_small), &label);
        let lx = (name.x + (name.w - lw) / 2.0).round();
        ui_text_small(frame, app, lx, name, &label, color, name.intersect(clip));

        push_clipped_hit(&mut app.settings.hits, tile, clip, hit);
    }
    group.bottom()
}


/// 通用单行文本输入设置行配置（供 `hc` 路径、附加 CLI 参数与自定义 Agent 表单共用）。
pub(super) struct TextInputRow<'a> {
    pub(super) field: SettingsTextField,
    pub(super) label: &'a str,
    pub(super) key: Option<SettingKey>,
    pub(super) placeholder: &'a str,
    pub(super) max_w: f32,
    pub(super) width_ratio: f32,
    pub(super) min_w: f32,
}

/// 绘制通用单行文本输入设置行（自动处理标题、重置链接、聚焦外框、IME 光标与点击命中）。
/// 在指定矩形内绘制设置页单行文本输入框并注册命中区域（供标准文本行与行内重命名共用）。
pub(super) fn draw_settings_text_box(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    field_kind: SettingsTextField,
    placeholder: &str,
) {
    let bg = app.theme_state.palette.editor_bg;
    let focused =
        app.window_host.flags.focused && app.focus == Focus::SettingsField(field_kind);
    field_box(app, frame, rect, bg, focused, false);
    let area = Rect::new(
        rect.x + 8.0,
        rect.y,
        (rect.w - 16.0).max(0.0),
        rect.h,
    );
    let mut field = app
        .settings
        .text_field_mut(field_kind)
        .map(std::mem::take)
        .unwrap_or_default();
    let caret = draw_bar_field(app, frame, area, &mut field, placeholder, focused);
    if let Some(slot) = app.settings.text_field_mut(field_kind) {
        *slot = field;
    }
    if caret.is_some() {
        app.ime.cursor = caret;
    }
    push_clipped_hit(&mut app.settings.hits, rect, clip, field_kind.hit());
}

pub(super) fn draw_text_input_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
    spec: TextInputRow<'_>,
) {
    let ctrl_w = spec.max_w.min((row.w * spec.width_ratio).max(spec.min_w));
    let rect = Rect::new(
        (row.right() - SETTINGS_INSET - ctrl_w).round(),
        (row.y + (row.h - SETTINGS_CONTROL_H) / 2.0).round(),
        ctrl_w,
        SETTINGS_CONTROL_H,
    );
    draw_label_with_reset(
        app,
        frame,
        RowMeta::new(row, clip, spec.label, spec.key),
        rect.x,
    );
    draw_settings_text_box(app, frame, rect, clip, spec.field, spec.placeholder);
}

/// 带状态副标题与右侧操作按钮的设置行尾部配置（供集成页、Agent 页与关于页共用）。
pub(super) struct ActionRowTail<'a> {
    pub(super) hint: &'a str,
    pub(super) hint_color: Color,
    pub(super) btn_label: &'a str,
    pub(super) hit: Hit,
    pub(super) primary: bool,
    pub(super) clickable: bool,
}

/// 绘制设置行的状态副标题（自动截断）与右侧操作按钮。
pub(super) fn draw_action_row_tail(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    title_end: f32,
    tail: ActionRowTail<'_>,
    clip: Rect,
) {
    let bw = pill_button_width(frame, app, tail.btn_label, 20.0, 0.0);
    let btn = Rect::new(
        (row.right() - SETTINGS_INSET - bw).round(),
        (row.y + (row.h - SETTINGS_CONTROL_H) / 2.0).round(),
        bw,
        SETTINGS_CONTROL_H,
    );
    let hint_x = title_end + 10.0;
    let hint_max_w = (btn.x - 10.0 - hint_x).max(0.0);
    if !tail.hint.is_empty() && hint_max_w > 12.0 {
        let shown = truncate_end(frame, tail.hint, app.theme_state.fonts.ui_small, hint_max_w);
        ui_text_small(frame, app, hint_x, row, &shown, tail.hint_color, clip);
    }
    let hovered = app.settings.hover == Some(tail.hit);
    let role = if tail.primary {
        PillButtonRole::Primary
    } else {
        PillButtonRole::Secondary
    };
    draw_pill_button(
        app,
        frame,
        PillButton {
            rect: btn,
            label: tail.btn_label,
            role,
            hovered,
            enabled: tail.clickable,
        },
        clip,
    );
    if tail.clickable {
        push_clipped_hit(&mut app.settings.hits, btn, clip, tail.hit);
    }
}

/// 在设置行底部绘制细进度条（供更新检查/下载、Herdr 安装、`tinc` 命令授权与 Agent 配置共用）：
/// `Some(ratio)` 绘制确定进度，`None` 绘制不确定态滑动加载条。
pub(super) fn draw_settings_row_progress(
    app: &App,
    frame: &mut Frame<'_>,
    p: &Palette,
    row: Rect,
    ratio: Option<f32>,
    clip: Rect,
) {
    let track = Rect::new(
        row.x + SETTINGS_INSET,
        row.bottom() - 3.5,
        (row.w - SETTINGS_INSET * 2.0).max(0.0),
        2.5,
    );
    draw_progress_bar(app, frame, p, track, ratio, clip);
}

/// 绘制右对齐分段控件轨道与各分段（零堆分配，最多支持 8 档），返回轨道左边界 `track.x`。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_segment_track<T: Copy + PartialEq>(
    app: &mut App,
    frame: &mut Frame<'_>,
    track_right: f32,
    track_y: f32,
    clip: Rect,
    current: T,
    choices: &[(T, &str)],
    hit_for: impl Fn(T) -> Hit,
) -> f32 {
    debug_assert!(choices.len() <= 8);
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let font = Font::ui(app.theme_state.fonts.ui_small);
    let mut widths = [0.0f32; 8];
    let mut total_w = 0.0f32;
    let count = choices.len().min(widths.len());
    for (i, (_, text)) in choices.iter().take(count).enumerate() {
        let w = (frame.measure(font, text) + 16.0).ceil().max(34.0);
        widths[i] = w;
        total_w += w;
    }
    let track_w = total_w + SEGMENT_SPACING * 2.0;
    let track = Rect::new(
        track_right - track_w,
        track_y,
        track_w,
        SETTINGS_CONTROL_H,
    );
    let seg_at = |i: usize| {
        let mut offset = 0.0f32;
        for w in &widths[..i] {
            offset += *w;
        }
        Rect::new(
            track.x + SEGMENT_SPACING + offset,
            track.y + SEGMENT_SPACING,
            widths[i],
            track.h - SEGMENT_SPACING * 2.0,
        )
    };
    let active_idx = choices
        .iter()
        .take(count)
        .position(|(c, _)| *c == current);
    controls::segment_track(
        frame,
        p,
        track,
        p.group_bg,
        active_idx.map(seg_at),
        clip,
    );
    for (i, &(choice, text)) in choices.iter().take(count).enumerate() {
        let seg = seg_at(i);
        let selected = current == choice;
        let hit = hit_for(choice);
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
        push_clipped_hit(&mut app.settings.hits, seg, clip, hit);
    }
    track.x
}

/// 绘制动态宽度的分段控件行（供 Meta 键与右键单击共用）。
pub(super) fn draw_segmented_row<T: Copy + PartialEq>(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    current: T,
    choices: &[(T, &str)],
    make_hit: fn(T) -> Hit,
) {
    let RowMeta { row, clip, .. } = meta;
    let track_x = draw_segment_track(
        app,
        frame,
        row.right() - SETTINGS_INSET,
        row.y + (row.h - SETTINGS_CONTROL_H) / 2.0,
        clip,
        current,
        choices,
        make_hit,
    );
    draw_label_with_reset(app, frame, meta, track_x);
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
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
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
                draw_shortcut_search_group(app, frame, GroupLayout::new(clip, x, w, y + gap), &q);
            if matched_any {
                y = next_y;
                drew_any = true;
            }
            continue;
        }
        let keys: Vec<SettingKey> = ALL_SETTINGS
            .iter()
            .copied()
            .filter(|&key| {
                key.is_available()
                    && super::setting_is_visible(app, key)
                    && key.spec().page == page
                    && matches(key)
            })
            .collect();
        if keys.is_empty() {
            continue;
        }
        if drew_any {
            y += SETTINGS_GROUP_GAP;
        }
        y = draw_setting_group(app, frame, GroupLayout::new(clip, x, w, y), page.title(), &keys);
        drew_any = true;
    }

    if !drew_any {
        let row = Rect::new(x + SETTINGS_INSET, y, w - SETTINGS_INSET, SETTINGS_ROW);
        ui_text(frame, app, row.x, row, tr("无匹配设置", "No matching settings"), p.text_muted, clip);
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
pub(super) fn draw_stepper_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    spec: StepperSpec<'_>,
) {
    let RowMeta { row, clip, .. } = meta;
    let StepperSpec {
        value,
        at_min,
        at_max,
        dec,
        inc,
    } = spec;
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let val_w = frame
        .measure(Font::ui(app.theme_state.fonts.ui), value)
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
    draw_label_with_reset(app, frame, meta, dec_rect.x);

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
            push_clipped_hit(&mut app.settings.hits, rect, clip, hit);
        }
    }

    let tw = frame.measure(Font::ui(app.theme_state.fonts.ui), value);
    let tx = (val_rect.x + (val_rect.w - tw) / 2.0).round();
    caps_label(frame, app, app.theme_state.fonts.ui, (tx, val_rect), value, p.text, clip);
}

/// 在设置行最右侧绘制开关控件并登记点击命中，返回轨道左边界 `track.x`。
pub(super) fn draw_switch_control(
    app: &mut App,
    frame: &mut Frame<'_>,
    row: Rect,
    clip: Rect,
    on: bool,
    hit: Hit,
) -> f32 {
    let palette = std::sync::Arc::clone(&app.theme_state.palette);
    let p = &*palette;
    let track = Rect::new(
        row.right() - SETTINGS_INSET - SETTINGS_SWITCH_W,
        row.y + (row.h - SETTINGS_SWITCH_H) / 2.0,
        SETTINGS_SWITCH_W,
        SETTINGS_SWITCH_H,
    );
    controls::switch(frame, p, track, if on { 1.0 } else { 0.0 }, clip);
    push_clipped_hit(&mut app.settings.hits, track.inset(-4.0, -4.0), clip, hit);
    track.x
}

/// 开关控件行（复用 `controls::switch`）。
pub(super) fn draw_switch_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    meta: RowMeta<'_>,
    on: bool,
    hit: Hit,
) {
    let RowMeta { row, clip, .. } = meta;
    let track_x = draw_switch_control(app, frame, row, clip, on, hit);
    draw_label_with_reset(app, frame, meta, track_x);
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

